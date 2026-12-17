use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use parking_lot::RwLock;
use crate::action::{Action, ActionBinding, ActionMap, ActionState, Key};
use crate::device::{sanitize_trigger, Gamepad, Keyboard, Mouse};
use ow_math::Vec2;

pub struct InputSystem {
    keyboards: RwLock<Vec<Keyboard>>,
    mice: RwLock<Vec<Mouse>>,
    gamepads: RwLock<Vec<Gamepad>>,
    action_map: RwLock<ActionMap>,
    action_states: RwLock<HashMap<Action, ActionState>>,
    text_input: RwLock<String>,
    /// Report sub-frame taps as `Pressed` then `Released` instead of dropping
    /// them, see [`InputSystem::set_latch_sub_frame_taps`].
    latch_taps: AtomicBool,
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
            latch_taps: AtomicBool::new(false),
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

    /// Removes a registered keyboard, returning whether one was present.
    ///
    /// Call this when a device disconnects. Nothing else retires a device: a
    /// removed device stops contributing to [`InputSystem::update`], so an
    /// action it alone was holding reports `Released` on the next update
    /// instead of staying `Held` forever, and its last sampled state stops
    /// answering the per-device getters.
    pub fn remove_keyboard(&self, id: u32) -> bool {
        remove_matching(&mut self.keyboards.write(), |keyboard| {
            keyboard.device.id == id
        })
    }

    /// Removes a registered mouse, returning whether one was present. See
    /// [`InputSystem::remove_keyboard`] for the release behaviour.
    pub fn remove_mouse(&self, id: u32) -> bool {
        remove_matching(&mut self.mice.write(), |mouse| mouse.device.id == id)
    }

    /// Removes a registered gamepad, returning whether one was present. See
    /// [`InputSystem::remove_keyboard`] for the release behaviour.
    pub fn remove_gamepad(&self, id: u32) -> bool {
        remove_matching(&mut self.gamepads.write(), |gamepad| {
            gamepad.device.id == id
        })
    }

    /// Whether sub-frame taps are reported instead of dropped (off by default).
    ///
    /// A tap shorter than a frame (press and release between two
    /// [`InputSystem::update`] calls) normally collapses to the endpoint
    /// state. With latching enabled it reports `Pressed` on the next update and
    /// `Released` on the one after, so a discrete action never misses it.
    /// Digital keys and buttons are covered; analog trigger/stick taps are not.
    ///
    /// A tapped modifier satisfies a chord only on the frame its tap is
    /// reported: the following release frame ends the chord instead of keeping
    /// it alive one frame longer.
    pub fn set_latch_sub_frame_taps(&self, enabled: bool) {
        self.latch_taps.store(enabled, Ordering::Relaxed);
    }

    pub fn latches_sub_frame_taps(&self) -> bool {
        self.latch_taps.load(Ordering::Relaxed)
    }

    /// Snapshot of a registered keyboard, for inspection by callers.
    pub fn keyboard(&self, id: u32) -> Option<Keyboard> {
        self.keyboards
            .read()
            .iter()
            .find(|keyboard| keyboard.device.id == id)
            .cloned()
    }

    /// Snapshot of a registered mouse, for inspection by callers.
    pub fn mouse(&self, id: u32) -> Option<Mouse> {
        self.mice
            .read()
            .iter()
            .find(|mouse| mouse.device.id == id)
            .cloned()
    }

    /// Snapshot of a registered gamepad, for inspection by callers.
    pub fn gamepad(&self, id: u32) -> Option<Gamepad> {
        self.gamepads
            .read()
            .iter()
            .find(|gamepad| gamepad.device.id == id)
            .cloned()
    }

    /// Feeds a raw key code into the first keyboard.
    pub fn set_key(&self, key: u8, pressed: bool) {
        if let Some(keyboard) = self.keyboards.write().first_mut() {
            keyboard.set_key(key, pressed);
        }
    }

    /// Feeds a raw key code into a specific keyboard.
    pub fn set_key_for(&self, keyboard_id: u32, key: u8, pressed: bool) {
        if let Some(keyboard) = self
            .keyboards
            .write()
            .iter_mut()
            .find(|keyboard| keyboard.device.id == keyboard_id)
        {
            keyboard.set_key(key, pressed);
        }
    }

    pub fn set_mouse_position(&self, x: f32, y: f32) {
        if let Some(mouse) = self.mice.write().first_mut() {
            mouse.set_position(x, y);
        }
    }

    pub fn move_mouse(&self, dx: f32, dy: f32) {
        if let Some(mouse) = self.mice.write().first_mut() {
            mouse.move_by(dx, dy);
        }
    }

    pub fn add_mouse_wheel(&self, delta: f32) {
        if let Some(mouse) = self.mice.write().first_mut() {
            mouse.add_wheel(delta);
        }
    }

    pub fn set_mouse_button(&self, button: u8, pressed: bool) {
        if let Some(mouse) = self.mice.write().first_mut() {
            mouse.set_button(button, pressed);
        }
    }

    pub fn set_gamepad_button(&self, gamepad_id: u32, button: u8, pressed: bool) {
        self.with_gamepad(gamepad_id, |gamepad| gamepad.set_button(button, pressed));
    }

    pub fn set_gamepad_left_stick(&self, gamepad_id: u32, x: f32, y: f32) {
        self.with_gamepad(gamepad_id, |gamepad| gamepad.set_left_stick(x, y));
    }

    pub fn set_gamepad_right_stick(&self, gamepad_id: u32, x: f32, y: f32) {
        self.with_gamepad(gamepad_id, |gamepad| gamepad.set_right_stick(x, y));
    }

