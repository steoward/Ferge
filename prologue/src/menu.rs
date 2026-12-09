//! Pause / settings menu.
//!
//! The menu is a small immediate-mode state machine: [`PauseMenu::handle`]
//! consumes one frame of key state and returns an action for the app. Keeping
//! it independent of the window makes the navigation and option editing fully
//! testable without a desktop session.

use std::collections::BTreeMap;

use ow_platform::NativeWindow;

use crate::ui::{
    Easing, SettingsKind, SettingsPage, SettingsRouter, SettingsRow, SettingsSection, Tween,
};

/// The engine's pure-std action model, shared verbatim with `ow-input`.
///
/// `ferge-prologue` does not depend on `ow-input` (its input path is the
/// window-driven [`crate::input::InputState`]); including the module keeps one
/// binding model instead of a diverging copy. `action.rs` only uses `std`, so
/// it compiles unchanged in either crate.
#[path = "../../crates/input/src/action.rs"]
pub mod action;

pub use action::{Action, ActionBinding, ActionMap, Key, RebindError};

/// Seconds the pause menu takes to fade in or out.
pub const MENU_FADE_SECONDS: f32 = 0.15;

/// Default prologue bindings. Persisted settings store only overrides, so
/// this table is the source of truth for a fresh install and RESET DEFAULTS.
pub const DEFAULT_BINDINGS: &[(Action, &[Key])] = &[
    (Action::MoveForward, &[Key::W, Key::ArrowUp]),
    (Action::MoveBackward, &[Key::S, Key::ArrowDown]),
    (Action::MoveLeft, &[Key::A, Key::ArrowLeft]),
    (Action::MoveRight, &[Key::D, Key::ArrowRight]),
    (Action::Jump, &[Key::Space]),
    (Action::Sprint, &[Key::ShiftLeft, Key::ShiftRight]),
    (Action::Interact, &[Key::E]),
    (Action::Attack, &[Key::MouseLeft]),
    (Action::Aim, &[Key::MouseRight]),
    (Action::Reload, &[Key::R]),
];

/// Actions the BINDINGS row cycles through, in display order.
pub const REBINDABLE_ACTIONS: [Action; 10] = [
    Action::MoveForward,
    Action::MoveBackward,
    Action::MoveLeft,
    Action::MoveRight,
    Action::Jump,
    Action::Sprint,
    Action::Interact,
    Action::Attack,
    Action::Aim,
    Action::Reload,
];

/// Builds the default action map from [`DEFAULT_BINDINGS`].
pub fn default_action_map() -> ActionMap {
    let mut map = ActionMap::new();
    for (action, keys) in DEFAULT_BINDINGS {
        for key in *keys {
            map.bind(ActionBinding::new(*action, *key));
        }
    }
    map
}

/// Maps a logical key to the Windows virtual-key code the window polls.
///
/// `None` for keys with no window representation (gamepad buttons, which the
/// prologue input path does not poll). Codes follow the `Key` declaration
/// order for the dense letter/digit/F-key ranges.
pub fn key_vkey(key: Key) -> Option<i32> {
    let code = key.key_code();
    match code {
        0..=25 => Some(0x41 + code as i32),         // A-Z
        26..=35 => Some(0x30 + (code - 26) as i32), // 0-9
        36..=47 => Some(0x70 + (code - 36) as i32), // F1-F12
        _ => match key {
            Key::Escape => Some(0x1B),
            Key::Tab => Some(0x09),
            Key::CapsLock => Some(0x14),
            Key::ShiftLeft => Some(0xA0),
            Key::ShiftRight => Some(0xA1),
            Key::ControlLeft => Some(0xA2),
            Key::ControlRight => Some(0xA3),
            Key::AltLeft => Some(0xA4),
            Key::AltRight => Some(0xA5),
            Key::Space => Some(0x20),
            Key::Enter => Some(0x0D),
            Key::Backspace => Some(0x08),
            Key::Delete => Some(0x2E),
            Key::Insert => Some(0x2D),
            Key::Home => Some(0x24),
            Key::End => Some(0x23),
            Key::PageUp => Some(0x21),
            Key::PageDown => Some(0x22),
            Key::ArrowUp => Some(0x26),
            Key::ArrowDown => Some(0x28),
            Key::ArrowLeft => Some(0x25),
            Key::ArrowRight => Some(0x27),
            Key::MouseLeft => Some(0x01),
            Key::MouseRight => Some(0x02),
            Key::MouseMiddle => Some(0x04),
            Key::MouseButton4 => Some(0x05),
            Key::MouseButton5 => Some(0x06),
            // Gamepad keys are resolved by the gamepad backend, not the window.
            _ => None,
        },
    }
}

/// Lowest pressed key in a held-key bitmask (deterministic when several keys
/// arrive in one frame).
fn first_pressed_key(pressed: u128) -> Option<Key> {
    if pressed == 0 {
        return None;
    }
    Key::from_key_code(pressed.trailing_zeros())
}

/// Feedback for the last rebind attempt, shown on the BINDINGS row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingMessage {
    Cancelled,
    Bound { action: Action, key: Key },
    Conflict { key: Key, action: Action },
    DefaultsRestored,
}

impl BindingMessage {
    pub fn text(self) -> String {
        match self {
            BindingMessage::Cancelled => "REBIND CANCELLED".to_string(),
            BindingMessage::Bound { action, key } => {
                format!("{}: {}", action.display_name(), key.display_name())
            }
            BindingMessage::Conflict { key, action } => {
                format!("{} IS USED BY {}", key.display_name(), action.display_name())
            }
            BindingMessage::DefaultsRestored => "DEFAULTS RESTORED".to_string(),
        }
    }
}

/// Digital player input resolved through the live binding map.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ResolvedInput {
    pub forward: f32,
    pub right: f32,
    pub sprint: bool,
    pub jump: bool,
    pub interact: bool,
    pub reload: bool,
    pub attack: bool,
    pub aim: bool,
}

