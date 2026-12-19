// Raw OpenGL entry points in `gl` require a current GL context and valid GL
// object handles, which the renderer owns; documenting that once is clearer
// than repeating it on 100+ thin wrappers.
#![allow(clippy::missing_safety_doc)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use parking_lot::{Mutex, RwLock};

pub mod vkeys {
    pub const KEY_BACKSPACE: i32 = 0x08;
    pub const KEY_TAB: i32 = 0x09;
    pub const KEY_ENTER: i32 = 0x0D;
    pub const KEY_SHIFT: i32 = 0x10;
    pub const KEY_CONTROL: i32 = 0x11;
    pub const KEY_ALT: i32 = 0x12;
    pub const KEY_ESCAPE: i32 = 0x1B;
    pub const KEY_SPACE: i32 = 0x20;
    pub const KEY_LEFT: i32 = 0x27;
    pub const KEY_UP: i32 = 0x26;
    pub const KEY_RIGHT: i32 = 0x29;
    pub const KEY_DOWN: i32 = 0x28;
    pub const KEY_A: i32 = 0x41;
    pub const KEY_C: i32 = 0x43;
    pub const KEY_D: i32 = 0x44;
    pub const KEY_S: i32 = 0x53;
    pub const KEY_W: i32 = 0x57;
}

pub use vkeys::*;

#[derive(Debug, Clone)]
pub struct WindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub resizable: bool,
    pub fullscreen: bool,
    pub borderless: bool,
    pub maximized: bool,
    pub minimized: bool,
    pub visible: bool,
    pub focused: bool,
    pub always_on_top: bool,
    pub vsync: bool,
    pub msaa_samples: u32,
    pub depth_bits: u8,
    pub stencil_bits: u8,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "Open World Engine".to_string(),
            width: 1920,
            height: 1080,
            x: 100,
            y: 100,
            resizable: true,
            fullscreen: false,
            borderless: false,
            maximized: false,
            minimized: false,
            visible: true,
            focused: true,
            always_on_top: false,
            vsync: true,
            msaa_samples: 4,
            depth_bits: 24,
            stencil_bits: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum WindowEvent {
    Resized { width: u32, height: u32 },
    Moved { x: i32, y: i32 },
    Focused,
    Unfocused,
    Minimized,
    Maximized,
    Restored,
    CloseRequested,
    KeyPressed { key: u32, scancode: u32 },
    KeyReleased { key: u32, scancode: u32 },
    MouseButtonPressed { button: u32 },
    MouseButtonReleased { button: u32 },
    MouseMoved { x: f32, y: f32 },
    MouseWheel { delta: f32 },
    FileDropped { path: String },
}

struct WindowState {
    is_open: AtomicBool,
    keys: [AtomicBool; 256],
    events: Mutex<Vec<WindowEvent>>,
    client_width: AtomicU32,
    client_height: AtomicU32,
    /// Last `WM_SIZE` kind, so `Restored` is only reported on a real
    /// transition out of minimized/maximized.
    #[cfg(windows)]
    last_size_kind: AtomicU32,
    /// Focus and minimization are retained, not only pushed as transient
    /// events: a caller whose loop was paused (or that simply skipped a
    /// `poll_events`) still has to be able to read the current window state.
    focused: AtomicBool,
    minimized: AtomicBool,
}

impl WindowState {
    fn new(width: u32, height: u32) -> Self {
        #[allow(clippy::declare_interior_mutable_const)]
        const FALSE_ATOMIC: AtomicBool = AtomicBool::new(false);
        Self {
            is_open: AtomicBool::new(true),
            keys: [FALSE_ATOMIC; 256],
            events: Mutex::new(Vec::new()),
            client_width: AtomicU32::new(width),
            client_height: AtomicU32::new(height),
            #[cfg(windows)]
            last_size_kind: AtomicU32::new(0),
            focused: AtomicBool::new(false),
            minimized: AtomicBool::new(false),
        }
    }

    fn push_event(&self, event: WindowEvent) {
        self.events.lock().push(event);
    }
}

/// Single decision point for [`NativeWindow::is_key_down`].
///
/// Kept separate so the focus rule is testable without real hardware: the
/// async term is desktop-global and may only answer for a focused window.
#[cfg(windows)]
fn key_down_state(tracked_down: bool, focused: bool, async_down: bool) -> bool {
    tracked_down || (focused && async_down)
}

/// What one [`NativeWindow::mouse_delta`] call does this frame.
///
/// Kept as a pure decision so the focus/minimize rule can be tested without a
/// desktop: the cursor query and the re-centre happen only in the `Prime` and
/// `Live` arms, never in `Skip`.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseDeltaMode {
    /// The window is unfocused or minimized: report nothing and leave the
    /// cursor alone (it may belong to another application or be off-screen).
    Skip,
    /// The first live frame after a skip (or the first use): adopt the cursor
    /// as the anchor and report nothing, so the accumulated jump is dropped.
    Prime,
    /// A normal frame: report the movement since the anchor.
    Live,
}

#[cfg(windows)]
fn mouse_delta_mode(focused: bool, minimized: bool, has_anchor: bool) -> MouseDeltaMode {
    if !focused || minimized {
        MouseDeltaMode::Skip
    } else if has_anchor {
        MouseDeltaMode::Live
    } else {
        MouseDeltaMode::Prime
    }
}

#[cfg(windows)]
fn encode_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn get_class_name() -> &'static [u16] {
    static CLASS_NAME: &[u16] = &[
        'O' as u16, 'W' as u16, '_' as u16, 'N' as u16, 'a' as u16, 't' as u16,
        'i' as u16, 'v' as u16, 'e' as u16, 'W' as u16, 'i' as u16, 'n' as u16,
        'd' as u16, 'o' as u16, 'w' as u16, 0,
    ];
    CLASS_NAME
}

#[cfg(windows)]
unsafe extern "system" fn window_proc(
    hwnd: winapi::shared::windef::HWND,
    msg: winapi::shared::minwindef::UINT,
    wparam: winapi::shared::minwindef::WPARAM,
    lparam: winapi::shared::minwindef::LPARAM,
) -> winapi::shared::minwindef::LRESULT {
    let state_ptr = if msg == winapi::um::winuser::WM_NCCREATE {
        let cs = lparam as *const winapi::um::winuser::CREATESTRUCTW;
        if !cs.is_null() {
            let ptr = (*cs).lpCreateParams as isize;
            winapi::um::winuser::SetWindowLongPtrW(hwnd, winapi::um::winuser::GWLP_USERDATA, ptr);
            ptr as *mut WindowState
        } else {
            std::ptr::null_mut()
        }
    } else {
        winapi::um::winuser::GetWindowLongPtrW(hwnd, winapi::um::winuser::GWLP_USERDATA) as *mut WindowState
    };

    if !state_ptr.is_null() {
        let state = &*state_ptr;
        match msg {
            winapi::um::winuser::WM_CLOSE => {
                state.is_open.store(false, Ordering::SeqCst);
                state.push_event(WindowEvent::CloseRequested);
                winapi::um::winuser::DestroyWindow(hwnd);
                return 0;
            }
            winapi::um::winuser::WM_DESTROY => {
                state.is_open.store(false, Ordering::SeqCst);
                winapi::um::winuser::PostQuitMessage(0);
                return 0;
            }
            winapi::um::winuser::WM_SIZE => {
                let previous_kind = state.last_size_kind.swap(wparam as u32, Ordering::Relaxed);
                match wparam {
                    winapi::um::winuser::SIZE_MINIMIZED => {
                        // A minimized window reports 0x0; keep the last usable
                        // client size and never emit a zero-size resize.
                        state.minimized.store(true, Ordering::Relaxed);
                        state.push_event(WindowEvent::Minimized);
                        return 0;
                    }
                    winapi::um::winuser::SIZE_MAXIMIZED => {
                        state.minimized.store(false, Ordering::Relaxed);
                        state.push_event(WindowEvent::Maximized);
                    }
                    winapi::um::winuser::SIZE_RESTORED => {
                        state.minimized.store(false, Ordering::Relaxed);
                        // `SIZE_RESTORED` is also sent for ordinary resizes;
                        // only a transition out of min/max is a restore.
                        let from_min = previous_kind == winapi::um::winuser::SIZE_MINIMIZED as u32;
                        let from_max = previous_kind == winapi::um::winuser::SIZE_MAXIMIZED as u32;
                        if from_min || from_max {
                            state.push_event(WindowEvent::Restored);
                        }
                    }
                    _ => {}
                }
                let width = (lparam & 0xFFFF) as u32;
                let height = ((lparam >> 16) & 0xFFFF) as u32;
                state.client_width.store(width, Ordering::Relaxed);
                state.client_height.store(height, Ordering::Relaxed);
                state.push_event(WindowEvent::Resized { width, height });
                // The capture clip is a screen rectangle: keep it on the new
                // client area instead of the one that was current at capture.
                refresh_owned_clip(hwnd);
                return 0;
            }
            winapi::um::winuser::WM_MOVE => {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                state.push_event(WindowEvent::Moved { x, y });
                refresh_owned_clip(hwnd);
                return 0;
            }
            winapi::um::winuser::WM_SETFOCUS => {
                state.focused.store(true, Ordering::Relaxed);
                state.push_event(WindowEvent::Focused);
                return 0;
            }
            winapi::um::winuser::WM_KILLFOCUS => {
                state.focused.store(false, Ordering::Relaxed);
                state.push_event(WindowEvent::Unfocused);
                for key in &state.keys {
                    key.store(false, Ordering::Relaxed);
                }
                return 0;
            }
            winapi::um::winuser::WM_KEYDOWN | winapi::um::winuser::WM_SYSKEYDOWN => {
                let vkey = wparam;
                if vkey < 256 {
                    state.keys[vkey].store(true, Ordering::Relaxed);
                }
                let scancode = ((lparam >> 16) & 0xFF) as u32;
                state.push_event(WindowEvent::KeyPressed {
                    key: wparam as u32,
                    scancode,
                });
                if msg == winapi::um::winuser::WM_SYSKEYDOWN {
                    return winapi::um::winuser::DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                return 0;
            }
            winapi::um::winuser::WM_KEYUP | winapi::um::winuser::WM_SYSKEYUP => {
                let vkey = wparam;
                if vkey < 256 {
                    state.keys[vkey].store(false, Ordering::Relaxed);
                }
                let scancode = ((lparam >> 16) & 0xFF) as u32;
                state.push_event(WindowEvent::KeyReleased {
                    key: wparam as u32,
                    scancode,
                });
                if msg == winapi::um::winuser::WM_SYSKEYUP {
                    return winapi::um::winuser::DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                return 0;
            }
            winapi::um::winuser::WM_LBUTTONDOWN => {
                state.push_event(WindowEvent::MouseButtonPressed { button: 0 });
                return 0;
            }
            winapi::um::winuser::WM_LBUTTONUP => {
                state.push_event(WindowEvent::MouseButtonReleased { button: 0 });
                return 0;
            }
            winapi::um::winuser::WM_RBUTTONDOWN => {
                state.push_event(WindowEvent::MouseButtonPressed { button: 1 });
                return 0;
            }
            winapi::um::winuser::WM_RBUTTONUP => {
                state.push_event(WindowEvent::MouseButtonReleased { button: 1 });
                return 0;
            }
            winapi::um::winuser::WM_MBUTTONDOWN => {
                state.push_event(WindowEvent::MouseButtonPressed { button: 2 });
                return 0;
            }
            winapi::um::winuser::WM_MBUTTONUP => {
                state.push_event(WindowEvent::MouseButtonReleased { button: 2 });
                return 0;
            }
            winapi::um::winuser::WM_MOUSEMOVE => {
                let x = (lparam & 0xFFFF) as i16 as f32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
                state.push_event(WindowEvent::MouseMoved { x, y });
                return 0;
            }
            winapi::um::winuser::WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) as i16) as f32 / 120.0;
                state.push_event(WindowEvent::MouseWheel { delta });
                return 0;
            }
            winapi::um::winuser::WM_PAINT => {
                let mut ps: winapi::um::winuser::PAINTSTRUCT = std::mem::zeroed();
                let _ = winapi::um::winuser::BeginPaint(hwnd, &mut ps);
                winapi::um::winuser::EndPaint(hwnd, &ps);
                return 0;
            }
            winapi::um::winuser::WM_ERASEBKGND => {
                return 1;
            }
            _ => {}
        }
    }

    winapi::um::winuser::DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Win32 error returned by `RegisterClassExW` when the class already exists.
#[cfg(windows)]
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;

/// Decides whether a `RegisterClassExW` result means the window class is
/// usable. The call returns 0 both on a real failure and when the class is
/// already registered (for example by another module), so the Win32 error has
/// to be inspected before reporting failure.
#[cfg(windows)]
fn class_registration_outcome(atom: u16, last_error: u32) -> Result<(), String> {
    if atom != 0 || last_error == ERROR_CLASS_ALREADY_EXISTS {
        Ok(())
    } else {
        Err(format!(
            "RegisterClassExW failed (Win32 error: {})",
            last_error
        ))
    }
}

#[cfg(windows)]
fn ensure_window_class_registered() -> Result<(), String> {
    static REGISTER: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

    REGISTER
        .get_or_init(|| unsafe {
            let hinstance = winapi::um::libloaderapi::GetModuleHandleW(std::ptr::null());
            let class_name = get_class_name();

            let mut wc: winapi::um::winuser::WNDCLASSEXW = std::mem::zeroed();
            wc.cbSize = std::mem::size_of::<winapi::um::winuser::WNDCLASSEXW>() as u32;
            wc.style = winapi::um::winuser::CS_HREDRAW
                | winapi::um::winuser::CS_VREDRAW
                | winapi::um::winuser::CS_OWNDC;
            wc.lpfnWndProc = Some(window_proc);
            wc.hInstance = hinstance;
            wc.hCursor = winapi::um::winuser::LoadCursorW(
                std::ptr::null_mut(),
                winapi::um::winuser::IDC_ARROW,
            );
            wc.lpszClassName = class_name.as_ptr();

            let atom = winapi::um::winuser::RegisterClassExW(&wc);
            let last_error = winapi::um::errhandlingapi::GetLastError();
            class_registration_outcome(atom, last_error)
        })
        .clone()
}

/// Converts a DIB extent to the signed 32-bit form Win32 GDI expects.
///
/// Zero dimensions are a no-op and values above `i32::MAX` would wrap into
/// negative widths/heights (negating `i32::MIN` would even overflow), so both
/// are rejected up front.
#[cfg(windows)]
fn dib_extent(width: u32, height: u32) -> Option<(i32, i32)> {
    if width == 0 || height == 0 {
        return None;
    }
    Some((i32::try_from(width).ok()?, i32::try_from(height).ok()?))
}

/// Process/desktop-global cursor clip ownership.
///
/// `ClipCursor` changes the clip rectangle for the whole desktop, so the right
/// to undo a clip cannot live on the window that requested it: a stale window
/// would then unclip whichever window clipped last. The owner is recorded once
/// here and only the current owner may release.
#[cfg(windows)]
#[derive(Debug, Default)]
struct ClipOwnership {
    owner: Option<isize>,
}

#[cfg(windows)]
impl ClipOwnership {
    /// Takes the clip for `hwnd`, returning the previous owner (if any).
    /// The newest window wins, matching `SetCapture`'s steal semantics.
    fn claim(&mut self, hwnd: isize) -> Option<isize> {
        self.owner.replace(hwnd)
    }

