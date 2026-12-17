//! Player input mapping.
//!
//! Keyboard and mouse are read from the engine window; an XInput pad is
//! merged into the same [`PlayerInput`] so a rebind, a stick and a mouse all
//! feed one action stream instead of competing copies. Automated runs use
//! [`crate::smoke::Navigator`] instead, which derives its input from the live
//! mission state rather than from a fixed frame script.

use ow_input::action::Key;
use ow_platform::xinput::{GamepadButton, GamepadState};
use ow_platform::NativeWindow;

/// Key that enters and exits vehicles.
///
/// Enter/exit is not a rebindable [`Action`](ow_input::action::Action), so this
/// constant is the one place its key is written down: [`InputState::sample`]
/// reads it and [`crate::menu::RESERVED_KEYS`] reserves the same key, which is
/// what keeps a capture or a settings override from also binding it to a
/// gameplay action (the double-trigger the reservation exists to prevent).
pub const ENTER_EXIT_KEY: Key = Key::F;

/// Virtual-key code the window is polled with for [`ENTER_EXIT_KEY`].
///
/// Kept next to the constant rather than hard-coded at the call site, and
/// checked against [`crate::menu::key_vkey`] by test so the sampler and the
/// menu's key table cannot drift apart.
const ENTER_EXIT_VKEY: i32 = 0x46; // 'F'

/// Camera radians per second at full right-stick deflection.
pub const GAMEPAD_LOOK_SPEED: f32 = 5.5;
/// Trigger value (`0..=1`) at which an analog trigger counts as pressed.
pub const GAMEPAD_TRIGGER_ENGAGE: f32 = 0.30;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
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
        // `f32::min` ignores NaN, so a poisoned axis would otherwise report a
        // full-length move instead of none. Fail closed.
        if !self.forward.is_finite() || !self.right.is_finite() {
            return 0.0;
        }
        (self.forward * self.forward + self.right * self.right)
            .sqrt()
            .min(1.0)
    }

    pub fn is_moving(&self) -> bool {
        self.move_length() > 0.08
    }

    /// Clears one-shot actions so a repeated fixed step inside the same
    /// presented frame cannot fire them twice. Held axes, look and triggers
    /// stay untouched.
    pub fn clear_edges(&mut self) {
        self.jump = false;
        self.interact = false;
        self.reload = false;
        self.enter_exit = false;
    }
}

/// How one sampled frame treats the mouse delta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseLook {
    /// Do not query the cursor at all (unfocused or minimized window).
    Skip,
    /// Query the delta and drop it, re-priming the cursor anchor.
    Prime,
    /// Query the delta and apply it to the look.
    Live,
}

/// Focus/minimize gate for mouse look.
///
/// A minimized window sits off-screen, so its client centre is not a place the
/// cursor should be re-centred to; querying the delta then would teleport the
/// cursor and the restore would deliver the whole distance as one look delta.
/// An unfocused window must not rotate the camera either. The first live frame
/// after either state consumes its delta as a priming frame instead of
/// applying it, so the jump accumulated while the window was away never
/// reaches the camera.
#[derive(Clone, Copy, Debug, Default)]
struct MouseLookGate {
    primed: bool,
}

impl MouseLookGate {
    fn sample(&mut self, focused: bool, minimized: bool) -> MouseLook {
        if !focused || minimized {
            self.primed = false;
            MouseLook::Skip
        } else if self.primed {
            MouseLook::Live
        } else {
            self.primed = true;
            MouseLook::Prime
        }
    }
}

/// Applies the gate's decision to one sampled delta.
///
/// Only a live frame contributes to the look: a priming frame has already
/// consumed the stale delta from the cursor, and a skipped frame never queried
/// it.
fn gated_mouse_delta(look: MouseLook, delta: (f32, f32)) -> (f32, f32) {
    match look {
        MouseLook::Live => delta,
        MouseLook::Prime | MouseLook::Skip => (0.0, 0.0),
    }
}

/// Finite mouse-look deltas.
///
/// `sensitivity` is a public knob with no upper bound, and `mdx`/`mdy` come
/// from the window, so their product can overflow to infinity (or be NaN from
/// a hostile value). The camera already ignores non-finite deltas; returning
/// zero here keeps `PlayerInput` itself honest for every other consumer.
fn mouse_look(mdx: f32, mdy: f32, sensitivity: f32, invert_y: bool) -> (f32, f32) {
    let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
    let yaw = finite(-mdx * sensitivity);
    let pitch = mdy * sensitivity;
    let pitch = finite(if invert_y { pitch } else { -pitch });
    (yaw, pitch)
}