/// Previous held state of the edge-triggered actions, so a bound key reports
/// one press per physical press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BindingEdges {
    jump: bool,
    interact: bool,
    reload: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    None,
    Resume,
    RestartCheckpoint,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Resume,
    MasterVolume,
    Mute,
    Sensitivity,
    Restart,
    Quit,
    /// Settings-page-only toggle; never part of the main item list.
    TemporalAa,
    /// Settings-page-only toggle for the persisted Y-axis inversion.
    InvertY,
    /// Settings-page-only rebinding entry point.
    Bindings,
    /// Settings-page-only binding reset.
    ResetBindings,
}

pub const MENU_ITEMS: [MenuItem; 6] = [
    MenuItem::Resume,
    MenuItem::MasterVolume,
    MenuItem::Mute,
    MenuItem::Sensitivity,
    MenuItem::Restart,
    MenuItem::Quit,
];

impl MenuItem {
    pub fn label(self) -> &'static str {
        match self {
            MenuItem::Resume => "RESUME",
            MenuItem::MasterVolume => "MASTER VOLUME",
            MenuItem::Mute => "MUTE",
            MenuItem::Sensitivity => "MOUSE SENSITIVITY",
            MenuItem::Restart => "RESTART CHECKPOINT",
            MenuItem::Quit => "QUIT TO DESKTOP",
            MenuItem::TemporalAa => "TEMPORAL AA",
            MenuItem::InvertY => "INVERT Y",
            MenuItem::Bindings => "BINDINGS",
            MenuItem::ResetBindings => "RESET DEFAULTS",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuKeys {
    pub esc: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub enter: bool,
    pub tab: bool,
    /// Held Shift, turning Tab into the previous-page shortcut.
    pub shift: bool,
    /// Bitmask of currently held keys, indexed by [`Key::key_code`].
    ///
    /// Capture mode compares it with the previous frame to find the next key
    /// press. A bitmask keeps the snapshot `Copy` and cheap to compare.
    pub held: u128,
}

impl MenuKeys {
    pub fn read(window: &NativeWindow) -> Self {
        let mut held = 0u128;
        for code in 0..=90u32 {
            let Some(key) = Key::from_key_code(code) else {
                continue;
            };
            if let Some(vk) = key_vkey(key) {
                if window.is_key_down(vk) {
                    held |= 1u128 << code;
                }
            }
        }
        Self {
            esc: window.is_key_down(0x1B),
            up: window.is_key_down(0x26) || window.is_w_down(),
            down: window.is_key_down(0x28) || window.is_s_down(),
            left: window.is_key_down(0x25) || window.is_a_down(),
            right: window.is_key_down(0x27) || window.is_d_down(),
            enter: window.is_key_down(0x0D) || window.is_key_down(0x45),
            tab: window.is_key_down(0x09),
            shift: window.is_key_down(0x10),
            held,
        }
    }
}

pub struct PauseMenu {
    pub open: bool,
    pub selected: usize,
    pub master_volume: f32,
    pub muted: bool,
    pub sensitivity: f32,
    /// Temporal anti-aliasing toggle, mirrored into the engine settings.
    pub taa: bool,
    /// Inverted Y-axis toggle, mirrored into the engine settings.
    pub invert_y: bool,
    /// Live binding map: prologue defaults plus persisted overrides.
    bindings: ActionMap,
    /// Index into [`REBINDABLE_ACTIONS`] shown on the BINDINGS row.
    binding_action: usize,
    /// True while the next key press is captured for the selected action.
    capturing: bool,
    /// Feedback for the last rebind attempt, shown on the BINDINGS row.
    binding_message: Option<BindingMessage>,
    /// Previous held state of the edge-triggered bound actions.
    binding_edges: BindingEdges,
    prev: MenuKeys,
    dirty: bool,
    fade: Tween,
    /// Whether the multi-page settings view replaces the main item list.
    settings_open: bool,
    settings_page: usize,
    settings_selected: usize,
}

/// Cheap equality fingerprint of the pause screen's inputs.
///
/// Two menus with equal fingerprints produce equal [`PauseMenu::model`]
/// trees, so a caller can skip rebuilding and deep-comparing the retained
/// screen every frame. Float fields compare by bit pattern, so there are no
/// tolerance surprises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuFingerprint {
    open: bool,
    selected: usize,
    settings_open: bool,
    settings_page: usize,
    settings_selected: usize,
    master_volume: u32,
    muted: bool,
    sensitivity: u32,
    taa: bool,
    invert_y: bool,
    binding_action: usize,
    capturing: bool,
    binding_message: Option<BindingMessage>,
    restart_enabled: bool,
}

/// Page indices inside [`PauseMenu::settings_pages`].
const AUDIO_PAGE: usize = 0;

impl PauseMenu {
    pub fn new(master_volume: f32, muted: bool, sensitivity: f32) -> Self {
        Self {
            open: false,
            selected: 0,
            master_volume: master_volume.clamp(0.0, 1.0),
            muted,
            sensitivity: sensitivity.clamp(0.25, 3.0),
            taa: false,
            invert_y: false,
            bindings: default_action_map(),
            binding_action: 0,
            capturing: false,
            binding_message: None,
            binding_edges: BindingEdges::default(),
            prev: MenuKeys::default(),
            dirty: false,
            fade: Tween::new(0.0, 0.0, 0.0, Easing::Smoothstep),
            settings_open: false,
            settings_page: AUDIO_PAGE,
            settings_selected: 0,
        }
    }

    pub fn selected_item(&self) -> MenuItem {
        MENU_ITEMS[self.selected.min(MENU_ITEMS.len() - 1)]
    }

    /// Selects `index`, clamped to the available menu items (or settings rows
    /// while the settings view is open).
    pub fn set_selected(&mut self, index: usize) {
        if self.settings_open {
            let mut router = self.settings();
            router.set_selected(index);
            self.settings_page = router.page_index();
            self.settings_selected = router.selected();
            return;
        }
        self.selected = index.min(MENU_ITEMS.len() - 1);
    }

    /// Whether the settings pages are showing instead of the main items.
    pub fn settings_open(&self) -> bool {
        self.settings_open
    }