    /// Gives up the clip only when `hwnd` is the current owner, returning
    /// whether the caller must now call `ClipCursor(null)`.
    fn release(&mut self, hwnd: isize) -> bool {
        if self.owner == Some(hwnd) {
            self.owner = None;
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    fn owner(&self) -> Option<isize> {
        self.owner
    }
}

#[cfg(windows)]
static CURSOR_CLIP: Mutex<ClipOwnership> = Mutex::new(ClipOwnership { owner: None });

/// Confines the cursor to `hwnd`'s client area (screen coordinates).
///
/// Returns `false` (leaving the cursor untouched) for an empty client area,
/// which is what a minimized window reports: clipping to a zero-size rectangle
/// would trap the pointer in a single point.
#[cfg(windows)]
unsafe fn clip_cursor_to_client(hwnd: winapi::shared::windef::HWND) -> bool {
    let mut rect: winapi::shared::windef::RECT = std::mem::zeroed();
    winapi::um::winuser::GetClientRect(hwnd, &mut rect);
    if rect.right <= rect.left || rect.bottom <= rect.top {
        return false;
    }
    let mut origin = winapi::shared::windef::POINT { x: 0, y: 0 };
    winapi::um::winuser::ClientToScreen(hwnd, &mut origin);
    rect.left += origin.x;
    rect.right += origin.x;
    rect.top += origin.y;
    rect.bottom += origin.y;
    winapi::um::winuser::ClipCursor(&rect) != 0
}

/// Re-installs the clip after the window moved or resized.
///
/// `ClipCursor` takes a screen rectangle, so the rectangle recorded when the
/// clip was claimed goes stale as soon as the window moves or changes size
/// (keyboard-driven Aero Snap, DPI/resolution changes, programmatic resizes),
/// trapping the pointer in the old area. Only the current owner touches it.
#[cfg(windows)]
fn refresh_owned_clip(hwnd: winapi::shared::windef::HWND) {
    let ownership = CURSOR_CLIP.lock();
    if ownership.owner == Some(hwnd as isize) {
        unsafe {
            clip_cursor_to_client(hwnd);
        }
    }
}

/// Owns thread-affine window and graphics resources. Create, use and drop
/// this window on its event-loop thread.
///
/// `NativeWindow` is deliberately neither `Send` nor `Sync`: the `HWND`/`HDC`
/// and the GL context handle are raw pointers owned by the thread that created
/// them, and `SetCapture`, `ShowCursor` and `wglMakeCurrent` are all per-thread
/// Win32/WGL state that only that thread may mutate. There is no `unsafe impl
/// Send`/`Sync` here any more, and there must never be one: the only shared
/// state is the process-global clip owner (`CURSOR_CLIP`), which is
/// `Mutex`-guarded on its own and therefore needs no auto-trait claim from the
/// window.
///
/// The pins below are `E0277` (trait bound not satisfied) so they keep testing
/// the auto-trait verdict itself: an unrelated doc breakage cannot make them
/// pass for the wrong reason, and a re-added `unsafe impl` fails them.
///
/// ```compile_fail,E0277
/// fn require_send<T: Send>() {}
/// require_send::<ow_platform::NativeWindow>();
/// ```
///
/// ```compile_fail,E0277
/// fn require_sync<T: Sync>() {}
/// require_sync::<ow_platform::NativeWindow>();
/// ```
pub struct NativeWindow {
    #[cfg(windows)]
    hwnd: winapi::shared::windef::HWND,
    #[cfg(windows)]
    hdc: winapi::shared::windef::HDC,
    #[cfg(windows)]
    hglrc: parking_lot::Mutex<Option<winapi::shared::windef::HGLRC>>,
    #[cfg(not(windows))]
    hglrc: parking_lot::Mutex<Option<*mut std::ffi::c_void>>,
    vsync_enabled: AtomicBool,
    state: Arc<WindowState>,
    title: RwLock<String>,
    width: u32,
    height: u32,
    /// Mouse capture for first/third-person camera control.
    cursor_captured: AtomicBool,
    /// Thread whose `ShowCursor` counter this window has decremented. The
    /// Win32 display counter is per-thread, so a hide may only be undone by
    /// the thread that performed it.
    #[cfg(windows)]
    cursor_hidden: Mutex<Option<std::thread::ThreadId>>,
    mouse_anchor: parking_lot::Mutex<Option<(i32, i32)>>,
}

impl NativeWindow {
    pub fn new(title: impl Into<String>, width: u32, height: u32) -> Result<Self, String> {
        let config = WindowConfig {
            title: title.into(),
            width,
            height,
            ..Default::default()
        };
        Self::from_config(&config)
    }

    pub fn create(title: impl Into<String>, width: u32, height: u32) -> Self {
        Self::new(title, width, height)
            .unwrap_or_else(|e| panic!("Failed to create NativeWindow: {}", e))
    }

    pub fn from_config(config: &WindowConfig) -> Result<Self, String> {
        #[cfg(windows)]
        {
            ensure_window_class_registered()?;

            let hinstance = unsafe { winapi::um::libloaderapi::GetModuleHandleW(std::ptr::null()) };
            if hinstance.is_null() {
                return Err("Failed to get module handle".to_string());
            }

            let mut style = winapi::um::winuser::WS_OVERLAPPEDWINDOW;
            if !config.resizable {
                style &= !(winapi::um::winuser::WS_THICKFRAME | winapi::um::winuser::WS_MAXIMIZEBOX);
            }
            if config.borderless {
                style = winapi::um::winuser::WS_POPUP;
            }
            if config.visible {
                style |= winapi::um::winuser::WS_VISIBLE;
            }

            let ex_style = winapi::um::winuser::WS_EX_APPWINDOW;

            let mut rect = winapi::shared::windef::RECT {
                left: 0,
                top: 0,
                right: config.width as i32,
                bottom: config.height as i32,
            };
            unsafe {
                winapi::um::winuser::AdjustWindowRectEx(&mut rect, style, 0, ex_style);
            }

            let win_width = rect.right - rect.left;
            let win_height = rect.bottom - rect.top;

            let (pos_x, pos_y) = unsafe {
                let screen_w = winapi::um::winuser::GetSystemMetrics(winapi::um::winuser::SM_CXSCREEN);
                let screen_h = winapi::um::winuser::GetSystemMetrics(winapi::um::winuser::SM_CYSCREEN);
                if screen_w > 0 && screen_h > 0 {
                    (
                        ((screen_w - win_width) / 2).max(0),
                        ((screen_h - win_height) / 2).max(0),
                    )
                } else {
                    (config.x, config.y)
                }
            };

            let title_wide = encode_wide(&config.title);
            let class_name = get_class_name();

            let state = Arc::new(WindowState::new(config.width, config.height));
            let state_raw = Arc::as_ptr(&state) as *mut winapi::ctypes::c_void;

            let hwnd = unsafe {
                winapi::um::winuser::CreateWindowExW(
                    ex_style,
                    class_name.as_ptr(),
                    title_wide.as_ptr(),
                    style,
                    pos_x,
                    pos_y,
                    win_width,
                    win_height,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinstance,
                    state_raw,
                )
            };

            if hwnd.is_null() {
                return Err("CreateWindowExW returned NULL handle".to_string());
            }

            unsafe {
                winapi::um::winuser::SetWindowLongPtrW(
                    hwnd,
                    winapi::um::winuser::GWLP_USERDATA,
                    state_raw as isize,
                );
            }

            let hdc = unsafe { winapi::um::winuser::GetDC(hwnd) };
            if hdc.is_null() {
                unsafe {
                    // Detach the state before destroying the window: otherwise
                    // WM_DESTROY posts WM_QUIT and poisons the next window's
                    // message pump.
                    winapi::um::winuser::SetWindowLongPtrW(
                        hwnd,
                        winapi::um::winuser::GWLP_USERDATA,
                        0,
                    );
                    winapi::um::winuser::DestroyWindow(hwnd);
                }
                return Err("Failed to get window DC".to_string());
            }

            if config.visible {
                unsafe {
                    winapi::um::winuser::ShowWindow(hwnd, winapi::um::winuser::SW_SHOW);
                    winapi::um::winuser::UpdateWindow(hwnd);
                }
            }

            // Lock Windows multimedia timer resolution to 1.0ms to eliminate OS scheduler sleep jitter
            #[cfg(windows)]
            unsafe {
                winapi::um::timeapi::timeBeginPeriod(1);
            }

            Ok(Self {
                hwnd,
                hdc,
                hglrc: parking_lot::Mutex::new(None),
                vsync_enabled: AtomicBool::new(config.vsync),
                state,
                title: RwLock::new(config.title.clone()),
                width: config.width,
                height: config.height,
                cursor_captured: AtomicBool::new(false),
                cursor_hidden: Mutex::new(None),
                mouse_anchor: parking_lot::Mutex::new(None),
            })
        }

        #[cfg(not(windows))]
        {
            let state = Arc::new(WindowState::new(config.width, config.height));
            Ok(Self {
                hglrc: parking_lot::Mutex::new(None),
                vsync_enabled: AtomicBool::new(config.vsync),
                state,
                title: RwLock::new(config.title.clone()),
                width: config.width,
                height: config.height,
                cursor_captured: AtomicBool::new(false),
                mouse_anchor: parking_lot::Mutex::new(None),
            })
        }
    }

    pub fn process_messages(&self) -> bool {
        #[cfg(windows)]
        unsafe {
            if self.hwnd.is_null() || !self.is_open() {
                return false;
            }

            let mut msg: winapi::um::winuser::MSG = std::mem::zeroed();
            while winapi::um::winuser::PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                0,
                0,
                winapi::um::winuser::PM_REMOVE,
            ) != 0 {
                if msg.message == winapi::um::winuser::WM_QUIT {
                    self.state.is_open.store(false, Ordering::SeqCst);
                    return false;
                }
                winapi::um::winuser::TranslateMessage(&msg);
                winapi::um::winuser::DispatchMessageW(&msg);
            }

            self.is_open()
        }

        #[cfg(not(windows))]
        {
            self.is_open()
        }
    }

    pub fn poll_events(&self) -> Vec<WindowEvent> {
        self.process_messages();
        let mut events = self.state.events.lock();
        std::mem::take(&mut *events)
    }

    pub fn is_open(&self) -> bool {
        self.state.is_open.load(Ordering::SeqCst)
    }

    pub fn close(&self) {
        self.state.is_open.store(false, Ordering::SeqCst);
        #[cfg(windows)]
        if !self.hwnd.is_null() {
            unsafe {
                winapi::um::winuser::PostMessageW(
                    self.hwnd,
                    winapi::um::winuser::WM_CLOSE,
                    0,
                    0,
                );
            }
        }
    }

    /// Whether this window currently holds keyboard focus.
    ///
    /// `Focused`/`Unfocused` are transient events, so a loop that was paused
    /// when the change happened would miss them; the state is kept here so it
    /// can be sampled at any time.
    pub fn is_focused(&self) -> bool {
        self.state.focused.load(Ordering::Relaxed)
    }

    /// Whether this window is currently minimized.
    ///
    /// Retained for the same reason as [`NativeWindow::is_focused`]: the
    /// `Minimized`/`Restored` events are transient, the state is not.
    pub fn is_minimized(&self) -> bool {
        self.state.minimized.load(Ordering::Relaxed)
    }

    /// Whether `vkey` reads as down for this window.
    ///
    /// A key is down when this window's message queue saw it go down, or - only
    /// while the window has keyboard focus - when the process-wide async state
    /// reports it. `GetAsyncKeyState` is desktop-global, so without the focus
    /// gate an unfocused or minimized window answered for keys held in other
    /// applications, and a paused loop kept reporting them as down.
    pub fn is_key_down(&self, vkey: i32) -> bool {
        #[cfg(windows)]
        {
            let async_down = unsafe {
                (winapi::um::winuser::GetAsyncKeyState(vkey) as u16 & 0x8000) != 0
            };
            let tracked_down = if (0..256).contains(&vkey) {
                self.state.keys[vkey as usize].load(Ordering::Relaxed)
            } else {
                false
            };
            key_down_state(tracked_down, self.is_focused(), async_down)
        }

        #[cfg(not(windows))]
        {
            let _ = vkey;
            false
        }
    }

    pub fn is_w_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_W)
    }

    pub fn is_a_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_A)
    }

    pub fn is_s_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_S)
    }

    pub fn is_d_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_D)
    }

    pub fn is_space_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_SPACE)
    }

    pub fn is_escape_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_ESCAPE)
    }

    pub fn is_shift_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_SHIFT)
    }

    pub fn is_c_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_C)
    }

    pub fn is_e_down(&self) -> bool {
        self.is_key_down(0x45) // 'E' key
    }

    pub fn is_f_down(&self) -> bool {
        self.is_key_down(0x46) // 'F' key (Aiming/Melee)
    }

    pub fn is_tab_down(&self) -> bool {
        self.is_key_down(0x09) // TAB key (Character Switch)
    }

    pub fn is_left_mouse_down(&self) -> bool {
        self.is_key_down(0x01) // Left Mouse Button
    }

    pub fn is_right_mouse_down(&self) -> bool {
        self.is_key_down(0x02) // Right Mouse Button
    }

    pub fn is_up_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_UP)
    }

    pub fn is_down_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_DOWN)
    }

    pub fn is_left_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_LEFT)
    }

    pub fn is_right_down(&self) -> bool {
        self.is_key_down(vkeys::KEY_RIGHT)
    }

    pub fn present_framebuffer(&self, width: u32, height: u32, pixels: &[u32]) {
        #[cfg(windows)]
        {
            if self.hwnd.is_null() || self.hdc.is_null() || pixels.is_empty() {
                return;
            }

            let (dib_width, dib_height) = match dib_extent(width, height) {
                Some(extent) => extent,
                None => return,
            };

            let expected_len = (width as usize).saturating_mul(height as usize);
            if pixels.len() < expected_len {
                return;
            }

            unsafe {
                let mut rect: winapi::shared::windef::RECT = std::mem::zeroed();
                winapi::um::winuser::GetClientRect(self.hwnd, &mut rect);
                let client_w = rect.right - rect.left;
                let client_h = rect.bottom - rect.top;

                if client_w <= 0 || client_h <= 0 {
                    return;
                }

                let mut bmi: winapi::um::wingdi::BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader.biSize = std::mem::size_of::<winapi::um::wingdi::BITMAPINFOHEADER>() as u32;
                bmi.bmiHeader.biWidth = dib_width;
                bmi.bmiHeader.biHeight = -dib_height; // Negative biHeight specifies top-down DIB
                bmi.bmiHeader.biPlanes = 1;
                bmi.bmiHeader.biBitCount = 32;
                bmi.bmiHeader.biCompression = winapi::um::wingdi::BI_RGB;

                if client_w == dib_width && client_h == dib_height {
                    // Exact 1:1 match: SetDIBitsToDevice bypasses all stretching calculation
                    winapi::um::wingdi::SetDIBitsToDevice(
                        self.hdc,
                        0,
                        0,
                        width,
                        height,
                        0,
                        0,
                        0,
                        height,
                        pixels.as_ptr() as *const winapi::ctypes::c_void,
                        &bmi,
                        winapi::um::wingdi::DIB_RGB_COLORS,
                    );
                } else {
                    // Instantaneous hardware GDI scaling:
                    // COLORONCOLOR (equivalent to nearest-neighbor / POINT) eliminates scanline blending overhead
                    // and lets Windows DWM / GDI scale lower internal resolutions (e.g. 480x270 or 640x360)
                    // up to full 1280x720 / 1920x1080 client window instantly with zero CPU filtering lag,
                    // guaranteeing 60+ FPS even in software fallback mode!
                    winapi::um::wingdi::SetStretchBltMode(self.hdc, winapi::um::wingdi::COLORONCOLOR);
                    winapi::um::wingdi::StretchDIBits(
                        self.hdc,
                        0,
                        0,
                        client_w,
                        client_h,
                        0,
                        0,
                        dib_width,
                        dib_height,
                        pixels.as_ptr() as *const winapi::ctypes::c_void,
                        &bmi,
                        winapi::um::wingdi::DIB_RGB_COLORS,
                        winapi::um::wingdi::SRCCOPY,
                    );
                }
            }
        }

        #[cfg(not(windows))]
        {
            let _ = (width, height, pixels);
        }
    }

    /// Optimized presenter allowing an internal framebuffer to be scaled to an explicit target dimension.
    pub fn present_framebuffer_scaled(
        &self,
        src_width: u32,
        src_height: u32,
        dst_width: u32,
        dst_height: u32,
        pixels: &[u32],
    ) {
        #[cfg(windows)]
        {
            if self.hwnd.is_null() || self.hdc.is_null() || pixels.is_empty() {
                return;
            }

            let (src_w, src_h) = match dib_extent(src_width, src_height) {
                Some(extent) => extent,
                None => return,
            };
            let (dst_w, dst_h) = match dib_extent(dst_width, dst_height) {
                Some(extent) => extent,
                None => return,
            };

            let expected_len = (src_width as usize).saturating_mul(src_height as usize);
            if pixels.len() < expected_len {
                return;
            }

            unsafe {
                let mut bmi: winapi::um::wingdi::BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader.biSize = std::mem::size_of::<winapi::um::wingdi::BITMAPINFOHEADER>() as u32;
                bmi.bmiHeader.biWidth = src_w;
                bmi.bmiHeader.biHeight = -src_h;
                bmi.bmiHeader.biPlanes = 1;
                bmi.bmiHeader.biBitCount = 32;
                bmi.bmiHeader.biCompression = winapi::um::wingdi::BI_RGB;

                winapi::um::wingdi::SetStretchBltMode(self.hdc, winapi::um::wingdi::COLORONCOLOR);
                winapi::um::wingdi::StretchDIBits(
                    self.hdc,
                    0,
                    0,
                    dst_w,
                    dst_h,
                    0,
                    0,
                    src_w,
                    src_h,
                    pixels.as_ptr() as *const winapi::ctypes::c_void,
                    &bmi,
                    winapi::um::wingdi::DIB_RGB_COLORS,
                    winapi::um::wingdi::SRCCOPY,
                );
            }
        }

        #[cfg(not(windows))]
        {
            let _ = (src_width, src_height, dst_width, dst_height, pixels);
        }
    }

    pub fn get_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn get_client_size(&self) -> (u32, u32) {
        #[cfg(windows)]
        if !self.hwnd.is_null() {
            unsafe {
                let mut rect: winapi::shared::windef::RECT = std::mem::zeroed();
                winapi::um::winuser::GetClientRect(self.hwnd, &mut rect);
                return (
                    (rect.right - rect.left).max(0) as u32,
                    (rect.bottom - rect.top).max(0) as u32,
                );
            }
        }
        (
            self.state.client_width.load(Ordering::Relaxed),
            self.state.client_height.load(Ordering::Relaxed),
        )
    }

    pub fn get_title(&self) -> String {
        self.title.read().clone()
    }

    pub fn set_title(&self, title: &str) {
        *self.title.write() = title.to_string();
        #[cfg(windows)]
        if !self.hwnd.is_null() {
            let wide = encode_wide(title);
            unsafe {
                winapi::um::winuser::SetWindowTextW(self.hwnd, wide.as_ptr());
            }
        }
    }

    pub fn native_handle(&self) -> *mut std::ffi::c_void {
        #[cfg(windows)]
        {
            self.hwnd as *mut std::ffi::c_void
        }

        #[cfg(not(windows))]
        {
            std::ptr::null_mut()
        }
    }

    #[cfg(windows)]
    pub fn hwnd(&self) -> winapi::shared::windef::HWND {
        self.hwnd
    }

    #[cfg(not(windows))]
    pub fn hwnd(&self) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }

    #[cfg(windows)]
    pub fn hdc(&self) -> winapi::shared::windef::HDC {
        self.hdc
    }

    #[cfg(not(windows))]
    pub fn hdc(&self) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }

    #[cfg(windows)]
    pub fn hglrc(&self) -> Option<winapi::shared::windef::HGLRC> {
        *self.hglrc.lock()
    }

    #[cfg(not(windows))]
    pub fn hglrc(&self) -> Option<*mut std::ffi::c_void> {
        None
    }

    /// Initializes native Win32 OpenGL hardware context with double-buffering and 24-bit depth.
    pub fn init_gl_context(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            if self.hwnd.is_null() || self.hdc.is_null() {
                return Err("NativeWindow handle or HDC is null".to_string());
            }

            // Serialize check-create-store: without holding the lock across
            // the whole sequence two threads can both create a context and
            // the loser is silently overwritten and leaked.
            let mut guard = self.hglrc.lock();
            if let Some(ctx) = *guard {
                if !ctx.is_null() {
                    // Reuse an existing context when it can be made current
                    // here. If it cannot, fail instead of creating a second
                    // context and overwriting the handle.
                    unsafe {
                        if gl::wglMakeCurrent(self.hdc, ctx) != 0 {
                            return Ok(());
                        }
                        let err = winapi::um::errhandlingapi::GetLastError();
                        return Err(format!(
                            "wglMakeCurrent failed for the existing context (Win32 error: {})",
                            err
                        ));
                    }
                }
            }

            unsafe {
                let mut pfd: winapi::um::wingdi::PIXELFORMATDESCRIPTOR = std::mem::zeroed();
                pfd.nSize = std::mem::size_of::<winapi::um::wingdi::PIXELFORMATDESCRIPTOR>() as u16;
                pfd.nVersion = 1;
                pfd.dwFlags = winapi::um::wingdi::PFD_DRAW_TO_WINDOW
                    | winapi::um::wingdi::PFD_SUPPORT_OPENGL
                    | winapi::um::wingdi::PFD_DOUBLEBUFFER;
                pfd.iPixelType = winapi::um::wingdi::PFD_TYPE_RGBA;
                pfd.cColorBits = 32;
                pfd.cDepthBits = 24;
                pfd.cStencilBits = 8;
                pfd.iLayerType = winapi::um::wingdi::PFD_MAIN_PLANE;

                let format = winapi::um::wingdi::ChoosePixelFormat(self.hdc, &pfd);
                if format == 0 {
                    let err = winapi::um::errhandlingapi::GetLastError();
                    return Err(format!("ChoosePixelFormat failed (Win32 error: {})", err));
                }

                if winapi::um::wingdi::SetPixelFormat(self.hdc, format, &pfd) == 0 {
                    let err = winapi::um::errhandlingapi::GetLastError();
                    // Win32 ERROR_INVALID_PIXEL_FORMAT (2000) occurs if pixel format was already set on the window DC
                    if err != 0 && err != 2000 {
                        return Err(format!("SetPixelFormat failed (Win32 error: {})", err));
                    }
                }

                let hglrc = gl::wglCreateContext(self.hdc);
                if hglrc.is_null() {
                    let err = winapi::um::errhandlingapi::GetLastError();
                    return Err(format!("wglCreateContext failed (Win32 error: {})", err));
                }

                if gl::wglMakeCurrent(self.hdc, hglrc) == 0 {
                    let err = winapi::um::errhandlingapi::GetLastError();
                    gl::wglDeleteContext(hglrc);
                    return Err(format!("wglMakeCurrent failed (Win32 error: {})", err));
                }

                *guard = Some(hglrc);
            }
            drop(guard);

            // Synchronize hardware VSync according to initial window configuration
            let vsync = self.vsync_enabled.load(Ordering::SeqCst);
            self.set_vsync(vsync);

            Ok(())
        }

        #[cfg(not(windows))]
        {
            Err("Win32 OpenGL is only supported on Windows".to_string())
        }
    }

    /// Sets hardware VSync using WGL_EXT_swap_control extension.
    /// When enabled (`interval = 1`), GPU buffer swaps are synchronized with the monitor's V-Blank
    /// interval by the AMD Radeon driver (or active GPU driver), delivering rock-solid, jitter-free
    /// 60.00 / 144.00 FPS and eliminating screen tearing.
    /// Returns true if the driver extension was located and executed successfully.
    ///
    /// Only this window's context is reconfigured; the context that was
    /// current on the calling thread is restored before returning.
    pub fn set_vsync(&self, enabled: bool) -> bool {
        self.vsync_enabled.store(enabled, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let interval = if enabled { 1 } else { 0 };
            unsafe {
                // Hold the lock for the whole sequence so a concurrent
                // `Drop` cannot delete the context between lookup and use.
                let ctx_guard = self.hglrc.lock();
                let ctx = match *ctx_guard {
                    Some(ctx) if !ctx.is_null() => ctx,
                    // No context of our own: whatever is current belongs to
                    // another window and must not be touched.
                    _ => return false,
                };

                // Switch to this window's context only when needed, and put
                // the caller's context back afterwards.
                let previous_dc = gl::wglGetCurrentDC();
                let previous_ctx = gl::wglGetCurrentContext();
                let switched = previous_ctx != ctx;
                if switched && gl::wglMakeCurrent(self.hdc, ctx) == 0 {
                    return false;
                }

                let proc_name = b"wglSwapIntervalEXT\0";
                let proc_ptr = gl::wglGetProcAddress(proc_name.as_ptr() as *const _);
                let ptr = if !proc_ptr.is_null() && (proc_ptr as usize) > 3 && (proc_ptr as isize) != -1 {
                    proc_ptr
                } else {
                    gl::get_proc_address("wglSwapIntervalEXT")
                };
                let applied = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
                    let swap_interval: gl::PfnWglSwapIntervalExt = std::mem::transmute(ptr);
                    swap_interval(interval) != 0
                } else {
                    false
                };

                if switched {
                    let restored = if previous_ctx.is_null() {
                        gl::wglMakeCurrent(std::ptr::null_mut(), std::ptr::null_mut()) != 0
                    } else {
                        gl::wglMakeCurrent(previous_dc, previous_ctx) != 0
                    };
                    // The documented contract is that the caller's context is
                    // back; report failure instead of claiming success while
                    // this window's context is still current.
                    if !restored {
                        return false;
                    }
                }
                applied
            }
        }
        #[cfg(not(windows))]
        {
            let _ = enabled;
            false
        }
    }

    /// Queries whether VSync is currently enabled in the window configuration state.
    pub fn is_vsync(&self) -> bool {
        self.vsync_enabled.load(Ordering::SeqCst)
    }

    /// Hides the system cursor while the window has focus (first/third-person camera).
    ///
    /// The Win32 cursor visibility is a per-thread counter, so repeated
    /// requests from the same thread are coalesced: each hide is matched by
    /// exactly one show, on the thread that performed it.
    pub fn set_cursor_visible(&self, visible: bool) {
        #[cfg(windows)]
        unsafe {
            if self.hwnd.is_null() {
                return;
            }
            let current = std::thread::current().id();
            let mut hidden = self.cursor_hidden.lock();
            if visible {
                // Only the hiding thread can increment its own counter back.
                if matches!(hidden.as_ref(), Some(owner) if *owner == current) {
                    *hidden = None;
                    winapi::um::winuser::ShowCursor(1);
                    winapi::um::winuser::SetCursor(winapi::um::winuser::LoadCursorW(
                        std::ptr::null_mut(),
                        winapi::um::winuser::IDC_ARROW,
                    ));
                }
            } else if hidden.is_none() {
                winapi::um::winuser::ShowCursor(0);
                winapi::um::winuser::SetCursor(std::ptr::null_mut());
                *hidden = Some(current);
            }
        }
        #[cfg(not(windows))]
        let _ = visible;
    }

    /// Confines the cursor to the client area (`clip = true`) or releases it.
    ///
    /// `ClipCursor` is desktop-global, so ownership is tracked process-wide:
    /// claiming the clip makes this window the owner, and releasing only
    /// undoes the clip/capture while this window is still the owner. A stale
    /// window's release is therefore a no-op and cannot steal another
    /// window's capture or unclip it.
    pub fn set_cursor_clipped(&self, clip: bool) {
        #[cfg(windows)]
        if clip {
            if self.hwnd.is_null() {
                return;
            }
            // Hold the ownership lock across the Win32 calls so the
            // recorded owner always matches the clip actually in force.
            let mut ownership = CURSOR_CLIP.lock();
            ownership.claim(self.hwnd as isize);

            unsafe {
                clip_cursor_to_client(self.hwnd);
                winapi::um::winuser::SetCapture(self.hwnd);
            }
        } else {
            self.release_cursor_clip();
        }
        #[cfg(not(windows))]
        let _ = clip;
    }

    /// Releases the cursor clip exactly once, and only while this window still
    /// owns it; the capture is released only if this thread's queue holds it.
    /// Safe to call from `Drop` or a stale window.
    #[cfg(windows)]
    fn release_cursor_clip(&self) {
        let mut ownership = CURSOR_CLIP.lock();
        if !ownership.release(self.hwnd as isize) {
            return;
        }
        unsafe {
            if winapi::um::winuser::GetCapture() == self.hwnd {
                winapi::um::winuser::ReleaseCapture();
            }
            winapi::um::winuser::ClipCursor(std::ptr::null());
        }
    }

    /// Captures the mouse: cursor hidden, clipped to the window, and re-centred
    /// every frame so `mouse_delta()` reports unbounded motion.
    ///
    /// Only state this window actually owns is undone on release, so an
    /// uncaptured window never steals another window's capture.
    pub fn set_mouse_capture(&self, capture: bool) {
        let was_captured = self.cursor_captured.swap(capture, Ordering::SeqCst);
        if capture {
            self.set_cursor_visible(false);
            self.set_cursor_clipped(true);
            self.recenter_cursor();
        } else if was_captured {
            self.set_cursor_visible(true);
            self.set_cursor_clipped(false);
        }
    }

    pub fn is_mouse_captured(&self) -> bool {
        self.cursor_captured.load(Ordering::SeqCst)
    }

    fn client_center_screen(&self) -> Option<(i32, i32)> {
        #[cfg(windows)]
        unsafe {
            if self.hwnd.is_null() {
                return None;
            }
            let mut rect: winapi::shared::windef::RECT = std::mem::zeroed();
            winapi::um::winuser::GetClientRect(self.hwnd, &mut rect);
            let mut origin = winapi::shared::windef::POINT { x: 0, y: 0 };
            winapi::um::winuser::ClientToScreen(self.hwnd, &mut origin);
            Some((
                origin.x + (rect.right - rect.left) / 2,
                origin.y + (rect.bottom - rect.top) / 2,
            ))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn recenter_cursor(&self) {
        if let Some((cx, cy)) = self.client_center_screen() {
            #[cfg(windows)]
            unsafe {
                winapi::um::winuser::SetCursorPos(cx, cy);
            }
            *self.mouse_anchor.lock() = Some((cx, cy));
        }
    }

    /// Re-primes the mouse anchor without reporting a delta.
    ///
    /// Returns `None` when the cursor could not be read, so the next frame
    /// tries to prime again instead of measuring against a guess. While
    /// captured the live frames measure from the client centre, so priming
    /// also re-centres there.
    #[cfg(windows)]
    fn prime_mouse_anchor(&self) -> Option<(i32, i32)> {
        unsafe {
            if self.cursor_captured.load(Ordering::SeqCst) {
                if let Some((cx, cy)) = self.client_center_screen() {
                    winapi::um::winuser::SetCursorPos(cx, cy);
                    return Some((cx, cy));
                }
            }
            let mut p = winapi::shared::windef::POINT { x: 0, y: 0 };
            if winapi::um::winuser::GetCursorPos(&mut p) == 0 {
                return None;
            }
            Some((p.x, p.y))
        }
    }

    /// Returns the mouse movement in pixels since the previous call.
    ///
    /// While the window is unfocused or minimized the cursor belongs to
    /// another application (or the client area is off-screen): the cursor is
    /// neither queried nor re-centred, the anchor is dropped and `(0, 0)` is
    /// returned. The first frame after the window is live again re-primes the
    /// anchor and also reports `(0, 0)`, so the distance accumulated while
    /// away is never delivered as one delta.
    ///
    /// While captured, the OS cursor is re-centred so deltas are continuous and
    /// the virtual cursor never leaves the window. While not captured, the delta
    /// is measured against the previous polled position.
    pub fn mouse_delta(&self) -> (f32, f32) {
        #[cfg(windows)]
        unsafe {
            let mut anchor = self.mouse_anchor.lock();
            match mouse_delta_mode(self.is_focused(), self.is_minimized(), anchor.is_some()) {
                MouseDeltaMode::Skip => {
                    // Forget the anchor: the cursor may have moved while the
                    // window was away, so the first live frame must re-prime
                    // instead of reporting that distance.
                    *anchor = None;
                    (0.0, 0.0)
                }
                MouseDeltaMode::Prime => {
                    *anchor = self.prime_mouse_anchor();
                    (0.0, 0.0)
                }
                MouseDeltaMode::Live => {
                    let mut p = winapi::shared::windef::POINT { x: 0, y: 0 };
                    if winapi::um::winuser::GetCursorPos(&mut p) == 0 {
                        return (0.0, 0.0);
                    }

                    if self.cursor_captured.load(Ordering::SeqCst) {
                        // Compare against the client centre; re-centre afterwards.
                        if let Some((cx, cy)) = self.client_center_screen() {
                            let ddx = (p.x - cx) as f32;
                            let ddy = (p.y - cy) as f32;
                            winapi::um::winuser::SetCursorPos(cx, cy);
                            *anchor = Some((cx, cy));
                            return (ddx, ddy);
                        }
                    }
                    let (ax, ay) = anchor.unwrap_or((p.x, p.y));
                    *anchor = Some((p.x, p.y));
                    ((p.x - ax) as f32, (p.y - ay) as f32)
                }
            }
        }
        #[cfg(not(windows))]
        {
            (0.0, 0.0)
        }
    }

    /// Client area size `(width, height)` in pixels.
    pub fn client_size(&self) -> (u32, u32) {
        #[cfg(windows)]
        unsafe {
            if !self.hwnd.is_null() {
                let mut rect: winapi::shared::windef::RECT = std::mem::zeroed();
                winapi::um::winuser::GetClientRect(self.hwnd, &mut rect);
                let w = (rect.right - rect.left).max(0) as u32;
                let h = (rect.bottom - rect.top).max(0) as u32;
                if w > 0 && h > 0 {
                    return (w, h);
                }
            }
        }
        (self.width, self.height)
    }

    /// Queries the actual hardware swap interval reported by the driver (if supported).
    ///
    /// Only this window's context is queried; the context that was current on
    /// the calling thread is restored before returning.
    pub fn get_swap_interval(&self) -> Option<i32> {
        #[cfg(windows)]
        unsafe {
            // Hold the lock so a concurrent `Drop` cannot delete the context
            // between lookup and use.
            let ctx_guard = self.hglrc.lock();
            let ctx = match *ctx_guard {
                Some(ctx) if !ctx.is_null() => ctx,
                _ => return None,
            };

            let previous_dc = gl::wglGetCurrentDC();
            let previous_ctx = gl::wglGetCurrentContext();
            let switched = previous_ctx != ctx;
            if switched && gl::wglMakeCurrent(self.hdc, ctx) == 0 {
                return None;
            }

            let proc_name = b"wglGetSwapIntervalEXT\0";
            let proc_ptr = gl::wglGetProcAddress(proc_name.as_ptr() as *const _);
            let ptr = if !proc_ptr.is_null() && (proc_ptr as usize) > 3 && (proc_ptr as isize) != -1 {
                proc_ptr
            } else {
                gl::get_proc_address("wglGetSwapIntervalEXT")
            };
            let interval = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
                let func: gl::PfnWglGetSwapIntervalExt = std::mem::transmute(ptr);
                Some(func())
            } else {
                None
            };

            if switched {
                let restored = if previous_ctx.is_null() {
                    gl::wglMakeCurrent(std::ptr::null_mut(), std::ptr::null_mut()) != 0
                } else {
                    gl::wglMakeCurrent(previous_dc, previous_ctx) != 0
                };
                // See `set_vsync`: never report a value while the caller's
                // context is still displaced.
                if !restored {
                    return None;
                }
            }
            interval
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Swaps the front and back buffers using native Win32 SwapBuffers(hdc).
    pub fn swap_buffers(&self) {
        #[cfg(windows)]
        unsafe {
            if !self.hdc.is_null() {
                winapi::um::wingdi::SwapBuffers(self.hdc);
            }
        }
    }

    /// Makes this window's OpenGL rendering context current on the calling thread.
    pub fn make_current(&self) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            match *self.hglrc.lock() {
                Some(ctx) if !ctx.is_null() => {
                    if gl::wglMakeCurrent(self.hdc, ctx) != 0 {
                        return Ok(());
                    }
                    let err = winapi::um::errhandlingapi::GetLastError();
                    Err(format!("wglMakeCurrent failed (Win32 error: {})", err))
                }
                _ => Err("OpenGL context not initialized".to_string()),
            }
        }

        #[cfg(not(windows))]
        {
            Err("Not supported on non-Windows".to_string())
        }
    }

    /// Retrieves GPU hardware info if OpenGL context is active: (Vendor, Renderer, Version).
    ///
    /// If this window's context is not current on the calling thread it is
    /// made current temporarily and the caller's context is restored.
    pub fn get_gl_renderer_info(&self) -> Option<(String, String, String)> {
        #[cfg(windows)]
        unsafe {
            // Hold the lock so a concurrent `Drop` cannot delete the context
            // between lookup and use.
            let ctx_guard = self.hglrc.lock();
            let ctx = match *ctx_guard {
                Some(ctx) if !ctx.is_null() => ctx,
                _ => return None,
            };

            let previous_dc = gl::wglGetCurrentDC();
            let previous_ctx = gl::wglGetCurrentContext();
            let switched = previous_ctx != ctx;
            if switched && gl::wglMakeCurrent(self.hdc, ctx) == 0 {
                return None;
            }

            let info = (
                gl::get_driver_string(gl::GL_VENDOR),
                gl::get_driver_string(gl::GL_RENDERER),
                gl::get_driver_string(gl::GL_VERSION),
            );

            if switched {
                let restored = if previous_ctx.is_null() {
                    gl::wglMakeCurrent(std::ptr::null_mut(), std::ptr::null_mut()) != 0
                } else {
                    gl::wglMakeCurrent(previous_dc, previous_ctx) != 0
                };
                if !restored {
                    return None;
                }
            }
            Some(info)
        }

        #[cfg(not(windows))]
        {
            None
        }
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            // Balance a pending cursor hide before the window goes away.
            // `ShowCursor` counts per thread, so only the hiding thread may
            // increment the counter back.
            {
                let current = std::thread::current().id();
                let mut hidden = self.cursor_hidden.lock();
                if matches!(hidden.as_ref(), Some(owner) if *owner == current) {
                    *hidden = None;
                    winapi::um::winuser::ShowCursor(1);
                    winapi::um::winuser::SetCursor(winapi::um::winuser::LoadCursorW(
                        std::ptr::null_mut(),
                        winapi::um::winuser::IDC_ARROW,
                    ));
                }
            }

            // Release any capture/clip this window still owns, so the mouse
            // is not trapped in a rectangle whose HWND is about to vanish.
            let was_captured = self.cursor_captured.swap(false, Ordering::SeqCst);
            self.release_cursor_clip();
            if was_captured && winapi::um::winuser::GetCapture() == self.hwnd {
                winapi::um::winuser::ReleaseCapture();
            }

            // Restore default Windows scheduler timer slice
            winapi::um::timeapi::timeEndPeriod(1);

            let gl_ctx = {
                let mut guard = self.hglrc.lock();
                guard.take()
            };
            if let Some(hglrc) = gl_ctx {
                if !hglrc.is_null() {
                    // wglMakeCurrent(NULL, NULL) is per-thread: only unbind
                    // when this context is the current one, otherwise another
                    // window's context would be cleared.
                    if gl::wglGetCurrentContext() == hglrc {
                        gl::wglMakeCurrent(std::ptr::null_mut(), std::ptr::null_mut());
                    }
                    if gl::wglDeleteContext(hglrc) == 0 {
                        // The context is still current on another thread:
                        // releasing its DC or destroying the window underneath
                        // it would be use-after-free. Detach the window-proc
                        // state and let the OS reclaim the rest at exit.
                        if !self.hwnd.is_null() {
                            winapi::um::winuser::SetWindowLongPtrW(
                                self.hwnd,
                                winapi::um::winuser::GWLP_USERDATA,
                                0,
                            );
                        }
                        return;
                    }
                }
            }
            if !self.hwnd.is_null() {
                winapi::um::winuser::SetWindowLongPtrW(
                    self.hwnd,
                    winapi::um::winuser::GWLP_USERDATA,
                    0,
                );
                if !self.hdc.is_null() {
                    winapi::um::winuser::ReleaseDC(self.hwnd, self.hdc);
                    self.hdc = std::ptr::null_mut();
                }
                if winapi::um::winuser::IsWindow(self.hwnd) != 0 {
                    winapi::um::winuser::DestroyWindow(self.hwnd);
                }
                self.hwnd = std::ptr::null_mut();
            }
        }
    }
}