/// Merges an XInput snapshot into `out` on top of keyboard/mouse input.
///
/// The pad is a second source, not a replacement: stick axes add and clamp,
/// held actions OR together, and one-shots use the pad's own edge state, so a
/// key and the pad can never produce a double-strength action. `look_dt` is the
/// fixed simulation step, which keeps stick look frame-rate independent.
pub fn merge_gamepad(
    previous: &GamepadState,
    current: &GamepadState,
    look_dt: f32,
    invert_y: bool,
    out: &mut PlayerInput,
) {
    if !current.connected {
        return;
    }

    // The snapshot is a plain struct with public fields, so a caller (or a
    // backend on another target) can hand us NaN/infinite values. Sanitise
    // them here: a NaN axis would otherwise poison every merged field.
    let axis = |value: f32| if value.is_nan() { 0.0 } else { value.clamp(-1.0, 1.0) };
    let trigger = |value: f32| if value.is_nan() { 0.0 } else { value.clamp(0.0, 1.0) };
    // A non-finite step would poison the look fields and a negative one would
    // silently reverse the stick, so it is clamped like the axes above.
    let look_dt = if look_dt.is_finite() { look_dt.max(0.0) } else { 0.0 };
    let (left_x, left_y) = (axis(current.left_stick.x), axis(current.left_stick.y));
    let (right_x, right_y) = (axis(current.right_stick.x), axis(current.right_stick.y));
    let left_trigger = trigger(current.left_trigger);
    let right_trigger = trigger(current.right_trigger);

    let digital = |negative: bool, positive: bool| (positive as i8 - negative as i8) as f32;
    let dpad_right = digital(
        current.button(GamepadButton::DPadLeft),
        current.button(GamepadButton::DPadRight),
    );
    let dpad_forward = digital(
        current.button(GamepadButton::DPadDown),
        current.button(GamepadButton::DPadUp),
    );

    out.right = axis(out.right + left_x + dpad_right);
    out.forward = axis(out.forward + left_y + dpad_forward);

    // Merge look through a finite accumulator: a field poisoned by an earlier
    // caller (or an overflowing sum) resets instead of staying NaN forever.
    let merge_look = |value: f32, delta: f32| {
        let merged = if value.is_finite() { value } else { 0.0 } + delta;
        if merged.is_finite() { merged } else { 0.0 }
    };
    out.look_yaw = merge_look(out.look_yaw, -right_x * GAMEPAD_LOOK_SPEED * look_dt);
    let pitch = right_y * GAMEPAD_LOOK_SPEED * look_dt;
    out.look_pitch = merge_look(out.look_pitch, if invert_y { -pitch } else { pitch });

    out.aim |= left_trigger >= GAMEPAD_TRIGGER_ENGAGE
        || current.button(GamepadButton::RightShoulder);
    out.shoot |= right_trigger >= GAMEPAD_TRIGGER_ENGAGE;

    out.sprint |= current.button(GamepadButton::LeftShoulder);
    out.jump |= current.just_pressed(previous, GamepadButton::A);
    out.reload |= current.just_pressed(previous, GamepadButton::B);
    out.interact |= current.just_pressed(previous, GamepadButton::X);
    out.enter_exit |= current.just_pressed(previous, GamepadButton::Y);
}

/// Decaying rumble envelope for the two XInput motors.
///
/// Requests are additive in intensity but the envelope keeps the strongest
/// pulse; every simulation step scales it down linearly until it expires.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rumble {
    left: f32,
    right: f32,
    remaining: f32,
    duration: f32,
}

impl Rumble {
    /// Requests a pulse. Zero or negative requests are ignored; a stronger or
    /// longer pulse extends the current one instead of replacing it.
    pub fn kick(&mut self, left: f32, right: f32, seconds: f32) {
        // A non-finite duration can never expire (tick computes inf/inf = NaN),
        // and a non-finite intensity would survive into the next pulse; ignore
        // both instead of poisoning the envelope.
        if !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        let left = if left.is_finite() { left.clamp(0.0, 1.0) } else { 0.0 };
        let right = if right.is_finite() { right.clamp(0.0, 1.0) } else { 0.0 };
        if left <= 0.0 && right <= 0.0 {
            return;
        }
        self.left = self.left.max(left);
        self.right = self.right.max(right);
        if seconds > self.remaining {
            self.remaining = seconds;
            self.duration = seconds;
        }
    }