    pub fn set_gamepad_left_trigger(&self, gamepad_id: u32, value: f32) {
        self.with_gamepad(gamepad_id, |gamepad| gamepad.set_left_trigger(value));
    }

    pub fn set_gamepad_right_trigger(&self, gamepad_id: u32, value: f32) {
        self.with_gamepad(gamepad_id, |gamepad| gamepad.set_right_trigger(value));
    }

    fn with_gamepad(&self, gamepad_id: u32, f: impl FnOnce(&mut Gamepad)) {
        if let Some(gamepad) = self
            .gamepads
            .write()
            .iter_mut()
            .find(|gamepad| gamepad.device.id == gamepad_id)
        {
            f(gamepad);
        }
    }

    pub fn bind_action(&self, binding: ActionBinding) {
        self.action_map.write().bind(binding);
    }

    /// Removes every binding on `key`.
    ///
    /// Actions that were active because of those bindings report `Released`
    /// on the next [`InputSystem::update`].
    pub fn unbind_action(&self, key: Key) {
        self.action_map.write().unbind_key(key);
    }

    /// Removes only `action` from `key`, leaving other actions bound to the
    /// same key intact.
    pub fn unbind_binding(&self, key: Key, action: Action) {
        self.action_map.write().unbind_binding(key, action);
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
    ///
    /// Diagonals are not normalised (their length is `sqrt(2)`).
    pub fn get_movement_axis(&self) -> Vec2 {
        Vec2::new(
            self.get_action_axis(Action::MoveLeft, Action::MoveRight),
            self.get_action_axis(Action::MoveBackward, Action::MoveForward),
        )
    }

    /// Camera axis: x is left/right, y is down/up.
    ///
    /// Diagonals are not normalised (their length is `sqrt(2)`).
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
            .map(|m| finite_vec2(m.position))
            .unwrap_or(Vec2::ZERO)
    }

    pub fn get_mouse_delta(&self) -> Vec2 {
        self.mice
            .read()
            .first()
            .map(|m| finite_vec2(m.delta))
            .unwrap_or(Vec2::ZERO)
    }

    pub fn get_mouse_wheel(&self) -> f32 {
        self.mice
            .read()
            .first()
            .map(|m| m.wheel_value())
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
            .map(|m| m.is_just_pressed(button) || m.consumed_just_pressed(button))
            .unwrap_or(false)
    }

    pub fn is_mouse_button_just_released(&self, button: u8) -> bool {
        self.mice
            .read()
            .first()
            .map(|m| m.is_just_released(button) || m.consumed_just_released(button))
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
            .map(|g| {
                if right {
                    g.right_trigger_value()
                } else {
                    g.left_trigger_value()
                }
            })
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
            .map(|g| g.is_just_pressed(button) || g.consumed_just_pressed(button))
            .unwrap_or(false)
    }

