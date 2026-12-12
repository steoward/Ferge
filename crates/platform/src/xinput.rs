//! Native XInput gamepad polling.
//!
//! The browser build is limited to the Gamepad API, which is affected by
//! browser-specific button mappings, security prompts and per-tab focus rules.
//! A native build talks to `xinput1_4.dll` (falling back to `xinput1_3.dll` and
//! `xinput9_1_0.dll`) directly: real rumble motors, XInput's own button layout,
//! and consistent reads at any presentation rate.
//!
//! Only Windows has a backend; other targets report a disconnected pad so the
//! engine code paths stay identical.

use ow_math::Vec2;

/// XInput digital button bits.
pub mod buttons {
    pub const DPAD_UP: u16 = 0x0001;
    pub const DPAD_DOWN: u16 = 0x0002;
    pub const DPAD_LEFT: u16 = 0x0004;
    pub const DPAD_RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LEFT_SHOULDER: u16 = 0x0100;
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

/// Trigger values at or below this are treated as released (XInput convention).
pub const TRIGGER_THRESHOLD: u8 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GamepadButton {
    A,
    B,
    X,
    Y,
    LeftShoulder,
    RightShoulder,
    Back,
    Start,
    LeftThumb,
    RightThumb,
    DPadUp,
    DPadDown,
    DPadLeft,
    DPadRight,
}

impl GamepadButton {
    pub fn bit(self) -> u16 {
        match self {
            GamepadButton::DPadUp => buttons::DPAD_UP,
            GamepadButton::DPadDown => buttons::DPAD_DOWN,
            GamepadButton::DPadLeft => buttons::DPAD_LEFT,
            GamepadButton::DPadRight => buttons::DPAD_RIGHT,
            GamepadButton::Start => buttons::START,
            GamepadButton::Back => buttons::BACK,
            GamepadButton::LeftThumb => buttons::LEFT_THUMB,
            GamepadButton::RightThumb => buttons::RIGHT_THUMB,
            GamepadButton::LeftShoulder => buttons::LEFT_SHOULDER,
            GamepadButton::RightShoulder => buttons::RIGHT_SHOULDER,
            GamepadButton::A => buttons::A,
            GamepadButton::B => buttons::B,
            GamepadButton::X => buttons::X,
            GamepadButton::Y => buttons::Y,
        }
    }

    pub const ALL: [GamepadButton; 14] = [
        GamepadButton::A,
        GamepadButton::B,
        GamepadButton::X,
        GamepadButton::Y,
        GamepadButton::LeftShoulder,
        GamepadButton::RightShoulder,
        GamepadButton::Back,
        GamepadButton::Start,
        GamepadButton::LeftThumb,
        GamepadButton::RightThumb,
        GamepadButton::DPadUp,
        GamepadButton::DPadDown,
        GamepadButton::DPadLeft,
        GamepadButton::DPadRight,
    ];
}

/// Snapshot of one connected pad.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GamepadState {
    pub connected: bool,
    pub raw_buttons: u16,
    pub left_trigger: f32,
    pub right_trigger: f32,
    /// Left stick, shaped by the pad's dead zone and response curve.
    pub left_stick: Vec2,
    /// Right stick, shaped by the pad's dead zone and response curve.
    pub right_stick: Vec2,
}

impl GamepadState {
    pub fn button(&self, button: GamepadButton) -> bool {
        self.raw_buttons & button.bit() != 0
    }

    /// Digital edge detection helper; feed the previous state.
    pub fn just_pressed(&self, previous: &GamepadState, button: GamepadButton) -> bool {
        self.button(button) && !previous.button(button)
    }
}

/// Maps a raw stick axis (`i16`) to `-1.0..=1.0`.
pub fn normalize_thumb(raw: i16) -> f32 {
    (raw as f32 / 32767.0).clamp(-1.0, 1.0)
}