    pub fn is_active(&self) -> bool {
        self.remaining > 0.0
    }

    /// Advances the envelope and returns the motor intensities for this step.
    pub fn tick(&mut self, dt: f32) -> (f32, f32) {
        if self.remaining <= 0.0 {
            return (0.0, 0.0);
        }
        self.remaining = (self.remaining - dt.max(0.0)).max(0.0);
        let scale = (self.remaining / self.duration.max(1e-3)).clamp(0.0, 1.0);
        let output = (self.left * scale, self.right * scale);
        if self.remaining == 0.0 {
            self.left = 0.0;
            self.right = 0.0;
        }
        output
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
    /// Focus/minimize gate for the mouse look, so a background or minimized
    /// window cannot rotate the camera or drag the cursor.
    mouse: MouseLookGate,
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
            mouse: MouseLookGate::default(),
        }
    }
}

impl InputState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_sensitivity(&mut self, s: f32) {
        // A non-finite sensitivity turns every look delta into NaN (0 * inf).
        if s.is_finite() {
            self.mouse_sensitivity = s.max(0.0002);
        }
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

        let (mdx, mdy) = {
            let look = self.mouse.sample(window.is_focused(), window.is_minimized());
            // A skipped frame must not query the cursor at all; a priming one
            // queries it to move the anchor, then drops the stale delta.
            let delta = if look == MouseLook::Skip {
                (0.0, 0.0)
            } else {
                window.mouse_delta()
            };
            gated_mouse_delta(look, delta)
        };
        let sens = self.mouse_sensitivity;
        let (yaw, pitch) = mouse_look(mdx, mdy, sens, self.invert_y);

        let interact_raw = window.is_e_down();
        let enter_raw = window.is_key_down(ENTER_EXIT_VKEY);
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

#[cfg(test)]
mod tests {
    use super::*;
    use ow_math::Vec2;
    use ow_platform::xinput::buttons;

    fn pad(raw_buttons: u16, left: Vec2, right: Vec2, lt: f32, rt: f32) -> GamepadState {
        GamepadState {
            connected: true,
            raw_buttons,
            left_trigger: lt,
            right_trigger: rt,
            left_stick: left,
            right_stick: right,
        }
    }

    fn merged(previous: &GamepadState, current: &GamepadState, invert_y: bool) -> PlayerInput {
        let mut out = PlayerInput::default();
        merge_gamepad(previous, current, 1.0 / 60.0, invert_y, &mut out);
        out
    }

    #[test]
    fn sticks_drive_movement_and_camera_look() {
        let current = pad(0, Vec2::new(0.5, 1.0), Vec2::new(0.5, -0.5), 0.0, 0.0);
        let out = merged(&GamepadState::default(), &current, false);

        assert!((out.forward - 1.0).abs() < 1e-6, "{}", out.forward);
        assert!((out.right - 0.5).abs() < 1e-6, "{}", out.right);
        let dt = 1.0 / 60.0;
        assert!((out.look_yaw + 0.5 * GAMEPAD_LOOK_SPEED * dt).abs() < 1e-6);
        assert!((out.look_pitch + 0.5 * GAMEPAD_LOOK_SPEED * dt).abs() < 1e-6);
    }

    #[test]
    fn invert_y_flips_only_the_stick_pitch() {
        let current = pad(0, Vec2::ZERO, Vec2::new(0.0, 0.5), 0.0, 0.0);
        let normal = merged(&GamepadState::default(), &current, false);
        let inverted = merged(&GamepadState::default(), &current, true);
        assert!(normal.look_pitch > 0.0);
        assert!((normal.look_pitch + inverted.look_pitch).abs() < 1e-6);
        assert!((normal.look_yaw - inverted.look_yaw).abs() < 1e-6);
    }

    #[test]
    fn keyboard_and_pad_axes_merge_without_doubling() {
        let current = pad(0, Vec2::new(0.4, 0.8), Vec2::ZERO, 0.0, 0.0);
        let mut out = PlayerInput {
            forward: 1.0,
            right: -1.0,
            ..PlayerInput::default()
        };
        merge_gamepad(&GamepadState::default(), &current, 1.0 / 60.0, false, &mut out);
        assert_eq!(out.forward, 1.0, "forward must clamp, not stack to 1.8");
        assert_eq!(out.right, -0.6, "the stick adds to the key and clamps");
        assert!(out.move_length() <= 1.0);
    }

