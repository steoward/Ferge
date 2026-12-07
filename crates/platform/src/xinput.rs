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

/// Trigger values below this are treated as released (XInput convention).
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
pub fn apply_radial_deadzone(value: Vec2, dead_zone: f32, curve: f32) -> Vec2 {
    let dead_zone = dead_zone.clamp(0.0, 0.95);
    let curve = if curve.is_finite() { curve.clamp(0.2, 4.0) } else { 1.0 };
    let magnitude = value.length();
    if magnitude <= dead_zone || magnitude <= f32::EPSILON {
        return Vec2::ZERO;
    }
    let normalized = ((magnitude - dead_zone) / (1.0 - dead_zone)).min(1.0);
    let shaped = normalized.powf(curve);
    value * (shaped / magnitude)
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
        self.dead_zone = dead_zone.clamp(0.0, 0.9);
        self
    }

    pub fn with_response_curve(mut self, curve: f32) -> Self {
        self.response_curve = curve.clamp(0.2, 4.0);
        self
    }

    pub fn set_dead_zone(&mut self, dead_zone: f32) {
        self.dead_zone = dead_zone.clamp(0.0, 0.9);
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
    pub fn poll(&mut self) -> GamepadState {
        self.previous = self.current;
        let raw = self.read_raw();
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
        FreeLibrary, GetProcAddress, LoadLibraryW,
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

        fn load_dll(dll: &'static str) -> Option<Self> {
            let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
            let module = unsafe { LoadLibraryW(wide.as_ptr()) };
            if module.is_null() {
                return None;
            }


            let get_state = unsafe { symbol(module, b"XInputGetState\0")? };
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