/// Maps a raw trigger byte (`0..=255`) to `0.0..=1.0`, with XInput's
/// activation threshold applied.
pub fn normalize_trigger(raw: u8) -> f32 {
    if raw <= TRIGGER_THRESHOLD {
        0.0
    } else {
        let span = 255.0 - TRIGGER_THRESHOLD as f32;
        ((raw - TRIGGER_THRESHOLD) as f32 / span).clamp(0.0, 1.0)
    }
}

/// Radial dead zone with an optional response curve exponent.
///
/// A radial zone keeps diagonals symmetric; a per-axis zone would clip the
/// diagonal to a square and make precise steering feel different from aiming.
///
/// Non-finite components or tuning values are treated as centred/neutral:
/// the result is always finite.
pub fn apply_radial_deadzone(value: Vec2, dead_zone: f32, curve: f32) -> Vec2 {
    // A NaN/infinite axis has no meaningful direction; report centred instead
    // of propagating it into every consumer.
    if !value.x.is_finite() || !value.y.is_finite() {
        return Vec2::ZERO;
    }
    // Non-finite tuning falls back to neutral (no dead zone, linear curve).
    let dead_zone = if dead_zone.is_finite() {
        dead_zone.clamp(0.0, 0.95)
    } else {
        0.0
    };
    let curve = if curve.is_finite() { curve.clamp(0.2, 4.0) } else { 1.0 };
    // f64 hypot: squaring in f32 overflows for |v| > ~1e19 and underflows for
    // subnormals, which used to turn a huge stick vector into NaN or zero.
    let magnitude = (value.x as f64).hypot(value.y as f64);
    if magnitude <= dead_zone as f64 || magnitude <= f64::from(f32::EPSILON) {
        return Vec2::ZERO;
    }
    let normalized = ((magnitude - dead_zone as f64) / (1.0 - dead_zone as f64)).min(1.0);
    let shaped = normalized.powf(curve as f64);
    // Scale in f64 so a huge-but-finite input keeps its direction.
    let scale = shaped / magnitude;
    Vec2::new(
        (value.x as f64 * scale) as f32,
        (value.y as f64 * scale) as f32,
    )
}

/// Edge-detection baseline for the next poll.
///
/// A connection-state change resyncs the baseline, so a reconnect cannot turn
/// every held button into a fresh press (phantom jump/shoot) and a disconnect
/// cannot leave stale pressed bits behind.
fn next_previous_state(previous: GamepadState, current: GamepadState) -> GamepadState {
    if current.connected == previous.connected {
        previous
    } else {
        current
    }
}

/// One XInput pad slot.
pub struct Gamepad {
    index: u32,
    dead_zone: f32,
    response_curve: f32,
    previous: GamepadState,
    current: GamepadState,
    #[cfg(windows)]
    api: Option<sys::XInputApi>,
}

impl Gamepad {
    /// Enables pad `index` (0-3). A missing runtime is not an error: the pad
    /// simply reports disconnected until the DLL becomes available.
    pub fn new(index: u32) -> Self {
        let index = index.min(3);
        Self {
            index,
            dead_zone: 0.18,
            response_curve: 1.0,
            previous: GamepadState::default(),
            current: GamepadState::default(),
            #[cfg(windows)]
            api: sys::XInputApi::load(),
        }
    }

    pub fn with_dead_zone(mut self, dead_zone: f32) -> Self {
        if dead_zone.is_finite() {
            self.dead_zone = dead_zone.clamp(0.0, 0.9);
        }
        self
    }

    pub fn with_response_curve(mut self, curve: f32) -> Self {
        if curve.is_finite() {
            self.response_curve = curve.clamp(0.2, 4.0);
        }
        self
    }

    pub fn set_dead_zone(&mut self, dead_zone: f32) {
        if dead_zone.is_finite() {
            self.dead_zone = dead_zone.clamp(0.0, 0.9);
        }
    }

    pub fn index(&self) -> u32 {
        self.index
    }

    pub fn state(&self) -> GamepadState {
        self.current
    }

    pub fn previous(&self) -> GamepadState {
        self.previous
    }