    /// Closes the pause menu and clears the settings view.
    ///
    /// Leaving `settings_open` set would make the next Escape press close a
    /// stale settings page instead of reopening the pause menu.
    fn close_menu(&mut self) {
        self.open = false;
        self.settings_open = false;
        self.settings_page = AUDIO_PAGE;
        self.settings_selected = 0;
        self.capturing = false;
        self.binding_message = None;
    }

    /// The settings pages, rebuilt from the live option values.
    fn settings_pages(&self) -> Vec<SettingsPage> {
        let sensitivity_fraction =
            ((self.sensitivity - 0.25) / (3.0 - 0.25)).clamp(0.0, 1.0);
        vec![
            SettingsPage {
                title: "AUDIO".to_string(),
                sections: vec![SettingsSection {
                    header: "SOUND".to_string(),
                    rows: vec![
                        SettingsRow {
                            label: "MASTER VOLUME".to_string(),
                            value: if self.muted {
                                "MUTED".to_string()
                            } else {
                                format!("{:.0}%", self.master_volume * 100.0)
                            },
                            kind: SettingsKind::Slider {
                                value: self.effective_volume(),
                            },
                        },
                        SettingsRow {
                            label: "MUTE".to_string(),
                            value: if self.muted {
                                "OFF".to_string()
                            } else {
                                "ON".to_string()
                            },
                            kind: SettingsKind::Toggle,
                        },
                        SettingsRow {
                            label: "MOUSE SENSITIVITY".to_string(),
                            value: format!("{:.2}X", self.sensitivity),
                            kind: SettingsKind::Slider {
                                value: sensitivity_fraction,
                            },
                        },
                    ],
                }],
            },
            SettingsPage {
                title: "VIDEO".to_string(),
                sections: vec![SettingsSection {
                    header: "RENDERING".to_string(),
                    rows: vec![SettingsRow {
                        label: "TEMPORAL AA".to_string(),
                        value: if self.taa {
                            "ON".to_string()
                        } else {
                            "OFF".to_string()
                        },
                        kind: SettingsKind::Toggle,
                    }],
                }],
            },
            SettingsPage {
                title: "INPUT".to_string(),
                sections: vec![
                    SettingsSection {
                        header: "MOUSE".to_string(),
                        rows: vec![
                            SettingsRow {
                                label: "MOUSE SENSITIVITY".to_string(),
                                value: format!("{:.2}X", self.sensitivity),
                                kind: SettingsKind::Slider {
                                    value: sensitivity_fraction,
                                },
                            },
                            SettingsRow {
                                label: "INVERT Y".to_string(),
                                value: if self.invert_y {
                                    "ON".to_string()
                                } else {
                                    "OFF".to_string()
                                },
                                kind: SettingsKind::Toggle,
                            },
                        ],
                    },
                    SettingsSection {
                        header: "KEY BINDINGS".to_string(),
                        rows: vec![
                            SettingsRow {
                                label: "BINDINGS".to_string(),
                                value: self.binding_row_value(),
                                kind: SettingsKind::Action,
                            },
                            SettingsRow {
                                label: "RESET DEFAULTS".to_string(),
                                value: String::new(),
                                kind: SettingsKind::Action,
                            },
                        ],
                    },
                ],
            },
            SettingsPage {
                title: "GAME".to_string(),
                sections: vec![SettingsSection {
                    header: "SESSION".to_string(),
                    rows: vec![
                        SettingsRow {
                            label: "RESTART CHECKPOINT".to_string(),
                            value: String::new(),
                            kind: SettingsKind::Action,
                        },
                        SettingsRow {
                            label: "QUIT TO DESKTOP".to_string(),
                            value: String::new(),
                            kind: SettingsKind::Action,
                        },
                    ],
                }],
            },
        ]
    }

    /// A router over the live settings pages, positioned at the current page
    /// and row. Rebuilt on demand so the rows always reflect the option values.
    pub fn settings(&self) -> SettingsRouter {
        let mut router = SettingsRouter::new(self.settings_pages());
        router.set_page(self.settings_page);
        router.set_selected(self.settings_selected);
        router
    }

    /// Menu item edited by a settings row, if the row is backed by one.
    fn settings_item(&self, router: &SettingsRouter) -> Option<MenuItem> {
        let label = router.current()?.rows().nth(router.selected())?.label.clone();
        MENU_ITEMS
            .iter()
            .copied()
            .chain([
                MenuItem::TemporalAa,
                MenuItem::InvertY,
                MenuItem::Bindings,
                MenuItem::ResetBindings,
            ])
            .find(|item| item.label() == label)
    }

    /// Advances the open/close fade; call once per frame with the frame time.
    ///
    /// The fade follows [`Self::open`] rather than the individual key paths,
    /// so every way of opening or closing the menu (Escape, Resume, Restart)
    /// gets the same transition, and a reversal continues from the current
    /// alpha instead of snapping.
    pub fn advance_fade(&mut self, dt: f32) {
        let target = if self.open { 1.0 } else { 0.0 };
        if self.fade.transition.to != target {
            self.fade.retarget(target, MENU_FADE_SECONDS);
        }
        self.fade.advance(dt);
    }

    /// Current menu opacity in 0..=1.
    pub fn fade_alpha(&self) -> f32 {
        self.fade.value()
    }

    /// True once the fade has settled on its target.
    pub fn fade_done(&self) -> bool {
        self.fade.is_done()
    }

    /// Cheap fingerprint of everything that shapes the retained pause screen.
    ///
    /// Compare it with the previous frame's value to skip rebuilding and
    /// deep-comparing the UI tree:
    /// `if menu.fingerprint(restart) != last { rebuild(); last = ...; }`
    pub fn fingerprint(&self, restart_enabled: bool) -> MenuFingerprint {
        MenuFingerprint {
            open: self.open,
            selected: self.selected,
            settings_open: self.settings_open,
            settings_page: self.settings_page,
            settings_selected: self.settings_selected,
            master_volume: self.master_volume.to_bits(),
            muted: self.muted,
            sensitivity: self.sensitivity.to_bits(),
            taa: self.taa,
            invert_y: self.invert_y,
            binding_action: self.binding_action,
            capturing: self.capturing,
            binding_message: self.binding_message,
            restart_enabled,
        }
    }