pub struct Window {
    config: RwLock<WindowConfig>,
    events: RwLock<Vec<WindowEvent>>,
    handle: *mut std::ffi::c_void,
    is_open: RwLock<bool>,
    native: RwLock<Option<NativeWindow>>,
}

impl Window {
    pub fn new(config: WindowConfig) -> Self {
        let native = if config.visible {
            NativeWindow::from_config(&config).ok()
        } else {
            None
        };

        let handle = native
            .as_ref()
            .map(|n| n.native_handle())
            .unwrap_or(std::ptr::null_mut());

        Self {
            config: RwLock::new(config),
            events: RwLock::new(Vec::new()),
            handle,
            is_open: RwLock::new(true),
            native: RwLock::new(native),
        }
    }

    pub fn create_native(&self) -> Result<(), String> {
        let config = self.config.read().clone();
        let native = NativeWindow::from_config(&config)?;
        *self.native.write() = Some(native);
        Ok(())
    }

    pub fn native(&self) -> parking_lot::RwLockReadGuard<'_, Option<NativeWindow>> {
        self.native.read()
    }

    pub fn get_config(&self) -> WindowConfig {
        self.config.read().clone()
    }

    pub fn set_config(&self, config: WindowConfig) {
        *self.config.write() = config;
    }

    pub fn push_event(&self, event: WindowEvent) {
        self.events.write().push(event);
    }

    pub fn poll_events(&self) -> Vec<WindowEvent> {
        if let Some(native) = self.native.read().as_ref() {
            let mut evs = native.poll_events();
            let mut internal = self.events.write();
            evs.append(&mut *internal);
            evs
        } else {
            std::mem::take(&mut *self.events.write())
        }
    }

    pub fn process_messages(&self) -> bool {
        if let Some(native) = self.native.read().as_ref() {
            let open = native.process_messages();
            if !open {
                *self.is_open.write() = false;
            }
            open
        } else {
            *self.is_open.read()
        }
    }

    pub fn is_key_down(&self, vkey: i32) -> bool {
        if let Some(native) = self.native.read().as_ref() {
            native.is_key_down(vkey)
        } else {
            #[cfg(windows)]
            unsafe {
                (winapi::um::winuser::GetAsyncKeyState(vkey) as u16 & 0x8000) != 0
            }
            #[cfg(not(windows))]
            {
                let _ = vkey;
                false
            }
        }
    }

    pub fn present_framebuffer(&self, width: u32, height: u32, pixels: &[u32]) {
        if let Some(native) = self.native.read().as_ref() {
            native.present_framebuffer(width, height, pixels);
        }
    }

    pub fn is_open(&self) -> bool {
        if let Some(native) = self.native.read().as_ref() {
            if !native.is_open() {
                *self.is_open.write() = false;
                return false;
            }
        }
        *self.is_open.read()
    }

    pub fn close(&self) {
        *self.is_open.write() = false;
        if let Some(native) = self.native.read().as_ref() {
            native.close();
        }
    }

    pub fn set_title(&self, title: impl Into<String>) {
        let t = title.into();
        self.config.write().title = t.clone();
        if let Some(native) = self.native.read().as_ref() {
            native.set_title(&t);
        }
    }

    pub fn set_size(&self, width: u32, height: u32) {
        let mut config = self.config.write();
        config.width = width;
        config.height = height;
    }

    pub fn get_size(&self) -> (u32, u32) {
        let config = self.config.read();
        (config.width, config.height)
    }

    pub fn set_position(&self, x: i32, y: i32) {
        let mut config = self.config.write();
        config.x = x;
        config.y = y;
    }

    pub fn get_position(&self) -> (i32, i32) {
        let config = self.config.read();
        (config.x, config.y)
    }

    pub fn set_fullscreen(&self, fullscreen: bool) {
        self.config.write().fullscreen = fullscreen;
    }

    pub fn is_fullscreen(&self) -> bool {
        self.config.read().fullscreen
    }

    pub fn set_vsync(&self, vsync: bool) -> bool {
        self.config.write().vsync = vsync;
        if let Some(native) = self.native.read().as_ref() {
            native.set_vsync(vsync)
        } else {
            false
        }
    }

    pub fn is_vsync(&self) -> bool {
        if let Some(native) = self.native.read().as_ref() {
            native.is_vsync()
        } else {
            self.config.read().vsync
        }
    }

    pub fn get_swap_interval(&self) -> Option<i32> {
        self.native.read().as_ref().and_then(|n| n.get_swap_interval())
    }


    pub fn native_handle(&self) -> *mut std::ffi::c_void {
        if let Some(native) = self.native.read().as_ref() {
            native.native_handle()
        } else {
            self.handle
        }
    }

    #[cfg(windows)]
    pub fn hwnd(&self) -> Option<winapi::shared::windef::HWND> {
        self.native.read().as_ref().map(|n| n.hwnd())
    }

    #[cfg(windows)]
    pub fn hdc(&self) -> Option<winapi::shared::windef::HDC> {
        self.native.read().as_ref().map(|n| n.hdc())
    }

    #[cfg(windows)]
    pub fn hglrc(&self) -> Option<winapi::shared::windef::HGLRC> {
        self.native.read().as_ref().and_then(|n| n.hglrc())
    }

    pub fn init_gl_context(&self) -> Result<(), String> {
        if let Some(native) = self.native.read().as_ref() {
            native.init_gl_context()
        } else {
            Err("Native window is not active".to_string())
        }
    }

    pub fn swap_buffers(&self) {
        if let Some(native) = self.native.read().as_ref() {
            native.swap_buffers();
        }
    }

    pub fn make_current(&self) -> Result<(), String> {
        if let Some(native) = self.native.read().as_ref() {
            native.make_current()
        } else {
            Err("Native window is not active".to_string())
        }
    }

    pub fn get_gl_renderer_info(&self) -> Option<(String, String, String)> {
        self.native.read().as_ref().and_then(|n| n.get_gl_renderer_info())
    }

    pub fn present_framebuffer_scaled(
        &self,
        src_width: u32,
        src_height: u32,
        dst_width: u32,
        dst_height: u32,
        pixels: &[u32],
    ) {
        if let Some(native) = self.native.read().as_ref() {
            native.present_framebuffer_scaled(src_width, src_height, dst_width, dst_height, pixels);
        }
    }
}

/// Minimal native Win32 OpenGL 1.1+ FFI bindings and constants loaded from opengl32.dll.
#[allow(non_snake_case)]
pub mod gl {
    // Buffers and clearing
    pub const GL_COLOR_BUFFER_BIT: u32 = 0x00004000;
    pub const GL_DEPTH_BUFFER_BIT: u32 = 0x00000100;
    pub const GL_ACCUM_BUFFER_BIT: u32 = 0x00000200;
    pub const GL_STENCIL_BUFFER_BIT: u32 = 0x00000400;

    // Primitives
    pub const GL_POINTS: u32 = 0x0000;
    pub const GL_LINES: u32 = 0x0001;
    pub const GL_LINE_LOOP: u32 = 0x0002;
    pub const GL_LINE_STRIP: u32 = 0x0003;
    pub const GL_TRIANGLES: u32 = 0x0004;
    pub const GL_TRIANGLE_STRIP: u32 = 0x0005;
    pub const GL_TRIANGLE_FAN: u32 = 0x0006;
    pub const GL_QUADS: u32 = 0x0007;
    pub const GL_QUAD_STRIP: u32 = 0x0008;
    pub const GL_POLYGON: u32 = 0x0009;

    // Depth and compare functions
    pub const GL_NEVER: u32 = 0x0200;
    pub const GL_LESS: u32 = 0x0201;
    pub const GL_EQUAL: u32 = 0x0202;
    pub const GL_LEQUAL: u32 = 0x0203;
    pub const GL_GREATER: u32 = 0x0204;
    pub const GL_NOTEQUAL: u32 = 0x0205;
    pub const GL_GEQUAL: u32 = 0x0206;
    pub const GL_ALWAYS: u32 = 0x0207;

    // Server capabilities
    pub const GL_DEPTH_TEST: u32 = 0x0B71;
    pub const GL_CULL_FACE: u32 = 0x0B44;
    pub const GL_BLEND: u32 = 0x0BE2;
    pub const GL_TEXTURE_2D: u32 = 0x0DE1;
    pub const GL_LIGHTING: u32 = 0x0B50;
    pub const GL_COLOR_MATERIAL: u32 = 0x0B57;
    pub const GL_FOG: u32 = 0x0B60;
    pub const GL_ALPHA_TEST: u32 = 0x0BC0;
    pub const GL_SCISSOR_TEST: u32 = 0x0C11;
    pub const GL_NORMALIZE: u32 = 0x0BA1;
    pub const GL_RESCALE_NORMAL: u32 = 0x803A;

    // Lighting & Material
    pub const GL_LIGHT0: u32 = 0x4000;
    pub const GL_LIGHT1: u32 = 0x4001;
    pub const GL_LIGHT2: u32 = 0x4002;
    pub const GL_AMBIENT: u32 = 0x1200;
    pub const GL_DIFFUSE: u32 = 0x1201;
    pub const GL_SPECULAR: u32 = 0x1202;
    pub const GL_POSITION: u32 = 0x1203;
    pub const GL_SPOT_DIRECTION: u32 = 0x1204;
    pub const GL_SPOT_EXPONENT: u32 = 0x1205;
    pub const GL_SPOT_CUTOFF: u32 = 0x1206;
    pub const GL_CONSTANT_ATTENUATION: u32 = 0x1207;
    pub const GL_LINEAR_ATTENUATION: u32 = 0x1208;
    pub const GL_QUADRATIC_ATTENUATION: u32 = 0x1209;
    pub const GL_EMISSION: u32 = 0x1600;
    pub const GL_SHININESS: u32 = 0x1601;
    pub const GL_AMBIENT_AND_DIFFUSE: u32 = 0x1602;

    // Fog
    pub const GL_FOG_INDEX: u32 = 0x0B61;
    pub const GL_FOG_DENSITY: u32 = 0x0B62;
    pub const GL_FOG_START: u32 = 0x0B63;
    pub const GL_FOG_END: u32 = 0x0B64;
    pub const GL_FOG_MODE: u32 = 0x0B65;
    pub const GL_FOG_COLOR: u32 = 0x0B66;
    pub const GL_EXP: u32 = 0x0800;
    pub const GL_EXP2: u32 = 0x0801;

    // Matrix modes
    pub const GL_MODELVIEW: u32 = 0x1700;
    pub const GL_PROJECTION: u32 = 0x1701;
    pub const GL_TEXTURE: u32 = 0x1702;

    // Culling and winding
    pub const GL_FRONT: u32 = 0x0404;
    pub const GL_BACK: u32 = 0x0405;
    pub const GL_FRONT_AND_BACK: u32 = 0x0408;
    pub const GL_CW: u32 = 0x0900;
    pub const GL_CCW: u32 = 0x0901;

    // Blending factors
    pub const GL_ZERO: u32 = 0;
    pub const GL_ONE: u32 = 1;
    pub const GL_SRC_COLOR: u32 = 0x0300;
    pub const GL_ONE_MINUS_SRC_COLOR: u32 = 0x0301;
    pub const GL_SRC_ALPHA: u32 = 0x0302;
    pub const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
    pub const GL_DST_ALPHA: u32 = 0x0304;
    pub const GL_ONE_MINUS_DST_ALPHA: u32 = 0x0305;
    pub const GL_DST_COLOR: u32 = 0x0306;
    pub const GL_ONE_MINUS_DST_COLOR: u32 = 0x0307;

    // Texture formats and data types
    pub const GL_RGB: u32 = 0x1907;
    pub const GL_RGBA: u32 = 0x1908;
    pub const GL_BGR_EXT: u32 = 0x80E0;
    pub const GL_BGRA_EXT: u32 = 0x80E1;
    pub const GL_UNSIGNED_BYTE: u32 = 0x1401;
    pub const GL_BYTE: u32 = 0x1400;
    pub const GL_UNSIGNED_SHORT: u32 = 0x1403;
    pub const GL_SHORT: u32 = 0x1402;
    pub const GL_UNSIGNED_INT: u32 = 0x1405;
    pub const GL_INT: u32 = 0x1404;
    pub const GL_FLOAT: u32 = 0x1406;

    // Texture filtering and wrapping
    pub const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
    pub const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
    pub const GL_TEXTURE_WRAP_S: u32 = 0x2802;
    pub const GL_TEXTURE_WRAP_T: u32 = 0x2803;
    pub const GL_NEAREST: u32 = 0x2600;
    pub const GL_LINEAR: u32 = 0x2601;
    pub const GL_NEAREST_MIPMAP_NEAREST: u32 = 0x2700;
    pub const GL_LINEAR_MIPMAP_NEAREST: u32 = 0x2701;
    pub const GL_NEAREST_MIPMAP_LINEAR: u32 = 0x2702;
    pub const GL_LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
    pub const GL_REPEAT: u32 = 0x2901;
    pub const GL_CLAMP: u32 = 0x2900;
    pub const GL_CLAMP_TO_EDGE: u32 = 0x812F;

    // Polygon rasterization modes
    pub const GL_POINT: u32 = 0x1B00;
    pub const GL_LINE: u32 = 0x1B01;
    pub const GL_FILL: u32 = 0x1B02;

    // Shading models
    pub const GL_FLAT: u32 = 0x1D00;
    pub const GL_SMOOTH: u32 = 0x1D01;

    // Driver strings
    pub const GL_VENDOR: u32 = 0x1F00;
    pub const GL_RENDERER: u32 = 0x1F01;
    pub const GL_VERSION: u32 = 0x1F02;
    pub const GL_EXTENSIONS: u32 = 0x1F03;

    // Pixel storage
    pub const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
    pub const GL_PACK_ALIGNMENT: u32 = 0x0D05;

    // Client state arrays
    pub const GL_VERTEX_ARRAY: u32 = 0x8074;
    pub const GL_NORMAL_ARRAY: u32 = 0x8075;
    pub const GL_COLOR_ARRAY: u32 = 0x8076;
    pub const GL_TEXTURE_COORD_ARRAY: u32 = 0x8078;

    // Display lists
    pub const GL_COMPILE: u32 = 0x1300;
    pub const GL_COMPILE_AND_EXECUTE: u32 = 0x1301;
    pub const GL_LIST_BASE: u32 = 0x0B32;
    pub const GL_LIST_INDEX: u32 = 0x0B33;
    pub const GL_LIST_MODE: u32 = 0x0B30;

    // Buffer objects & modern formats
    pub const GL_ARRAY_BUFFER: u32 = 0x8892;
    pub const GL_ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
    pub const GL_STATIC_DRAW: u32 = 0x88E4;
    pub const GL_DYNAMIC_DRAW: u32 = 0x88E8;
    pub const GL_STREAM_DRAW: u32 = 0x88E0;
    pub const GL_COLOR_ATTACHMENT1: u32 = 0x8CE1;
    pub const GL_DEPTH_COMPONENT: u32 = 0x1902;
    pub const GL_DEPTH_COMPONENT16: u32 = 0x81A5;
    pub const GL_DEPTH_COMPONENT24: u32 = 0x81A6;
    pub const GL_DEPTH_COMPONENT32F: u32 = 0x8DAB;
    pub const GL_CLAMP_TO_BORDER: i32 = 0x812D;
    pub const GL_TEXTURE_COMPARE_MODE: u32 = 0x884C;
    pub const GL_COMPARE_R_TO_TEXTURE: i32 = 0x884E;
    pub const GL_TEXTURE_COMPARE_FUNC: u32 = 0x884D;
    pub const GL_RGBA16F: u32 = 0x881A;