    /// Whether the pad was connected at the most recent [`Gamepad::poll`].
    pub fn is_connected(&self) -> bool {
        self.current.connected
    }

    pub fn is_pressed(&self, button: GamepadButton) -> bool {
        self.current.button(button)
    }

    pub fn just_pressed(&self, button: GamepadButton) -> bool {
        self.current.just_pressed(&self.previous, button)
    }

    /// Reads the pad and advances the edge-detection state.
    ///
    /// A connection-state change resynchronises the baseline, so reconnecting
    /// does not report every held button as a fresh press.
    pub fn poll(&mut self) -> GamepadState {
        let previous = self.current;
        let raw = self.read_raw();
        self.previous = next_previous_state(previous, raw);
        self.current = raw;
        raw
    }

    fn read_raw(&self) -> GamepadState {
        #[cfg(windows)]
        {
            let Some(api) = self.api.as_ref() else {
                return GamepadState::default();
            };
            let Some(state) = api.state(self.index) else {
                return GamepadState::default();
            };
            let left = Vec2::new(
                normalize_thumb(state.gamepad.thumb_lx),
                normalize_thumb(state.gamepad.thumb_ly),
            );
            let right = Vec2::new(
                normalize_thumb(state.gamepad.thumb_rx),
                normalize_thumb(state.gamepad.thumb_ry),
            );
            GamepadState {
                connected: true,
                raw_buttons: state.gamepad.buttons,
                left_trigger: normalize_trigger(state.gamepad.left_trigger),
                right_trigger: normalize_trigger(state.gamepad.right_trigger),
                left_stick: apply_radial_deadzone(left, self.dead_zone, self.response_curve),
                right_stick: apply_radial_deadzone(right, self.dead_zone, self.response_curve),
            }
        }

        #[cfg(not(windows))]
        {
            GamepadState::default()
        }
    }