    /// Consumes one frame. Returns the action the app should perform.
    ///
    /// The main item list behaves exactly as before. Tab opens the settings
    /// pages; there Tab/Shift-Tab switch pages, Up/Down move the row cursor
    /// and Left/Right edit the row through the same option logic as the main
    /// items. Escape closes the settings view first.
    pub fn handle(&mut self, keys: MenuKeys) -> MenuAction {
        let esc = keys.esc && !self.prev.esc;
        let up = keys.up && !self.prev.up;
        let down = keys.down && !self.prev.down;
        let left = keys.left && !self.prev.left;
        let right = keys.right && !self.prev.right;
        let enter = keys.enter && !self.prev.enter;
        let tab = keys.tab && !self.prev.tab;
        let shift = keys.shift;
        let pressed = keys.held & !self.prev.held;
        self.prev = keys;

        // Capture mode swallows every key: Escape cancels, anything else is
        // the new binding. Navigation resumes on the next frame.
        if self.capturing {
            if esc {
                self.capturing = false;
                self.binding_message = Some(BindingMessage::Cancelled);
            } else if let Some(key) = first_pressed_key(pressed) {
                self.finish_capture(key);
            }
            return MenuAction::None;
        }

        if esc {
            if self.settings_open {
                self.settings_open = false;
                return MenuAction::None;
            }
            self.open = !self.open;
            if self.open {
                self.selected = 0;
                return MenuAction::None;
            }
            return MenuAction::Resume;
        }
        if !self.open {
            return MenuAction::None;
        }

        if tab {
            if self.settings_open {
                let mut router = self.settings();
                if shift {
                    router.previous_page();
                } else {
                    router.next_page();
                }
                self.settings_page = router.page_index();
                self.settings_selected = router.selected();
            } else {
                self.settings_open = true;
                self.settings_page = AUDIO_PAGE;
                self.settings_selected = 0;
            }
            return MenuAction::None;
        }

        if self.settings_open {
            if up || down {
                let mut router = self.settings();
                if up {
                    router.select_previous();
                }
                if down {
                    router.select_next();
                }
                self.settings_page = router.page_index();
                self.settings_selected = router.selected();
            }
            let item = {
                let router = self.settings();
                self.settings_item(&router)
            };
            return match item {
                Some(item) => self.edit_item(item, left, right, enter),
                None => MenuAction::None,
            };
        }

        if up {
            self.selected = (self.selected + MENU_ITEMS.len() - 1) % MENU_ITEMS.len();
        }
        if down {
            self.selected = (self.selected + 1) % MENU_ITEMS.len();
        }

        self.edit_item(self.selected_item(), left, right, enter)
    }

    /// Applies one frame of edit input to `item`.
    ///
    /// Shared by the main list and the settings pages, so a settings row edits
    /// an option exactly like its main-menu entry.
    fn edit_item(&mut self, item: MenuItem, left: bool, right: bool, enter: bool) -> MenuAction {
        match item {
            MenuItem::Resume => {
                if enter {
                    self.close_menu();
                    return MenuAction::Resume;
                }
            }
            MenuItem::MasterVolume => {
                if left || right {
                    let delta = if right { 0.05 } else { -0.05 };
                    self.master_volume = (self.master_volume + delta).clamp(0.0, 1.0);
                    self.dirty = true;
                }
                if enter {
                    self.muted = !self.muted;
                    self.dirty = true;
                }
            }
            MenuItem::Mute => {
                if enter || left || right {
                    self.muted = !self.muted;
                    self.dirty = true;
                }
            }
            MenuItem::Sensitivity => {
                if left || right {
                    let delta = if right { 0.05 } else { -0.05 };
                    self.sensitivity = (self.sensitivity + delta).clamp(0.25, 3.0);
                    self.dirty = true;
                }
            }
            MenuItem::Restart => {
                if enter {
                    self.close_menu();
                    return MenuAction::RestartCheckpoint;
                }
            }
            MenuItem::Quit => {
                if enter {
                    self.close_menu();
                    return MenuAction::Quit;
                }
            }
            MenuItem::TemporalAa => {
                if enter || left || right {
                    self.taa = !self.taa;
                    self.dirty = true;
                }
            }
            MenuItem::InvertY => {
                if enter || left || right {
                    self.invert_y = !self.invert_y;
                    self.dirty = true;
                }
            }
            MenuItem::Bindings => {
                if left || right {
                    let count = REBINDABLE_ACTIONS.len();
                    self.binding_action = if right {
                        (self.binding_action + 1) % count
                    } else {
                        (self.binding_action + count - 1) % count
                    };
                    self.binding_message = None;
                }
                if enter {
                    self.capturing = true;
                    self.binding_message = None;
                }
            }
            MenuItem::ResetBindings => {
                if enter {
                    self.bindings = default_action_map();
                    self.binding_edges = BindingEdges::default();
                    self.binding_message = Some(BindingMessage::DefaultsRestored);
                    self.dirty = true;
                }
            }
        }
        MenuAction::None
    }

    /// The current binding map.
    pub fn bindings(&self) -> &ActionMap {
        &self.bindings
    }

    /// Replaces the binding map with the defaults plus persisted overrides.
    ///
    /// Unknown action or key names are ignored by the action map, so a file
    /// from a newer build still loads its known entries.
    pub fn load_bindings(&mut self, overrides: &BTreeMap<String, String>) {
        self.bindings = default_action_map();
        self.bindings.apply_overrides(
            overrides
                .iter()
                .map(|(action, key)| (action.as_str(), key.as_str())),
        );
        self.binding_edges = BindingEdges::default();
        self.capturing = false;
        self.binding_message = None;
    }