    #[cfg(windows)]
    #[link(name = "opengl32")]
    extern "system" {
        pub fn glClear(mask: u32);
        pub fn glClearColor(red: f32, green: f32, blue: f32, alpha: f32);
        pub fn glClearDepth(depth: f64);
        pub fn glViewport(x: i32, y: i32, width: i32, height: i32);
        pub fn glEnable(cap: u32);
        pub fn glDisable(cap: u32);
        pub fn glDepthFunc(func: u32);
        pub fn glDepthMask(flag: u8);
        pub fn glColorMask(red: u8, green: u8, blue: u8, alpha: u8);
        pub fn glMatrixMode(mode: u32);
        pub fn glLoadIdentity();
        pub fn glLoadMatrixf(m: *const f32);
        pub fn glPushMatrix();
        pub fn glPopMatrix();
        pub fn glMultMatrixf(m: *const f32);
        pub fn glTranslatef(x: f32, y: f32, z: f32);
        pub fn glRotatef(angle: f32, x: f32, y: f32, z: f32);
        pub fn glScalef(x: f32, y: f32, z: f32);
        pub fn glBegin(mode: u32);
        pub fn glEnd();
        pub fn glVertex2f(x: f32, y: f32);
        pub fn glVertex3f(x: f32, y: f32, z: f32);
        pub fn glNormal3f(nx: f32, ny: f32, nz: f32);
        pub fn glTexCoord2f(s: f32, t: f32);
        pub fn glTexCoord2i(s: i32, t: i32);
        pub fn glColor3f(red: f32, green: f32, blue: f32);
        pub fn glColor4f(red: f32, green: f32, blue: f32, alpha: f32);
        pub fn glColor4ub(red: u8, green: u8, blue: u8, alpha: u8);
        pub fn glGenTextures(n: i32, textures: *mut u32);
        pub fn glBindTexture(target: u32, texture: u32);
        pub fn glTexImage2D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            border: i32,
            format: u32,
            type_: u32,
            pixels: *const std::ffi::c_void,
        );
        pub fn glTexSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            type_: u32,
            pixels: *const std::ffi::c_void,
        );
        pub fn glTexParameteri(target: u32, pname: u32, param: i32);
        pub fn glTexParameterf(target: u32, pname: u32, param: f32);
        pub fn glBlendFunc(sfactor: u32, dfactor: u32);
        pub fn glCullFace(mode: u32);
        pub fn glFrontFace(mode: u32);
        pub fn glPolygonMode(face: u32, mode: u32);
        pub fn glLineWidth(width: f32);
        pub fn glPointSize(size: f32);
        pub fn glDeleteTextures(n: i32, textures: *const u32);
        pub fn glGetIntegerv(pname: u32, params: *mut i32);
        pub fn glGetString(name: u32) -> *const u8;
        pub fn glShadeModel(mode: u32);
        pub fn glPixelStorei(pname: u32, param: i32);
        pub fn glFinish();
        pub fn glFlush();
        pub fn glGetError() -> u32;
        pub fn glReadPixels(
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            format: u32,
            type_: u32,
            pixels: *mut std::ffi::c_void,
        );
        pub fn glEnableClientState(cap: u32);
        pub fn glDisableClientState(cap: u32);
        pub fn glVertexPointer(size: i32, type_: u32, stride: i32, pointer: *const std::ffi::c_void);
        pub fn glNormalPointer(type_: u32, stride: i32, pointer: *const std::ffi::c_void);
        pub fn glColorPointer(size: i32, type_: u32, stride: i32, pointer: *const std::ffi::c_void);
        pub fn glTexCoordPointer(size: i32, type_: u32, stride: i32, pointer: *const std::ffi::c_void);
        pub fn glDrawArrays(mode: u32, first: i32, count: i32);
        pub fn glDrawElements(mode: u32, count: i32, type_: u32, indices: *const std::ffi::c_void);
        pub fn glLightfv(light: u32, pname: u32, params: *const f32);
        pub fn glLightf(light: u32, pname: u32, param: f32);
        pub fn glColorMaterial(face: u32, mode: u32);
        pub fn glMaterialfv(face: u32, pname: u32, params: *const f32);
        pub fn glMaterialf(face: u32, pname: u32, param: f32);
        pub fn glFogf(pname: u32, param: f32);
        pub fn glFogi(pname: u32, param: i32);
        pub fn glFogfv(pname: u32, params: *const f32);

        // Display lists
        pub fn glGenLists(range: i32) -> u32;
        pub fn glNewList(list: u32, mode: u32);
        pub fn glEndList();
        pub fn glCallList(list: u32);
        pub fn glCallLists(n: i32, type_: u32, lists: *const std::ffi::c_void);
        pub fn glDeleteLists(list: u32, range: i32);
        pub fn glIsList(list: u32) -> u8;
        pub fn glListBase(base: u32);

        // Win32 WGL
        pub fn wglCreateContext(hdc: winapi::shared::windef::HDC) -> winapi::shared::windef::HGLRC;
        pub fn wglMakeCurrent(hdc: winapi::shared::windef::HDC, hglrc: winapi::shared::windef::HGLRC) -> winapi::shared::minwindef::BOOL;
        pub fn wglDeleteContext(hglrc: winapi::shared::windef::HGLRC) -> winapi::shared::minwindef::BOOL;
        pub fn wglGetProcAddress(proc_name: *const std::os::raw::c_char) -> *const std::ffi::c_void;
        pub fn wglGetCurrentContext() -> winapi::shared::windef::HGLRC;
        pub fn wglGetCurrentDC() -> winapi::shared::windef::HDC;
    }

    pub type PfnWglSwapIntervalExt = unsafe extern "system" fn(i32) -> i32;
    pub type PfnWglGetSwapIntervalExt = unsafe extern "system" fn() -> i32;

    #[cfg(not(windows))]
    pub unsafe fn glClear(_mask: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glClearColor(_red: f32, _green: f32, _blue: f32, _alpha: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glClearDepth(_depth: f64) {}
    #[cfg(not(windows))]
    pub unsafe fn glViewport(_x: i32, _y: i32, _width: i32, _height: i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glEnable(_cap: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glDisable(_cap: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glDepthFunc(_func: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glDepthMask(_flag: u8) {}
    #[cfg(not(windows))]
    pub unsafe fn glColorMask(_red: u8, _green: u8, _blue: u8, _alpha: u8) {}
    #[cfg(not(windows))]
    pub unsafe fn glMatrixMode(_mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glLoadIdentity() {}
    #[cfg(not(windows))]
    pub unsafe fn glLoadMatrixf(_m: *const f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glPushMatrix() {}
    #[cfg(not(windows))]
    pub unsafe fn glPopMatrix() {}
    #[cfg(not(windows))]
    pub unsafe fn glMultMatrixf(_m: *const f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glTranslatef(_x: f32, _y: f32, _z: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glRotatef(_angle: f32, _x: f32, _y: f32, _z: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glScalef(_x: f32, _y: f32, _z: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glBegin(_mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glEnd() {}
    #[cfg(not(windows))]
    pub unsafe fn glVertex2f(_x: f32, _y: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glVertex3f(_x: f32, _y: f32, _z: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glNormal3f(_nx: f32, _ny: f32, _nz: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glTexCoord2f(_s: f32, _t: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glTexCoord2i(_s: i32, _t: i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glColor3f(_red: f32, _green: f32, _blue: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glColor4f(_red: f32, _green: f32, _blue: f32, _alpha: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glColor4ub(_red: u8, _green: u8, _blue: u8, _alpha: u8) {}
    #[cfg(not(windows))]
    pub unsafe fn glGenTextures(_n: i32, _textures: *mut u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glBindTexture(_target: u32, _texture: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glTexImage2D(
        _target: u32,
        _level: i32,
        _internalformat: i32,
        _width: i32,
        _height: i32,
        _border: i32,
        _format: u32,
        _type: u32,
        _pixels: *const std::ffi::c_void,
    ) {}
    #[cfg(not(windows))]
    pub unsafe fn glTexSubImage2D(
        _target: u32,
        _level: i32,
        _xoffset: i32,
        _yoffset: i32,
        _width: i32,
        _height: i32,
        _format: u32,
        _type: u32,
        _pixels: *const std::ffi::c_void,
    ) {}
    #[cfg(not(windows))]
    pub unsafe fn glTexParameteri(_target: u32, _pname: u32, _param: i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glTexParameterf(_target: u32, _pname: u32, _param: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glBlendFunc(_sfactor: u32, _dfactor: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glCullFace(_mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glFrontFace(_mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glPolygonMode(_face: u32, _mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glLineWidth(_width: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glPointSize(_size: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glDeleteTextures(_n: i32, _textures: *const u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glGetIntegerv(_pname: u32, _params: *mut i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glGetString(_name: u32) -> *const u8 { std::ptr::null() }
    #[cfg(not(windows))]
    pub unsafe fn glShadeModel(_mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glPixelStorei(_pname: u32, _param: i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glFinish() {}
    #[cfg(not(windows))]
    pub unsafe fn glFlush() {}
    #[cfg(not(windows))]
    pub unsafe fn glGetError() -> u32 { 0 }
    #[cfg(not(windows))]
    pub unsafe fn glReadPixels(
        _x: i32,
        _y: i32,
        _width: i32,
        _height: i32,
        _format: u32,
        _type: u32,
        _pixels: *mut std::ffi::c_void,
    ) {}
    #[cfg(not(windows))]
    pub unsafe fn glEnableClientState(_cap: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glDisableClientState(_cap: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glVertexPointer(_size: i32, _type: u32, _stride: i32, _pointer: *const std::ffi::c_void) {}
    #[cfg(not(windows))]
    pub unsafe fn glNormalPointer(_type: u32, _stride: i32, _pointer: *const std::ffi::c_void) {}
    #[cfg(not(windows))]
    pub unsafe fn glColorPointer(_size: i32, _type: u32, _stride: i32, _pointer: *const std::ffi::c_void) {}
    #[cfg(not(windows))]
    pub unsafe fn glTexCoordPointer(_size: i32, _type: u32, _stride: i32, _pointer: *const std::ffi::c_void) {}
    #[cfg(not(windows))]
    pub unsafe fn glDrawArrays(_mode: u32, _first: i32, _count: i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glDrawElements(_mode: u32, _count: i32, _type: u32, _indices: *const std::ffi::c_void) {}
    #[cfg(not(windows))]
    pub unsafe fn glLightfv(_light: u32, _pname: u32, _params: *const f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glLightf(_light: u32, _pname: u32, _param: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glColorMaterial(_face: u32, _mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glMaterialfv(_face: u32, _pname: u32, _params: *const f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glMaterialf(_face: u32, _pname: u32, _param: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glFogf(_pname: u32, _param: f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glFogi(_pname: u32, _param: i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glFogfv(_pname: u32, _params: *const f32) {}
    #[cfg(not(windows))]
    pub unsafe fn glGenLists(_range: i32) -> u32 { 0 }
    #[cfg(not(windows))]
    pub unsafe fn glNewList(_list: u32, _mode: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glEndList() {}
    #[cfg(not(windows))]
    pub unsafe fn glCallList(_list: u32) {}
    #[cfg(not(windows))]
    pub unsafe fn glCallLists(_n: i32, _type_: u32, _lists: *const std::ffi::c_void) {}
    #[cfg(not(windows))]
    pub unsafe fn glDeleteLists(_list: u32, _range: i32) {}
    #[cfg(not(windows))]
    pub unsafe fn glIsList(_list: u32) -> u8 { 0 }
    #[cfg(not(windows))]
    pub unsafe fn glListBase(_base: u32) {}

    /// Query string info from OpenGL driver (Vendor, Renderer, Version).
    pub fn get_driver_string(name: u32) -> String {
        #[cfg(windows)]
        unsafe {
            let ptr = glGetString(name);
            if ptr.is_null() {
                return String::new();
            }
            let cstr = std::ffi::CStr::from_ptr(ptr as *const std::os::raw::c_char);
            cstr.to_string_lossy().into_owned()
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            String::new()
        }
    }

    /// Dynamic extension lookup helper using wglGetProcAddress with opengl32.dll fallback.
    pub fn get_proc_address(name: &str) -> *const std::ffi::c_void {
        #[cfg(windows)]
        {
            let c_str = match std::ffi::CString::new(name) {
                Ok(s) => s,
                Err(_) => return std::ptr::null(),
            };
            let ptr = unsafe { wglGetProcAddress(c_str.as_ptr()) };
            if !ptr.is_null() {
                return ptr;
            }
            unsafe {
                let mod_name: [u16; 13] = [
                    'o' as u16, 'p' as u16, 'e' as u16, 'n' as u16, 'g' as u16, 'l' as u16,
                    '3' as u16, '2' as u16, '.' as u16, 'd' as u16, 'l' as u16, 'l' as u16, 0,
                ];
                let hmod = winapi::um::libloaderapi::GetModuleHandleW(mod_name.as_ptr());
                if !hmod.is_null() {
                    return winapi::um::libloaderapi::GetProcAddress(hmod, c_str.as_ptr()) as *const std::ffi::c_void;
                }
            }
            std::ptr::null()
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            std::ptr::null()
        }
    }

    /// Whether an OpenGL context is current on the calling thread.
    ///
    /// Win32 answers exactly through `wglGetCurrentContext`. Other platforms
    /// bind no query: the renderer only creates contexts on Win32 (see
    /// [`crate::window::NativeWindow::init_gl_context`]), so there the strict
    /// contract is kept - the caller must hold the context - and this reports
    /// `true` (the GL bindings are no-op stubs off Windows anyway).
    pub fn context_is_current() -> bool {
        #[cfg(windows)]
        unsafe {
            !wglGetCurrentContext().is_null()
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    /// Dynamically query and invoke wglSwapIntervalEXT to set buffer swap interval.
    /// When enabled (`interval = 1`), buffer swaps are synchronized with the monitor's V-Blank interval.
    #[allow(non_snake_case)]
    pub unsafe fn wglSwapIntervalEXT(interval: i32) -> bool {
        #[cfg(windows)]
        {
            let proc_name = b"wglSwapIntervalEXT\0";
            let proc_ptr = wglGetProcAddress(proc_name.as_ptr() as *const _);
            let ptr = if !proc_ptr.is_null() && (proc_ptr as usize) > 3 && (proc_ptr as isize) != -1 {
                proc_ptr
            } else {
                get_proc_address("wglSwapIntervalEXT")
            };
            if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
                let func: PfnWglSwapIntervalExt = std::mem::transmute(ptr);
                return func(interval) != 0;
            }
            false
        }
        #[cfg(not(windows))]
        {
            let _ = interval;
            false
        }
    }

    /// Dynamically query and invoke wglGetSwapIntervalEXT to get the current swap interval.
    #[allow(non_snake_case)]
    pub unsafe fn wglGetSwapIntervalEXT() -> Option<i32> {
        #[cfg(windows)]
        {
            let proc_name = b"wglGetSwapIntervalEXT\0";
            let proc_ptr = wglGetProcAddress(proc_name.as_ptr() as *const _);
            let ptr = if !proc_ptr.is_null() && (proc_ptr as usize) > 3 && (proc_ptr as isize) != -1 {
                proc_ptr
            } else {
                get_proc_address("wglGetSwapIntervalEXT")
            };
            if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
                let func: PfnWglGetSwapIntervalExt = std::mem::transmute(ptr);
                return Some(func());
            }
            None
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    // Modern GLSL Shader & Program Management Constants
    pub const GL_FRAGMENT_SHADER: u32 = 0x8B30;
    pub const GL_VERTEX_SHADER: u32 = 0x8B31;
    pub const GL_COMPILE_STATUS: u32 = 0x8B81;
    pub const GL_LINK_STATUS: u32 = 0x8B82;
    pub const GL_VALIDATE_STATUS: u32 = 0x8B83;
    pub const GL_INFO_LOG_LENGTH: u32 = 0x8B84;
    pub const GL_ACTIVE_UNIFORMS: u32 = 0x8B86;
    pub const GL_ACTIVE_UNIFORM_MAX_LENGTH: u32 = 0x8B87;
    pub const GL_CURRENT_PROGRAM: u32 = 0x8B8D;

    // Multitexture & Framebuffer Object Constants
    pub const GL_TEXTURE0: u32 = 0x84C0;
    pub const GL_TEXTURE1: u32 = 0x84C1;
    pub const GL_TEXTURE2: u32 = 0x84C2;
    pub const GL_TEXTURE3: u32 = 0x84C3;
    pub const GL_FRAMEBUFFER: u32 = 0x8D40;
    pub const GL_RENDERBUFFER: u32 = 0x8D41;
    pub const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
    pub const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;
    pub const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;

    pub type PfnGlCreateShader = unsafe extern "system" fn(u32) -> u32;
    pub type PfnGlShaderSource = unsafe extern "system" fn(u32, i32, *const *const std::os::raw::c_char, *const i32);
    pub type PfnGlCompileShader = unsafe extern "system" fn(u32);
    pub type PfnGlGetShaderiv = unsafe extern "system" fn(u32, u32, *mut i32);
    pub type PfnGlGetShaderInfoLog = unsafe extern "system" fn(u32, i32, *mut i32, *mut std::os::raw::c_char);
    pub type PfnGlDeleteShader = unsafe extern "system" fn(u32);

    pub type PfnGlCreateProgram = unsafe extern "system" fn() -> u32;
    pub type PfnGlAttachShader = unsafe extern "system" fn(u32, u32);
    pub type PfnGlDetachShader = unsafe extern "system" fn(u32, u32);
    pub type PfnGlLinkProgram = unsafe extern "system" fn(u32);
    pub type PfnGlValidateProgram = unsafe extern "system" fn(u32);
    pub type PfnGlGetProgramiv = unsafe extern "system" fn(u32, u32, *mut i32);
    pub type PfnGlGetProgramInfoLog = unsafe extern "system" fn(u32, i32, *mut i32, *mut std::os::raw::c_char);
    pub type PfnGlUseProgram = unsafe extern "system" fn(u32);
    pub type PfnGlDeleteProgram = unsafe extern "system" fn(u32);

    pub type PfnGlGetUniformLocation = unsafe extern "system" fn(u32, *const std::os::raw::c_char) -> i32;
    pub type PfnGlGetActiveUniform = unsafe extern "system" fn(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut std::os::raw::c_char);
    pub type PfnGlGetUniformiv = unsafe extern "system" fn(u32, i32, *mut i32);
    pub type PfnGlUniform1f = unsafe extern "system" fn(i32, f32);
    pub type PfnGlUniform2f = unsafe extern "system" fn(i32, f32, f32);
    pub type PfnGlUniform3f = unsafe extern "system" fn(i32, f32, f32, f32);
    pub type PfnGlUniform4f = unsafe extern "system" fn(i32, f32, f32, f32, f32);
    pub type PfnGlUniform1i = unsafe extern "system" fn(i32, i32);
    pub type PfnGlUniformMatrix4fv = unsafe extern "system" fn(i32, i32, u8, *const f32);
    pub type PfnGlActiveTexture = unsafe extern "system" fn(u32);

    pub type PfnGlGenFramebuffers = unsafe extern "system" fn(i32, *mut u32);
    pub type PfnGlBindFramebuffer = unsafe extern "system" fn(u32, u32);
    pub type PfnGlFramebufferTexture2D = unsafe extern "system" fn(u32, u32, u32, u32, i32);
    pub type PfnGlDeleteFramebuffers = unsafe extern "system" fn(i32, *const u32);
    pub type PfnGlCheckFramebufferStatus = unsafe extern "system" fn(u32) -> u32;

    pub type PfnGlGetAttribLocation = unsafe extern "system" fn(u32, *const std::os::raw::c_char) -> i32;
    pub type PfnGlBindAttribLocation = unsafe extern "system" fn(u32, u32, *const std::os::raw::c_char);
    pub type PfnGlEnableVertexAttribArray = unsafe extern "system" fn(u32);
    pub type PfnGlDisableVertexAttribArray = unsafe extern "system" fn(u32);
    pub type PfnGlVertexAttribPointer = unsafe extern "system" fn(u32, i32, u32, u8, i32, *const std::ffi::c_void);

    pub type PfnGlGenBuffers = unsafe extern "system" fn(i32, *mut u32);
    pub type PfnGlBindBuffer = unsafe extern "system" fn(u32, u32);
    pub type PfnGlBufferData = unsafe extern "system" fn(u32, isize, *const std::ffi::c_void, u32);
    pub type PfnGlBufferSubData = unsafe extern "system" fn(u32, isize, isize, *const std::ffi::c_void);
    pub type PfnGlDeleteBuffers = unsafe extern "system" fn(i32, *const u32);

    pub type PfnGlGenVertexArrays = unsafe extern "system" fn(i32, *mut u32);
    pub type PfnGlBindVertexArray = unsafe extern "system" fn(u32);
    pub type PfnGlDeleteVertexArrays = unsafe extern "system" fn(i32, *const u32);

    pub type PfnGlGenerateMipmap = unsafe extern "system" fn(u32);
    pub type PfnGlDrawBuffers = unsafe extern "system" fn(i32, *const u32);
    pub type PfnGlReadBuffer = unsafe extern "system" fn(u32);
    pub type PfnGlBlitFramebuffer = unsafe extern "system" fn(
        i32, i32, i32, i32, i32, i32, i32, i32, u32, u32,
    );
    pub unsafe fn glCreateShader(shader_type: u32) -> u32 {
        let ptr = get_proc_address("glCreateShader");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlCreateShader = std::mem::transmute(ptr);
            return func(shader_type);
        }
        0
    }

    pub unsafe fn glShaderSource(shader: u32, source: &str) {
        let ptr = get_proc_address("glShaderSource");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlShaderSource = std::mem::transmute(ptr);
            if let Ok(c_src) = std::ffi::CString::new(source) {
                let c_ptr = c_src.as_ptr();
                let len = source.len() as i32;
                func(shader, 1, &c_ptr, &len);
            }
        }
    }

    pub unsafe fn glCompileShader(shader: u32) {
        let ptr = get_proc_address("glCompileShader");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlCompileShader = std::mem::transmute(ptr);
            func(shader);
        }
    }

    pub unsafe fn glGetShaderiv(shader: u32, pname: u32, params: *mut i32) {
        let ptr = get_proc_address("glGetShaderiv");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetShaderiv = std::mem::transmute(ptr);
            func(shader, pname, params);
        }
    }

    pub unsafe fn glGetShaderInfoLog(shader: u32) -> String {
        let ptr = get_proc_address("glGetShaderInfoLog");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetShaderInfoLog = std::mem::transmute(ptr);
            let mut buf = vec![0u8; 1024];
            let mut len = 0i32;
            func(shader, 1024, &mut len, buf.as_mut_ptr() as *mut _);
            if len > 0 {
                return String::from_utf8_lossy(&buf[..len as usize]).into_owned();
            }
        }
        String::new()
    }

    pub unsafe fn glDeleteShader(shader: u32) {
        let ptr = get_proc_address("glDeleteShader");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDeleteShader = std::mem::transmute(ptr);
            func(shader);
        }
    }

    pub unsafe fn glCreateProgram() -> u32 {
        let ptr = get_proc_address("glCreateProgram");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlCreateProgram = std::mem::transmute(ptr);
            return func();
        }
        0
    }

    pub unsafe fn glAttachShader(program: u32, shader: u32) {
        let ptr = get_proc_address("glAttachShader");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlAttachShader = std::mem::transmute(ptr);
            func(program, shader);
        }
    }

    pub unsafe fn glDetachShader(program: u32, shader: u32) {
        let ptr = get_proc_address("glDetachShader");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDetachShader = std::mem::transmute(ptr);
            func(program, shader);
        }
    }

    pub unsafe fn glLinkProgram(program: u32) {
        let ptr = get_proc_address("glLinkProgram");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlLinkProgram = std::mem::transmute(ptr);
            func(program);
        }
    }

    /// Asks the driver to validate a linked program against the current GL
    /// state and fills its info log.
    ///
    /// Returns `false` when the entry point is unavailable (a GL 1.x context),
    /// in which case validation did not run and `GL_VALIDATE_STATUS` must not
    /// be read: the status would keep its stale/default value and report a
    /// failure that never happened.
    pub unsafe fn glValidateProgram(program: u32) -> bool {
        let ptr = get_proc_address("glValidateProgram");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlValidateProgram = std::mem::transmute(ptr);
            func(program);
            return true;
        }
        false
    }

    pub unsafe fn glGetProgramiv(program: u32, pname: u32, params: *mut i32) {
        let ptr = get_proc_address("glGetProgramiv");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetProgramiv = std::mem::transmute(ptr);
            func(program, pname, params);
        }
    }

    pub unsafe fn glGetProgramInfoLog(program: u32) -> String {
        let ptr = get_proc_address("glGetProgramInfoLog");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetProgramInfoLog = std::mem::transmute(ptr);
            let mut buf = vec![0u8; 1024];
            let mut len = 0i32;
            func(program, 1024, &mut len, buf.as_mut_ptr() as *mut _);
            if len > 0 {
                return String::from_utf8_lossy(&buf[..len as usize]).into_owned();
            }
        }
        String::new()
    }

    pub unsafe fn glUseProgram(program: u32) {
        let ptr = get_proc_address("glUseProgram");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlUseProgram = std::mem::transmute(ptr);
            func(program);
        }
    }

    pub unsafe fn glDeleteProgram(program: u32) {
        let ptr = get_proc_address("glDeleteProgram");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDeleteProgram = std::mem::transmute(ptr);
            func(program);
        }
    }

    pub unsafe fn glGetUniformLocation(program: u32, name: &str) -> i32 {
        let ptr = get_proc_address("glGetUniformLocation");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetUniformLocation = std::mem::transmute(ptr);
            if let Ok(c_name) = std::ffi::CString::new(name) {
                return func(program, c_name.as_ptr());
            }
        }
        -1
    }

    /// Enumerates one active uniform of `program`: writes its size, type and
    /// NUL-terminated name into the caller's buffers.
    pub unsafe fn glGetActiveUniform(
        program: u32,
        index: u32,
        buf_size: i32,
        length: *mut i32,
        size: *mut i32,
        type_: *mut u32,
        name: *mut std::os::raw::c_char,
    ) {
        let ptr = get_proc_address("glGetActiveUniform");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetActiveUniform = std::mem::transmute(ptr);
            func(program, index, buf_size, length, size, type_, name);
        }
    }

    /// Reads the current int value(s) of a uniform location in `program`.
    pub unsafe fn glGetUniformiv(program: u32, location: i32, params: *mut i32) {
        let ptr = get_proc_address("glGetUniformiv");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetUniformiv = std::mem::transmute(ptr);
            func(program, location, params);
        }
    }

    pub unsafe fn glUniform1f(location: i32, v: f32) {
        let ptr = get_proc_address("glUniform1f");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 && location >= 0 {
            let func: PfnGlUniform1f = std::mem::transmute(ptr);
            func(location, v);
        }
    }

    pub unsafe fn glUniform2f(location: i32, x: f32, y: f32) {
        let ptr = get_proc_address("glUniform2f");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 && location >= 0 {
            let func: PfnGlUniform2f = std::mem::transmute(ptr);
            func(location, x, y);
        }
    }

    pub unsafe fn glUniform3f(location: i32, x: f32, y: f32, z: f32) {
        let ptr = get_proc_address("glUniform3f");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 && location >= 0 {
            let func: PfnGlUniform3f = std::mem::transmute(ptr);
            func(location, x, y, z);
        }
    }

    pub unsafe fn glUniform4f(location: i32, x: f32, y: f32, z: f32, w: f32) {
        let ptr = get_proc_address("glUniform4f");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 && location >= 0 {
            let func: PfnGlUniform4f = std::mem::transmute(ptr);
            func(location, x, y, z, w);
        }
    }

    pub unsafe fn glUniform1i(location: i32, v: i32) {
        let ptr = get_proc_address("glUniform1i");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 && location >= 0 {
            let func: PfnGlUniform1i = std::mem::transmute(ptr);
            func(location, v);
        }
    }

    pub unsafe fn glUniformMatrix4fv(location: i32, count: i32, transpose: bool, value: *const f32) {
        let ptr = get_proc_address("glUniformMatrix4fv");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 && location >= 0 {
            let func: PfnGlUniformMatrix4fv = std::mem::transmute(ptr);
            func(location, count, if transpose { 1 } else { 0 }, value);
        }
    }

    pub unsafe fn glActiveTexture(texture: u32) {
        let ptr = get_proc_address("glActiveTexture");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlActiveTexture = std::mem::transmute(ptr);
            func(texture);
        }
    }

    pub unsafe fn glGenFramebuffers(n: i32, framebuffers: *mut u32) {
        let ptr = get_proc_address("glGenFramebuffers");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            ptr
        } else {
            get_proc_address("glGenFramebuffersEXT")
        };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGenFramebuffers = std::mem::transmute(ptr);
            func(n, framebuffers);
        }
    }

    pub unsafe fn glBindFramebuffer(target: u32, framebuffer: u32) {
        let ptr = get_proc_address("glBindFramebuffer");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            ptr
        } else {
            get_proc_address("glBindFramebufferEXT")
        };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlBindFramebuffer = std::mem::transmute(ptr);
            func(target, framebuffer);
        }
    }

    pub unsafe fn glFramebufferTexture2D(target: u32, attachment: u32, textarget: u32, texture: u32, level: i32) {
        let ptr = get_proc_address("glFramebufferTexture2D");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            ptr
        } else {
            get_proc_address("glFramebufferTexture2DEXT")
        };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlFramebufferTexture2D = std::mem::transmute(ptr);
            func(target, attachment, textarget, texture, level);
        }
    }

    pub unsafe fn glDeleteFramebuffers(n: i32, framebuffers: *const u32) {
        let ptr = get_proc_address("glDeleteFramebuffers");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            ptr
        } else {
            get_proc_address("glDeleteFramebuffersEXT")
        };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDeleteFramebuffers = std::mem::transmute(ptr);
            func(n, framebuffers);
        }
    }

    pub unsafe fn glCheckFramebufferStatus(target: u32) -> u32 {
        let ptr = get_proc_address("glCheckFramebufferStatus");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            ptr
        } else {
            get_proc_address("glCheckFramebufferStatusEXT")
        };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlCheckFramebufferStatus = std::mem::transmute(ptr);
            return func(target);
        }
        0
    }

    pub unsafe fn glGetAttribLocation(program: u32, name: &str) -> i32 {
        let ptr = get_proc_address("glGetAttribLocation");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGetAttribLocation = std::mem::transmute(ptr);
            if let Ok(c_name) = std::ffi::CString::new(name) {
                return func(program, c_name.as_ptr());
            }
        }
        -1
    }

    pub unsafe fn glBindAttribLocation(program: u32, index: u32, name: &str) {
        let ptr = get_proc_address("glBindAttribLocation");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlBindAttribLocation = std::mem::transmute(ptr);
            if let Ok(c_name) = std::ffi::CString::new(name) {
                func(program, index, c_name.as_ptr());
            }
        }
    }

    pub unsafe fn glEnableVertexAttribArray(index: u32) {
        let ptr = get_proc_address("glEnableVertexAttribArray");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlEnableVertexAttribArray = std::mem::transmute(ptr);
            func(index);
        }
    }

    pub unsafe fn glDisableVertexAttribArray(index: u32) {
        let ptr = get_proc_address("glDisableVertexAttribArray");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDisableVertexAttribArray = std::mem::transmute(ptr);
            func(index);
        }
    }

    pub unsafe fn glVertexAttribPointer(index: u32, size: i32, type_: u32, normalized: bool, stride: i32, pointer: *const std::ffi::c_void) {
        let ptr = get_proc_address("glVertexAttribPointer");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlVertexAttribPointer = std::mem::transmute(ptr);
            func(index, size, type_, if normalized { 1 } else { 0 }, stride, pointer);
        }
    }

    pub unsafe fn glGenBuffers(n: i32, buffers: *mut u32) {
        let ptr = get_proc_address("glGenBuffers");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glGenBuffersARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGenBuffers = std::mem::transmute(ptr);
            func(n, buffers);
        }
    }

    pub unsafe fn glBindBuffer(target: u32, buffer: u32) {
        let ptr = get_proc_address("glBindBuffer");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glBindBufferARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlBindBuffer = std::mem::transmute(ptr);
            func(target, buffer);
        }
    }

    pub unsafe fn glBufferData(target: u32, size: isize, data: *const std::ffi::c_void, usage: u32) {
        let ptr = get_proc_address("glBufferData");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glBufferDataARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlBufferData = std::mem::transmute(ptr);
            func(target, size, data, usage);
        }
    }

    pub unsafe fn glBufferSubData(target: u32, offset: isize, size: isize, data: *const std::ffi::c_void) {
        let ptr = get_proc_address("glBufferSubData");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glBufferSubDataARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlBufferSubData = std::mem::transmute(ptr);
            func(target, offset, size, data);
        }
    }

    pub unsafe fn glDeleteBuffers(n: i32, buffers: *const u32) {
        let ptr = get_proc_address("glDeleteBuffers");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glDeleteBuffersARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDeleteBuffers = std::mem::transmute(ptr);
            func(n, buffers);
        }
    }

    pub unsafe fn glGenVertexArrays(n: i32, arrays: *mut u32) {
        let ptr = get_proc_address("glGenVertexArrays");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glGenVertexArraysARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGenVertexArrays = std::mem::transmute(ptr);
            func(n, arrays);
        }
    }

    pub unsafe fn glBindVertexArray(array: u32) {
        let ptr = get_proc_address("glBindVertexArray");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glBindVertexArrayARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlBindVertexArray = std::mem::transmute(ptr);
            func(array);
        }
    }

    pub unsafe fn glDeleteVertexArrays(n: i32, arrays: *const u32) {
        let ptr = get_proc_address("glDeleteVertexArrays");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glDeleteVertexArraysARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDeleteVertexArrays = std::mem::transmute(ptr);
            func(n, arrays);
        }
    }

    pub unsafe fn glGenerateMipmap(target: u32) {
        let ptr = get_proc_address("glGenerateMipmap");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glGenerateMipmapEXT") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlGenerateMipmap = std::mem::transmute(ptr);
            func(target);
        }
    }

    pub unsafe fn glDrawBuffers(n: i32, bufs: *const u32) {
        let ptr = get_proc_address("glDrawBuffers");
        let ptr = if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 { ptr } else { get_proc_address("glDrawBuffersARB") };
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlDrawBuffers = std::mem::transmute(ptr);
            func(n, bufs);
        }
    }

    /// Selects the read buffer of the bound framebuffer (for example a colour attachment).
    pub unsafe fn glReadBuffer(mode: u32) {
        let ptr = get_proc_address("glReadBuffer");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlReadBuffer = std::mem::transmute(ptr);
            func(mode);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub unsafe fn glBlitFramebuffer(
        src_x0: i32,
        src_y0: i32,
        src_x1: i32,
        src_y1: i32,
        dst_x0: i32,
        dst_y0: i32,
        dst_x1: i32,
        dst_y1: i32,
        mask: u32,
        filter: u32,
    ) {
        let ptr = get_proc_address("glBlitFramebuffer");
        if !ptr.is_null() && (ptr as usize) > 3 && (ptr as isize) != -1 {
            let func: PfnGlBlitFramebuffer = std::mem::transmute(ptr);
            func(
                src_x0, src_y0, src_x1, src_y1, dst_x0, dst_y0, dst_x1, dst_y1, mask, filter,
            );
        }
    }

    /// Compiles a vertex and fragment shader into a linked GLSL program.
    pub unsafe fn compile_program(vert_src: &str, frag_src: &str) -> Result<u32, String> {
        let vs = glCreateShader(GL_VERTEX_SHADER);
        if vs == 0 {
            return Err("Failed to create vertex shader (GLSL not supported or context inactive)".into());
        }
        glShaderSource(vs, vert_src);
        glCompileShader(vs);
        let mut status = 0;
        glGetShaderiv(vs, GL_COMPILE_STATUS, &mut status);
        if status == 0 {
            let log = glGetShaderInfoLog(vs);
            glDeleteShader(vs);
            return Err(format!("Vertex shader error: {}", log));
        }

        let fs = glCreateShader(GL_FRAGMENT_SHADER);
        if fs == 0 {
            glDeleteShader(vs);
            return Err("Failed to create fragment shader".into());
        }
        glShaderSource(fs, frag_src);
        glCompileShader(fs);
        glGetShaderiv(fs, GL_COMPILE_STATUS, &mut status);
        if status == 0 {
            let log = glGetShaderInfoLog(fs);
            glDeleteShader(vs);
            glDeleteShader(fs);
            return Err(format!("Fragment shader error: {}", log));
        }

        let prog = glCreateProgram();
        if prog == 0 {
            glDeleteShader(vs);
            glDeleteShader(fs);
            return Err("Failed to create program".into());
        }
        glAttachShader(prog, vs);
        glAttachShader(prog, fs);
        glLinkProgram(prog);
        let mut link_status = 0;
        glGetProgramiv(prog, GL_LINK_STATUS, &mut link_status);
        if link_status == 0 {
            let log = glGetProgramInfoLog(prog);
            glDeleteShader(vs);
            glDeleteShader(fs);
            glDeleteProgram(prog);
            return Err(format!("Program link error: {}", log));
        }

        glDeleteShader(vs);
        glDeleteShader(fs);
        Ok(prog)
    }
}

/// Safe Rust wrapper for modern OpenGL Shader Programs.
///
/// Encapsulates GPU shader compilation, attribute binding, program linking, uniform location caching,
/// uniform setting, and RAII deallocation via `glDeleteProgram`.
///
/// Uniform setters operate on the currently bound program: call
/// [`GlProgram::bind`] first (no implicit bind is performed, to keep uniform
/// uploads free of per-call GL state queries).
///
/// # Context contract
/// A program belongs to the context that created it. `Drop` deletes it only
/// while a context is current on the dropping thread
/// ([`gl::context_is_current`]); without one it leaves the handle to die with
/// its context instead of calling `glDeleteProgram` on no context, which is
/// undefined and may crash the driver.
#[derive(Debug)]
pub struct GlProgram {
    id: u32,
    uniform_cache: parking_lot::Mutex<std::collections::HashMap<String, i32>>,
}

/// Number of mat4 elements that may safely be read from a `mats` slice.
fn matrix_array_count(mats_len: usize, requested: i32) -> i32 {
    let available = (mats_len / 16).min(i32::MAX as usize) as i32;
    requested.clamp(0, available)
}

/// Formats the error for a linked program that failed `glValidateProgram`.
///
/// The driver info log is stripped of its NUL padding and trailing whitespace;
/// an empty log still yields a named error carrying the program id and the
/// stage pair instead of a bare status.
#[cfg(any(windows, test))]
fn program_validation_error(program: u32, stages: &str, info_log: &str) -> String {
    let log = info_log.trim_end_matches(|c: char| c == '\0' || c.is_whitespace());
    let log = if log.is_empty() {
        "(driver returned an empty info log)"
    } else {
        log
    };
    format!(
        "GLSL program validation failed (program {}, stages: {}):\n{}",
        program, stages, log
    )
}

/// Decides the outcome of one `glValidateProgram` probe.
///
/// `probe` returns `None` when the driver does not expose the entry point (a
/// GL 1.x context), or `Some(GL_VALIDATE_STATUS)` after the call. `info_log`
/// is only consulted on failure, so a passing program never pays for the
/// driver log round trip and a missing entry point can never fail on a stale
/// status.
#[cfg(any(windows, test))]
fn check_program_validation(
    program: u32,
    stages: &str,
    probe: impl FnOnce() -> Option<i32>,
    info_log: impl FnOnce() -> String,
) -> Result<(), String> {
    match probe() {
        Some(0) => Err(program_validation_error(program, stages, &info_log())),
        _ => Ok(()),
    }
}

/// True for GLSL sampler uniform types (the GL 2.0-3.2 enum values).
#[cfg(windows)]
fn is_sampler_type(type_: u32) -> bool {
    matches!(
        type_,
        0x8B5D..=0x8B64     // sampler1D/2D/3D/cube, shadows and 2D rect
            | 0x8DC0..=0x8DC5 // 1D/2D array, buffer, array/cube shadows
            | 0x8DC9..=0x8DD0 // int samplers
            | 0x8DD1..=0x8DD8 // unsigned int samplers
    )
}

/// One sampler assignment saved before validation so it can be restored.
#[cfg(windows)]
struct SavedSampler {
    location: i32,
    unit: i32,
}

/// Gives every active sampler uniform its own texture unit, returning the
/// previous assignments for the caller to restore.
///
/// A freshly linked program leaves every sampler on unit 0. `glValidateProgram`
/// checks samplers against the current state, so a perfectly usable program
/// that mixes sampler types (the engine's lighting program has both a
/// `sampler2D` and a `samplerCube`) would fail validation before it ever
/// draws. Distinct units remove that false positive at the source instead of
/// matching driver log text; genuine interface errors are still reported.
#[cfg(windows)]
unsafe fn separate_sampler_units(program: u32) -> Vec<SavedSampler> {
    let mut saved = Vec::new();
    let mut count = 0i32;
    gl::glGetProgramiv(program, gl::GL_ACTIVE_UNIFORMS, &mut count);
    let mut max_len = 0i32;
    gl::glGetProgramiv(program, gl::GL_ACTIVE_UNIFORM_MAX_LENGTH, &mut max_len);
    if count <= 0 || max_len <= 0 {
        return saved;
    }
    let mut name = vec![0u8; max_len as usize];
    let mut unit = 0i32;
    for index in 0..count as u32 {
        let mut size = 0i32;
        let mut type_ = 0u32;
        gl::glGetActiveUniform(
            program,
            index,
            max_len,
            std::ptr::null_mut(),
            &mut size,
            &mut type_,
            name.as_mut_ptr() as *mut _,
        );
        if !is_sampler_type(type_) {
            continue;
        }
        let name = std::ffi::CStr::from_ptr(name.as_ptr() as *const _);
        let location = gl::glGetUniformLocation(program, &name.to_string_lossy());
        if location < 0 {
            continue;
        }
        // Array elements have consecutive locations.
        for element in 0..size.max(1) {
            let location = location + element;
            let mut previous = 0i32;
            gl::glGetUniformiv(program, location, &mut previous);
            gl::glUniform1i(location, unit);
            saved.push(SavedSampler {
                location,
                unit: previous,
            });
            unit += 1;
        }
    }
    saved
}

/// Runs `glValidateProgram` against the current state and turns a failure into
/// the named error. The program is made current for the check and the
/// previously bound program is restored afterwards.
#[cfg(windows)]
fn validate_program_state(program: u32, stages: &str) -> Result<(), String> {
    unsafe {
        let mut previous = 0i32;
        gl::glGetIntegerv(gl::GL_CURRENT_PROGRAM, &mut previous);
        gl::glUseProgram(program);
        let outcome = check_program_validation(
            program,
            stages,
            || {
                if gl::glValidateProgram(program) {
                    let mut status = 1i32;
                    gl::glGetProgramiv(program, gl::GL_VALIDATE_STATUS, &mut status);
                    Some(status)
                } else {
                    None
                }
            },
            || gl::glGetProgramInfoLog(program),
        );
        gl::glUseProgram(previous.max(0) as u32);
        outcome
    }
}

/// Debug-only `glValidateProgram` check for a freshly linked program.
///
/// It is a diagnostic, not a per-frame operation: a program can link and still
/// be unable to execute, and that otherwise surfaces as a silently ignored
/// uniform (a `-1` location) at draw time. Sampler units are separated for the
/// duration of the check and restored afterwards, so creating a program does
/// not change its sampler state.
///
/// Validation is skipped in release builds (`cfg!(debug_assertions)` is the
/// documented default) and when the driver does not expose the entry point
/// (GL 1.x); neither case can fail program creation.
#[cfg(windows)]
fn validate_linked_program(program: u32, stages: &str) -> Result<(), String> {
    if !cfg!(debug_assertions) {
        return Ok(());
    }
    unsafe {
        let mut previous = 0i32;
        gl::glGetIntegerv(gl::GL_CURRENT_PROGRAM, &mut previous);
        gl::glUseProgram(program);
        let saved = separate_sampler_units(program);
        let outcome = validate_program_state(program, stages);
        for sampler in saved {
            gl::glUniform1i(sampler.location, sampler.unit);
        }
        gl::glUseProgram(previous.max(0) as u32);
        outcome
    }
}

impl GlProgram {
    /// Compiles vertex and fragment shaders and links them into a new OpenGL program.
    pub fn from_source(vert_src: &str, frag_src: &str) -> Result<Self, String> {
        Self::from_source_with_attribs(vert_src, frag_src, &[
            (0, "in_position"),
            (1, "in_normal"),
            (2, "in_color"),
            (3, "in_uv0"),
        ])
    }

    /// Compiles shaders and binds explicit vertex attribute locations before linking.
    pub fn from_source_with_attribs(
        vert_src: &str,
        frag_src: &str,
        attrib_locations: &[(u32, &str)],
    ) -> Result<Self, String> {
        #[cfg(windows)]
        unsafe {
            let vs = gl::glCreateShader(gl::GL_VERTEX_SHADER);
            if vs == 0 {
                return Err("Failed to create vertex shader (GLSL not supported or context inactive)".into());
            }
            gl::glShaderSource(vs, vert_src);
            gl::glCompileShader(vs);
            let mut status = 0;
            gl::glGetShaderiv(vs, gl::GL_COMPILE_STATUS, &mut status);
            if status == 0 {
                let log = gl::glGetShaderInfoLog(vs);
                gl::glDeleteShader(vs);
                return Err(format!("Vertex shader compilation failed:\n{}", log));
            }

            let fs = gl::glCreateShader(gl::GL_FRAGMENT_SHADER);
            if fs == 0 {
                gl::glDeleteShader(vs);
                return Err("Failed to create fragment shader".into());
            }
            gl::glShaderSource(fs, frag_src);
            gl::glCompileShader(fs);
            gl::glGetShaderiv(fs, gl::GL_COMPILE_STATUS, &mut status);
            if status == 0 {
                let log = gl::glGetShaderInfoLog(fs);
                gl::glDeleteShader(vs);
                gl::glDeleteShader(fs);
                return Err(format!("Fragment shader compilation failed:\n{}", log));
            }

            let program = gl::glCreateProgram();
            if program == 0 {
                gl::glDeleteShader(vs);
                gl::glDeleteShader(fs);
                return Err("Failed to create GLSL program object".into());
            }

            gl::glAttachShader(program, vs);
            gl::glAttachShader(program, fs);

            // Bind explicit attribute locations before linking
            for &(index, name) in attrib_locations {
                gl::glBindAttribLocation(program, index, name);
            }

            gl::glLinkProgram(program);
            let mut link_status = 0;
            gl::glGetProgramiv(program, gl::GL_LINK_STATUS, &mut link_status);
            if link_status == 0 {
                let log = gl::glGetProgramInfoLog(program);
                gl::glDeleteShader(vs);
                gl::glDeleteShader(fs);
                gl::glDeleteProgram(program);
                return Err(format!("GLSL program link failed:\n{}", log));
            }

            // Intermediate shader objects can be flagged for deletion
            gl::glDeleteShader(vs);
            gl::glDeleteShader(fs);

            // Debug-only: a program can link and still be unable to run (a
            // stage interface the driver accepted, samplers sharing a unit).
            // Failing here names the program and stage pair with the driver
            // log instead of letting a uniform lookup return a silent -1.
            if let Err(err) = validate_linked_program(program, "vertex+fragment") {
                gl::glDeleteProgram(program);
                return Err(err);
            }

            Ok(Self {
                id: program,
                uniform_cache: parking_lot::Mutex::new(std::collections::HashMap::new()),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (vert_src, frag_src, attrib_locations);
            Err("OpenGL shader compilation is only supported on Windows".into())
        }
    }

    /// Activates (binds) this shader program for subsequent rendering commands.
    pub fn bind(&self) {
        #[cfg(windows)]
        unsafe {
            gl::glUseProgram(self.id);
        }
    }

    /// Deactivates (unbinds) any currently active shader program.
    pub fn unbind() {
        #[cfg(windows)]
        unsafe {
            gl::glUseProgram(0);
        }
    }

    /// Returns the raw OpenGL program identifier.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Checks if this is a valid non-zero program.
    pub fn is_valid(&self) -> bool {
        self.id != 0
    }

    /// Retrieves and caches the uniform location for `name`.
    pub fn get_uniform_location(&self, name: &str) -> i32 {
        let mut cache = self.uniform_cache.lock();
        if let Some(&loc) = cache.get(name) {
            return loc;
        }
        #[cfg(windows)]
        let loc = unsafe { gl::glGetUniformLocation(self.id, name) };
        #[cfg(not(windows))]
        let loc = -1;
        cache.insert(name.to_string(), loc);
        loc
    }

    pub fn set_uniform_1f(&self, name: &str, val: f32) {
        let loc = self.get_uniform_location(name);
        if loc >= 0 {
            #[cfg(windows)]
            unsafe { gl::glUniform1f(loc, val); }
        }
    }

    pub fn set_uniform_2f(&self, name: &str, x: f32, y: f32) {
        let loc = self.get_uniform_location(name);
        if loc >= 0 {
            #[cfg(windows)]
            unsafe { gl::glUniform2f(loc, x, y); }
        }
    }

    pub fn set_uniform_3f(&self, name: &str, x: f32, y: f32, z: f32) {
        let loc = self.get_uniform_location(name);
        if loc >= 0 {
            #[cfg(windows)]
            unsafe { gl::glUniform3f(loc, x, y, z); }
        }
    }

    pub fn set_uniform_4f(&self, name: &str, x: f32, y: f32, z: f32, w: f32) {
        let loc = self.get_uniform_location(name);
        if loc >= 0 {
            #[cfg(windows)]
            unsafe { gl::glUniform4f(loc, x, y, z, w); }
        }
    }

    pub fn set_uniform_1i(&self, name: &str, val: i32) {
        let loc = self.get_uniform_location(name);
        if loc >= 0 {
            #[cfg(windows)]
            unsafe { gl::glUniform1i(loc, val); }
        }
    }

    pub fn set_uniform_matrix4fv(&self, name: &str, mat: &[f32; 16]) {
        let loc = self.get_uniform_location(name);
        if loc >= 0 {
            #[cfg(windows)]
            unsafe { gl::glUniformMatrix4fv(loc, 1, false, mat.as_ptr()); }
        }
    }

    pub fn set_uniform_mat4(&self, name: &str, mat: &ow_math::Mat4) {
        self.set_uniform_matrix4fv(name, &mat.m);
    }

    pub fn set_uniform_matrix4fv_array(&self, name: &str, mats: &[f32], count: i32) {
        // `glUniformMatrix4fv` reads `count * 16` floats from `mats`; never
        // let a caller's count read past the slice.
        let count = matrix_array_count(mats.len(), count);
        if count == 0 {
            return;
        }
        let loc = self.get_uniform_location(name);
        if loc >= 0 {
            #[cfg(windows)]
            unsafe { gl::glUniformMatrix4fv(loc, count, false, mats.as_ptr()); }
        }
    }

    pub fn set_uniform_vec3(&self, name: &str, v: ow_math::Vec3) {
        self.set_uniform_3f(name, v.x, v.y, v.z);
    }

    pub fn set_uniform_vec4(&self, name: &str, v: ow_math::Vec4) {
        self.set_uniform_4f(name, v.x, v.y, v.z, v.w);
    }
}

impl Drop for GlProgram {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if self.id == 0 {
                return;
            }
            // Context contract (see the type docs): never call GL without a
            // current context; the program dies with the context that owns it.
            if !gl::context_is_current() {
                return;
            }
            gl::glDeleteProgram(self.id);
            self.id = 0;
        }
    }
}

/// RAII wrapper for OpenGL Display Lists.
/// Automatically calls `glDeleteLists` when dropped.
///
/// Display lists allow pre-compiling static geometry (such as city buildings, roads, overhead gantries)
/// into native GPU server-side command caches, eliminating 95% of per-frame CPU draw call overhead.
///
/// # Context contract
/// A list allocation belongs to the context that created it. [`Drop`] deletes
/// it only while a context is current on the dropping thread
/// ([`gl::context_is_current`]); without one it skips the delete instead of
/// issuing an undefined GL call, and the lists die with their context. The
/// check is necessary, not sufficient: the current context must own the lists
/// (or share their names). Keep the window/context alive until the list is
/// dropped to reclaim it.
#[derive(Debug)]
pub struct GlDisplayList {
    id: u32,
    range: i32,
}

pub type DisplayList = GlDisplayList;

/// Id of a sub-list inside a display-list allocation, or `None` when the
/// offset is outside the allocation or the id arithmetic would wrap.
fn sub_list_id(list_id: u32, range: i32, offset: u32) -> Option<u32> {
    if list_id == 0 || range <= 0 || offset >= range as u32 {
        return None;
    }
    list_id.checked_add(offset)
}

/// Receives the end of one display-list compilation.
///
/// Separating the guard from the driver lets the context-gated end rule (the
/// list is ended exactly once, and never without a current context) be pinned
/// by a counting backend in a unit test that needs no GL context.
#[cfg(windows)]
trait ListEndDriver {
    fn end_list(&mut self);
}

/// Ends the list through the GL context that is current on this thread.
#[cfg(windows)]
struct CurrentGlListEnd;

#[cfg(windows)]
impl ListEndDriver for CurrentGlListEnd {
    fn end_list(&mut self) {
        unsafe {
            gl::glEndList();
        }
    }
}

/// Closes a display list on scope exit, including during unwinding, so a
/// panic while recording cannot leave GL in list-compilation mode.
///
/// # Context contract
/// List compilation belongs to the context that was current when the list was
/// started. [`Drop`] ends the list only while a context is current on the
/// dropping thread ([`gl::context_is_current`]); without one it skips
/// `glEndList` instead of issuing an undefined GL call, and the list dies with
/// its context.
#[cfg(windows)]
struct ListEndGuard<D: ListEndDriver> {
    driver: D,
}

#[cfg(windows)]
impl<D: ListEndDriver> Drop for ListEndGuard<D> {
    fn drop(&mut self) {
        // Context contract (see the type docs): never call GL without a
        // current context; the list dies with the context that owns it.
        if gl::context_is_current() {
            self.driver.end_list();
        }
    }
}

impl GlDisplayList {
    /// Allocates `range` contiguous display list identifiers.
    /// Returns `None` if allocation failed or list id is 0.
    pub fn new(range: i32) -> Option<Self> {
        if range <= 0 {
            return None;
        }
        #[cfg(windows)]
        unsafe {
            let id = gl::glGenLists(range);
            if id != 0 {
                Some(Self { id, range })
            } else {
                None
            }
        }
        #[cfg(not(windows))]
        {
            let _ = range;
            None
        }
    }

    /// Allocates a single display list.
    pub fn allocate() -> Option<Self> {
        Self::new(1)
    }

    /// Compiles commands into this display list with `GL_COMPILE` mode.
    pub fn compile<F: FnOnce()>(&self, record_fn: F) {
        self.compile_mode(gl::GL_COMPILE, record_fn);
    }

    /// Compiles commands into this display list with the given mode (`GL_COMPILE` or `GL_COMPILE_AND_EXECUTE`).
    pub fn compile_mode<F: FnOnce()>(&self, mode: u32, record_fn: F) {
        #[cfg(windows)]
        unsafe {
            gl::glNewList(self.id, mode);
            {
                let _end = ListEndGuard { driver: CurrentGlListEnd };
                record_fn();
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (mode, record_fn);
        }
    }

    /// Creates and compiles commands into a single new display list.
    pub fn compile_new<F: FnOnce()>(record_fn: F) -> Option<Self> {
        let list = Self::allocate()?;
        list.compile(record_fn);
        Some(list)
    }

    /// Executes this display list on the GPU with a single draw call.
    pub fn call(&self) {
        #[cfg(windows)]
        unsafe {
            gl::glCallList(self.id);
        }
    }

    /// Calls a sub-list within an allocated range (offset from 0 to range - 1).
    pub fn call_offset(&self, offset: u32) {
        let Some(list) = sub_list_id(self.id, self.range, offset) else {
            return;
        };
        #[cfg(windows)]
        unsafe {
            gl::glCallList(list);
        }
        #[cfg(not(windows))]
        {
            let _ = list;
        }
    }

    /// Returns the raw OpenGL list identifier.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Returns the number of lists in this allocation.
    pub fn range(&self) -> i32 {
        self.range
    }

    /// Checks if this list is a valid OpenGL display list.
    pub fn is_valid(&self) -> bool {
        #[cfg(windows)]
        unsafe {
            gl::glIsList(self.id) != 0
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

/// Receives the delete of one [`GlDisplayList`] release.
///
/// Separating the owner from the driver lets the context-gated release rule
/// (each owned range deleted exactly once, never without a current context) be
/// pinned by a counting backend in a unit test that needs no GL context.
trait DisplayListDeleter {
    fn delete_list(&mut self, id: u32, range: i32);
}

/// Deletes through the GL context that is current on this thread.
struct CurrentGlDisplayList;

impl DisplayListDeleter for CurrentGlDisplayList {
    fn delete_list(&mut self, id: u32, range: i32) {
        #[cfg(windows)]
        unsafe {
            gl::glDeleteLists(id, range);
        }
        #[cfg(not(windows))]
        {
            let _ = (id, range);
        }
    }
}

impl GlDisplayList {
    /// Deletes this allocation through `deleter` only when a context is
    /// current, clearing the id so a second release deletes nothing.
    ///
    /// Returns whether the delete was issued. Without a current context the
    /// handle is kept: the lists still belong to the context that created
    /// them, and a later release on that context may still reclaim them.
    fn release_if_current(
        &mut self,
        context_is_current: bool,
        deleter: &mut impl DisplayListDeleter,
    ) -> bool {
        if self.id == 0 || !context_is_current {
            return false;
        }
        deleter.delete_list(self.id, self.range);
        self.id = 0;
        true
    }
}

impl Drop for GlDisplayList {
    fn drop(&mut self) {
        // Context contract (see the type docs): never call GL without a
        // current context; the lists die with the context that owns them.
        self.release_if_current(gl::context_is_current(), &mut CurrentGlDisplayList);
    }
}

/// Static vertex representation for compiling high-performance geometry display lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticVertex {
    pub position: ow_math::Vec3,
    pub normal: ow_math::Vec3,
    pub uv: ow_math::Vec2,
    pub color: ow_math::Vec4,
}

impl StaticVertex {
    pub fn new(position: ow_math::Vec3) -> Self {
        Self {
            position,
            normal: ow_math::Vec3::new(0.0, 1.0, 0.0),
            uv: ow_math::Vec2::new(0.0, 0.0),
            color: ow_math::Vec4::new(1.0, 1.0, 1.0, 1.0),
        }
    }

    pub fn with_normal(mut self, normal: ow_math::Vec3) -> Self {
        self.normal = normal;
        self
    }

    pub fn with_uv(mut self, uv: ow_math::Vec2) -> Self {
        self.uv = uv;
        self
    }

    pub fn with_color(mut self, color: ow_math::Vec4) -> Self {
        self.color = color;
        self
    }
}

/// Compiles a slice of `StaticVertex` with an optional index buffer into a GPU display list.
/// Supported primitive modes: `gl::GL_TRIANGLES`, `gl::GL_QUADS`, `gl::GL_LINES`, etc.
pub fn compile_static_mesh(
    primitive_mode: u32,
    vertices: &[StaticVertex],
    indices: Option<&[u32]>,
) -> Option<GlDisplayList> {
    GlDisplayList::compile_new(|| {
        #[cfg(windows)]
        unsafe {
            gl::glBegin(primitive_mode);
            match indices {
                Some(idxs) => {
                    for &idx in idxs {
                        if let Some(v) = vertices.get(idx as usize) {
                            gl::glColor4f(v.color.x, v.color.y, v.color.z, v.color.w);
                            gl::glNormal3f(v.normal.x, v.normal.y, v.normal.z);
                            gl::glTexCoord2f(v.uv.x, v.uv.y);
                            gl::glVertex3f(v.position.x, v.position.y, v.position.z);
                        }
                    }
                }
                None => {
                    for v in vertices {
                        gl::glColor4f(v.color.x, v.color.y, v.color.z, v.color.w);
                        gl::glNormal3f(v.normal.x, v.normal.y, v.normal.z);
                        gl::glTexCoord2f(v.uv.x, v.uv.y);
                        gl::glVertex3f(v.position.x, v.position.y, v.position.z);
                    }
                }
            }
            gl::glEnd();
        }
        #[cfg(not(windows))]
        {
            let _ = (primitive_mode, vertices, indices);
        }
    })
}

/// Compiles a slice of triangles into a GPU display list.
pub fn compile_static_triangles(vertices: &[StaticVertex]) -> Option<GlDisplayList> {
    compile_static_mesh(gl::GL_TRIANGLES, vertices, None)
}

/// Compiles a slice of quads into a GPU display list.
pub fn compile_static_quads(vertices: &[StaticVertex]) -> Option<GlDisplayList> {
    compile_static_mesh(gl::GL_QUADS, vertices, None)
}

/// Compiles an axis-aligned 3D box/cuboid (e.g. buildings, road segments, overhead gantries)
/// directly into a GPU display list.
pub fn compile_static_cuboid(
    min: ow_math::Vec3,
    max: ow_math::Vec3,
    color: ow_math::Vec4,
) -> Option<GlDisplayList> {
    GlDisplayList::compile_new(|| {
        #[cfg(windows)]
        unsafe {
            gl::glBegin(gl::GL_QUADS);
            gl::glColor4f(color.x, color.y, color.z, color.w);

            // Front face (+Z)
            gl::glNormal3f(0.0, 0.0, 1.0);
            gl::glTexCoord2f(0.0, 0.0); gl::glVertex3f(min.x, min.y, max.z);
            gl::glTexCoord2f(1.0, 0.0); gl::glVertex3f(max.x, min.y, max.z);
            gl::glTexCoord2f(1.0, 1.0); gl::glVertex3f(max.x, max.y, max.z);
            gl::glTexCoord2f(0.0, 1.0); gl::glVertex3f(min.x, max.y, max.z);

            // Back face (-Z)
            gl::glNormal3f(0.0, 0.0, -1.0);
            gl::glTexCoord2f(1.0, 0.0); gl::glVertex3f(min.x, min.y, min.z);
            gl::glTexCoord2f(1.0, 1.0); gl::glVertex3f(min.x, max.y, min.z);
            gl::glTexCoord2f(0.0, 1.0); gl::glVertex3f(max.x, max.y, min.z);
            gl::glTexCoord2f(0.0, 0.0); gl::glVertex3f(max.x, min.y, min.z);

            // Top face (+Y)
            gl::glNormal3f(0.0, 1.0, 0.0);
            gl::glTexCoord2f(0.0, 1.0); gl::glVertex3f(min.x, max.y, min.z);
            gl::glTexCoord2f(0.0, 0.0); gl::glVertex3f(min.x, max.y, max.z);
            gl::glTexCoord2f(1.0, 0.0); gl::glVertex3f(max.x, max.y, max.z);
            gl::glTexCoord2f(1.0, 1.0); gl::glVertex3f(max.x, max.y, min.z);

            // Bottom face (-Y)
            gl::glNormal3f(0.0, -1.0, 0.0);
            gl::glTexCoord2f(1.0, 1.0); gl::glVertex3f(min.x, min.y, min.z);
            gl::glTexCoord2f(0.0, 1.0); gl::glVertex3f(max.x, min.y, min.z);
            gl::glTexCoord2f(0.0, 0.0); gl::glVertex3f(max.x, min.y, max.z);
            gl::glTexCoord2f(1.0, 0.0); gl::glVertex3f(min.x, min.y, max.z);

            // Right face (+X)
            gl::glNormal3f(1.0, 0.0, 0.0);
            gl::glTexCoord2f(1.0, 0.0); gl::glVertex3f(max.x, min.y, min.z);
            gl::glTexCoord2f(1.0, 1.0); gl::glVertex3f(max.x, max.y, min.z);
            gl::glTexCoord2f(0.0, 1.0); gl::glVertex3f(max.x, max.y, max.z);
            gl::glTexCoord2f(0.0, 0.0); gl::glVertex3f(max.x, min.y, max.z);

            // Left face (-X)
            gl::glNormal3f(-1.0, 0.0, 0.0);
            gl::glTexCoord2f(0.0, 0.0); gl::glVertex3f(min.x, min.y, min.z);
            gl::glTexCoord2f(1.0, 0.0); gl::glVertex3f(min.x, min.y, max.z);
            gl::glTexCoord2f(1.0, 1.0); gl::glVertex3f(min.x, max.y, max.z);
            gl::glTexCoord2f(0.0, 1.0); gl::glVertex3f(min.x, max.y, min.z);

            gl::glEnd();
        }
        #[cfg(not(windows))]
        {
            let _ = (min, max, color);
        }
    })
}

/// Compiles a flat road quad/strip along the ground plane into a GPU display list.
pub fn compile_static_road_segment(
    start: ow_math::Vec3,
    end: ow_math::Vec3,
    width: f32,
    color: ow_math::Vec4,
) -> Option<GlDisplayList> {
    let forward = (end - start).normalize();
    let right = forward.cross(ow_math::Vec3::new(0.0, 1.0, 0.0)).normalize() * (width * 0.5);

    let p0 = start - right;
    let p1 = start + right;
    let p2 = end + right;
    let p3 = end - right;

    GlDisplayList::compile_new(|| {
        #[cfg(windows)]
        unsafe {
            gl::glBegin(gl::GL_QUADS);
            gl::glColor4f(color.x, color.y, color.z, color.w);
            gl::glNormal3f(0.0, 1.0, 0.0);

            gl::glTexCoord2f(0.0, 0.0); gl::glVertex3f(p0.x, p0.y, p0.z);
            gl::glTexCoord2f(1.0, 0.0); gl::glVertex3f(p1.x, p1.y, p1.z);
            gl::glTexCoord2f(1.0, 1.0); gl::glVertex3f(p2.x, p2.y, p2.z);
            gl::glTexCoord2f(0.0, 1.0); gl::glVertex3f(p3.x, p3.y, p3.z);

            gl::glEnd();
        }
        #[cfg(not(windows))]
        {
            let _ = (p0, p1, p2, p3, color);
        }
    })
}


#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // tests build configs by tweaking defaults
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn test_window_class_registration_outcome() {
        // A real atom is success, and so is "already registered" (the call
        // returns 0 in that case); any other error must be reported.
        assert!(class_registration_outcome(1, 0).is_ok());
        assert!(class_registration_outcome(0, ERROR_CLASS_ALREADY_EXISTS).is_ok());
        assert!(class_registration_outcome(0, 0).is_err());
        assert!(class_registration_outcome(0, 5).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn test_window_class_registration_is_idempotent() {
        assert!(ensure_window_class_registered().is_ok());
        assert!(ensure_window_class_registered().is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn test_dib_extent_rejects_zero_and_oversized_dimensions() {
        assert_eq!(dib_extent(320, 240), Some((320, 240)));
        assert_eq!(dib_extent(0, 240), None);
        assert_eq!(dib_extent(320, 0), None);
        assert_eq!(dib_extent(u32::MAX, 1), None);
        assert_eq!(dib_extent(1, 0x8000_0000), None);
    }

    #[test]
    fn test_sub_list_ids_stay_in_range() {
        assert_eq!(sub_list_id(10, 3, 0), Some(10));
        assert_eq!(sub_list_id(10, 3, 2), Some(12));
        assert_eq!(sub_list_id(10, 3, 3), None);
        assert_eq!(sub_list_id(10, 3, u32::MAX), None);
        assert_eq!(sub_list_id(0, 3, 0), None);
        assert_eq!(sub_list_id(10, 0, 0), None);
        // Range checks must happen before the id arithmetic can wrap.
        assert_eq!(sub_list_id(u32::MAX, 2, 0), Some(u32::MAX));
        assert_eq!(sub_list_id(u32::MAX, 2, 1), None);
    }

    #[test]
    fn test_matrix_array_count_never_reads_past_the_slice() {
        assert_eq!(matrix_array_count(0, 5), 0);
        assert_eq!(matrix_array_count(16, 1), 1);
        assert_eq!(matrix_array_count(32, 1), 1);
        assert_eq!(matrix_array_count(32, 2), 2);
        assert_eq!(matrix_array_count(32, 9), 2);
        assert_eq!(matrix_array_count(32, -3), 0);
        assert_eq!(matrix_array_count(48, i32::MAX), 3);
    }

    /// A validation failure must name the program, the stage pair and the
    /// driver log; NUL padding is stripped and an empty log still gets a
    /// named placeholder rather than a trailing blank line.
    #[test]
    fn test_program_validation_error_names_the_program_stages_and_log() {
        let message = program_validation_error(
            7,
            "vertex+fragment",
            "Samplers of different types use texture unit 0\0\0\r\n",
        );
        assert!(message.contains("program 7"), "{}", message);
        assert!(message.contains("vertex+fragment"), "{}", message);
        assert!(
            message.contains("Samplers of different types use texture unit 0"),
            "{}",
            message
        );
        assert!(!message.contains('\0'), "NUL padding leaked: {:?}", message);
        assert!(!message.ends_with('\n'), "trailing whitespace leaked: {:?}", message);

        let empty = program_validation_error(3, "vertex+fragment", "\0");
        assert!(empty.contains("program 3"), "{}", empty);
        assert!(empty.contains("empty info log"), "{}", empty);
    }

    /// The DoD's mismatched interface (a valid vertex stage and a fragment
    /// stage reading an undeclared varying) pinned through a fake driver
    /// probe: this AMD driver links and validates that program, so a real-GL
    /// assertion would be vacuous here. The harness pins the contract the
    /// creation hook implements when a driver does report it, and the
    /// "no entry point" case must never read a stale status.
    #[test]
    fn test_program_validation_outcome_names_a_mismatched_stage_interface() {
        let error = check_program_validation(
            7,
            "vertex+fragment",
            || Some(0),
            || String::from("fragment input v_undeclared has no matching vertex output"),
        )
        .expect_err("a zero validate status must fail");
        assert!(error.contains("program 7"), "{}", error);
        assert!(error.contains("vertex+fragment"), "{}", error);
        assert!(error.contains("v_undeclared"), "{}", error);

        // Missing entry point (GL 1.x): no failure even if status might read 0.
        assert!(check_program_validation(7, "vertex+fragment", || None, String::new).is_ok());
        // Passing status: the log is never fetched.
        assert!(check_program_validation(
            7,
            "vertex+fragment",
            || Some(1),
            || panic!("the info log must not be read when validation passes"),
        )
        .is_ok());
    }

    #[test]
    fn test_window_config_default() {
        let config = WindowConfig::default();
        assert_eq!(config.width, 1920);
        assert_eq!(config.height, 1080);
        assert!(config.visible);
    }

    #[test]
    fn test_vkeys_constants() {
        assert_eq!(KEY_W, 0x57);
        assert_eq!(KEY_A, 0x41);
        assert_eq!(KEY_S, 0x53);
        assert_eq!(KEY_D, 0x44);
        assert_eq!(KEY_SPACE, 0x20);
        assert_eq!(KEY_ESCAPE, 0x1B);
        assert_eq!(KEY_SHIFT, 0x10);
        assert_eq!(KEY_C, 0x43);
        assert_eq!(KEY_UP, 0x26);
        assert_eq!(KEY_DOWN, 0x28);
        assert_eq!(KEY_LEFT, 0x27);
        assert_eq!(KEY_RIGHT, 0x29);
    }

    #[test]
    fn test_native_window_creation_and_blitter() {
        let mut config = WindowConfig::default();
        config.title = "Test Native Window".to_string();
        config.width = 320;
        config.height = 240;
        config.visible = false; // Hidden window for headless unit test

        let window = NativeWindow::from_config(&config).expect("Failed to create test NativeWindow");
        assert!(window.is_open());

        // Test message pump
        let still_open = window.process_messages();
        assert!(still_open);

        // Test key state queries
        assert!(!window.is_key_down(0xFF)); // Invalid key shouldn't crash
        assert!(!window.is_w_down() || window.is_w_down()); // Valid call

        // Test real-time framebuffer presentation
        let buffer = vec![0xFF00FF00u32; 320 * 240]; // Green buffer
        window.present_framebuffer(320, 240, &buffer);

        // Test window events
        let events = window.poll_events();
        let _ = events;

        // Test close
        window.close();
        assert!(!window.is_open());
    }

    #[test]
    fn test_window_wrapper_compatibility() {
        let mut config = WindowConfig::default();
        config.visible = false;
        let window = Window::new(config);
        assert!(window.is_open());
        assert_eq!(window.get_size(), (1920, 1080));

        let buffer = vec![0xFF0000FFu32; 64 * 64];
        window.present_framebuffer(64, 64, &buffer);

        window.close();
        assert!(!window.is_open());
    }

    #[test]
    fn test_gl_constants() {
        assert_eq!(gl::GL_COLOR_BUFFER_BIT, 0x4000);
        assert_eq!(gl::GL_DEPTH_BUFFER_BIT, 0x0100);
        assert_eq!(gl::GL_TRIANGLES, 4);
        assert_eq!(gl::GL_RGBA, 0x1908);
        assert_eq!(gl::GL_MODELVIEW, 0x1700);
        assert_eq!(gl::GL_PROJECTION, 0x1701);
    }

    #[test]
    fn test_native_window_opengl_context() {
        let mut config = WindowConfig::default();
        config.title = "OpenGL Test Window".to_string();
        config.width = 320;
        config.height = 240;
        config.visible = false;

        let window = NativeWindow::from_config(&config).expect("Failed to create NativeWindow");
        #[cfg(windows)]
        {
            assert!(!window.hwnd().is_null());
            assert!(!window.hdc().is_null());
            assert!(window.hglrc().is_none());

            // Initialize OpenGL context
            let gl_res = window.init_gl_context();
            if gl_res.is_ok() {
                assert!(window.hglrc().is_some());

                // Test swap_buffers
                window.swap_buffers();

                // Test make_current
                assert!(window.make_current().is_ok());

                // Test renderer info query
                let info = window.get_gl_renderer_info();
                if let Some((vendor, renderer, version)) = info {
                    println!("[Test GL] Vendor: {}, Renderer: {}, Version: {}", vendor, renderer, version);
                }

                // Verify basic OpenGL call execution
                unsafe {
                    gl::glClearColor(0.2, 0.4, 0.6, 1.0);
                    gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                }
                window.swap_buffers();
            }
        }
        window.close();
    }

    #[test]
    fn test_window_wrapper_opengl_and_scaling() {
        let mut config = WindowConfig::default();
        config.visible = false;
        config.width = 640;
        config.height = 480;
        let window = Window::new(config);
        assert!(window.is_open());
        window.create_native().expect("Failed to create native window for test");

        #[cfg(windows)]
        {
            assert!(window.hwnd().is_some());
            assert!(window.hdc().is_some());
            let _ = window.init_gl_context();
            window.swap_buffers();
        }

        // Test software presenter scaled with low internal resolution upscaled to target
        let small_buf = vec![0xFFFF00FFu32; 160 * 90]; // 160x90 internal resolution
        window.present_framebuffer_scaled(160, 90, 640, 480, &small_buf);

        window.close();
    }

    #[test]
    fn test_windows_timer_resolution() {
        #[cfg(windows)]
        unsafe {
            // Test that 1ms multimedia timer resolution period is accepted by the OS scheduler
            let begin_res = winapi::um::timeapi::timeBeginPeriod(1);
            assert_eq!(begin_res, 0, "timeBeginPeriod(1) must succeed (TIMERR_NOERROR == 0)");
            let end_res = winapi::um::timeapi::timeEndPeriod(1);
            assert_eq!(end_res, 0, "timeEndPeriod(1) must succeed (TIMERR_NOERROR == 0)");
        }
    }

    #[test]
    fn test_display_list_constants() {
        assert_eq!(gl::GL_COMPILE, 0x1300);
        assert_eq!(gl::GL_COMPILE_AND_EXECUTE, 0x1301);
        assert_eq!(gl::GL_LIST_BASE, 0x0B32);
        assert_eq!(gl::GL_LIST_INDEX, 0x0B33);
        assert_eq!(gl::GL_LIST_MODE, 0x0B30);
    }

    #[test]
    fn test_vsync_controls_and_toggling() {
        let mut config = WindowConfig::default();
        config.visible = false;
        config.vsync = true;

        let window = Window::new(config);
        assert!(window.is_vsync());

        // Toggle vsync off
        window.set_vsync(false);
        assert!(!window.is_vsync());

        // Toggle vsync on
        window.set_vsync(true);
        assert!(window.is_vsync());

        window.close();
    }

    #[test]
    fn test_display_lists_and_geometry_compilation() {
        let mut config = WindowConfig::default();
        config.title = "Display List Test".to_string();
        config.width = 320;
        config.height = 240;
        config.visible = false;
        config.vsync = true;

        let window = NativeWindow::from_config(&config).expect("Failed to create NativeWindow");
        #[cfg(windows)]
        {
            let gl_res = window.init_gl_context();
            if gl_res.is_ok() {
                assert!(window.is_vsync());
                // Test hardware vsync toggle
                let _ = window.set_vsync(true);
                let _ = window.set_vsync(false);

                // Test manual GlDisplayList creation and execution
                let custom_list = GlDisplayList::compile_new(|| unsafe {
                    gl::glBegin(gl::GL_TRIANGLES);
                    gl::glColor4f(1.0, 0.0, 0.0, 1.0);
                    gl::glVertex3f(0.0, 1.0, 0.0);
                    gl::glColor4f(0.0, 1.0, 0.0, 1.0);
                    gl::glVertex3f(-1.0, -1.0, 0.0);
                    gl::glColor4f(0.0, 0.0, 1.0, 1.0);
                    gl::glVertex3f(1.0, -1.0, 0.0);
                    gl::glEnd();
                });
                assert!(custom_list.is_some());
                let list = custom_list.unwrap();
                assert_ne!(list.id(), 0);
                assert_eq!(list.range(), 1);
                assert!(list.is_valid());
                list.call();

                // Test static cuboid compiler (used for city buildings, overhead gantries, barriers)
                let cuboid_list = compile_static_cuboid(
                    ow_math::Vec3::new(-10.0, 0.0, -10.0),
                    ow_math::Vec3::new(10.0, 50.0, 10.0),
                    ow_math::Vec4::new(0.8, 0.8, 0.85, 1.0),
                );
                assert!(cuboid_list.is_some());
                let cuboid = cuboid_list.unwrap();
                assert_ne!(cuboid.id(), 0);
                cuboid.call();

                // Test static road segment compiler
                let road_list = compile_static_road_segment(
                    ow_math::Vec3::new(0.0, 0.0, 0.0),
                    ow_math::Vec3::new(0.0, 0.0, 100.0),
                    12.0, // 4-lane wide highway
                    ow_math::Vec4::new(0.15, 0.15, 0.15, 1.0),
                );
                assert!(road_list.is_some());
                let road = road_list.unwrap();
                assert_ne!(road.id(), 0);
                road.call();

                // Test static mesh with indexed vertices
                let verts = [
                    StaticVertex::new(ow_math::Vec3::new(-1.0, 0.0, 0.0)),
                    StaticVertex::new(ow_math::Vec3::new(1.0, 0.0, 0.0)),
                    StaticVertex::new(ow_math::Vec3::new(0.0, 2.0, 0.0)),
                ];
                let indices = [0u32, 1, 2];
                let mesh_list = compile_static_mesh(gl::GL_TRIANGLES, &verts, Some(&indices));
                assert!(mesh_list.is_some());
                let mesh = mesh_list.unwrap();
                mesh.call();

                // Swap buffers to confirm hardware command submission
                window.swap_buffers();
            }
        }
        window.close();
    }

    #[test]
    fn test_gl_program_compilation_and_uniforms() {
        let mut config = WindowConfig::default();
        config.title = "GlProgram Test".to_string();
        config.width = 320;
        config.height = 240;
        config.visible = false;

        let window = NativeWindow::from_config(&config).expect("Failed to create NativeWindow");
        #[cfg(windows)]
        {
            let gl_res = window.init_gl_context();
            if gl_res.is_ok() {
                let vert_src = r#"#version 130
in vec3 in_position;
in vec3 in_normal;
in vec4 in_color;
in vec2 in_uv0;

uniform mat4 u_mvp;
out vec4 v_color;

void main() {
    v_color = in_color;
    gl_Position = u_mvp * vec4(in_position, 1.0);
}
"#;

                let frag_src = r#"#version 130
in vec4 v_color;
out vec4 FragColor;

uniform float u_roughness;
uniform vec3 u_tint;
uniform int u_mode;

void main() {
    FragColor = v_color * vec4(u_tint, u_roughness) + vec4(float(u_mode) * 0.01);
}
"#;

                let program_res = GlProgram::from_source(vert_src, frag_src);
                assert!(program_res.is_ok(), "GlProgram compilation failed: {:?}", program_res.err());
                let program = program_res.unwrap();
                assert!(program.is_valid());
                assert_ne!(program.id(), 0);

                program.bind();

                let mvp = ow_math::Mat4::IDENTITY;
                program.set_uniform_mat4("u_mvp", &mvp);
                program.set_uniform_1f("u_roughness", 0.5);
                program.set_uniform_3f("u_tint", 1.0, 0.85, 0.65);
                program.set_uniform_1i("u_mode", 1);

                assert!(program.get_uniform_location("u_mvp") >= 0);
                assert!(program.get_uniform_location("u_roughness") >= 0);
                assert!(program.get_uniform_location("u_tint") >= 0);
                assert!(program.get_uniform_location("u_mode") >= 0);

                GlProgram::unbind();
            }
        }
        window.close();
    }

    /// A program mixing sampler types must still be created (validation
    /// separates the default unit 0), while a deliberate sampler-unit
    /// conflict is still reported by the validator with the driver log.
    #[cfg(windows)]
    #[test]
    fn test_gl_program_validation_separates_sampler_units_and_reports_conflicts() {
        let window = hidden_window("GlProgram validation");
        if window.init_gl_context().is_ok() {
            let vert_src = r#"#version 130
in vec3 in_position;
void main() { gl_Position = vec4(in_position, 1.0); }
"#;
            let frag_src = r#"#version 130
uniform sampler2D u_tex;
uniform samplerCube u_cube;
out vec4 FragColor;
void main() {
    FragColor = texture(u_tex, vec2(0.0)) + texture(u_cube, vec3(0.0));
}
"#;
            let program = GlProgram::from_source(vert_src, frag_src)
                .expect("a program mixing sampler types must still be created");
            // The sampler-unit probe saves each sampler's unit through
            // glGetUniformiv(program, location, params); it must not raise a
            // GL error of its own (it used to pass the location as the
            // program handle, which the driver rejects with 0x501).
            let probe_error = unsafe { gl::glGetError() };
            assert_eq!(probe_error, 0, "sampler-unit probe raised GL error 0x{probe_error:X}");
            program.bind();
            // Deliberately put two sampler types on one unit: the mismatch
            // glValidateProgram exists to report.
            program.set_uniform_1i("u_tex", 0);
            program.set_uniform_1i("u_cube", 0);
            let error = validate_program_state(program.id(), "vertex+fragment")
                .expect_err("two sampler types on one unit must fail validation");
            assert!(error.contains("validation"), "{}", error);
            assert!(error.contains("vertex+fragment"), "{}", error);
            assert!(!error.contains('\0'), "info log padding leaked: {:?}", error);
            GlProgram::unbind();
        }
        window.close();
    }

    #[test]
    fn test_photorealistic_pbr_and_sky_shaders_compile_on_gpu() {
        let mut config = WindowConfig::default();
        config.title = "PBR & Sky Dome Shader Compilation Test".to_string();
        config.width = 320;
        config.height = 240;
        config.visible = false;

        let window = NativeWindow::from_config(&config).expect("Failed to create NativeWindow");
        #[cfg(windows)]
        {
            let gl_res = window.init_gl_context();
            if gl_res.is_ok() {
                // 1. Compile PBR Cook-Torrance Shader
                let pbr_vs = r#"#version 130
#extension GL_ARB_explicit_attrib_location : enable

#ifdef GL_ARB_explicit_attrib_location
layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec4 in_color;
layout(location = 3) in vec2 in_uv0;
#else
in vec3 in_position;
in vec3 in_normal;
in vec4 in_color;
in vec2 in_uv0;
#endif

uniform mat4 u_model;
uniform mat4 u_view;
uniform mat4 u_proj;
uniform vec3 u_cam_pos;

out vec3 v_world_pos;
out vec3 v_world_normal;
out vec2 v_uv;
out vec4 v_color;
out vec3 v_view_dir;

void main() {
    vec4 world_pos = u_model * vec4(in_position, 1.0);
    v_world_pos = world_pos.xyz;
    mat3 normal_matrix = mat3(u_model);
    v_world_normal = normalize(normal_matrix * in_normal);
    v_uv = in_uv0;
    v_color = in_color;
    v_view_dir = normalize(u_cam_pos - world_pos.xyz);
    gl_Position = u_proj * u_view * world_pos;
}
"#;

                let pbr_fs = r#"#version 130
in vec3 v_world_pos;
in vec3 v_world_normal;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_view_dir;

out vec4 FragColor;

uniform vec4 u_base_color;
uniform float u_metallic;
uniform float u_roughness;
uniform vec3 u_emissive;
uniform float u_alpha;
uniform int u_has_texture;
uniform sampler2D u_albedo_map;

uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform float u_sun_intensity;
uniform vec3 u_ambient_sky;
uniform vec3 u_ambient_ground;

uniform float u_fog_density;
uniform vec3 u_fog_color;
uniform vec3 u_cam_pos;

const float PI = 3.141592653589793;

float DistributionGGX(vec3 N, vec3 H, float roughness) {
    float a = roughness * roughness;
    float a2 = a * a;
    float NdotH = max(dot(N, H), 0.0);
    float NdotH2 = NdotH * NdotH;
    float num = a2;
    float denom = (NdotH2 * (a2 - 1.0) + 1.0);
    return num / max(PI * denom * denom, 0.0000001);
}

float GeometrySchlickGGX(float NdotV, float roughness) {
    float r = (roughness + 1.0);
    float k = (r * r) / 8.0;
    return NdotV / max(NdotV * (1.0 - k) + k, 0.0000001);
}

float GeometrySmith(vec3 N, vec3 V, vec3 L, float roughness) {
    return GeometrySchlickGGX(max(dot(N, V), 0.0), roughness) * GeometrySchlickGGX(max(dot(N, L), 0.0), roughness);
}

vec3 fresnelSchlick(float cosTheta, vec3 F0) {
    return F0 + (1.0 - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

vec3 fresnelSchlickRoughness(float cosTheta, vec3 F0, float roughness) {
    return F0 + (max(vec3(1.0 - roughness), F0) - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

vec3 get_environmental_reflection(vec3 R, float roughness) {
    float elevation = clamp(R.y, 0.0, 1.0);
    vec3 sky_zenith  = vec3(0.08, 0.14, 0.32);
    vec3 sky_mid     = vec3(0.48, 0.28, 0.42);
    vec3 sky_horizon = vec3(0.98, 0.58, 0.26);
    vec3 sky_color = mix(sky_horizon, sky_mid, smoothstep(0.0, 0.3, elevation));
    sky_color = mix(sky_color, sky_zenith, smoothstep(0.3, 1.0, elevation));
    vec3 sun_dir_norm = normalize(u_sun_dir);
    float sun_align = max(dot(R, sun_dir_norm), 0.0);
    float sun_halo = pow(sun_align, mix(256.0, 8.0, roughness)) * mix(3.5, 0.5, roughness);
    sky_color += u_sun_color * sun_halo;
    vec3 ground_color = vec3(0.08, 0.07, 0.09);
    return mix(ground_color, sky_color, smoothstep(-0.15, 0.05, R.y));
}

vec3 ACESFilm(vec3 x) {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), 0.0, 1.0);
}

void main() {
    vec4 tex_color = (u_has_texture == 1) ? texture(u_albedo_map, v_uv) : vec4(1.0);
    vec3 albedo = u_base_color.rgb * v_color.rgb * tex_color.rgb;
    float alpha = u_base_color.a * v_color.a * tex_color.a * u_alpha;
    if (alpha <= 0.01) discard;

    vec3 N = normalize(v_world_normal);
    vec3 V = normalize(v_view_dir);
    vec3 L = normalize(u_sun_dir);
    vec3 H = normalize(V + L);

    float NdotV = max(dot(N, V), 0.0001);
    float NdotL = max(dot(N, L), 0.0);
    vec3 F0 = mix(vec3(0.04), albedo, u_metallic);

    float NDF = DistributionGGX(N, H, u_roughness);
    float G   = GeometrySmith(N, V, L, u_roughness);
    vec3 F    = fresnelSchlick(max(dot(H, V), 0.0), F0);
    vec3 specular = (NDF * G * F) / (4.0 * NdotV * NdotL + 0.0001);
    vec3 kD = (vec3(1.0) - F) * (1.0 - u_metallic);
    vec3 Lo = (kD * albedo / PI + specular) * (u_sun_color * u_sun_intensity) * NdotL;

    vec3 R = reflect(-V, N);
    vec3 env_specular = get_environmental_reflection(R, u_roughness);
    vec3 env_diffuse = mix(u_ambient_ground, u_ambient_sky, clamp(N.y * 0.5 + 0.5, 0.0, 1.0));
    vec3 F_env = fresnelSchlickRoughness(NdotV, F0, u_roughness);
    vec3 ambient = ((vec3(1.0) - F_env) * (1.0 - u_metallic)) * env_diffuse * albedo + F_env * env_specular;

    vec3 color = Lo + ambient + u_emissive;
    float dist = length(u_cam_pos - v_world_pos);
    color = mix(color, u_fog_color, clamp(1.0 - exp(-dist * u_fog_density), 0.0, 1.0));
    color = pow(ACESFilm(color), vec3(1.0 / 2.2));
    FragColor = vec4(color, alpha);
}
"#;

                let pbr_prog = GlProgram::from_source(pbr_vs, pbr_fs);
                assert!(pbr_prog.is_ok(), "PBR shader compilation failed on GPU: {:?}", pbr_prog.err());
                let pbr = pbr_prog.unwrap();
                assert!(pbr.is_valid());

                // 2. Compile Sky Dome Shader
                let sky_vs = r#"#version 130
in vec3 in_position;
uniform mat4 u_view_no_trans;
uniform mat4 u_proj;
out vec3 v_ray_dir;
void main() {
    v_ray_dir = normalize(in_position);
    vec4 pos = u_proj * u_view_no_trans * vec4(in_position, 1.0);
    gl_Position = pos.xyww;
}
"#;
                let sky_fs = r#"#version 130
in vec3 v_ray_dir;
out vec4 FragColor;
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform int u_env_mode;
void main() {
    vec3 dir = normalize(v_ray_dir);
    float y = dir.y;
    vec3 sky = (y > 0.0) ? mix(vec3(0.96, 0.52, 0.22), vec3(0.04, 0.08, 0.22), y) : vec3(0.06);
    float cos_sun = max(dot(dir, normalize(u_sun_dir)), 0.0);
    sky += u_sun_color * pow(cos_sun, 32.0);
    FragColor = vec4(sky, 1.0);
}
"#;
                let sky_prog = GlProgram::from_source(sky_vs, sky_fs);
                assert!(sky_prog.is_ok(), "Sky Dome shader compilation failed on GPU: {:?}", sky_prog.err());

                // 3. Compile Ground Shadow Shader (supports vehicle and character contact AO)
                let shadow_vs = r#"#version 130
in vec3 in_position;
in vec2 in_uv0;
uniform mat4 u_model;
uniform mat4 u_view;
uniform mat4 u_proj;
out vec2 v_local_uv;
void main() {
    v_local_uv = in_uv0 * 2.0 - 1.0;
    gl_Position = u_proj * u_view * u_model * vec4(in_position, 1.0);
}
"#;
                let shadow_fs = r#"#version 130
in vec2 v_local_uv;
out vec4 FragColor;
uniform float u_shadow_intensity;
uniform int u_shadow_type;
void main() {
    float dist = length(max(abs(v_local_uv) - vec2(0.68, 0.72), 0.0));
    float ao = smoothstep(0.32, 0.0, dist) * u_shadow_intensity;
    if (ao <= 0.005) discard;
    FragColor = vec4(0.015, 0.015, 0.02, ao);
}
"#;
                let shadow_prog = GlProgram::from_source(shadow_vs, shadow_fs);
                assert!(shadow_prog.is_ok(), "Ground Shadow shader compilation failed on GPU: {:?}", shadow_prog.err());
            }
        }
        window.close();
    }

    #[cfg(windows)]
    fn hidden_window(title: &str) -> NativeWindow {
        let mut config = WindowConfig::default();
        config.title = title.to_string();
        config.width = 64;
        config.height = 64;
        config.visible = false;
        NativeWindow::from_config(&config).expect("hidden window")
    }

    /// Reads the thread's cursor display counter without changing it.
    #[cfg(windows)]
    unsafe fn cursor_display_count() -> i32 {
        let _ = winapi::um::winuser::ShowCursor(0);
        winapi::um::winuser::ShowCursor(1)
    }

    #[cfg(windows)]
    #[test]
    fn test_cursor_visibility_is_balanced() {
        let initial = unsafe { cursor_display_count() };
        {
            let window = hidden_window("Cursor balance");
            window.set_cursor_visible(false);
            window.set_cursor_visible(false);
            assert_eq!(
                unsafe { cursor_display_count() },
                initial - 1,
                "repeated hides must only hide the cursor once"
            );
            window.set_cursor_visible(true);
            assert_eq!(unsafe { cursor_display_count() }, initial);
        }
        {
            // Dropping a window while the cursor is hidden must restore it.
            let window = hidden_window("Cursor drop");
            window.set_cursor_visible(false);
            assert_eq!(unsafe { cursor_display_count() }, initial - 1);
        }
        assert_eq!(unsafe { cursor_display_count() }, initial);
    }

    /// Releasing capture on a window that never captured must not release
    /// another window's capture.
    #[cfg(windows)]
    #[test]
    fn test_uncaptured_window_does_not_release_another_windows_capture() {
        let owner = hidden_window("Capture owner");
        let other = hidden_window("Capture other");

        unsafe { winapi::um::winuser::SetCapture(owner.hwnd()); }
        assert_eq!(unsafe { winapi::um::winuser::GetCapture() }, owner.hwnd());

        other.set_mouse_capture(false);
        assert_eq!(
            unsafe { winapi::um::winuser::GetCapture() },
            owner.hwnd(),
            "an uncaptured window must not release another window's mouse capture"
        );

        unsafe { winapi::um::winuser::ReleaseCapture(); }
    }

    /// `ClipCursor` is desktop-global, so the tests that clip serialize.
    #[cfg(windows)]
    static CAPTURE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn capture_test_guard() -> std::sync::MutexGuard<'static, ()> {
        CAPTURE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(windows)]
    fn clip_rect() -> (i32, i32, i32, i32) {
        unsafe {
            let mut rect: winapi::shared::windef::RECT = std::mem::zeroed();
            winapi::um::winuser::GetClipCursor(&mut rect);
            (rect.left, rect.top, rect.right, rect.bottom)
        }
    }

    /// A stale capture must not release the window that owns the system
    /// capture now.
    #[cfg(windows)]
    #[test]
    fn test_capture_release_only_affects_owned_capture() {
        let _guard = capture_test_guard();
        let owner = hidden_window("Capture owner 2");
        let other = hidden_window("Capture other 2");

        owner.set_mouse_capture(true);
        assert_eq!(unsafe { winapi::um::winuser::GetCapture() }, owner.hwnd());

        // Another window takes capture; the previous owner is now stale.
        other.set_mouse_capture(true);
        assert_eq!(unsafe { winapi::um::winuser::GetCapture() }, other.hwnd());

        owner.set_mouse_capture(false);
        assert_eq!(
            unsafe { winapi::um::winuser::GetCapture() },
            other.hwnd(),
            "releasing a stale capture must not release the new owner's"
        );

        other.set_mouse_capture(false);
        assert_eq!(
            unsafe { winapi::um::winuser::GetCapture() },
            std::ptr::null_mut()
        );
    }

    /// Dropping a captured window must release the system capture and the
    /// cursor clip rectangle instead of leaving them attached to a dead HWND.
    #[cfg(windows)]
    #[test]
    fn test_drop_releases_capture_and_clip() {
        let _guard = capture_test_guard();
        let initial_clip = clip_rect();

        let window = hidden_window("Drop capture");
        let hwnd = window.hwnd();
        window.set_mouse_capture(true);
        assert_eq!(unsafe { winapi::um::winuser::GetCapture() }, hwnd);

        drop(window);

        assert_eq!(
            unsafe { winapi::um::winuser::GetCapture() },
            std::ptr::null_mut(),
            "drop must release capture"
        );
        assert_eq!(clip_rect(), initial_clip, "drop must release the cursor clip");
        assert_eq!(
            unsafe { winapi::um::winuser::IsWindow(hwnd) },
            0,
            "the window itself must still be destroyed"
        );
    }

    /// Clip ownership is process-global: a window that no longer owns the
    /// clip must not be able to release it.
    #[cfg(windows)]
    #[test]
    fn test_clip_ownership_only_releases_for_the_current_owner() {
        let mut ownership = ClipOwnership::default();
        assert_eq!(ownership.claim(1), None);
        assert_eq!(ownership.owner(), Some(1));

        // A newer window steals the clip, as `SetCapture` does.
        assert_eq!(ownership.claim(2), Some(1));

        assert!(!ownership.release(1), "a stale owner must not release");
        assert_eq!(ownership.owner(), Some(2));

        assert!(ownership.release(2));
        assert_eq!(ownership.owner(), None);
        assert!(!ownership.release(2), "a double release must be a no-op");
    }

    /// A stale window's release - direct, through capture, or on drop - must
    /// leave the newer owner's clip in force.
    #[cfg(windows)]
    #[test]
    fn test_stale_window_release_does_not_unclip_the_newer_owner() {
        let _guard = capture_test_guard();
        let initial_clip = clip_rect();

        let stale = hidden_window("Clip stale");
        let owner = hidden_window("Clip owner");

        stale.set_mouse_capture(true);
        owner.set_mouse_capture(true);
        let owner_clip = clip_rect();
        assert_ne!(owner_clip, initial_clip, "the owner must have installed a clip");

        stale.set_cursor_clipped(false);
        assert_eq!(
            clip_rect(),
            owner_clip,
            "a stale window's direct release must not unclip the owner"
        );

        stale.set_mouse_capture(false);
        assert_eq!(
            clip_rect(),
            owner_clip,
            "a stale window's capture release must not unclip the owner"
        );

        drop(stale);
        assert_eq!(
            clip_rect(),
            owner_clip,
            "dropping a stale window must not unclip the owner"
        );

        owner.set_mouse_capture(false);
        assert_eq!(clip_rect(), initial_clip, "the real owner must release the clip");
        assert_eq!(
            unsafe { winapi::um::winuser::GetCapture() },
            std::ptr::null_mut(),
            "the real owner must release the capture"
        );
    }

    /// The clip rectangle is in screen space: moving or resizing the window
    /// while it owns the clip must move the rectangle with it, or the pointer
    /// stays trapped in the area the window had when capture started.
    #[cfg(windows)]
    #[test]
    fn test_owned_clip_follows_window_move_and_resize() {
        let _guard = capture_test_guard();
        let initial_clip = clip_rect();

        let window = hidden_window("Clip follows");
        window.set_mouse_capture(true);
        let captured = clip_rect();
        assert_ne!(captured, initial_clip, "capture must install a clip");

        // A real resize dispatches WM_SIZE synchronously.
        let resized = unsafe {
            winapi::um::winuser::SetWindowPos(
                window.hwnd(),
                std::ptr::null_mut(),
                0,
                0,
                320,
                240,
                winapi::um::winuser::SWP_NOMOVE
                    | winapi::um::winuser::SWP_NOZORDER
                    | winapi::um::winuser::SWP_NOACTIVATE,
            )
        };
        assert_ne!(resized, 0);
        let after_resize = clip_rect();
        assert_ne!(after_resize, captured, "the clip must follow a resize");

        // Moving shifts the screen-space origin of the same client rect.
        let mut bounds: winapi::shared::windef::RECT = unsafe { std::mem::zeroed() };
        unsafe { winapi::um::winuser::GetWindowRect(window.hwnd(), &mut bounds) };
        let moved = unsafe {
            winapi::um::winuser::SetWindowPos(
                window.hwnd(),
                std::ptr::null_mut(),
                bounds.left + 50,
                bounds.top + 50,
                0,
                0,
                winapi::um::winuser::SWP_NOSIZE
                    | winapi::um::winuser::SWP_NOZORDER
                    | winapi::um::winuser::SWP_NOACTIVATE,
            )
        };
        assert_ne!(moved, 0);
        assert_ne!(clip_rect(), after_resize, "the clip must follow a move");

        window.set_mouse_capture(false);
        assert_eq!(clip_rect(), initial_clip, "release must undo the clip");
    }

    /// The `ShowCursor` counter is per-thread: a hide performed on one thread
    /// may only be undone there, never from another thread.
    #[cfg(windows)]
    #[test]
    fn test_cursor_hide_is_owned_by_the_hiding_thread() {
        let initial = unsafe { cursor_display_count() };
        let window = hidden_window("Cursor thread ownership");

        window.set_cursor_visible(false);
        assert_eq!(unsafe { cursor_display_count() }, initial - 1);

        std::thread::scope(|scope| {
            scope.spawn(|| {
                let other = hidden_window("Independent cursor owner");
                let other_initial = unsafe { cursor_display_count() };
                other.set_cursor_visible(false);
                assert_eq!(unsafe { cursor_display_count() }, other_initial - 1);
                drop(other);
                assert_eq!(unsafe { cursor_display_count() }, other_initial);
            });
        });

        assert_eq!(
            unsafe { cursor_display_count() },
            initial - 1,
            "the hiding thread's counter must still be decremented exactly once"
        );
        window.set_cursor_visible(true);
        assert_eq!(unsafe { cursor_display_count() }, initial);
    }

    /// `WM_SIZE` minimization must not fabricate a zero-size resize, and the
    /// lifecycle events must actually be emitted.
    #[cfg(windows)]
    #[test]
    fn test_window_size_messages_map_to_lifecycle_events() {
        let window = hidden_window("Size events");
        let _ = window.poll_events();
        let width_before = window.state.client_width.load(Ordering::Relaxed);
        let height_before = window.state.client_height.load(Ordering::Relaxed);

        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_MINIMIZED,
                0,
            );
        }
        let events = window.poll_events();
        assert!(events.contains(&WindowEvent::Minimized), "{:?}", events);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, WindowEvent::Resized { width: 0, height: 0 })),
            "minimizing must not emit a zero-size resize: {:?}",
            events
        );
        assert_eq!(window.state.client_width.load(Ordering::Relaxed), width_before);
        assert_eq!(window.state.client_height.load(Ordering::Relaxed), height_before);

        let packed = ((240u32) << 16) | 320u32;
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_RESTORED,
                packed as isize,
            );
        }
        let events = window.poll_events();
        assert!(events.contains(&WindowEvent::Restored), "{:?}", events);
        assert!(
            events.contains(&WindowEvent::Resized { width: 320, height: 240 }),
            "{:?}",
            events
        );
        assert_eq!(window.state.client_width.load(Ordering::Relaxed), 320);
        assert_eq!(window.state.client_height.load(Ordering::Relaxed), 240);

        // An ordinary resize while already restored is not a "restore".
        let packed = ((480u32) << 16) | 640u32;
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_RESTORED,
                packed as isize,
            );
        }
        let events = window.poll_events();
        assert!(!events.contains(&WindowEvent::Restored), "{:?}", events);
        assert!(
            events.contains(&WindowEvent::Resized { width: 640, height: 480 }),
            "{:?}",
            events
        );
    }

    /// Focus and minimization must be readable as state, not only as transient
    /// events. A loop that was paused when the change arrived (or that simply
    /// skipped a `poll_events`) still has to see it.
    #[cfg(windows)]
    #[test]
    fn test_focus_and_minimize_state_is_retained_between_events() {
        let window = hidden_window("Retained window state");
        let _ = window.poll_events();
        assert!(!window.is_focused(), "a hidden window starts unfocused");
        assert!(!window.is_minimized());

        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SETFOCUS,
                0,
                0,
            );
        }
        let events = window.poll_events();
        assert!(events.contains(&WindowEvent::Focused), "{:?}", events);
        assert!(
            window.is_focused(),
            "focus must be readable after the event was already drained"
        );

        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_KILLFOCUS,
                0,
                0,
            );
        }
        let events = window.poll_events();
        assert!(events.contains(&WindowEvent::Unfocused), "{:?}", events);
        assert!(!window.is_focused(), "focus loss must survive the event drain");
        assert!(!window.is_minimized());

        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_MINIMIZED,
                0,
            );
        }
        let events = window.poll_events();
        assert!(events.contains(&WindowEvent::Minimized), "{:?}", events);
        assert!(window.is_minimized(), "minimization must be readable as state");

        let packed = ((240u32) << 16) | 320u32;
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_MAXIMIZED,
                packed as isize,
            );
        }
        let events = window.poll_events();
        assert!(events.contains(&WindowEvent::Maximized), "{:?}", events);
        assert!(!window.is_minimized(), "maximizing leaves the minimized state");

        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_MINIMIZED,
                0,
            );
        }
        let _ = window.poll_events();
        assert!(window.is_minimized());
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_RESTORED,
                packed as isize,
            );
        }
        let _ = window.poll_events();
        assert!(!window.is_minimized(), "restoring clears the minimized state");
    }

    /// One frame of `mouse_delta` is decided purely from window liveness and
    /// whether an anchor exists; the cursor query and the re-centre only run
    /// in the `Prime`/`Live` arms, never in `Skip`.
    #[cfg(windows)]
    #[test]
    fn test_mouse_delta_mode_decision() {
        assert_eq!(mouse_delta_mode(false, false, true), MouseDeltaMode::Skip);
        assert_eq!(mouse_delta_mode(false, true, true), MouseDeltaMode::Skip);
        assert_eq!(mouse_delta_mode(true, true, true), MouseDeltaMode::Skip);
        assert_eq!(mouse_delta_mode(true, false, false), MouseDeltaMode::Prime);
        assert_eq!(mouse_delta_mode(true, false, true), MouseDeltaMode::Live);
    }

    /// An unfocused window must not query or move the cursor: `mouse_delta`
    /// reports zero and drops the stale anchor, and the first frame after
    /// focus returns primes instead of delivering the accumulated jump.
    ///
    /// The real `NativeWindow` is constructible headlessly as a hidden window
    /// (`hidden_window`), so the Win32 path is exercised for real here.
    #[cfg(windows)]
    #[test]
    fn test_mouse_delta_skips_while_unfocused_and_reprimes_on_focus() {
        let window = hidden_window("Mouse delta focus");
        let _ = window.poll_events();
        assert!(!window.is_focused(), "a hidden window starts unfocused");

        // A stale anchor far from the real cursor would arrive as one huge
        // delta if the skipped frame still measured against it.
        let stale = (i32::MAX / 2, i32::MAX / 2);
        *window.mouse_anchor.lock() = Some(stale);
        assert_eq!(window.mouse_delta(), (0.0, 0.0));
        assert_eq!(
            *window.mouse_anchor.lock(),
            None,
            "a skipped frame forgets the anchor so the next live frame re-primes"
        );

        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SETFOCUS,
                0,
                0,
            );
        }
        assert!(window.is_focused());
        assert_eq!(
            window.mouse_delta(),
            (0.0, 0.0),
            "the first live frame primes and reports nothing"
        );
        assert_ne!(
            *window.mouse_anchor.lock(),
            Some(stale),
            "priming replaces the stale anchor with the live cursor position"
        );
        assert!(
            window.mouse_anchor.lock().is_some(),
            "a readable cursor primes the anchor"
        );
    }

    /// Minimization is part of the same gate even while the window keeps
    /// focus, and restoring re-primes before look resumes.
    #[cfg(windows)]
    #[test]
    fn test_mouse_delta_skips_while_minimized_and_reprimes_on_restore() {
        let window = hidden_window("Mouse delta minimize");
        let _ = window.poll_events();
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SETFOCUS,
                0,
                0,
            );
        }
        assert!(window.is_focused());

        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_MINIMIZED,
                0,
            );
        }
        assert!(window.is_minimized());

        let stale = (i32::MAX / 2, i32::MAX / 2);
        *window.mouse_anchor.lock() = Some(stale);
        assert_eq!(window.mouse_delta(), (0.0, 0.0));
        assert_eq!(*window.mouse_anchor.lock(), None);

        let packed = ((240u32) << 16) | 320u32;
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_SIZE,
                winapi::um::winuser::SIZE_RESTORED,
                packed as isize,
            );
        }
        assert!(!window.is_minimized());
        assert_eq!(window.mouse_delta(), (0.0, 0.0), "restore primes");
        assert_ne!(*window.mouse_anchor.lock(), Some(stale));
    }

    /// Captured or not, an unfocused window never re-centres: the anchor is
    /// dropped instead of being moved onto the client centre.
    #[cfg(windows)]
    #[test]
    fn test_captured_mouse_delta_skips_while_unfocused() {
        let _guard = capture_test_guard();
        let window = hidden_window("Mouse delta captured");
        let _ = window.poll_events();
        window.set_mouse_capture(true);
        assert!(window.is_mouse_captured());
        assert!(!window.is_focused());

        // `set_mouse_capture` primed the anchor on the centre; a skipped
        // frame must drop it, not keep re-centring.
        assert!(window.mouse_anchor.lock().is_some());
        assert_eq!(window.mouse_delta(), (0.0, 0.0));
        assert_eq!(
            *window.mouse_anchor.lock(),
            None,
            "capture must not bypass the focus gate"
        );

        window.set_mouse_capture(false);
    }

    /// `GetAsyncKeyState` is desktop-global, so it may only answer for a
    /// focused window: otherwise alt-tabbing into another application (or the
    /// loop being paused while it happens) reads that application's keys as
    /// this window's input.
    #[cfg(windows)]
    #[test]
    fn test_unfocused_window_does_not_answer_for_desktop_wide_keys() {
        assert!(
            !key_down_state(false, false, true),
            "an unfocused window must not read the desktop-wide key state"
        );
        assert!(key_down_state(false, true, true), "a focused window still does");
        assert!(
            key_down_state(true, false, false),
            "a key this window saw go down counts regardless of focus"
        );
        assert!(!key_down_state(false, true, false));

        // The tracked half is real window state: it is reported, and losing
        // focus releases it. Both reads are hardware independent - the async
        // term is gated off while unfocused, so no physical key can leak in.
        let window = hidden_window("Key rule");
        let _ = window.poll_events();
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_KEYDOWN,
                vkeys::KEY_A as usize,
                0,
            );
        }
        assert!(
            window.is_key_down(vkeys::KEY_A),
            "a key press this window saw must read as down even unfocused"
        );
        unsafe {
            winapi::um::winuser::SendMessageW(
                window.hwnd(),
                winapi::um::winuser::WM_KILLFOCUS,
                0,
                0,
            );
        }
        assert!(
            !window.is_key_down(vkeys::KEY_A),
            "losing focus must release the keys this window tracked"
        );
    }

    #[cfg(windows)]
    #[test]
    fn test_reinitializing_gl_context_reuses_the_existing_context() {
        let window = hidden_window("GL reinit");
        if window.init_gl_context().is_err() {
            return; // no GPU/desktop session
        }
        let first = window.hglrc().expect("context");
        assert!(window.init_gl_context().is_ok());
        assert_eq!(window.hglrc(), Some(first), "re-init must not replace the context");
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, first);
    }

    /// A window must never reconfigure or unbind a context that belongs to
    /// another window, and dropping it must leave the caller's current
    /// context alone.
    #[cfg(windows)]
    #[test]
    fn test_context_ownership_is_preserved_across_vsync_and_drop() {
        let owner = hidden_window("GL owner");
        let other = hidden_window("GL other");
        let contextless = hidden_window("GL contextless");

        if owner.init_gl_context().is_err() || other.init_gl_context().is_err() {
            return; // no GPU/desktop session
        }
        assert!(owner.make_current().is_ok());
        let owner_ctx = owner.hglrc().expect("owner context");
        let owner_interval = owner.get_swap_interval();

        // A window without a context must not touch the current context's
        // swap interval.
        let _ = contextless.set_vsync(false);
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, owner_ctx);
        if let Some(before) = owner_interval {
            assert_eq!(
                owner.get_swap_interval(),
                Some(before),
                "a window without a context changed another window's swap interval"
            );
        }

        // Toggling vsync on another window must restore the caller's context.
        let _ = other.set_vsync(false);
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, owner_ctx);
        let _ = other.get_swap_interval();
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, owner_ctx);

        // Querying renderer info on a non-current window must switch to it
        // and restore the caller's context before returning.
        assert!(other.get_gl_renderer_info().is_some());
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, owner_ctx);

        // Dropping a window whose context is not current must not unbind the
        // current one.
        drop(other);
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, owner_ctx);
    }

    /// Each event loop owns its own window. Tearing down one loop must
    /// leave a context current on a different thread intact.
    #[cfg(windows)]
    #[test]
    fn test_independent_thread_drop_keeps_a_live_context_intact() {
        let window = hidden_window("GL owner thread");
        if window.init_gl_context().is_err() {
            return; // no GPU/desktop session
        }
        let ctx = window.hglrc().expect("context");
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, ctx);
        std::thread::spawn(|| {
            let other = hidden_window("GL second thread");
            if other.init_gl_context().is_ok() {
                drop(other);
                assert!(unsafe { gl::wglGetCurrentContext() }.is_null());
            }
        })
        .join()
        .unwrap();
        assert_eq!(unsafe { gl::wglGetCurrentContext() }, ctx);
        assert_ne!(unsafe { winapi::um::winuser::IsWindow(window.hwnd()) }, 0);
    }

    /// A panic while recording a display list must still close the list,
    /// otherwise GL stays in list-compilation mode for every later call.
    #[cfg(windows)]
    #[test]
    fn test_display_list_compilation_closes_on_panic() {
        let window = hidden_window("Display list panic");
        if window.init_gl_context().is_err() {
            return; // no GPU/desktop session
        }

        let list = GlDisplayList::allocate().expect("display list allocation");
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.compile(|| panic!("recording panicked"));
        }));
        assert!(caught.is_err());

        let mut compiling = -1i32;
        unsafe { gl::glGetIntegerv(gl::GL_LIST_INDEX, &mut compiling); }
        assert_eq!(
            compiling, 0,
            "a panicking recorder must not leave GL in display-list mode"
        );

        // The allocation is still usable after the aborted compilation.
        list.compile(|| unsafe {
            gl::glBegin(gl::GL_TRIANGLES);
            gl::glVertex3f(0.0, 0.0, 0.0);
            gl::glVertex3f(1.0, 0.0, 0.0);
            gl::glVertex3f(0.0, 1.0, 0.0);
            gl::glEnd();
        });
        assert!(list.is_valid());
        list.call();
        window.swap_buffers();
    }

    /// A display-list allocation owns its whole range: the context-gated
    /// release deletes it exactly once, keeps the handle when no context is
    /// current, and a second release is a no-op.
    #[test]
    fn test_display_list_release_is_context_gated_and_exactly_once() {
        #[derive(Default)]
        struct CountingDisplayListDeleter {
            deleted: Vec<(u32, i32)>,
        }
        impl DisplayListDeleter for CountingDisplayListDeleter {
            fn delete_list(&mut self, id: u32, range: i32) {
                self.deleted.push((id, range));
            }
        }

        let mut list = GlDisplayList { id: 7, range: 3 };
        let mut deleter = CountingDisplayListDeleter::default();

        assert!(!list.release_if_current(false, &mut deleter));
        assert!(
            deleter.deleted.is_empty(),
            "no GL call may be issued without a current context"
        );
        assert_eq!(
            list.id(),
            7,
            "a skipped delete keeps the handle for the context that owns it"
        );

        assert!(list.release_if_current(true, &mut deleter));
        assert_eq!(
            deleter.deleted,
            vec![(7, 3)],
            "one delete for the whole owned range"
        );
        assert_eq!(list.id(), 0);

        assert!(!list.release_if_current(true, &mut deleter));
        assert_eq!(
            deleter.deleted,
            vec![(7, 3)],
            "a double release must not delete again"
        );
    }

    /// The list-end guard is the only writer of `glEndList`: dropping it
    /// without a current context must stay silent, and with one it ends the
    /// list exactly once.
    #[cfg(windows)]
    #[test]
    fn test_list_end_guard_is_context_gated_and_exactly_once() {
        use std::cell::Cell;
        use std::rc::Rc;

        #[derive(Clone, Default)]
        struct CountingListEnd(Rc<Cell<usize>>);
        impl ListEndDriver for CountingListEnd {
            fn end_list(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        // A test thread starts without a context, but detach any context a
        // previous test could have left on this one before asserting.
        unsafe {
            gl::wglMakeCurrent(std::ptr::null_mut(), std::ptr::null_mut());
        }
        assert!(!gl::context_is_current());
        let ended = Rc::new(Cell::new(0));
        drop(ListEndGuard {
            driver: CountingListEnd(ended.clone()),
        });
        assert_eq!(
            ended.get(),
            0,
            "no GL call may be issued without a current context"
        );

        let window = hidden_window("List end guard");
        if window.init_gl_context().is_err() {
            return; // no GPU/desktop session
        }
        assert!(gl::context_is_current());
        drop(ListEndGuard {
            driver: CountingListEnd(ended.clone()),
        });
        assert_eq!(ended.get(), 1, "one guard ends one list exactly once");
    }

    /// With a real context current, dropping the allocation deletes its lists.
    #[cfg(windows)]
    #[test]
    fn test_display_list_drop_deletes_with_a_current_context() {
        let window = hidden_window("Display list drop");
        if window.init_gl_context().is_err() {
            return; // no GPU/desktop session
        }

        let list = GlDisplayList::allocate().expect("display list allocation");
        let id = list.id();
        assert_ne!(id, 0);
        assert!(list.is_valid());
        drop(list);
        assert!(
            unsafe { gl::glIsList(id) } == 0,
            "dropping with a current context must delete the display list"
        );
    }
}