    /// Drives both rumble motors (`0.0..=1.0`). Returns `false` when the pad or
    /// the runtime is unavailable.
    pub fn rumble(&self, left: f32, right: f32) -> bool {
        #[cfg(windows)]
        {
            if !self.current.connected {
                return false;
            }
            if let Some(api) = self.api.as_ref() {
                return api.set_vibration(
                    self.index,
                    (left.clamp(0.0, 1.0) * 65535.0) as u16,
                    (right.clamp(0.0, 1.0) * 65535.0) as u16,
                );
            }
            false
        }

        #[cfg(not(windows))]
        {
            let _ = (left, right);
            false
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    use winapi::shared::minwindef::{FARPROC, HMODULE};
    use winapi::um::libloaderapi::{
        FreeLibrary, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    pub const ERROR_SUCCESS: u32 = 0;
    pub const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct XInputGamepad {
        pub buttons: u16,
        pub left_trigger: u8,
        pub right_trigger: u8,
        pub thumb_lx: i16,
        pub thumb_ly: i16,
        pub thumb_rx: i16,
        pub thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct XInputState {
        pub packet_number: u32,
        pub gamepad: XInputGamepad,
    }

    #[repr(C)]
    pub struct XInputVibration {
        pub left_motor: u16,
        pub right_motor: u16,
    }

    type GetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
    type SetStateFn = unsafe extern "system" fn(u32, *const XInputVibration) -> u32;

    pub struct XInputApi {
        get_state: GetStateFn,
        set_state: Option<SetStateFn>,
        module: HMODULE,
    }

    impl XInputApi {
        pub fn load() -> Option<Self> {
            for dll in ["xinput1_4.dll", "xinput1_3.dll", "xinput9_1_0.dll"] {
                if let Some(api) = Self::load_dll(dll) {
                    return Some(api);
                }
            }
            None
        }

        pub(super) fn load_dll(dll: &'static str) -> Option<Self> {
            let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
            // XInput is a system runtime: resolve it from System32 only, so a
            // planted DLL next to the executable (or on PATH) cannot be loaded.
            let module = unsafe {
                LoadLibraryExW(
                    wide.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            if module.is_null() {
                return None;
            }


            let get_state = match unsafe { symbol(module, b"XInputGetState\0") } {
                Some(ptr) => ptr,
                None => {
                    // The DLL loaded but is not an XInput runtime: release the
                    // module reference instead of leaking it on the early exit.
                    unsafe { FreeLibrary(module) };
                    return None;
                }
            };
            let set_state = unsafe { symbol(module, b"XInputSetState\0") };

            Some(Self {
                get_state: unsafe { std::mem::transmute::<*mut c_void, GetStateFn>(get_state) },
                set_state: set_state
                    .map(|ptr| unsafe { std::mem::transmute::<*mut c_void, SetStateFn>(ptr) }),
                module,
            })
        }

        pub fn state(&self, index: u32) -> Option<XInputState> {
            let mut state = XInputState::default();
            let result = unsafe { (self.get_state)(index, &mut state) };
            if result == ERROR_SUCCESS {
                Some(state)
            } else {
                // ERROR_DEVICE_NOT_CONNECTED is the normal idle case.
                let _ = ERROR_DEVICE_NOT_CONNECTED;
                None
            }
        }

        pub fn set_vibration(&self, index: u32, left: u16, right: u16) -> bool {
            let Some(set_state) = self.set_state else {
                return false;
            };
            let vibration = XInputVibration {
                left_motor: left,
                right_motor: right,
            };
            unsafe { (set_state)(index, &vibration) == ERROR_SUCCESS }
        }
    }

    impl Drop for XInputApi {
        fn drop(&mut self) {
            unsafe {
                if !self.module.is_null() {
                    FreeLibrary(self.module);
                }
            }
        }
    }

    unsafe fn symbol(module: HMODULE, name: &[u8]) -> Option<*mut c_void> {
        let proc: FARPROC = GetProcAddress(module, name.as_ptr() as *const i8);
        if proc.is_null() {
            None
        } else {
            Some(proc as *mut c_void)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radial_deadzone_keeps_huge_vectors_finite_and_directional() {
        // Squaring 3e38 in f32 overflows to infinity; the radial zone must
        // still return a unit-length diagonal instead of NaN/zero.
        let shaped = apply_radial_deadzone(Vec2::new(3.0e38, 3.0e38), 0.18, 1.0);
        assert!(shaped.x.is_finite() && shaped.y.is_finite());
        assert!((shaped.length() - 1.0).abs() < 1e-5, "{:?}", shaped);
        assert!((shaped.x - shaped.y).abs() < 1e-6);
    }

    #[test]
    fn radial_deadzone_rejects_non_finite_inputs() {
        assert_eq!(
            apply_radial_deadzone(Vec2::new(f32::NAN, 0.0), 0.18, 1.0),
            Vec2::ZERO
        );
        assert_eq!(
            apply_radial_deadzone(Vec2::new(f32::INFINITY, 1.0), 0.18, 1.0),
            Vec2::ZERO
        );
        assert_eq!(
            apply_radial_deadzone(Vec2::new(1.0, f32::NEG_INFINITY), 0.18, 1.0),
            Vec2::ZERO
        );
    }

    #[test]
    fn radial_deadzone_tuning_falls_back_to_neutral_for_non_finite_values() {
        // NaN dead zone behaves like no dead zone, not like a full-scale jump.
        assert_eq!(
            apply_radial_deadzone(Vec2::new(0.5, 0.0), f32::NAN, 1.0),
            Vec2::new(0.5, 0.0)
        );
        // NaN curve behaves like the identity curve.
        assert_eq!(
            apply_radial_deadzone(Vec2::new(0.25, 0.0), 0.0, f32::NAN),
            Vec2::new(0.25, 0.0)
        );
        // Infinite dead zone clamps to the maximum usable zone.
        let edge = apply_radial_deadzone(Vec2::new(1.0, 0.0), f32::INFINITY, 1.0);
        assert!(edge.x.is_finite() && edge.x <= 1.0);
    }

    #[test]
    fn trigger_threshold_is_applied_and_monotonic() {
        assert_eq!(normalize_trigger(0), 0.0);
        assert_eq!(normalize_trigger(TRIGGER_THRESHOLD), 0.0);
        assert!(normalize_trigger(TRIGGER_THRESHOLD + 1) > 0.0);
        assert_eq!(normalize_trigger(255), 1.0);

        let mut previous = -1.0;
        for raw in 0..=255u8 {
            let value = normalize_trigger(raw);
            assert!(value >= previous, "trigger mapping must not decrease at {}", raw);
            assert!((0.0..=1.0).contains(&value));
            previous = value;
        }
    }

    #[test]
    fn thumb_mapping_covers_the_full_range() {
        assert_eq!(normalize_thumb(0), 0.0);
        assert_eq!(normalize_thumb(i16::MAX), 1.0);
        // i16::MIN is one step past -1.0 before the clamp.
        assert_eq!(normalize_thumb(i16::MIN), -1.0);
    }

    #[test]
    fn connection_changes_resynchronise_the_edge_baseline() {
        let held = GamepadState {
            connected: true,
            raw_buttons: buttons::A,
            ..GamepadState::default()
        };
        let disconnected = GamepadState::default();

        // Reconnect while A is held: the first connected sample is not a press.
        let baseline = next_previous_state(disconnected, held);
        assert!(!held.just_pressed(&baseline, GamepadButton::A));

        // Within one connection the normal edge detection is untouched.
        let idle = GamepadState {
            connected: true,
            ..GamepadState::default()
        };
        let baseline = next_previous_state(idle, held);
        assert!(held.just_pressed(&baseline, GamepadButton::A));

        // Disconnect: no stale pressed bits survive.
        let baseline = next_previous_state(held, disconnected);
        assert!(!disconnected.button(GamepadButton::A));
        assert_eq!(baseline, disconnected);
    }

    #[test]
    fn gamepad_tuning_ignores_non_finite_values() {
        let pad = Gamepad::new(0);
        assert_eq!(pad.dead_zone, 0.18);

        let pad = pad.with_dead_zone(f32::NAN).with_response_curve(f32::INFINITY);
        assert_eq!(pad.dead_zone, 0.18, "a NaN dead zone must keep the default");
        assert_eq!(pad.response_curve, 1.0, "an infinite curve must keep the default");

        let mut pad = Gamepad::new(0);
        pad.set_dead_zone(0.4);
        pad.set_dead_zone(f32::NEG_INFINITY);
        assert_eq!(pad.dead_zone, 0.4, "a non-finite update is ignored");

        let mut pad = Gamepad::new(0);
        pad.set_dead_zone(4.0);
        assert_eq!(pad.dead_zone, 0.9, "out-of-range values still clamp");
    }

    #[cfg(windows)]
    #[test]
    fn xinput_loader_resolves_system_modules_and_rejects_non_xinput_ones() {
        // Loaded through the System32-only search path; kernel32 has no
        // XInputGetState, so the loader reports None instead of a broken API.
        assert!(sys::XInputApi::load_dll("kernel32.dll").is_none());
        // A missing module is None, never a panic.
        assert!(sys::XInputApi::load_dll("ow_no_such_module_1234.dll").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn xinput_ffi_structs_match_the_win32_layout() {
        use std::mem::size_of;
        assert_eq!(size_of::<sys::XInputGamepad>(), 12);
        assert_eq!(size_of::<sys::XInputState>(), 16);
        assert_eq!(size_of::<sys::XInputVibration>(), 4);
        // Field offsets the DLL writes into.
        let gamepad = sys::XInputGamepad::default();
        assert_eq!(&gamepad.buttons as *const u16 as usize, &gamepad as *const _ as usize);
        assert_eq!(
            &gamepad.left_trigger as *const u8 as usize - &gamepad as *const _ as usize,
            2
        );
        assert_eq!(
            &gamepad.thumb_lx as *const i16 as usize - &gamepad as *const _ as usize,
            4
        );
    }
}