    /// Minimal binding overrides relative to the defaults, sorted by action.
    pub fn binding_overrides(&self) -> Vec<(String, String)> {
        self.bindings.binding_overrides(&default_action_map())
    }

    /// Action currently shown on the BINDINGS row.
    fn selected_binding_action(&self) -> Action {
        REBINDABLE_ACTIONS[self.binding_action.min(REBINDABLE_ACTIONS.len() - 1)]
    }

    /// Applies a captured key to the selected action and records the outcome.
    fn finish_capture(&mut self, key: Key) {
        let action = self.selected_binding_action();
        match self.bindings.rebind_action(action, key) {
            Ok(()) => {
                self.binding_message = Some(BindingMessage::Bound { action, key });
                self.binding_edges = BindingEdges::default();
                self.dirty = true;
            }
            Err(RebindError::Conflict { action: other }) => {
                self.binding_message = Some(BindingMessage::Conflict { key, action: other });
            }
        }
        self.capturing = false;
    }

    /// Right-hand text of the BINDINGS row.
    fn binding_row_value(&self) -> String {
        if self.capturing {
            return format!(
                "PRESS KEY FOR {} - ESC CANCELS",
                self.selected_binding_action().display_name()
            );
        }
        if let Some(message) = self.binding_message {
            return message.text();
        }
        let action = self.selected_binding_action();
        let keys = self.bindings.keys_for_action(action);
        let keys = if keys.is_empty() {
            "UNBOUND".to_string()
        } else {
            keys.iter()
                .map(|key| key.display_name())
                .collect::<Vec<_>>()
                .join(" / ")
        };
        format!("{}: {}", action.display_name(), keys)
    }

    /// Digital input resolved through the live binding map.
    ///
    /// `down` reports the physical state of a key. Edge-triggered actions
    /// (jump, interact, reload) fire once per press; held actions (movement,
    /// sprint, attack, aim) follow the key.
    pub fn resolve_input(&mut self, down: impl Fn(Key) -> bool) -> ResolvedInput {
        let (forward, backward, left, right, sprint, jump_held, interact_held, reload_held, attack, aim) = {
            let held = |action: Action| {
                self.bindings
                    .keys_for_action(action)
                    .into_iter()
                    .any(&down)
            };
            (
                held(Action::MoveForward),
                held(Action::MoveBackward),
                held(Action::MoveLeft),
                held(Action::MoveRight),
                held(Action::Sprint),
                held(Action::Jump),
                held(Action::Interact),
                held(Action::Reload),
                held(Action::Attack),
                held(Action::Aim),
            )
        };

        let jump = jump_held && !self.binding_edges.jump;
        let interact = interact_held && !self.binding_edges.interact;
        let reload = reload_held && !self.binding_edges.reload;
        self.binding_edges = BindingEdges {
            jump: jump_held,
            interact: interact_held,
            reload: reload_held,
        };

        let axis = |negative: bool, positive: bool| (positive as i8 - negative as i8) as f32;
        ResolvedInput {
            forward: axis(backward, forward),
            right: axis(left, right),
            sprint,
            jump,
            interact,
            reload,
            attack,
            aim,
        }
    }

    pub fn update(&mut self, window: &NativeWindow) -> MenuAction {
        self.handle(MenuKeys::read(window))
    }