    pub fn is_gamepad_button_just_released(&self, gamepad_id: u32, button: u8) -> bool {
        self.gamepads
            .read()
            .iter()
            .find(|g| g.device.id == gamepad_id)
            .map(|g| g.is_just_released(button) || g.consumed_just_released(button))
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

    /// Releases keyboard keys, mouse buttons/wheel, and gamepad buttons,
    /// sticks and triggers, clears text input and action states, and re-primes
    /// the mouse delta origin.
    ///
    /// Previous-frame snapshots are kept, so the next [`InputSystem::update`]
    /// reports the released inputs exactly once instead of leaving actions
    /// stuck.
    pub fn handle_focus_lost(&self) {
        for keyboard in self.keyboards.write().iter_mut() {
            keyboard.clear();
        }
        for mouse in self.mice.write().iter_mut() {
            mouse.clear();
        }
        for gamepad in self.gamepads.write().iter_mut() {
            gamepad.clear();
        }
        self.action_states.write().clear();
        self.text_input.write().clear();
    }

    /// Resolves action states for this frame and then snapshots the devices.
    ///
    /// Polling contract: devices are sampled once per call, so a transition
    /// that starts and ends entirely between two calls (a tap shorter than a
    /// frame) collapses to the endpoint state and is not reported unless
    /// [`InputSystem::set_latch_sub_frame_taps`] is enabled. Re-presses that
    /// happen while the device snapshot still says "down" (focus loss +
    /// re-press, release + re-press) are always latched and reported as
    /// `Pressed`. Use an event queue upstream if lossless sub-frame input is
    /// required for analog values too.
    ///
    /// Not reentrant: two concurrent calls can both resolve the same edge
    /// before either snapshots the devices and report it twice. Run one update
    /// per frame from one thread (device feeds may come from other threads).
    pub fn update(&self) {
        let previous = self.action_states.read().clone();
        let latch_taps = self.latch_taps.load(Ordering::Relaxed);

        {
            let keyboards = self.keyboards.read();
            let mice = self.mice.read();
            let gamepads = self.gamepads.read();
            let mut action_map = self.action_map.write();

            let mut action_states: HashMap<Action, ActionState> = HashMap::new();
            // `key_codes` is sorted, so the resolution order does not depend
            // on the internal HashMap iteration order.
            for key_code in action_map.key_codes() {
                let Some(bindings) = action_map.get_bindings_mut(key_code) else {
                    continue;
                };
                for binding in bindings.iter_mut() {
                    let was_fresh = binding.fresh;
                    let Some(mut state) =
                        binding_state(&keyboards, &mice, &gamepads, binding, latch_taps)
                    else {
                        // Nothing matched this frame (key idle, modifier
                        // missing, device gone). Re-arm the press edge so a
                        // re-engaged chord reports Pressed instead of a bare
                        // Held after the gated gap.
                        binding.fresh = true;
                        continue;
                    };
                    if was_fresh {
                        if is_active_state(state) {
                            // A binding added while its key is already held must
                            // still produce one Pressed edge.
                            state = ActionState::Pressed;
                        } else if state == ActionState::Released {
                            // The press this release ends happened before the
                            // binding existed, so no consumer ever saw it.
                            // Keep `fresh` armed and drop the phantom edge.
                            continue;
                        }
                    }
                    binding.fresh = false;
                    merge_action_state(&mut action_states, binding.action, state);
                }
            }

            // Removing the last binding of a held action must not swallow the
            // release edge.
            for (action, state) in previous {
                if is_active_state(state) && !action_states.contains_key(&action) {
                    action_states.insert(action, ActionState::Released);
                }
            }

            *self.action_states.write() = action_states;
        }

        // Snapshot the devices only after this frame's edges have been
        // resolved and the consumed values have been latched.
        for keyboard in self.keyboards.write().iter_mut() {
            keyboard.update_with_taps(latch_taps);
        }
        for mouse in self.mice.write().iter_mut() {
            mouse.update_with_taps(latch_taps);
        }
        for gamepad in self.gamepads.write().iter_mut() {
            gamepad.update_with_taps(latch_taps);
        }
    }
}

impl Default for InputSystem {
    fn default() -> Self {
        Self::new()
    }
}

/// Drops every device matching `matches`, reporting whether any was removed.
fn remove_matching<T>(devices: &mut Vec<T>, matches: impl Fn(&T) -> bool) -> bool {
    let before = devices.len();
    devices.retain(|device| !matches(device));
    devices.len() != before
}

fn finite_vec2(value: Vec2) -> Vec2 {
    if value.x.is_finite() && value.y.is_finite() {
        value
    } else {
        Vec2::ZERO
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

fn device_matches(binding: &ActionBinding, device_id: u32) -> bool {
    binding
        .device_id
        .is_none_or(|wanted| wanted == device_id)
}

/// Whether any of `keys` is down on an in-scope keyboard, or - when tap
/// latching is enabled - was tapped in this update's window.
///
/// Only keyboards matching the binding's device scope contribute, exactly like
/// the main key: a modifier held on another keyboard must not complete this
/// binding (and a gamepad-scoped binding cannot borrow a keyboard modifier).
///
/// A tapped modifier counts for the tap it produced, not as continuously
/// held: `pending_tap` covers the frame the tap is reported on, and the
/// synthesized release frame that follows it does not satisfy the chord
/// again. That keeps a chord alive across a sub-frame modifier tap without
/// delaying the chord's release by one frame. Without latching the check is
/// exactly the current key state.
fn modifier_held(
    keyboards: &[Keyboard],
    binding: &ActionBinding,
    keys: &[Key],
    latch_taps: bool,
) -> bool {
    keyboards
        .iter()
        .filter(|keyboard| device_matches(binding, keyboard.device.id))
        .any(|keyboard| {
            keys.iter().any(|key| {
                let code = key.key_code() as u8;
                keyboard.is_pressed(code) || (latch_taps && keyboard.pending_tap(code))
            })
        })
}

fn modifiers_match(keyboards: &[Keyboard], binding: &ActionBinding, latch_taps: bool) -> bool {
    let modifiers = &binding.modifiers;
    if !modifiers.shift && !modifiers.ctrl && !modifiers.alt {
        return true;
    }
    let shift = modifier_held(
        keyboards,
        binding,
        &[Key::ShiftLeft, Key::ShiftRight],
        latch_taps,
    );
    let ctrl = modifier_held(
        keyboards,
        binding,
        &[Key::ControlLeft, Key::ControlRight],
        latch_taps,
    );
    let alt = modifier_held(
        keyboards,
        binding,
        &[Key::AltLeft, Key::AltRight],
        latch_taps,
    );
    (!modifiers.shift || shift) && (!modifiers.ctrl || ctrl) && (!modifiers.alt || alt)
}

fn keyboard_key_state(keyboard: &Keyboard, index: usize, latch_taps: bool) -> Option<ActionState> {
    if keyboard.pending_press(index as u8) {
        return Some(ActionState::Pressed);
    }
    if latch_taps && keyboard.pending_tap(index as u8) {
        return Some(ActionState::Pressed);
    }
    if latch_taps && keyboard.tap_release(index as u8) {
        // The tap's press was reported on the previous update; this is the
        // synthesized release frame that closes it. Report the release
        // explicitly instead of inferring it from the synthesized snapshot.
        return Some(ActionState::Released);
    }
    let pressed = keyboard.keys.get(index).copied().unwrap_or(false);
    let previous = keyboard.prev_keys.get(index).copied().unwrap_or(false);
    edge_state(pressed, previous)
}

fn mouse_key_state(mouse: &Mouse, button: usize, latch_taps: bool) -> Option<ActionState> {
    if mouse.pending_press(button as u8) {
        return Some(ActionState::Pressed);
    }
    if latch_taps && mouse.pending_tap(button as u8) {
        return Some(ActionState::Pressed);
    }
    let pressed = mouse.buttons.get(button).copied().unwrap_or(false);
    let previous = mouse.prev_buttons.get(button).copied().unwrap_or(false);
    edge_state(pressed, previous)
}

fn analog_state(
    current: f32,
    previous: f32,
    clicked: bool,
    was_clicked: bool,
    threshold: f32,
) -> Option<ActionState> {
    if !threshold.is_finite() {
        return None;
    }
    let threshold = threshold.clamp(0.0, 1.0);
    let current = sanitize_trigger(current);
    let previous = sanitize_trigger(previous);
    let pressed = clicked || current > threshold;
    let was_pressed = was_clicked || previous > threshold;
    edge_state(pressed, was_pressed)
}

fn gamepad_key_state(
    gamepad: &Gamepad,
    key_code: u32,
    dead_zone: f32,
    latch_taps: bool,
) -> Option<ActionState> {
    let first = Key::GamepadA.key_code();
    let index = (key_code - first) as usize;
    if gamepad.pending_press(index as u8) {
        return Some(ActionState::Pressed);
    }
    let tapped = latch_taps && gamepad.pending_tap(index as u8);
    let clicked = gamepad.buttons.get(index).copied().unwrap_or(false);
    let was_clicked = gamepad.prev_buttons.get(index).copied().unwrap_or(false);

    if key_code == Key::GamepadLeftTrigger.key_code()
        || key_code == Key::GamepadRightTrigger.key_code()
    {
        let (current, previous) = if key_code == Key::GamepadLeftTrigger.key_code() {
            (
                gamepad.left_trigger_value(),
                sanitize_trigger(gamepad.prev_left_trigger),
            )
        } else {
            (
                gamepad.right_trigger_value(),
                sanitize_trigger(gamepad.prev_right_trigger),
            )
        };
        return analog_state(current, previous, clicked || tapped, was_clicked, dead_zone);
    }

    if key_code == Key::GamepadLeftStick.key_code()
        || key_code == Key::GamepadRightStick.key_code()
    {
        let (current, previous, device_dead_zone) =
            if key_code == Key::GamepadLeftStick.key_code() {
                (
                    finite_length(gamepad.left_stick),
                    finite_length(gamepad.prev_left_stick),
                    gamepad.left_stick_dead_zone,
                )
            } else {
                (
                    finite_length(gamepad.right_stick),
                    finite_length(gamepad.prev_right_stick),
                    gamepad.right_stick_dead_zone,
                )
            };
        let threshold = if dead_zone.is_finite() && dead_zone > 0.0 {
            dead_zone
        } else if device_dead_zone.is_finite() {
            device_dead_zone.clamp(0.0, 1.0)
        } else {
            return None;
        };
        return analog_state(current, previous, clicked || tapped, was_clicked, threshold);
    }

    if tapped {
        return Some(ActionState::Pressed);
    }
    edge_state(clicked, was_clicked)
}

fn finite_length(value: Vec2) -> f32 {
    if value.x.is_finite() && value.y.is_finite() {
        value.length().min(1.0)
    } else {
        0.0
    }
}

fn binding_state(
    keyboards: &[Keyboard],
    mice: &[Mouse],
    gamepads: &[Gamepad],
    binding: &ActionBinding,
    latch_taps: bool,
) -> Option<ActionState> {
    if !modifiers_match(keyboards, binding, latch_taps) {
        return None;
    }

    let key_code = binding.key.key_code();
    let mut state = None;

    if key_code <= Key::ArrowRight.key_code() {
        // Keyboard namespace only: raw codes above this are never read from a
        // keyboard, so VK codes cannot impersonate mouse/gamepad keys.
        let index = key_code as usize;
        for keyboard in keyboards {
            if !device_matches(binding, keyboard.device.id) {
                continue;
            }
            if let Some(next) = keyboard_key_state(keyboard, index, latch_taps) {
                state = merge_state(state, next);
            }
        }
    } else if (Key::MouseLeft.key_code()..=Key::MouseButton5.key_code()).contains(&key_code) {
        let button = (key_code - Key::MouseLeft.key_code()) as usize;
        for mouse in mice {
            if !device_matches(binding, mouse.device.id) {
                continue;
            }
            if let Some(next) = mouse_key_state(mouse, button, latch_taps) {
                state = merge_state(state, next);
            }
        }
    } else if (Key::GamepadA.key_code()..=Key::GamepadBack.key_code()).contains(&key_code) {
        for gamepad in gamepads {
            if !device_matches(binding, gamepad.device.id) {
                continue;
            }
            if let Some(next) =
                gamepad_key_state(gamepad, key_code, binding.dead_zone, latch_taps)
            {
                state = merge_state(state, next);
            }
        }
    }

    state
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Modifiers;
    use crate::device::{Gamepad, Keyboard, Mouse};

    fn system_with_keyboard() -> InputSystem {
        let system = InputSystem::new();
        system.add_keyboard(Keyboard::new(0));
        system
    }

    fn set_key(system: &InputSystem, key: Key, pressed: bool) {
        system.set_key(key.key_code() as u8, pressed);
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
    fn binding_removed_while_held_reports_release() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));

        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));