    #[test]
    fn triggers_engage_at_the_threshold() {
        let below = pad(0, Vec2::ZERO, Vec2::ZERO, GAMEPAD_TRIGGER_ENGAGE - 0.01, 0.0);
        let out = merged(&GamepadState::default(), &below, false);
        assert!(!out.aim && !out.shoot);

        let above = pad(0, Vec2::ZERO, Vec2::ZERO, 1.0, GAMEPAD_TRIGGER_ENGAGE);
        let out = merged(&GamepadState::default(), &above, false);
        assert!(out.aim);
        assert!(out.shoot);
    }

    #[test]
    fn buttons_are_edge_triggered_against_the_previous_state() {
        let held = pad(buttons::A | buttons::X, Vec2::ZERO, Vec2::ZERO, 0.0, 0.0);
        let first = merged(&GamepadState::default(), &held, false);
        assert!(first.jump && first.interact);
        assert!(!first.reload && !first.enter_exit);

        let second = merged(&held, &held, false);
        assert!(!second.jump && !second.interact, "a held button must not repeat");

        let more = pad(buttons::A | buttons::X | buttons::B | buttons::Y, Vec2::ZERO, Vec2::ZERO, 0.0, 0.0);
        let third = merged(&held, &more, false);
        assert!(third.reload && third.enter_exit);
        assert!(!third.jump && !third.interact);
    }

    #[test]
    fn shoulders_map_to_sprint_and_aim() {
        let current = pad(
            buttons::LEFT_SHOULDER | buttons::RIGHT_SHOULDER,
            Vec2::ZERO,
            Vec2::ZERO,
            0.0,
            0.0,
        );
        let out = merged(&GamepadState::default(), &current, false);
        assert!(out.sprint);
        assert!(out.aim);
    }

    #[test]
    fn disconnected_pad_leaves_input_untouched() {
        let mut out = PlayerInput {
            forward: 1.0,
            jump: true,
            ..PlayerInput::default()
        };
        let before = out;
        merge_gamepad(
            &GamepadState::default(),
            &GamepadState::default(),
            1.0 / 60.0,
            false,
            &mut out,
        );
        assert_eq!(out, before);
    }

    #[test]
    fn non_finite_pad_values_do_not_poison_the_merge() {
        let current = pad(
            0,
            Vec2::new(f32::NAN, f32::INFINITY),
            Vec2::new(f32::NEG_INFINITY, f32::NAN),
            f32::NAN,
            f32::INFINITY,
        );
        let out = merged(&GamepadState::default(), &current, false);

        assert_eq!(out.forward, 1.0, "an infinite stick clamps to the axis limit");
        assert_eq!(out.right, 0.0, "a NaN stick reads as centred");
        assert!(out.look_yaw.is_finite() && out.look_pitch.is_finite());
        assert!((out.look_yaw - GAMEPAD_LOOK_SPEED / 60.0).abs() < 1e-6);
        assert_eq!(out.look_pitch, 0.0);
        assert!(!out.aim, "a NaN trigger is not pressed");
        assert!(out.shoot, "an infinite trigger is fully pressed");
    }

    #[test]
    fn non_finite_look_step_and_poisoned_look_fields_are_sanitised() {
        let previous = GamepadState::default();
        let current = pad(0, Vec2::ZERO, Vec2::new(1.0, 0.5), 0.0, 0.0);

        for look_dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            let mut out = PlayerInput::default();
            merge_gamepad(&previous, &current, look_dt, false, &mut out);
            assert_eq!(
                (out.look_yaw, out.look_pitch),
                (0.0, 0.0),
                "look_dt={look_dt} must not move the look"
            );
        }

        // A field a caller poisoned before the merge is repaired, not kept.
        let centre = pad(0, Vec2::ZERO, Vec2::ZERO, 0.0, 0.0);
        let mut out = PlayerInput {
            look_yaw: f32::NAN,
            look_pitch: f32::INFINITY,
            ..PlayerInput::default()
        };
        merge_gamepad(&previous, &centre, 1.0 / 60.0, false, &mut out);
        assert_eq!((out.look_yaw, out.look_pitch), (0.0, 0.0));