    /// True once after an option changed, so the app can persist settings.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Effective output volume (0 when muted).
    pub fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.master_volume
        }
    }

    /// Data-driven description of the menu for the retained UI layer.
    pub fn model(&self, restart_enabled: bool) -> crate::ui::MenuModel {
        use crate::ui::MenuRow;

        let rows = MENU_ITEMS
            .iter()
            .map(|item| {
                let value = match item {
                    MenuItem::MasterVolume => {
                        if self.muted {
                            "MUTED".to_string()
                        } else {
                            format!("{:.0}%", self.master_volume * 100.0)
                        }
                    }
                    MenuItem::Mute => {
                        if self.muted {
                            "OFF".to_string()
                        } else {
                            "ON".to_string()
                        }
                    }
                    MenuItem::Sensitivity => format!("{:.2}X", self.sensitivity),
                    MenuItem::Restart => {
                        if restart_enabled {
                            String::new()
                        } else {
                            "UNAVAILABLE".to_string()
                        }
                    }
                    _ => String::new(),
                };
                MenuRow {
                    label: item.label().to_string(),
                    value,
                    enabled: !matches!(item, MenuItem::Restart) || restart_enabled,
                }
            })
            .collect();

        let router = self.settings();
        crate::ui::MenuModel {
            title: "PAUSED".to_string(),
            subtitle: "PROLOGUE - LUDENDORFF 2004".to_string(),
            rows,
            selected: self.selected,
            footer: "UP/DOWN SELECT   LEFT/RIGHT ADJUST   ENTER CONFIRM   TAB SETTINGS   ESC RESUME"
                .to_string(),
            settings: if self.settings_open {
                router.current().cloned()
            } else {
                None
            },
            settings_selected: router.selected(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(esc: bool, up: bool, down: bool, left: bool, right: bool, enter: bool) -> MenuKeys {
        MenuKeys {
            esc,
            up,
            down,
            left,
            right,
            enter,
            ..MenuKeys::default()
        }
    }

    fn tab_keys(shift: bool) -> MenuKeys {
        MenuKeys {
            tab: true,
            shift,
            ..MenuKeys::default()
        }
    }

    /// One frame with `key` held (and every other key released).
    fn key_press(key: Key) -> MenuKeys {
        MenuKeys {
            held: 1u128 << key.key_code(),
            ..MenuKeys::default()
        }
    }

    /// Opens the pause menu on the INPUT settings page.
    fn open_input_page(menu: &mut PauseMenu) {
        menu.open = true;
        for _ in 0..3 {
            menu.handle(tab_keys(false));
            menu.handle(MenuKeys::default());
        }
    }

    /// Moves the settings cursor from row 0 down to `row`.
    fn select_row(menu: &mut PauseMenu, row: usize) {
        for _ in 0..row {
            menu.handle(keys(false, false, true, false, false, false));
            menu.handle(MenuKeys::default());
        }
    }

    fn press(menu: &mut PauseMenu, key: Key) {
        menu.handle(key_press(key));
        menu.handle(MenuKeys::default());
    }

    fn texts(menu: &PauseMenu, viewport: ow_math::Vec2) -> Vec<String> {
        menu.model(true)
            .tree(viewport)
            .layout(viewport)
            .into_iter()
            .filter_map(|command| match command {
                crate::ui::UiCommand::Text { text, .. }
                | crate::ui::UiCommand::TextRight { text, .. }
                | crate::ui::UiCommand::TextCentered { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn escape_toggles_and_reports_resume() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        assert_eq!(menu.handle(keys(true, false, false, false, false, false)), MenuAction::None);
        assert!(menu.open);
        assert_eq!(menu.handle(keys(false, false, false, false, false, false)), MenuAction::None);
        assert_eq!(menu.handle(keys(true, false, false, false, false, false)), MenuAction::Resume);
        assert!(!menu.open);
    }

    #[test]
    fn navigation_wraps_and_selects() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.handle(keys(false, false, true, false, false, false));
        assert_eq!(menu.selected_item(), MenuItem::MasterVolume);
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, true, false, false, false, false));
        assert_eq!(menu.selected_item(), MenuItem::Resume);
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, true, false, false, false, false));
        assert_eq!(menu.selected_item(), MenuItem::Quit);
    }

    #[test]
    fn volume_and_mute_edit_and_flag_dirty() {
        let mut menu = PauseMenu::new(0.5, false, 1.0);
        menu.open = true;
        menu.selected = 1; // volume
        menu.handle(keys(false, false, false, false, true, false));
        assert!((menu.master_volume - 0.55).abs() < 1e-5);
        assert!(menu.take_dirty());
        assert!(!menu.take_dirty());

        menu.selected = 2; // mute
        menu.handle(keys(false, false, false, false, false, true));
        assert!(menu.muted);
        assert_eq!(menu.effective_volume(), 0.0);
    }

    #[test]
    fn enter_on_resume_closes_the_menu() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        assert_eq!(
            menu.handle(keys(false, false, false, false, false, true)),
            MenuAction::Resume
        );
        assert!(!menu.open);
    }

    #[test]
    fn set_selected_clamps_to_the_menu_items() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.set_selected(2);
        assert_eq!(menu.selected, 2);
        assert_eq!(menu.selected_item(), MenuItem::Mute);

        menu.set_selected(usize::MAX);
        assert_eq!(menu.selected, MENU_ITEMS.len() - 1);
        assert_eq!(menu.selected_item(), MenuItem::Quit);

        menu.set_selected(0);
        assert_eq!(menu.selected_item(), MenuItem::Resume);
    }

    #[test]
    fn menu_fades_in_on_open_and_out_on_close() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        assert_eq!(menu.fade_alpha(), 0.0);
        assert!(menu.fade_done());

        menu.open = true;
        menu.advance_fade(MENU_FADE_SECONDS * 0.5);
        let opening = menu.fade_alpha();
        assert!(opening > 0.0 && opening < 1.0, "opening alpha {opening}");
        assert!(!menu.fade_done());

        menu.advance_fade(MENU_FADE_SECONDS);
        assert_eq!(menu.fade_alpha(), 1.0);
        assert!(menu.fade_done());

        menu.open = false;
        menu.advance_fade(MENU_FADE_SECONDS * 0.5);
        let closing = menu.fade_alpha();
        assert!(closing > 0.0 && closing < 1.0, "closing alpha {closing}");

        menu.advance_fade(MENU_FADE_SECONDS);
        assert_eq!(menu.fade_alpha(), 0.0);
        assert!(menu.fade_done());
    }

    #[test]
    fn reopening_mid_fade_reverses_from_the_current_alpha() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.advance_fade(MENU_FADE_SECONDS * 0.5);
        let before = menu.fade_alpha();

        menu.open = false;
        menu.advance_fade(MENU_FADE_SECONDS * 0.25);
        let dipped = menu.fade_alpha();
        assert!(dipped < before, "{dipped} !< {before}");

        menu.open = true;
        menu.advance_fade(MENU_FADE_SECONDS * 0.25);
        let recovered = menu.fade_alpha();
        assert!(recovered > dipped, "{recovered} !> {dipped}");
    }

    #[test]
    fn tab_opens_settings_and_wraps_pages_with_shift_tab() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;

        assert_eq!(menu.handle(tab_keys(false)), MenuAction::None);
        assert!(menu.settings_open());
        assert_eq!(menu.settings().page_index(), 0, "settings open on AUDIO");
        menu.handle(MenuKeys::default());

        menu.handle(tab_keys(false));
        assert_eq!(menu.settings().page_index(), 1, "Tab goes forward");
        menu.handle(MenuKeys::default());
        menu.handle(tab_keys(false));
        assert_eq!(menu.settings().page_index(), 2);
        menu.handle(MenuKeys::default());
        menu.handle(tab_keys(false));
        assert_eq!(menu.settings().page_index(), 3);
        menu.handle(MenuKeys::default());
        menu.handle(tab_keys(false));
        assert_eq!(menu.settings().page_index(), 0, "Tab wraps");

        menu.handle(MenuKeys::default());
        menu.handle(tab_keys(true));
        assert_eq!(menu.settings().page_index(), 3, "Shift-Tab wraps backwards");

        // Escape closes the settings view but leaves the pause menu open.
        menu.handle(MenuKeys::default());
        menu.handle(keys(true, false, false, false, false, false));
        assert!(!menu.settings_open());
        assert!(menu.open);
    }

    #[test]
    fn audio_settings_page_reflects_live_volume_and_mute() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.5, false, 1.0);
        menu.open = true;
        menu.handle(tab_keys(false));
        menu.handle(MenuKeys::default());

        let page = texts(&menu, viewport);
        for expected in ["AUDIO", "SOUND", "MASTER VOLUME", "50%", "MUTE", "ON"] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }

        // Move to the MUTE row and toggle it with Right.
        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!(menu.muted);

        let page = texts(&menu, viewport);
        for expected in ["MUTED", "OFF"] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }
    }

    #[test]
    fn video_settings_page_toggles_temporal_aa() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.handle(tab_keys(false)); // open settings on AUDIO
        menu.handle(MenuKeys::default());
        menu.handle(tab_keys(false)); // AUDIO -> VIDEO
        menu.handle(MenuKeys::default());

        let page = texts(&menu, viewport);
        for expected in ["VIDEO", "RENDERING", "TEMPORAL AA", "OFF"] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }

        let before = menu.fingerprint(true);
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!(menu.taa, "Right must toggle TAA on");
        assert!(menu.take_dirty(), "toggling TAA must flag the settings dirty");
        assert_ne!(before, menu.fingerprint(true), "fingerprint tracks TAA");

        let page = texts(&menu, viewport);
        assert!(page.iter().any(|text| text == "ON"), "missing ON: {page:?}");

        // Enter toggles it back exactly like the MUTE row.
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        assert!(!menu.taa);
    }

    #[test]
    fn input_settings_page_reflects_and_toggles_invert_y() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.invert_y = true;
        menu.open = true;
        for _ in 0..3 {
            menu.handle(tab_keys(false)); // AUDIO -> VIDEO -> INPUT
            menu.handle(MenuKeys::default());
        }

        let page = texts(&menu, viewport);
        for expected in ["INPUT", "MOUSE", "INVERT Y", "ON"] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }

        // Row 1 is INVERT Y; Right toggles it off.
        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        let before = menu.fingerprint(true);
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!(!menu.invert_y, "Right must toggle invert Y off");
        assert!(menu.take_dirty(), "toggling invert Y must flag the settings dirty");
        assert_ne!(before, menu.fingerprint(true), "fingerprint tracks invert Y");
    }

    #[test]
    fn restart_from_settings_closes_the_settings_view() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        for _ in 0..4 {
            menu.handle(tab_keys(false)); // AUDIO -> VIDEO -> INPUT -> GAME
            menu.handle(MenuKeys::default());
        }
        assert_eq!(menu.settings().page_index(), 3, "GAME page");
        assert_eq!(
            menu.handle(keys(false, false, false, false, false, true)),
            MenuAction::RestartCheckpoint
        );
        assert!(!menu.open);
        assert!(
            !menu.settings_open(),
            "restart must clear the settings view"
        );

        // The next Escape reopens the pause menu instead of being swallowed
        // by the stale settings page.
        menu.handle(MenuKeys::default());
        assert_eq!(
            menu.handle(keys(true, false, false, false, false, false)),
            MenuAction::None
        );
        assert!(menu.open);
    }

    #[test]
    fn settings_rows_edit_the_same_options_as_the_main_items() {
        let mut menu = PauseMenu::new(0.5, false, 1.0);
        menu.open = true;
        menu.handle(tab_keys(false));
        menu.handle(MenuKeys::default());

        // Row 0 is the MASTER VOLUME slider.
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!((menu.master_volume - 0.55).abs() < 1e-5);
        assert!(menu.take_dirty());
        assert_eq!(menu.selected_item(), MenuItem::Resume, "main list untouched");

        // Row 2 is the MOUSE SENSITIVITY slider.
        for _ in 0..2 {
            menu.handle(keys(false, false, true, false, false, false));
            menu.handle(MenuKeys::default());
        }
        menu.handle(keys(false, false, false, true, false, false));
        menu.handle(MenuKeys::default());
        assert!((menu.sensitivity - 0.95).abs() < 1e-5);
    }

    #[test]
    fn fingerprint_matches_equal_state_and_tracks_every_field() {
        let base_menu = PauseMenu::new(0.8, false, 1.0);
        let base = base_menu.fingerprint(true);
        assert_eq!(base, base_menu.fingerprint(true));
        assert_eq!(base, PauseMenu::new(0.8, false, 1.0).fingerprint(true));
        assert_ne!(base, base_menu.fingerprint(false), "restart availability");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        assert_ne!(base, menu.fingerprint(true), "open");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.selected = 3;
        assert_ne!(base, menu.fingerprint(true), "selected");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.settings_open = true;
        assert_ne!(base, menu.fingerprint(true), "settings_open");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.settings_page = 2;
        assert_ne!(base, menu.fingerprint(true), "settings_page");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.settings_selected = 4;
        assert_ne!(base, menu.fingerprint(true), "settings_selected");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.taa = true;
        assert_ne!(base, menu.fingerprint(true), "taa");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.invert_y = true;
        assert_ne!(base, menu.fingerprint(true), "invert_y");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.binding_action = 1;
        assert_ne!(base, menu.fingerprint(true), "binding_action");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.capturing = true;
        assert_ne!(base, menu.fingerprint(true), "capturing");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.binding_message = Some(BindingMessage::DefaultsRestored);
        assert_ne!(base, menu.fingerprint(true), "binding_message");

        assert_ne!(
            base,
            PauseMenu::new(0.9, false, 1.0).fingerprint(true),
            "master volume"
        );
        assert_ne!(
            base,
            PauseMenu::new(0.8, true, 1.0).fingerprint(true),
            "muted"
        );
        assert_ne!(
            base,
            PauseMenu::new(0.8, false, 2.0).fingerprint(true),
            "sensitivity"
        );
    }

    // -- Key bindings ------------------------------------------------------

    #[test]
    fn default_map_covers_every_rebindable_action_without_conflicts() {
        let map = default_action_map();
        for action in REBINDABLE_ACTIONS {
            assert!(
                !map.keys_for_action(action).is_empty(),
                "no default for {action:?}"
            );
        }
        assert_eq!(map.bindings_snapshot().len(), REBINDABLE_ACTIONS.len());
        for (action, keys) in map.bindings_snapshot() {
            for key in keys {
                assert_eq!(
                    map.conflicting_action(key, action),
                    None,
                    "{action:?} shares {key:?} in the defaults"
                );
            }
        }
    }

    #[test]
    fn key_vkey_covers_window_keys_and_skips_gamepad() {
        assert_eq!(key_vkey(Key::W), Some(0x57));
        assert_eq!(key_vkey(Key::Num0), Some(0x30));
        assert_eq!(key_vkey(Key::F1), Some(0x70));
        assert_eq!(key_vkey(Key::Space), Some(0x20));
        assert_eq!(key_vkey(Key::MouseLeft), Some(0x01));
        assert_eq!(key_vkey(Key::ArrowLeft), Some(0x25));
        assert_eq!(key_vkey(Key::GamepadA), None);
    }

    #[test]
    fn input_page_shows_bindings_and_reset_rows() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);

        let page = texts(&menu, viewport);
        for expected in ["KEY BINDINGS", "BINDINGS", "RESET DEFAULTS"] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }
        assert!(
            page.iter().any(|text| text == "MOVE FORWARD: W / UP"),
            "missing binding value: {page:?}"
        );
    }

    #[test]
    fn capture_rebinds_the_selected_action_and_flags_dirty() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);

        menu.handle(keys(false, false, false, false, false, true));
        assert!(menu.capturing);
        menu.handle(MenuKeys::default());

        let page = texts(&menu, viewport);
        assert!(
            page.iter()
                .any(|text| text.contains("PRESS KEY FOR MOVE FORWARD")),
            "{page:?}"
        );

        press(&mut menu, Key::J);
        assert!(!menu.capturing);
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::J]
        );
        assert_eq!(
            menu.binding_message,
            Some(BindingMessage::Bound {
                action: Action::MoveForward,
                key: Key::J
            })
        );
        assert!(menu.take_dirty());
    }

    #[test]
    fn capture_takes_the_lowest_key_when_two_arrive_together() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());

        menu.handle(MenuKeys {
            held: (1u128 << Key::J.key_code()) | (1u128 << Key::K.key_code()),
            ..MenuKeys::default()
        });
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::J]
        );
    }

    #[test]
    fn capture_conflict_reports_a_message_and_keeps_the_binding() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());

        press(&mut menu, Key::S);
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::W, Key::ArrowUp]
        );
        assert_eq!(
            menu.binding_message,
            Some(BindingMessage::Conflict {
                key: Key::S,
                action: Action::MoveBackward
            })
        );
        assert!(menu.binding_message.unwrap().text().contains("USED BY"));
        assert!(!menu.take_dirty(), "a refused rebind must not persist");
    }

    #[test]
    fn escape_cancels_capture_without_changing_bindings() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());

        menu.handle(keys(true, false, false, false, false, false));
        assert!(!menu.capturing);
        assert_eq!(menu.binding_message, Some(BindingMessage::Cancelled));
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::W, Key::ArrowUp]
        );
        assert!(!menu.take_dirty());
        assert!(
            menu.settings_open(),
            "cancelling capture stays in the settings view"
        );
    }

    #[test]
    fn left_and_right_cycle_the_action_shown_on_the_bindings_row() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);

        menu.handle(keys(false, false, false, false, true, false));
        assert_eq!(menu.binding_action, 1);
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, true, false, false));
        assert_eq!(menu.binding_action, 0);
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, true, false, false));
        assert_eq!(
            menu.binding_action,
            REBINDABLE_ACTIONS.len() - 1,
            "Left wraps"
        );
    }

    #[test]
    fn reset_defaults_restores_the_default_map() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        press(&mut menu, Key::J);
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::J]
        );
        assert!(menu.take_dirty());

        menu.handle(keys(false, false, true, false, false, false)); // RESET DEFAULTS
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true));
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::W, Key::ArrowUp]
        );
        assert_eq!(menu.binding_message, Some(BindingMessage::DefaultsRestored));
        assert!(menu.take_dirty());
    }

    #[test]
    fn persisted_overrides_load_into_the_live_map_and_round_trip() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let overrides = BTreeMap::from([
            ("move_forward".to_string(), "j".to_string()),
            ("jump".to_string(), "k".to_string()),
            ("not_an_action".to_string(), "q".to_string()),
            ("reload".to_string(), "not_a_key".to_string()),
        ]);
        menu.load_bindings(&overrides);

        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::J]
        );
        assert_eq!(menu.bindings().keys_for_action(Action::Jump), vec![Key::K]);
        assert_eq!(
            menu.bindings().keys_for_action(Action::Reload),
            vec![Key::R],
            "unknown key names are ignored"
        );
        assert_eq!(
            menu.binding_overrides(),
            vec![
                ("jump".to_string(), "k".to_string()),
                ("move_forward".to_string(), "j".to_string()),
            ],
            "unknown actions are skipped and known ones are sorted"
        );
    }

    #[test]
    fn resolve_input_follows_bindings_and_edge_triggers() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut held = std::collections::HashSet::new();

        held.insert(Key::W);
        let input = menu.resolve_input(|key| held.contains(&key));
        assert_eq!(input.forward, 1.0);
        assert_eq!(input.right, 0.0);

        held.insert(Key::Space);
        assert!(menu.resolve_input(|key| held.contains(&key)).jump);
        assert!(
            !menu.resolve_input(|key| held.contains(&key)).jump,
            "a held key must not repeat the jump edge"
        );
        held.remove(&Key::Space);
        menu.resolve_input(|key| held.contains(&key));
        held.insert(Key::Space);
        assert!(menu.resolve_input(|key| held.contains(&key)).jump);

        // Rebinding through the same path the settings file uses moves the
        // action to the new key only.
        menu.load_bindings(&BTreeMap::from([
            ("jump".to_string(), "j".to_string()),
            ("move_forward".to_string(), "i".to_string()),
        ]));
        held.clear();
        held.insert(Key::Space);
        let input = menu.resolve_input(|key| held.contains(&key));
        assert!(!input.jump);
        assert_eq!(input.forward, 0.0);

        held.insert(Key::J);
        held.insert(Key::I);
        let input = menu.resolve_input(|key| held.contains(&key));
        assert!(input.jump);
        assert_eq!(input.forward, 1.0);
    }
}