        system.unbind_action(Key::Space);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_released(Action::Jump));

        system.update();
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
        system.set_mouse_button(0, true);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Attack));

        system.handle_focus_lost();
        assert!(!system.keyboard(0).unwrap().any_pressed());
        assert!(!system.mouse(0).unwrap().is_pressed(0));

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
        // Documented polling contract: sub-frame taps collapse.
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
    fn sub_frame_tap_latching_reports_press_then_release() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        assert!(!system.latches_sub_frame_taps(), "off by default");
        system.set_latch_sub_frame_taps(true);
        assert!(system.latches_sub_frame_taps());

        press(&system, Key::Space);
        release(&system, Key::Space);
        system.update();
        assert!(
            system.is_action_just_pressed(Action::Jump),
            "the tap must not be lost when latching is requested"
        );

        system.update();
        assert!(system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_pressed(Action::Jump));

        system.update();
        assert!(!system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn sub_frame_tap_latching_covers_mouse_and_gamepad() {
        let system = InputSystem::new();
        system.add_mouse(Mouse::new(0));
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(ActionBinding::new(Action::Attack, Key::MouseLeft));
        system.bind_action(ActionBinding::new(Action::Jump, Key::GamepadA));
        system.set_latch_sub_frame_taps(true);

        system.set_mouse_button(0, true);
        system.set_mouse_button(0, false);
        system.set_gamepad_button(0, 0, true);
        system.set_gamepad_button(0, 0, false);
        system.update();
        assert!(system.is_action_just_pressed(Action::Attack));
        assert!(system.is_action_just_pressed(Action::Jump));

        system.update();
        assert!(system.is_action_just_released(Action::Attack));
        assert!(system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn latched_tap_after_a_held_press_reports_release() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        system.set_latch_sub_frame_taps(true);

        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));

        release(&system, Key::Space);
        press(&system, Key::Space);
        release(&system, Key::Space);
        system.update();
        assert!(
            system.is_action_just_pressed(Action::Jump),
            "the re-press wins over the swallowed release"
        );

        system.update();
        assert!(system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn sub_frame_chord_tap_keeps_the_modifier() {
        let system = system_with_keyboard();
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: false,
                ctrl: true,
                alt: false,
            }),
        );
        system.set_latch_sub_frame_taps(true);

        press(&system, Key::ControlLeft);
        press(&system, Key::Space);
        release(&system, Key::Space);
        release(&system, Key::ControlLeft);
        system.update();
        assert!(
            system.is_action_just_pressed(Action::Jump),
            "the latched chord must still satisfy its modifier"
        );

        system.update();
        assert!(
            system.is_action_just_released(Action::Jump),
            "the chord's release follows one frame later"
        );

        system.update();
        assert!(!system.is_action_just_released(Action::Jump));

        // Default contract: without latching the chord tap is still dropped.
        let plain = system_with_keyboard();
        plain.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: false,
                ctrl: true,
                alt: false,
            }),
        );
        press(&plain, Key::ControlLeft);
        press(&plain, Key::Space);
        release(&plain, Key::Space);
        release(&plain, Key::ControlLeft);
        plain.update();
        assert!(!plain.is_action_pressed(Action::Jump));
        assert!(!plain.is_action_just_pressed(Action::Jump));
    }

    #[test]
    fn released_modifier_does_not_complete_a_chord() {
        let system = system_with_keyboard();
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: false,
                ctrl: true,
                alt: false,
            }),
        );
        system.set_latch_sub_frame_taps(true);

        press(&system, Key::ControlLeft);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));

        // Ctrl goes up, then Space goes down in the same inter-update window.
        release(&system, Key::ControlLeft);
        press(&system, Key::Space);
        system.update();
        assert!(
            !system.is_action_pressed(Action::Jump),
            "a released modifier must not complete the chord"
        );
        assert!(!system.is_action_just_pressed(Action::Jump));
    }

    #[test]
    fn re_engaging_a_modifier_chord_reports_pressed_again() {
        let system = system_with_keyboard();
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: true,
                ctrl: false,
                alt: false,
            }),
        );

        press(&system, Key::ShiftLeft);
        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_just_pressed(Action::Jump));

        system.update();
        assert!(system.is_action_pressed(Action::Jump));

        // The chord breaks while the main key stays held.
        release(&system, Key::ShiftLeft);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));

        // Re-engaging it is a new press, not a bare Held.
        press(&system, Key::ShiftLeft);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(
            system.is_action_just_pressed(Action::Jump),
            "a re-engaged chord must report a fresh press"
        );
    }

    #[test]
    fn held_chord_releases_on_the_modifier_release_frame() {
        let system = system_with_keyboard();
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: false,
                ctrl: true,
                alt: false,
            }),
        );
        system.set_latch_sub_frame_taps(true);

        press(&system, Key::ControlLeft);
        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));

        release(&system, Key::ControlLeft);
        system.update();
        assert!(
            system.is_action_just_released(Action::Jump),
            "the release must appear on the modifier's release frame, not one later"
        );
        assert!(!system.is_action_pressed(Action::Jump));
    }

    #[test]
    fn tapped_modifier_does_not_keep_a_held_chord_alive() {
        let system = system_with_keyboard();
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: false,
                ctrl: true,
                alt: false,
            }),
        );
        // The modifier's own action pins its two-frame tap contract.
        system.bind_action(ActionBinding::new(Action::Crouch, Key::ControlLeft));
        system.set_latch_sub_frame_taps(true);

        // Frame 1: the chord is held.
        press(&system, Key::ControlLeft);
        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Crouch));

        // Frame 2: the modifier is tapped (release, press, release) while the
        // chord's main key stays held.
        release(&system, Key::ControlLeft);
        press(&system, Key::ControlLeft);
        release(&system, Key::ControlLeft);
        system.update();
        assert!(
            system.is_action_just_pressed(Action::Crouch),
            "the modifier's own tap still latches as a tap"
        );
        assert!(
            system.is_action_pressed(Action::Jump),
            "the tap counts for the chord on the frame it produced"
        );

        // Frame 3: the tap is over. The chord ends on the modifier's
        // synthesized release frame, not one frame later.
        system.update();
        assert!(
            system.is_action_just_released(Action::Jump),
            "the chord must end with the tapped modifier, not one frame later"
        );
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_released(Action::Crouch));

        // No third frame: the release is a single edge.
        system.update();
        assert!(!system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_just_released(Action::Crouch));
    }

    #[test]
    fn gamepad_bind_while_held_reports_pressed_once() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.set_gamepad_button(0, 0, true);
        system.update();

        system.bind_action(ActionBinding::new(Action::Jump, Key::GamepadA));
        system.update();
        assert!(system.is_action_just_pressed(Action::Jump));

        system.update();
        assert!(!system.is_action_just_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Jump));
    }

    #[test]
    fn gamepad_trigger_getter_sanitizes_poisoned_public_fields() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        {
            let mut gamepads = system.gamepads.write();
            gamepads[0].left_trigger = f32::NAN;
            gamepads[0].right_trigger = f32::INFINITY;
        }
        assert_eq!(system.get_gamepad_trigger(0, false), 0.0);
        assert_eq!(system.get_gamepad_trigger(0, true), 0.0);

        system.gamepads.write()[0].left_trigger = 2.0;
        assert_eq!(system.get_gamepad_trigger(0, false), 1.0);
        let gamepad = system.gamepad(0).unwrap();
        assert!(!gamepad.is_left_trigger_pressed(f32::NAN));
        assert_eq!(gamepad.get_left_stick(), Vec2::ZERO);
    }

    #[test]
    fn repress_after_focus_loss_reports_pressed() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));

        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));

        system.handle_focus_lost();
        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_just_pressed(Action::Jump));

        system.update();
        assert!(!system.is_action_just_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Jump));
    }

    #[test]
    fn mouse_buttons_drive_actions() {
        let system = InputSystem::new();
        system.add_mouse(Mouse::new(0));
        system.bind_action(ActionBinding::new(Action::Attack, Key::MouseLeft));

        system.set_mouse_button(0, true);
        system.update();
        assert!(system.is_action_pressed(Action::Attack));
        assert!(system.is_action_just_pressed(Action::Attack));

        system.update();
        assert!(system.is_action_pressed(Action::Attack));
        assert!(!system.is_action_just_pressed(Action::Attack));

        system.set_mouse_button(0, false);
        system.update();
        assert!(system.is_action_just_released(Action::Attack));
    }

    #[test]
    fn gamepad_buttons_drive_actions() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(ActionBinding::new(Action::Jump, Key::GamepadA));

        system.set_gamepad_button(0, 0, true);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_pressed(Action::Jump));

        system.update();
        assert!(!system.is_action_just_pressed(Action::Jump));

        system.set_gamepad_button(0, 0, false);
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
        assert!(!system.is_mouse_button_just_pressed(0));
        assert_eq!(system.get_gamepad_left_stick(7), Vec2::ZERO);
        assert_eq!(system.get_gamepad_right_stick(7), Vec2::ZERO);
        assert_eq!(system.get_gamepad_trigger(7, true), 0.0);
        assert_eq!(system.get_gamepad_trigger(7, false), 0.0);
        assert!(!system.is_gamepad_button_pressed(7, 0));
        assert!(!system.is_gamepad_button_just_pressed(7, 0));

        system.add_gamepad(Gamepad::new(1));
        assert_eq!(system.get_gamepad_left_stick(2), Vec2::ZERO);
        assert_eq!(system.get_gamepad_left_stick(1), Vec2::ZERO);
        assert!(system.gamepad(1).is_some());
        assert!(system.gamepad(2).is_none());
    }

    #[test]
    fn mouse_delta_and_wheel_are_exposed_after_update() {
        let system = InputSystem::new();
        system.add_mouse(Mouse::new(0));

        system.set_mouse_position(0.0, 0.0);
        system.move_mouse(4.0, 6.0);
        system.add_mouse_wheel(2.0);

        system.update();
        assert_eq!(system.get_mouse_delta(), Vec2::new(4.0, 6.0));
        assert_eq!(system.get_mouse_position(), Vec2::new(4.0, 6.0));
        assert_eq!(system.get_mouse_wheel(), 2.0);

        system.update();
        assert_eq!(system.get_mouse_wheel(), 0.0);
    }

    #[test]
    fn mouse_button_and_wheel_queries_work_after_update() {
        let system = InputSystem::new();
        system.add_mouse(Mouse::new(0));

        system.set_mouse_button(0, true);
        system.add_mouse_wheel(2.0);
        system.update();
        assert!(system.is_mouse_button_just_pressed(0));
        assert_eq!(system.get_mouse_wheel(), 2.0);

        system.update();
        assert!(!system.is_mouse_button_just_pressed(0));
        assert_eq!(system.get_mouse_wheel(), 0.0);

        system.set_mouse_button(0, false);
        system.update();
        assert!(system.is_mouse_button_just_released(0));
    }

    #[test]
    fn gamepad_button_edges_work_after_update() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));

        system.set_gamepad_button(0, 0, true);
        system.update();
        assert!(system.is_gamepad_button_just_pressed(0, 0));

        system.update();
        assert!(!system.is_gamepad_button_just_pressed(0, 0));

        system.set_gamepad_button(0, 0, false);
        system.update();
        assert!(system.is_gamepad_button_just_released(0, 0));
    }

    #[test]
    fn analog_trigger_binding_fires_from_trigger_setter() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(
            ActionBinding::new(Action::VehicleAccelerate, Key::GamepadLeftTrigger)
                .with_dead_zone(0.5),
        );

        system.set_gamepad_left_trigger(0, 0.4);
        system.update();
        assert!(!system.is_action_pressed(Action::VehicleAccelerate));

        system.set_gamepad_left_trigger(0, 0.6);
        system.update();
        assert!(system.is_action_pressed(Action::VehicleAccelerate));
        assert!(system.is_action_just_pressed(Action::VehicleAccelerate));

        system.update();
        assert!(system.is_action_pressed(Action::VehicleAccelerate));
        assert!(!system.is_action_just_pressed(Action::VehicleAccelerate));

        system.set_gamepad_left_trigger(0, 0.0);
        system.update();
        assert!(system.is_action_just_released(Action::VehicleAccelerate));
    }

    #[test]
    fn analog_stick_binding_fires_from_deflection_and_click() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(ActionBinding::new(Action::MoveForward, Key::GamepadLeftStick));

        system.set_gamepad_left_stick(0, 0.0, 0.5);
        system.update();
        assert!(system.is_action_pressed(Action::MoveForward));
        assert!(system.is_action_just_pressed(Action::MoveForward));

        system.set_gamepad_left_stick(0, 0.0, 0.0);
        system.update();
        assert!(system.is_action_just_released(Action::MoveForward));

        system.set_gamepad_button(0, 12, true);
        system.update();
        assert!(system.is_action_just_pressed(Action::MoveForward));
    }

    #[test]
    fn binding_modifiers_gate_keyboard_bindings() {
        let system = system_with_keyboard();
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: true,
                ctrl: false,
                alt: false,
            }),
        );

        press(&system, Key::Space);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));
        release(&system, Key::Space);

        press(&system, Key::ShiftLeft);
        system.update();
        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_just_pressed(Action::Jump));

        release(&system, Key::ShiftLeft);
        system.update();
        assert!(system.is_action_just_released(Action::Jump));
    }

    #[test]
    fn modifiers_are_scoped_to_the_binding_device() {
        let system = InputSystem::new();
        system.add_keyboard(Keyboard::new(0));
        system.add_keyboard(Keyboard::new(1));
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::Space)
                .with_modifiers(Modifiers {
                    shift: true,
                    ctrl: false,
                    alt: false,
                })
                .with_device_id(0),
        );

        // Shift on keyboard 1 must not complete a chord scoped to keyboard 0,
        // even though Space itself is on the in-scope keyboard.
        system.set_key_for(1, Key::ShiftLeft.key_code() as u8, true);
        system.set_key_for(0, Key::Space.key_code() as u8, true);
        system.update();
        assert!(
            !system.is_action_pressed(Action::Jump),
            "a modifier on another keyboard must not count"
        );

        system.set_key_for(0, Key::ShiftLeft.key_code() as u8, true);
        system.update();
        assert!(
            system.is_action_pressed(Action::Jump),
            "an in-scope modifier completes the chord"
        );

        // Unscoped bindings still accept a modifier from any keyboard.
        let any = InputSystem::new();
        any.add_keyboard(Keyboard::new(0));
        any.add_keyboard(Keyboard::new(1));
        any.bind_action(
            ActionBinding::new(Action::Jump, Key::Space).with_modifiers(Modifiers {
                shift: true,
                ctrl: false,
                alt: false,
            }),
        );
        any.set_key_for(1, Key::ShiftLeft.key_code() as u8, true);
        any.set_key_for(0, Key::Space.key_code() as u8, true);
        any.update();
        assert!(any.is_action_pressed(Action::Jump));
    }

    #[test]
    fn keyboard_modifiers_do_not_complete_a_gamepad_scoped_binding() {
        let system = InputSystem::new();
        system.add_keyboard(Keyboard::new(1));
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::GamepadA)
                .with_modifiers(Modifiers {
                    shift: true,
                    ctrl: false,
                    alt: false,
                })
                .with_device_id(0),
        );

        system.set_key(Key::ShiftLeft.key_code() as u8, true);
        system.set_gamepad_button(0, 0, true);
        system.update();
        assert!(
            !system.is_action_pressed(Action::Jump),
            "shift on keyboard 1 must not satisfy a binding scoped to device 0"
        );
    }

    #[test]
    fn focus_loss_clears_gamepad_wheel_text_and_action_states() {
        let system = InputSystem::new();
        system.add_keyboard(Keyboard::new(0));
        system.add_mouse(Mouse::new(0));
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        system.bind_action(ActionBinding::new(Action::Attack, Key::MouseLeft));
        system.bind_action(ActionBinding::new(Action::Sprint, Key::GamepadA));

        press(&system, Key::Space);
        system.set_mouse_button(0, true);
        system.set_gamepad_button(0, 0, true);
        system.set_gamepad_left_stick(0, 0.5, 0.5);
        system.set_gamepad_left_trigger(0, 0.8);
        system.add_mouse_wheel(3.0);
        system.set_text_input("typing");
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Attack));
        assert!(system.is_action_pressed(Action::Sprint));

        system.handle_focus_lost();
        assert!(!system.is_action_pressed(Action::Jump));
        assert_eq!(system.get_text_input(), "");
        assert_eq!(system.get_mouse_wheel(), 0.0);
        let gamepad = system.gamepad(0).unwrap();
        assert!(!gamepad.is_pressed(0));
        assert_eq!(gamepad.left_stick, Vec2::ZERO);
        assert_eq!(gamepad.left_trigger, 0.0);

        system.update();
        assert!(system.is_action_just_released(Action::Jump));
        assert!(system.is_action_just_released(Action::Attack));
        assert!(system.is_action_just_released(Action::Sprint));

        system.update();
        assert!(!system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_just_released(Action::Attack));
        assert!(!system.is_action_just_released(Action::Sprint));
    }

    #[test]
    fn keyboard_codes_do_not_leak_into_mouse_or_gamepad_actions() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::GamepadA));
        system.bind_action(ActionBinding::new(Action::Attack, Key::MouseLeft));
        system.bind_action(ActionBinding::new(Action::Sprint, Key::GamepadLeftStick));

        // Raw codes in the mouse/gamepad namespaces fed to a keyboard.
        system.set_key(Key::GamepadA.key_code() as u8, true);
        system.set_key(Key::MouseLeft.key_code() as u8, true);
        system.set_key(Key::GamepadLeftStick.key_code() as u8, true);
        system.update();

        assert!(!system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_pressed(Action::Attack));
        assert!(!system.is_action_pressed(Action::Sprint));
    }

    #[test]
    fn binding_device_id_scopes_gamepad_actions() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.add_gamepad(Gamepad::new(1));
        system.bind_action(
            ActionBinding::new(Action::Jump, Key::GamepadA).with_device_id(1),
        );

        system.set_gamepad_button(0, 0, true);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));

        system.set_gamepad_button(1, 0, true);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_just_pressed(Action::Jump));
    }

    #[test]
    fn mouse_first_absolute_position_primes_delta() {
        let system = InputSystem::new();
        system.add_mouse(Mouse::new(0));

        system.set_mouse_position(960.0, 540.0);
        system.update();
        assert_eq!(system.get_mouse_delta(), Vec2::ZERO);
        assert_eq!(system.get_mouse_position(), Vec2::new(960.0, 540.0));

        system.move_mouse(5.0, -3.0);
        system.update();
        assert_eq!(system.get_mouse_delta(), Vec2::new(5.0, -3.0));

        system.set_mouse_position(f32::NAN, 0.0);
        assert_eq!(system.get_mouse_position(), Vec2::new(965.0, 537.0));
    }

    #[test]
    fn bind_while_held_reports_pressed_once() {
        let system = system_with_keyboard();
        press(&system, Key::Space);
        system.update();
        assert!(!system.is_action_pressed(Action::Jump));

        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        system.update();
        assert!(system.is_action_just_pressed(Action::Jump));

        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_just_pressed(Action::Jump));
    }

    #[test]
    fn binding_added_after_release_reports_no_phantom_release() {
        let system = system_with_keyboard();
        press(&system, Key::Space);
        system.update();
        release(&system, Key::Space);

        // The press happened before the binding existed; the first update
        // must not report a release for an action that was never pressed.
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        system.update();
        assert!(!system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_pressed(Action::Jump));

        // A real press afterwards is still reported normally.
        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_just_pressed(Action::Jump));
    }

    #[test]
    fn unbind_binding_only_affects_one_action() {
        let system = system_with_keyboard();
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        system.bind_action(ActionBinding::new(Action::Interact, Key::Space));

        press(&system, Key::Space);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Interact));

        system.unbind_binding(Key::Space, Action::Jump);
        system.update();
        assert!(system.is_action_just_released(Action::Jump));
        assert!(system.is_action_pressed(Action::Interact));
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

    /// A disconnected device must not keep an action held.
    ///
    /// Before device removal existed there was no way to retire a device at
    /// all: `update` keeps `buttons` and only clears `prev_buttons`, so an
    /// unplugged gamepad's last sampled press was re-read every frame as
    /// `pressed && previous` and the action stayed `Held` for the rest of the
    /// session. Only `handle_focus_lost` broke it, and that also wipes the
    /// keyboard.
    #[test]
    fn removing_a_held_gamepad_releases_its_actions_exactly_once() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.bind_action(ActionBinding::new(Action::Jump, Key::GamepadA));
        system.set_gamepad_button(0, 0, true);
        system.update();
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(!system.is_action_just_pressed(Action::Jump));

        assert!(system.remove_gamepad(0), "the gamepad must be registered");
        system.update();
        assert!(
            system.is_action_just_released(Action::Jump),
            "the unplugged gamepad must release the action it was holding"
        );
        assert!(!system.is_action_pressed(Action::Jump));

        // The release is a single edge: no ghost device may re-trigger it.
        system.update();
        assert!(!system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_pressed(Action::Jump));
        assert!(!system.is_gamepad_button_pressed(0, 0));
        assert!(
            !system.remove_gamepad(0),
            "removing an unknown device must report that nothing was removed"
        );
    }

    /// Two devices hold the same action: retiring one leaves the action held by
    /// the other instead of fabricating a release.
    #[test]
    fn removing_one_of_two_gamepads_keeps_a_shared_action_held() {
        let system = InputSystem::new();
        system.add_gamepad(Gamepad::new(0));
        system.add_gamepad(Gamepad::new(1));
        system.bind_action(ActionBinding::new(Action::Jump, Key::GamepadA));
        system.set_gamepad_button(0, 0, true);
        system.set_gamepad_button(1, 0, true);
        system.update();
        system.update();
        assert!(system.is_action_pressed(Action::Jump));

        assert!(system.remove_gamepad(1));
        system.update();
        assert!(
            system.is_action_pressed(Action::Jump),
            "the remaining gamepad still holds the action"
        );
        assert!(!system.is_action_just_released(Action::Jump));

        assert!(system.remove_gamepad(0));
        system.update();
        assert!(system.is_action_just_released(Action::Jump));
        assert!(!system.is_action_pressed(Action::Jump));
    }

    /// Keyboards and mice are retired the same way, and each removal only
    /// touches its own device kind.
    #[test]
    fn removing_keyboards_and_mice_is_kind_scoped() {
        let system = InputSystem::new();
        system.add_keyboard(Keyboard::new(0));
        system.add_mouse(Mouse::new(0));
        system.bind_action(ActionBinding::new(Action::Jump, Key::Space));
        system.bind_action(ActionBinding::new(Action::Interact, Key::F));
        press(&system, Key::Space);
        press(&system, Key::F);
        system.update();
        assert!(system.is_action_pressed(Action::Jump));
        assert!(system.is_action_pressed(Action::Interact));

        assert!(
            !system.remove_gamepad(0),
            "removing a device kind that is absent must be a no-op"
        );
        assert!(system.remove_keyboard(0));
        assert!(system.keyboard(0).is_none());
        // The mouse is untouched, and a released keyboard no longer answers.
        assert!(system.mouse(0).is_some());

        system.update();
        assert!(system.is_action_just_released(Action::Jump));
        assert!(system.is_action_just_released(Action::Interact));
        assert!(!system.is_action_pressed(Action::Jump));

        assert!(system.remove_mouse(0));
        assert!(system.mouse(0).is_none());
        assert!(!system.remove_mouse(0));
    }
}