        // A finite step still integrates normally.
        let mut out = PlayerInput::default();
        merge_gamepad(&previous, &current, 1.0 / 60.0, false, &mut out);
        assert!((out.look_yaw + GAMEPAD_LOOK_SPEED / 60.0).abs() < 1e-6);
        assert!((out.look_pitch - 0.5 * GAMEPAD_LOOK_SPEED / 60.0).abs() < 1e-6);
    }

    #[test]
    fn mouse_look_stays_finite_for_hostile_scalars() {
        let (yaw, pitch) = mouse_look(10.0, -4.0, 0.01, false);
        assert!((yaw + 0.1).abs() < 1e-6, "{yaw}");
        assert!((pitch - 0.04).abs() < 1e-6, "{pitch}");

        let (yaw, pitch) = mouse_look(10.0, -4.0, 0.01, true);
        assert!((yaw + 0.1).abs() < 1e-6, "{yaw}");
        assert!((pitch + 0.04).abs() < 1e-6, "{pitch}");

        for (mdx, mdy, sensitivity) in [
            (f32::MAX, 1.0, f32::MAX),
            (f32::NAN, 1.0, 0.01),
            (1.0, f32::INFINITY, 0.01),
            (1.0, 1.0, f32::NAN),
        ] {
            let (yaw, pitch) = mouse_look(mdx, mdy, sensitivity, false);
            assert!(
                yaw.is_finite() && pitch.is_finite(),
                "{mdx} {mdy} {sensitivity}: {yaw} {pitch}"
            );
        }
    }

    #[test]
    fn mouse_look_is_gated_by_focus_and_minimize() {
        let mut gate = MouseLookGate::default();
        assert_eq!(
            gate.sample(true, false),
            MouseLook::Prime,
            "the first live frame re-primes instead of applying a stale delta"
        );
        assert_eq!(gate.sample(true, false), MouseLook::Live);

        assert_eq!(
            gate.sample(false, false),
            MouseLook::Skip,
            "an unfocused window must not touch the cursor or the camera"
        );
        assert_eq!(
            gate.sample(true, false),
            MouseLook::Prime,
            "refocus drops the jump accumulated while unfocused"
        );
        assert_eq!(gate.sample(true, false), MouseLook::Live);

        assert_eq!(
            gate.sample(true, true),
            MouseLook::Skip,
            "a minimized window's off-screen client centre is never queried"
        );
        assert_eq!(gate.sample(false, true), MouseLook::Skip);
        assert_eq!(
            gate.sample(true, false),
            MouseLook::Prime,
            "restore re-primes before look resumes"
        );
        assert_eq!(gate.sample(true, false), MouseLook::Live);
    }

    #[test]
    fn only_a_live_mouse_frame_contributes_to_the_look() {
        assert_eq!(
            gated_mouse_delta(MouseLook::Live, (3.0, -2.0)),
            (3.0, -2.0),
            "a live frame applies its delta"
        );
        assert_eq!(
            gated_mouse_delta(MouseLook::Prime, (3.0, -2.0)),
            (0.0, 0.0),
            "the priming delta is consumed, not applied"
        );
        assert_eq!(
            gated_mouse_delta(MouseLook::Skip, (3.0, -2.0)),
            (0.0, 0.0),
            "a skipped frame has no delta to apply"
        );
    }

    #[test]
    fn move_length_fails_closed_on_non_finite_axes() {
        for (forward, right) in [(f32::NAN, 0.0), (0.0, f32::INFINITY), (f32::NAN, f32::NAN)] {
            let input = PlayerInput {
                forward,
                right,
                ..PlayerInput::default()
            };
            assert_eq!(input.move_length(), 0.0, "{forward} {right}");
            assert!(!input.is_moving(), "{forward} {right}");
        }
        let input = PlayerInput {
            forward: 1.0,
            right: 1.0,
            ..PlayerInput::default()
        };
        assert!((input.move_length() - 1.0).abs() < 1e-6);
        assert!(input.is_moving());
    }

    #[test]
    fn clear_edges_keeps_held_actions() {
        let mut out = PlayerInput {
            forward: 0.5,
            right: -0.5,
            look_yaw: 0.1,
            look_pitch: -0.2,
            aim: true,
            shoot: true,
            sprint: true,
            jump: true,
            interact: true,
            reload: true,
            enter_exit: true,
            ..PlayerInput::default()
        };
        out.clear_edges();
        assert!(!out.jump && !out.interact && !out.reload && !out.enter_exit);
        assert_eq!(out.forward, 0.5);
        assert_eq!(out.right, -0.5);
        assert!(out.aim && out.shoot && out.sprint);
        assert_eq!(out.look_yaw, 0.1);
        assert_eq!(out.look_pitch, -0.2);
    }

    #[test]
    fn sensitivity_ignores_non_finite_values() {
        let mut input = InputState::new();
        input.set_sensitivity(0.5);
        input.set_sensitivity(f32::NAN);
        input.set_sensitivity(f32::INFINITY);
        assert_eq!(input.mouse_sensitivity, 0.5, "non-finite values are ignored");
        input.set_sensitivity(0.0);
        assert_eq!(input.mouse_sensitivity, 0.0002, "zero still clamps up");
    }

    #[test]
    fn rumble_decays_to_zero_and_forgets_its_motors() {
        let mut rumble = Rumble::default();
        assert!(!rumble.is_active());
        assert_eq!(rumble.tick(1.0 / 60.0), (0.0, 0.0));

        rumble.kick(0.8, 0.4, 1.0);
        assert!(rumble.is_active());
        let (left, right) = rumble.tick(0.25);
        assert!((left - 0.6).abs() < 1e-6, "{left}");
        assert!((right - 0.3).abs() < 1e-6, "{right}");

        let (left, right) = rumble.tick(10.0);
        assert_eq!((left, right), (0.0, 0.0));
        assert!(!rumble.is_active());

        // A weaker pulse afterwards starts from zero, not the old peak.
        rumble.kick(0.2, 0.1, 0.5);
        let (left, _) = rumble.tick(0.0);
        assert!((left - 0.2).abs() < 1e-6, "{left}");
    }

    #[test]
    fn non_finite_rumble_requests_are_ignored() {
        let mut rumble = Rumble::default();
        rumble.kick(f32::NAN, 1.0, f32::NAN);
        rumble.kick(0.5, 0.5, f32::INFINITY);
        assert!(!rumble.is_active(), "no envelope for a non-finite duration");
        assert_eq!(rumble.tick(0.0), (0.0, 0.0));

        // The rejected pulses leave no motor intensity behind.
        rumble.kick(0.2, 0.1, 0.5);
        let (left, right) = rumble.tick(0.0);
        assert!((left - 0.2).abs() < 1e-6, "{left}");
        assert!((right - 0.1).abs() < 1e-6, "{right}");
    }

    /// Enter/exit is the one action the prologue samples outside the binding
    /// map, so its key is a contract shared by three places: the sampler, the
    /// menu's `Key` `->` virtual-key table, and [`crate::menu::RESERVED_KEYS`].
    /// This pins all three together, plus the fact that it cannot be rebound.
    #[test]
    fn enter_exit_key_matches_the_reserved_key_contract() {
        use crate::menu::{key_vkey, DEFAULT_BINDINGS, RESERVED_KEYS};
        use ow_input::action::Action;

        assert_eq!(ENTER_EXIT_KEY, Key::F, "the default enter/exit key is F");
        assert_eq!(
            key_vkey(ENTER_EXIT_KEY),
            Some(ENTER_EXIT_VKEY),
            "the sampler polls the same key the menu table maps"
        );
        assert!(
            RESERVED_KEYS.contains(&(ENTER_EXIT_KEY, "ENTER/EXIT")),
            "enter/exit must stay reserved, or capture could bind it elsewhere"
        );

        // Making it an action without the conflict system would resurrect the
        // original double-trigger, so no rebindable action may claim the key.
        for (action, keys) in DEFAULT_BINDINGS.iter() {
            assert!(
                !keys.contains(&ENTER_EXIT_KEY),
                "{} must not claim the enter/exit key",
                action.name()
            );
        }
        assert!(
            Action::from_name("enter_exit").is_none(),
            "an INI bind.enter_exit=... line must be reported as unknown, not applied"
        );
    }

    #[test]
    fn stronger_rumble_wins_over_weaker_requests() {
        let mut rumble = Rumble::default();
        rumble.kick(0.3, 0.2, 0.2);
        rumble.kick(0.9, 0.1, 0.1);
        let (left, right) = rumble.tick(0.0);
        assert!((left - 0.9).abs() < 1e-6);
        assert!((right - 0.2).abs() < 1e-6);

        rumble.kick(0.0, 0.0, 5.0); // ignored: no motors
        rumble.kick(1.0, 1.0, -1.0); // ignored: negative duration
        let (left, _) = rumble.tick(0.0);
        assert!((left - 0.9).abs() < 1e-6);
    }
}
