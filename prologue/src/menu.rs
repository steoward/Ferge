//! Pause / settings menu.
//!
//! The menu is a small immediate-mode state machine: [`PauseMenu::handle`]
//! consumes one frame of key state and returns an action for the app. Keeping
//! it independent of the window makes the navigation and option editing fully
//! testable without a desktop session.
//!
//! On top of the pause list and the settings pages the menu owns the
//! front-end flows - main menu, mission select, map, save/load slots and the
//! read-only inventory/status screen - reached through
//! [`PauseMenu::open_main_menu`] and friends. They are additive: while no
//! front-end screen is open the pause list, its settings pages and the
//! retained-UI model are unchanged, and the app keeps matching the same four
//! [`MenuAction`] variants. Front-end outcomes that carry data are queued as
//! [`MenuCommand`] and polled with [`PauseMenu::take_command`].
//!
//! Hostile input policy (one rule, pinned by tests): every page either fits
//! its panel or shows its documented compact/placeholder form - it never
//! paints outside the panel and never panics. Empty lists show one disabled
//! placeholder row and refuse confirm; a selection past the list is clamped
//! (a direct slot request is refused as out of range); a corrupt slot header
//! is shown as `CORRUPT`, is never loaded, and may be overwritten by a save;
//! and non-finite slider values are sanitised before they reach the widget
//! tree (NaN falls back to the neutral value, infinities clamp). The inventory
//! screen applies the same rule to its live numbers: health is clamped into
//! `0..=max_health` (NaN reads zero, a non-positive ceiling falls back to
//! 100), cash keeps its sign instead of wrapping, the wanted level is capped
//! at five stars and free text is truncated to printable characters.

use std::collections::{BTreeMap, BTreeSet};

use ow_audio::EqBand;
use ow_input::action::{Action, ActionBinding, ActionMap, Key, RebindError};
use ow_platform::settings::BindingOverrides;
use ow_platform::NativeWindow;

use crate::audio::{MasterChainSettings, DEFAULT_LIMITER_THRESHOLD};
use crate::render::{
    sanitize_render_scale, stepped_render_scale, RENDER_SCALE_MAX, RENDER_SCALE_MIN,
    RENDER_SCALE_STEP,
};
use crate::ui::{
    Easing, SettingsKind, SettingsPage, SettingsRouter, SettingsRow, SettingsSection, Tween,
};

// The binding model is the real `ow-input` crate type (no `#[path]` copy), so
// the prologue and the engine share one `Action`/`Key`/`ActionMap` and a future
// `crate::` reference or feature flag in `action.rs` cannot break this crate.
pub use ow_input::action;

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

/// Keys the prologue hard-codes outside the binding map.
///
/// `F` ([`crate::input::ENTER_EXIT_KEY`]) is `enter_exit` in
/// [`crate::input::InputState`], and Tab/Enter drive
/// the pause menu itself; Escape is the capture cancel key. Capture refuses
/// these so a rebind can never double-trigger one of those actions. The
/// default Interact key `E` is also a menu confirm key, but it is a normal
/// binding and stays capturable.
pub const RESERVED_KEYS: &[(Key, &str)] = &[
    (Key::Escape, "PAUSE MENU"),
    (crate::input::ENTER_EXIT_KEY, "ENTER/EXIT"),
    (Key::Tab, "SETTINGS PAGES"),
    (Key::Enter, "MENU CONFIRM"),
];

/// Why `key` cannot be bound in the prologue, if it is reserved.
fn reserved_label(key: Key) -> Option<&'static str> {
    RESERVED_KEYS
        .iter()
        .find(|(reserved, _)| *reserved == key)
        .map(|(_, label)| *label)
}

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

/// Lowest pressed key in a held-key bitmask that the prologue window can
/// actually poll (deterministic when several keys arrive in one frame).
///
/// Gamepad keys have no window virtual-key code: the pad backend resolves them
/// outside the binding map, so a synthetic held bit for one must not create a
/// dead binding. Such bits are skipped, and the next usable key wins.
fn first_pressed_key(pressed: u128) -> Option<Key> {
    let mut bits = pressed;
    while bits != 0 {
        if let Some(key) = Key::from_key_code(bits.trailing_zeros()) {
            if key_vkey(key).is_some() {
                return Some(key);
            }
        }
        bits &= bits - 1;
    }
    None
}

/// Feedback for the last rebind attempt, shown on the BINDINGS row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingMessage {
    Cancelled,
    Bound { action: Action, key: Key },
    Conflict { key: Key, action: Action },
    Reserved { key: Key, purpose: &'static str },
    DefaultsRestored,
    /// The persisted overrides had entries the prologue could not use.
    LoadWarning,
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
            BindingMessage::Reserved { key, purpose } => {
                format!("{} IS RESERVED FOR {}", key.display_name(), purpose)
            }
            BindingMessage::DefaultsRestored => "DEFAULTS RESTORED".to_string(),
            BindingMessage::LoadWarning => "SOME SAVED BINDINGS WERE IGNORED".to_string(),
        }
    }
}

/// Problems found while loading persisted bindings.
///
/// Every entry is kept in the settings file by [`PauseMenu::merge_binding_overrides`]
/// unless the player later rebinds that action, so a newer build's entries are
/// never silently erased by an unrelated save.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindingLoadReport {
    /// Action names the input vocabulary does not know.
    pub unknown_actions: Vec<String>,
    /// Key names the input vocabulary does not know.
    pub unknown_keys: Vec<String>,
    /// Overrides refused because another prologue action already owns the key.
    pub conflicts: Vec<(String, Key, Action)>,
    /// Overrides refused because the key is reserved outside the binding map.
    pub reserved: Vec<(String, Key)>,
    /// Overrides refused because the key has no prologue input path (gamepad).
    pub unsupported_devices: Vec<(String, Key)>,
}

impl BindingLoadReport {
    pub fn is_empty(&self) -> bool {
        self.unknown_actions.is_empty()
            && self.unknown_keys.is_empty()
            && self.conflicts.is_empty()
            && self.reserved.is_empty()
            && self.unsupported_devices.is_empty()
    }

    /// One-line human readable summary, or `None` when everything loaded.
    pub fn summary(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if !self.unknown_actions.is_empty() {
            parts.push(format!("unknown actions: {}", self.unknown_actions.join(", ")));
        }
        if !self.unknown_keys.is_empty() {
            parts.push(format!("unknown keys: {}", self.unknown_keys.join(", ")));
        }
        for (action, key, other) in &self.conflicts {
            parts.push(format!(
                "{action}={} refused: used by {}",
                key.name(),
                other.name()
            ));
        }
        for (action, key) in &self.reserved {
            parts.push(format!("{action}={} refused: reserved", key.name()));
        }
        for (action, key) in &self.unsupported_devices {
            parts.push(format!("{action}={} refused: no prologue input", key.name()));
        }
        Some(parts.join("; "))
    }
}

/// Source of persisted binding overrides for [`PauseMenu::load_bindings`].
///
/// [`EngineSettings`](ow_platform::settings::EngineSettings) keeps the values
/// a repeated `bind.*` line replaced, so the menu - which owns the prologue's
/// action/key vocabulary - can fall back to an earlier value when the last one
/// names no key. A plain [`BTreeMap`] (tests, other callers) has no history and
/// keeps the old last-wins behavior.
pub trait BindingOverrideSource {
    /// Effective overrides, one value per action, in action-name order.
    fn active_overrides(&self) -> &BTreeMap<String, String>;
    /// Values an earlier duplicate assigned to `action`, oldest first.
    fn superseded(&self, action: &str) -> &[String];
}

impl BindingOverrideSource for BTreeMap<String, String> {
    fn active_overrides(&self) -> &BTreeMap<String, String> {
        self
    }

    fn superseded(&self, _action: &str) -> &[String] {
        &[]
    }
}

impl BindingOverrideSource for BindingOverrides {
    fn active_overrides(&self) -> &BTreeMap<String, String> {
        self.effective()
    }

    fn superseded(&self, action: &str) -> &[String] {
        BindingOverrides::superseded(self, action)
    }
}

/// Mutable side of [`BindingOverrideSource`].
pub trait BindingOverrideStore: BindingOverrideSource {
    fn set_override(&mut self, action: String, key: String);
    fn remove_override(&mut self, action: &str);
    /// Drops fallback values once the menu wrote its resolved choice.
    fn clear_superseded(&mut self, action: &str);
}

impl BindingOverrideStore for BTreeMap<String, String> {
    fn set_override(&mut self, action: String, key: String) {
        self.insert(action, key);
    }

    fn remove_override(&mut self, action: &str) {
        self.remove(action);
    }

    fn clear_superseded(&mut self, _action: &str) {}
}

impl BindingOverrideStore for BindingOverrides {
    fn set_override(&mut self, action: String, key: String) {
        self.insert(action, key);
    }

    fn remove_override(&mut self, action: &str) {
        self.remove(action);
    }

    fn clear_superseded(&mut self, action: &str) {
        BindingOverrides::clear_superseded(self, action);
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
    /// Pause-list-only entry: opens the read-only INVENTORY screen. It is
    /// listed only while the app has supplied live status
    /// ([`PauseMenu::set_status`]), so a fresh menu keeps the six fixed rows.
    Inventory,
    /// Settings-page-only toggle; never part of the main item list.
    TemporalAa,
    /// Settings-page-only render-scale slider.
    RenderScale,
    /// Settings-page-only toggle for the overlay-in-HDR policy.
    OverlayInHdr,
    /// Settings-page-only toggle for the persisted Y-axis inversion.
    InvertY,
    /// Settings-page-only rebinding entry point.
    Bindings,
    /// Settings-page-only binding reset.
    ResetBindings,
    /// Master-bus EQ bands, limiter and chain bypass (AUDIO page only).
    EqLow,
    EqMid,
    EqHigh,
    Limiter,
    LimiterThreshold,
    MasterBus,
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
            MenuItem::Inventory => "INVENTORY",
            MenuItem::TemporalAa => "TEMPORAL AA",
            MenuItem::RenderScale => "RENDER SCALE",
            MenuItem::OverlayInHdr => "OVERLAYS IN HDR",
            MenuItem::InvertY => "INVERT Y",
            MenuItem::Bindings => "BINDINGS",
            MenuItem::ResetBindings => "RESET DEFAULTS",
            MenuItem::EqLow => "EQ LOW",
            MenuItem::EqMid => "EQ MID",
            MenuItem::EqHigh => "EQ HIGH",
            MenuItem::Limiter => "LIMITER",
            MenuItem::LimiterThreshold => "LIMITER THRESHOLD",
            MenuItem::MasterBus => "MASTER BUS",
        }
    }
}

// ---------------------------------------------------------------------------
// Front-end flows
// ---------------------------------------------------------------------------

/// Maximum number of entries a front-end list shows.
///
/// The pause panel has a fixed height and the full layout does not scroll, so
/// every front-end list is capped at a size that still fits the panel at the
/// smallest full-layout window ([`crate::hud::PAUSE_MIN_VIEWPORT_H`]). Stores
/// and callers hand over at most this many entries; the rest are not shown.
pub const FRONT_LIST_MAX: usize = 8;

/// Maximum number of save slots the menu lists (see [`FRONT_LIST_MAX`]).
pub const MAX_SLOTS: usize = FRONT_LIST_MAX;

/// Lowest MAP zoom factor.
pub const MAP_ZOOM_MIN: f32 = 0.5;
/// Highest MAP zoom factor.
pub const MAP_ZOOM_MAX: f32 = 4.0;
/// MAP zoom change per Left/Right press.
pub const MAP_ZOOM_STEP: f32 = 0.25;

/// Rows of the main menu, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainMenuEntry {
    Continue,
    NewGame,
    LoadGame,
    MissionSelect,
    Map,
    Settings,
    Quit,
}

/// The main menu as it is drawn.
pub const MAIN_MENU_ENTRIES: [MainMenuEntry; 7] = [
    MainMenuEntry::Continue,
    MainMenuEntry::NewGame,
    MainMenuEntry::LoadGame,
    MainMenuEntry::MissionSelect,
    MainMenuEntry::Map,
    MainMenuEntry::Settings,
    MainMenuEntry::Quit,
];

impl MainMenuEntry {
    pub fn label(self) -> &'static str {
        match self {
            MainMenuEntry::Continue => "CONTINUE",
            MainMenuEntry::NewGame => "NEW GAME",
            MainMenuEntry::LoadGame => "LOAD GAME",
            MainMenuEntry::MissionSelect => "MISSION SELECT",
            MainMenuEntry::Map => "MAP",
            MainMenuEntry::Settings => "SETTINGS",
            MainMenuEntry::Quit => "QUIT TO DESKTOP",
        }
    }
}

/// Screen the menu is showing, for the app and for tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuScreen {
    Pause,
    Settings,
    MainMenu,
    MissionSelect,
    Map,
    Slots(SlotMode),
    Inventory,
}

/// Whether the slot screen writes or reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotMode {
    #[default]
    Save,
    Load,
}

/// One saved game's header, as shown in the slot list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotHeader {
    pub title: String,
    pub detail: String,
    pub play_time_secs: u32,
}

impl SlotHeader {
    /// One-line summary for the slot row, sanitised for display.
    ///
    /// Slot headers come from a file the game did not necessarily write, so
    /// the summary is printable and bounded before it reaches the layout.
    pub fn summary(&self) -> String {
        let title = printable(&self.title, 24);
        let detail = printable(&self.detail, 24);
        let minutes = self.play_time_secs / 60;
        let seconds = self.play_time_secs % 60;
        if detail.is_empty() {
            format!("{title} - {minutes:02}:{seconds:02}")
        } else {
            format!("{title} - {detail} - {minutes:02}:{seconds:02}")
        }
    }
}

/// Truncates `text` to printable characters for a menu row.
///
/// Control characters become spaces and the result is cut at `max`
/// characters, so a hostile header cannot smuggle newlines, control glyphs or
/// an unbounded string into the layout.
fn printable(text: &str, max: usize) -> String {
    text.chars()
        .take(max)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_string()
}

/// What the slot list shows for one slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SlotState {
    #[default]
    Empty,
    Occupied(SlotHeader),
    /// The header or payload could not be read; such a slot is never loaded.
    Corrupt,
}

/// Why a slot operation could not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotError {
    /// The slot index is outside the store.
    OutOfRange,
    /// The slot header or payload is unreadable.
    Corrupt,
    /// The store refused the write (read-only, full, ...).
    WriteRefused,
}

impl SlotError {
    pub fn text(self) -> &'static str {
        match self {
            SlotError::OutOfRange => "SLOT OUT OF RANGE",
            SlotError::Corrupt => "SLOT DATA IS CORRUPT",
            SlotError::WriteRefused => "SLOT WRITE REFUSED",
        }
    }
}

/// Storage the save/load screens drive.
///
/// The app owns the real save files; the menu only calls
/// `state`/`read`/`write` with an index below `min(slot_count(), MAX_SLOTS)`,
/// treats a [`SlotState::Corrupt`] slot as unloadable but overwritable, and
/// never trusts a header string (it is sanitised before it is drawn).
pub trait SlotStore {
    /// Number of slots; the menu lists at most [`MAX_SLOTS`] of them.
    fn slot_count(&self) -> usize;
    /// State of slot `index`; `index` is always below `slot_count()`.
    fn state(&self, index: usize) -> SlotState;
    /// Opaque payload of an occupied slot.
    fn read(&self, index: usize) -> Result<Vec<u8>, SlotError>;
    /// Writes a header and payload. A corrupt slot may be overwritten.
    fn write(&mut self, index: usize, header: SlotHeader, payload: &[u8]) -> Result<(), SlotError>;
}

/// Live game state the menu's SAVE action captures and LOAD restores.
pub trait SaveSession {
    /// Opaque bytes the app persists for a save.
    fn snapshot(&self) -> Vec<u8>;
    /// Restores bytes written by [`SaveSession::snapshot`].
    fn restore(&mut self, payload: &[u8]) -> Result<(), SlotError>;
    /// Header shown for a new save; the menu never invents game data.
    fn header(&self) -> SlotHeader {
        SlotHeader::default()
    }
}

/// Services the save/load screens need for one [`PauseMenu::handle_with`]
/// frame.
///
/// The plain [`PauseMenu::handle`] passes none: the slots still navigate and
/// render, but a save or load is refused with a message instead of silently
/// doing nothing. The app supplies its real store and live session here.
#[derive(Default)]
pub struct MenuServices<'a> {
    pub slots: Option<&'a mut dyn SlotStore>,
    pub session: Option<&'a mut dyn SaveSession>,
}

/// Front-end outcome carrying data the four [`MenuAction`] variants cannot.
///
/// Queued by the menu and polled once with [`PauseMenu::take_command`]. Quit
/// and continue stay in [`MenuAction`], so the existing app match keeps
/// working unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    NewGame,
    /// Index into the list handed to [`PauseMenu::set_missions`].
    StartMission(usize),
    /// Index into the list handed to [`PauseMenu::set_map_markers`].
    SetWaypoint(usize),
}

/// One entry of the MISSION SELECT list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MissionEntry {
    pub title: String,
    pub detail: String,
    pub locked: bool,
}

/// One marker of the MAP list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapMarker {
    pub name: String,
    pub detail: String,
    /// World position; non-finite values are replaced with the origin when
    /// the list is set.
    pub position: (f32, f32),
}

/// One carried weapon as the INVENTORY screen shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeaponStatus {
    /// Slot label ("PISTOL", "CARBINE", "PICKUP").
    pub slot: String,
    /// Weapon name from its spec.
    pub name: String,
    /// Rounds in the magazine.
    pub magazine: u32,
    /// Rounds in reserve.
    pub reserve: u32,
}

/// Most weapon rows the INVENTORY screen shows.
///
/// The game carries three slots, and with the five status rows that is
/// exactly [`FRONT_LIST_MAX`] rows - the size every front-end list is capped
/// at so it still fits the panel at [`crate::hud::PAUSE_MIN_VIEWPORT_H`].
pub const STATUS_WEAPON_MAX: usize = 3;

/// Highest wanted level the INVENTORY screen spells out.
pub const STATUS_WANTED_MAX: u32 = 5;

/// Longest slot label, weapon name and free text the INVENTORY screen draws.
const STATUS_SLOT_CHARS: usize = 10;
const STATUS_WEAPON_CHARS: usize = 16;
const STATUS_TEXT_CHARS: usize = 32;

/// Live player status shown by the INVENTORY front screen.
///
/// The app refreshes it from the values the HUD already draws; the menu owns
/// no gameplay state and never mutates it. Every field is sanitised when the
/// screen is drawn (see the hostile-input policy in the module docs): the
/// weapon list is capped, health is clamped into `0..=max_health`, cash keeps
/// its sign instead of wrapping, the wanted level is capped and free text is
/// truncated to printable characters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusView {
    /// Carried weapons in slot order; at most [`STATUS_WEAPON_MAX`] are shown.
    pub weapons: Vec<WeaponStatus>,
    /// Current health.
    pub health: f32,
    /// Health ceiling; a non-positive or non-finite value falls back to
    /// [`StatusView::DEFAULT_MAX_HEALTH`].
    pub max_health: f32,
    /// Cash on hand; a negative value keeps its sign instead of wrapping.
    pub cash: i64,
    /// Wanted stars; values above [`STATUS_WANTED_MAX`] show the cap.
    pub wanted: u32,
    /// Running free-roam activity id, if any.
    pub activity: Option<String>,
    /// Mission state or objective line; empty while roaming.
    pub mission: String,
}

impl StatusView {
    /// Health ceiling used when the live value is non-positive or non-finite.
    pub const DEFAULT_MAX_HEALTH: f32 = 100.0;

    /// Sanitised health ceiling: finite, positive and bounded.
    fn max_health(&self) -> f32 {
        if self.max_health.is_finite() && self.max_health > 0.0 {
            self.max_health.min(1_000_000.0)
        } else {
            Self::DEFAULT_MAX_HEALTH
        }
    }

    /// Health clamped into `0..=max_health`.
    ///
    /// NaN and negative values read zero and infinities clamp, matching the
    /// menu's documented policy for hostile numeric input.
    fn health(&self) -> f32 {
        finite_clamp(self.health, 0.0, self.max_health(), 0.0)
    }

    fn health_text(&self) -> String {
        format!("{:.0} / {:.0}", self.health(), self.max_health())
    }

    /// Wanted level as words, capped at [`STATUS_WANTED_MAX`].
    fn wanted_text(&self) -> String {
        match self.wanted.min(STATUS_WANTED_MAX) {
            0 => "CLEAR".to_string(),
            1 => "1 STAR".to_string(),
            stars => format!("{stars} STARS"),
        }
    }

    /// Cash with an explicit sign and thousands separators.
    ///
    /// The magnitude goes through `unsigned_abs`, so `i64::MIN` formats
    /// instead of overflowing on negation.
    fn cash_text(&self) -> String {
        let magnitude = self.cash.unsigned_abs().to_string();
        let mut grouped = String::with_capacity(magnitude.len() + magnitude.len() / 3 + 2);
        if self.cash < 0 {
            grouped.push('-');
        }
        grouped.push('$');
        for (index, digit) in magnitude.chars().enumerate() {
            if index > 0 && (magnitude.len() - index).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(digit);
        }
        grouped
    }

    /// Rows the INVENTORY screen draws, already sanitised and bounded.
    fn rows(&self) -> Vec<crate::ui::MenuRow> {
        use crate::ui::MenuRow;

        let mut rows = vec![MenuRow {
            label: "HEALTH".to_string(),
            value: self.health_text(),
            enabled: true,
        }];
        for weapon in self.weapons.iter().take(STATUS_WEAPON_MAX) {
            rows.push(MenuRow {
                label: printable(&weapon.slot, STATUS_SLOT_CHARS),
                value: format!(
                    "{}  {} / {}",
                    printable(&weapon.name, STATUS_WEAPON_CHARS),
                    weapon.magazine,
                    weapon.reserve
                ),
                enabled: true,
            });
        }
        if self.weapons.is_empty() {
            rows.push(MenuRow {
                label: "NO WEAPONS".to_string(),
                value: String::new(),
                enabled: false,
            });
        }
        rows.push(MenuRow {
            label: "CASH".to_string(),
            value: self.cash_text(),
            enabled: true,
        });
        rows.push(MenuRow {
            label: "WANTED".to_string(),
            value: self.wanted_text(),
            enabled: true,
        });
        rows.push(MenuRow {
            label: "ACTIVITY".to_string(),
            value: match self
                .activity
                .as_deref()
                .map(|id| printable(id, STATUS_TEXT_CHARS))
            {
                Some(id) if !id.is_empty() => id,
                _ => "NONE".to_string(),
            },
            enabled: true,
        });
        rows.push(MenuRow {
            label: "MISSION".to_string(),
            value: {
                let text = printable(&self.mission, STATUS_TEXT_CHARS);
                if text.is_empty() {
                    "FREE ROAM".to_string()
                } else {
                    text
                }
            },
            enabled: true,
        });
        rows
    }
}

/// Screen layered above the pause list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FrontScreen {
    #[default]
    None,
    MainMenu,
    MissionSelect,
    Map,
    Slots,
    Inventory,
}

/// Editable state of the prologue's master bus: EQ gains, limiter and bypass.
///
/// Defaults mirror [`MasterChainSettings::game_default`], the profile the
/// audio module applies when the chain is activated. The values are persisted
/// as extra keys in the settings INI's `[audio]` section (see
/// [`MasterBusOptions::merge_into_ini`]) next to the typed engine audio
/// settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterBusOptions {
    /// Whether the whole chain is applied; `false` bypasses every section.
    pub enabled: bool,
    /// Low-shelf gain in dB.
    pub eq_low_db: f32,
    /// Peak (mid) gain in dB.
    pub eq_mid_db: f32,
    /// High-shelf gain in dB.
    pub eq_high_db: f32,
    /// Whether the limiter shapes peaks.
    pub limiter: bool,
    /// Limiter threshold in linear amplitude.
    pub limiter_threshold: f32,
}

/// Gain range and step of the master-bus EQ rows, in dB.
pub const EQ_GAIN_MIN_DB: f32 = -24.0;
pub const EQ_GAIN_MAX_DB: f32 = 24.0;
pub const EQ_GAIN_STEP_DB: f32 = 0.5;
/// Limiter threshold range and step (linear amplitude).
pub const LIMITER_THRESHOLD_MIN: f32 = 0.05;
pub const LIMITER_THRESHOLD_MAX: f32 = 0.99;
pub const LIMITER_THRESHOLD_STEP: f32 = 0.01;

/// Keys written under `[audio]` for the master-bus values.
const MASTER_BUS_INI_KEYS: [&str; 6] = [
    "master_bus",
    "eq_low_db",
    "eq_mid_db",
    "eq_high_db",
    "limiter",
    "limiter_threshold",
];

impl Default for MasterBusOptions {
    fn default() -> Self {
        Self::from_chain(MasterChainSettings::game_default())
    }
}

impl MasterBusOptions {
    /// Reads the values out of a master-chain configuration.
    pub fn from_chain(chain: MasterChainSettings) -> Self {
        Self {
            enabled: !chain.is_bypassed(),
            eq_low_db: chain.eq.band(EqBand::LowShelf).gain_db,
            eq_mid_db: chain.eq.band(EqBand::Peak).gain_db,
            eq_high_db: chain.eq.band(EqBand::HighShelf).gain_db,
            limiter: chain.limiter.enabled,
            limiter_threshold: chain.limiter.threshold,
        }
    }

    /// Slider fraction (`0..=1`) for an EQ gain.
    pub fn eq_fraction(gain_db: f32) -> f32 {
        ((gain_db - EQ_GAIN_MIN_DB) / (EQ_GAIN_MAX_DB - EQ_GAIN_MIN_DB)).clamp(0.0, 1.0)
    }

    /// Slider fraction (`0..=1`) for the limiter threshold.
    pub fn threshold_fraction(threshold: f32) -> f32 {
        ((threshold - LIMITER_THRESHOLD_MIN) / (LIMITER_THRESHOLD_MAX - LIMITER_THRESHOLD_MIN))
            .clamp(0.0, 1.0)
    }

    fn ini_pairs(&self) -> [(&'static str, String); 6] {
        [
            ("master_bus", u8::from(self.enabled).to_string()),
            ("eq_low_db", format!("{:.2}", self.eq_low_db)),
            ("eq_mid_db", format!("{:.2}", self.eq_mid_db)),
            ("eq_high_db", format!("{:.2}", self.eq_high_db)),
            ("limiter", u8::from(self.limiter).to_string()),
            (
                "limiter_threshold",
                format!("{:.2}", self.limiter_threshold),
            ),
        ]
    }

    /// Reads the master-bus values from the `[audio]` section of an INI text.
    ///
    /// Missing or malformed entries keep the defaults, exactly like
    /// [`EngineSettings::from_ini`](ow_platform::settings::EngineSettings::from_ini).
    pub fn from_ini(text: &str) -> Self {
        let mut options = Self::default();
        let mut section = String::new();
        for raw_line in text.lines() {
            let line = raw_line.split([';', '#']).next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_ascii_lowercase();
                continue;
            }
            if section != "audio" {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "master_bus" => {
                    if let Some(v) = parse_ini_bool(value) {
                        options.enabled = v;
                    }
                }
                "eq_low_db" => {
                    if let Some(v) = parse_ini_f32(value) {
                        options.eq_low_db = snap_eq_gain(v);
                    }
                }
                "eq_mid_db" => {
                    if let Some(v) = parse_ini_f32(value) {
                        options.eq_mid_db = snap_eq_gain(v);
                    }
                }
                "eq_high_db" => {
                    if let Some(v) = parse_ini_f32(value) {
                        options.eq_high_db = snap_eq_gain(v);
                    }
                }
                "limiter" => {
                    if let Some(v) = parse_ini_bool(value) {
                        options.limiter = v;
                    }
                }
                "limiter_threshold" => {
                    if let Some(v) = parse_ini_f32(value) {
                        options.limiter_threshold = snap_limiter_threshold(v);
                    }
                }
                _ => {}
            }
        }
        options
    }

    /// Rewrites the `[audio]` section of `text` with the current values.
    ///
    /// Existing master-bus lines are replaced instead of duplicated, other
    /// keys, comments and sections are preserved, and a missing `[audio]`
    /// section is appended.
    pub fn merge_into_ini(&self, text: &str) -> String {
        let pairs = self.ini_pairs();
        let write_pairs = |out: &mut String| {
            for (key, value) in &pairs {
                out.push_str(key);
                out.push('=');
                out.push_str(value);
                out.push('\n');
            }
        };

        let mut out = String::with_capacity(text.len() + 160);
        let mut section = String::new();
        let mut audio_seen = false;
        let mut audio_written = false;
        for raw_line in text.lines() {
            let code = raw_line.split([';', '#']).next().unwrap_or("").trim();
            if let Some(name) = code.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                if section == "audio" && !audio_written {
                    write_pairs(&mut out);
                    audio_written = true;
                }
                section = name.trim().to_ascii_lowercase();
                audio_seen |= section == "audio";
                out.push_str(raw_line);
                out.push('\n');
                continue;
            }
            if section == "audio" && !code.is_empty() {
                if let Some((key, _)) = code.split_once('=') {
                    if MASTER_BUS_INI_KEYS.contains(&key.trim().to_ascii_lowercase().as_str()) {
                        continue;
                    }
                }
            }
            out.push_str(raw_line);
            out.push('\n');
        }
        if section == "audio" && !audio_written {
            write_pairs(&mut out);
        } else if !audio_seen {
            out.push_str("\n[audio]\n");
            write_pairs(&mut out);
        }
        out
    }
}

/// Clamps an EQ gain into the range the audio bus accepts.
fn snap_eq_gain(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let clamped = value.clamp(EQ_GAIN_MIN_DB, EQ_GAIN_MAX_DB);
    (clamped * 10.0).round() / 10.0
}

/// Clamps a limiter threshold into the range the audio bus accepts.
fn snap_limiter_threshold(value: f32) -> f32 {
    if !value.is_finite() {
        return DEFAULT_LIMITER_THRESHOLD;
    }
    let clamped = value.clamp(LIMITER_THRESHOLD_MIN, LIMITER_THRESHOLD_MAX);
    (clamped * 100.0).round() / 100.0
}

fn parse_ini_f32(value: &str) -> Option<f32> {
    value.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_ini_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Clamps a public option into its valid range.
///
/// `f32::clamp` propagates NaN, so a hostile caller could poison the whole
/// menu model; NaN falls back to a sane default while infinities clamp.
fn finite_clamp(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_nan() {
        fallback
    } else {
        value.clamp(min, max)
    }
}

/// Sanitises a slider fraction before it reaches the widget tree.
///
/// `Widget::Bar` multiplies its width by the fraction, so a NaN written
/// straight into a public option field would poison the rect. NaN falls back
/// to the neutral 0.0 and infinities clamp to 0..=1, matching
/// [`finite_clamp`]'s policy.
fn slider_fraction(value: f32) -> f32 {
    finite_clamp(value, 0.0, 1.0, 0.0)
}

/// Slider fraction (`0..=1`) for a render scale.
///
/// The scale is sanitised first, so a hostile INI value cannot push the bar out
/// of its track, and the range is the same schema range the renderer clamps to.
pub fn render_scale_fraction(scale: f32) -> f32 {
    let scale = sanitize_render_scale(scale);
    (scale - RENDER_SCALE_MIN) / (RENDER_SCALE_MAX - RENDER_SCALE_MIN)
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
        Self::from_held(held)
    }

    /// Derives every discrete field from one held-key snapshot.
    ///
    /// Reading the navigation keys with separate `is_key_down` calls let the
    /// held mask and the edges disagree within one frame (Enter could start a
    /// capture without its bit being in `held`). One snapshot makes the
    /// struct internally consistent by construction.
    fn from_held(held: u128) -> Self {
        let is_held = |key: Key| held & (1u128 << key.key_code()) != 0;
        Self {
            esc: is_held(Key::Escape),
            up: is_held(Key::ArrowUp) || is_held(Key::W),
            down: is_held(Key::ArrowDown) || is_held(Key::S),
            left: is_held(Key::ArrowLeft) || is_held(Key::A),
            right: is_held(Key::ArrowRight) || is_held(Key::D),
            enter: is_held(Key::Enter) || is_held(Key::E),
            tab: is_held(Key::Tab),
            shift: is_held(Key::ShiftLeft) || is_held(Key::ShiftRight),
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
    /// Render scale, mirrored into the engine settings. 1.0 renders at the
    /// window size; below it the deferred targets shrink and the presenter
    /// stretches the result.
    pub render_scale: f32,
    /// Overlay-in-HDR policy toggle, mirrored into the engine settings.
    pub overlay_in_hdr: bool,
    /// Inverted Y-axis toggle, mirrored into the engine settings.
    pub invert_y: bool,
    /// Master-bus EQ/limiter/bypass values edited on the AUDIO page.
    pub master_bus: MasterBusOptions,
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
    /// Actions changed through the UI since the last merge into settings.
    binding_touched: BTreeSet<String>,
    /// RESET DEFAULTS was confirmed; persisted entries for the prologue's
    /// rebindable actions go.
    bindings_reset: bool,
    /// Problems found by the last [`PauseMenu::load_bindings`].
    binding_load_report: BindingLoadReport,
    /// RESET DEFAULTS waits for a second Enter.
    reset_armed: bool,
    prev: MenuKeys,
    dirty: bool,
    fade: Tween,
    /// Whether the multi-page settings view replaces the main item list.
    settings_open: bool,
    settings_page: usize,
    settings_selected: usize,
    /// Front-end screen above the pause list, if any.
    front: FrontScreen,
    /// Cursor inside the active front-end screen.
    front_selected: usize,
    /// Last status line shown by a front-end screen (refusals, save result).
    front_message: Option<String>,
    /// Mission list shown by MISSION SELECT, capped at [`FRONT_LIST_MAX`].
    missions: Vec<MissionEntry>,
    /// Markers shown by MAP, capped at [`FRONT_LIST_MAX`].
    map_markers: Vec<MapMarker>,
    /// Marker selected as the active waypoint.
    active_waypoint: Option<usize>,
    /// MAP zoom factor, sanitised into `MAP_ZOOM_MIN..=MAP_ZOOM_MAX` on read.
    map_zoom: f32,
    /// Whether the slot screen saves or loads.
    slot_mode: SlotMode,
    /// Cached slot states, refreshed when the screen opens or after an
    /// operation.
    slot_views: Vec<SlotState>,
    /// One-shot front-end outcome for the app.
    command: Option<MenuCommand>,
    /// Live status shown by the INVENTORY screen; also decides whether the
    /// pause list offers that row.
    status: Option<StatusView>,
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
    render_scale: u32,
    overlay_in_hdr: bool,
    invert_y: bool,
    master_bus: bool,
    eq_low_db: u32,
    eq_mid_db: u32,
    eq_high_db: u32,
    limiter: bool,
    limiter_threshold: u32,
    binding_action: usize,
    /// Hash of the live binding map, because the BINDINGS row renders it.
    bindings: u64,
    capturing: bool,
    binding_message: Option<BindingMessage>,
    reset_armed: bool,
    restart_enabled: bool,
    front: FrontScreen,
    front_selected: usize,
    /// Hash of the front-end content (lists, waypoint, zoom, slots, message).
    front_data: u64,
}

/// Stable hash of a binding map: sorted action names and key codes, FNV-1a.
///
/// [`ActionMap::bindings_snapshot`] is already the deterministic shape used by
/// persistence, so hashing it keeps the fingerprint aware of every binding
/// without adding a field per action.
fn bindings_fingerprint(bindings: &ActionMap) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    let mut eat = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    for (action, keys) in bindings.bindings_snapshot() {
        eat(action.name().as_bytes());
        eat(&[0]);
        for key in keys {
            eat(&key.key_code().to_le_bytes());
        }
        eat(&[0xff]);
    }
    hash
}

/// Page indices inside [`PauseMenu::settings_pages`].
const AUDIO_PAGE: usize = 0;

impl PauseMenu {
    pub fn new(master_volume: f32, muted: bool, sensitivity: f32) -> Self {
        Self {
            open: false,
            selected: 0,
            master_volume: finite_clamp(master_volume, 0.0, 1.0, 1.0),
            muted,
            sensitivity: finite_clamp(sensitivity, 0.25, 3.0, 1.0),
            taa: false,
            render_scale: 1.0,
            overlay_in_hdr: true,
            invert_y: false,
            master_bus: MasterBusOptions::default(),
            bindings: default_action_map(),
            binding_action: 0,
            capturing: false,
            binding_message: None,
            binding_edges: BindingEdges::default(),
            binding_touched: BTreeSet::new(),
            bindings_reset: false,
            binding_load_report: BindingLoadReport::default(),
            reset_armed: false,
            prev: MenuKeys::default(),
            dirty: false,
            fade: Tween::new(0.0, 0.0, 0.0, Easing::Smoothstep),
            settings_open: false,
            settings_page: AUDIO_PAGE,
            settings_selected: 0,
            front: FrontScreen::None,
            front_selected: 0,
            front_message: None,
            missions: Vec::new(),
            map_markers: Vec::new(),
            active_waypoint: None,
            map_zoom: 1.0,
            slot_mode: SlotMode::Save,
            slot_views: Vec::new(),
            command: None,
            status: None,
        }
    }

    pub fn selected_item(&self) -> MenuItem {
        let count = self.pause_row_count();
        self.pause_item(self.selected.min(count - 1))
            .unwrap_or(MenuItem::Resume)
    }

    /// Rows of the pause list: the fixed items plus INVENTORY while live
    /// status is available.
    fn pause_row_count(&self) -> usize {
        MENU_ITEMS.len() + usize::from(self.status.is_some())
    }

    /// Item at `index` of the pause list, or `None` past the end.
    fn pause_item(&self, index: usize) -> Option<MenuItem> {
        match MENU_ITEMS.get(index) {
            Some(item) => Some(*item),
            None if index == MENU_ITEMS.len() && self.status.is_some() => Some(MenuItem::Inventory),
            None => None,
        }
    }

    /// Selects `index`, clamped to the available menu items (or settings rows
    /// while the settings view is open).
    ///
    /// Moving the settings cursor by mouse also disarms a pending RESET
    /// confirmation: the confirm gesture is tied to the row it was armed on.
    ///
    /// While a capture is open the selection is frozen: the pointer path
    /// (`PauseMenu` is driven by mouse hover and clicks too) must not move the
    /// cursor away from "PRESS KEY FOR ...", or the captured key would land on
    /// a row the player is no longer looking at.
    pub fn set_selected(&mut self, index: usize) {
        if self.capturing {
            return;
        }
        if self.settings_open {
            let mut router = self.settings();
            let before = (router.page_index(), router.selected());
            router.set_selected(index);
            let after = (router.page_index(), router.selected());
            if after != before {
                self.reset_armed = false;
            }
            self.settings_page = after.0;
            self.settings_selected = after.1;
            return;
        }
        if self.front != FrontScreen::None {
            let count = self.front_row_count();
            if count > 0 {
                self.front_selected = index.min(count - 1);
            }
            return;
        }
        self.selected = index.min(self.pause_row_count() - 1);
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
        self.reset_armed = false;
        self.binding_message = None;
        self.front = FrontScreen::None;
        self.front_selected = 0;
        self.front_message = None;
    }

    /// Leaves the settings view, dropping the capture it owned.
    ///
    /// A capture is a mode of the settings page: once another screen replaces
    /// that page the pending key capture has no row to land on, and it would
    /// silently rebind an action on the next key press instead of navigating
    /// the screen the player is looking at.
    fn leave_settings(&mut self) {
        self.settings_open = false;
        self.capturing = false;
    }

    /// The settings pages, rebuilt from the live option values.
    fn settings_pages(&self) -> Vec<SettingsPage> {
        let sensitivity_fraction =
            ((self.sensitivity - 0.25) / (3.0 - 0.25)).clamp(0.0, 1.0);
        vec![
            SettingsPage {
                title: "AUDIO".to_string(),
                sections: vec![
                    SettingsSection {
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
                                    value: slider_fraction(self.effective_volume()),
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
                                    value: slider_fraction(sensitivity_fraction),
                                },
                            },
                        ],
                    },
                    SettingsSection {
                        header: "MASTER BUS".to_string(),
                        rows: vec![
                            SettingsRow {
                                label: "EQ LOW".to_string(),
                                value: format!("{:+.1} DB", self.master_bus.eq_low_db),
                                kind: SettingsKind::Slider {
                                    value: slider_fraction(MasterBusOptions::eq_fraction(
                                        self.master_bus.eq_low_db,
                                    )),
                                },
                            },
                            SettingsRow {
                                label: "EQ MID".to_string(),
                                value: format!("{:+.1} DB", self.master_bus.eq_mid_db),
                                kind: SettingsKind::Slider {
                                    value: slider_fraction(MasterBusOptions::eq_fraction(
                                        self.master_bus.eq_mid_db,
                                    )),
                                },
                            },
                            SettingsRow {
                                label: "EQ HIGH".to_string(),
                                value: format!("{:+.1} DB", self.master_bus.eq_high_db),
                                kind: SettingsKind::Slider {
                                    value: slider_fraction(MasterBusOptions::eq_fraction(
                                        self.master_bus.eq_high_db,
                                    )),
                                },
                            },
                            SettingsRow {
                                label: "LIMITER".to_string(),
                                value: if self.master_bus.limiter {
                                    "ON".to_string()
                                } else {
                                    "OFF".to_string()
                                },
                                kind: SettingsKind::Toggle,
                            },
                            SettingsRow {
                                label: "LIMITER THRESHOLD".to_string(),
                                value: format!("{:.2}", self.master_bus.limiter_threshold),
                                kind: SettingsKind::Slider {
                                    value: slider_fraction(
                                        MasterBusOptions::threshold_fraction(
                                            self.master_bus.limiter_threshold,
                                        ),
                                    ),
                                },
                            },
                            SettingsRow {
                                label: "MASTER BUS".to_string(),
                                value: if self.master_bus.enabled {
                                    "ON".to_string()
                                } else {
                                    "OFF".to_string()
                                },
                                kind: SettingsKind::Toggle,
                            },
                        ],
                    },
                ],
            },
            SettingsPage {
                title: "VIDEO".to_string(),
                sections: vec![SettingsSection {
                    header: "RENDERING".to_string(),
                    rows: vec![
                        SettingsRow {
                            label: "TEMPORAL AA".to_string(),
                            value: if self.taa {
                                "ON".to_string()
                            } else {
                                "OFF".to_string()
                            },
                            kind: SettingsKind::Toggle,
                        },
                        SettingsRow {
                            label: "OVERLAYS IN HDR".to_string(),
                            value: if self.overlay_in_hdr {
                                "ON".to_string()
                            } else {
                                "OFF".to_string()
                            },
                            kind: SettingsKind::Toggle,
                        },
                        SettingsRow {
                            label: "RENDER SCALE".to_string(),
                            value: format!("{:.2}X", sanitize_render_scale(self.render_scale)),
                            kind: SettingsKind::Slider {
                                value: slider_fraction(render_scale_fraction(
                                    self.render_scale,
                                )),
                            },
                        },
                    ],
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
                                    value: slider_fraction(sensitivity_fraction),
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
                                value: if self.reset_armed {
                                    "PRESS ENTER AGAIN".to_string()
                                } else {
                                    String::new()
                                },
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
                MenuItem::RenderScale,
                MenuItem::OverlayInHdr,
                MenuItem::InvertY,
                MenuItem::Bindings,
                MenuItem::ResetBindings,
                MenuItem::EqLow,
                MenuItem::EqMid,
                MenuItem::EqHigh,
                MenuItem::Limiter,
                MenuItem::LimiterThreshold,
                MenuItem::MasterBus,
            ])
            .find(|item| item.label() == label)
    }

    // -- Front-end flows ---------------------------------------------------

    /// Screen the menu is showing.
    pub fn screen(&self) -> MenuScreen {
        if self.settings_open {
            return MenuScreen::Settings;
        }
        match self.front {
            FrontScreen::None => MenuScreen::Pause,
            FrontScreen::MainMenu => MenuScreen::MainMenu,
            FrontScreen::MissionSelect => MenuScreen::MissionSelect,
            FrontScreen::Map => MenuScreen::Map,
            FrontScreen::Slots => MenuScreen::Slots(self.slot_mode),
            FrontScreen::Inventory => MenuScreen::Inventory,
        }
    }

    /// Opens the main menu and the pause surface with it.
    pub fn open_main_menu(&mut self) {
        self.open = true;
        self.leave_settings();
        self.front = FrontScreen::MainMenu;
        self.front_selected = 0;
        self.front_message = None;
    }

    /// Opens MISSION SELECT. The list comes from [`PauseMenu::set_missions`].
    pub fn open_mission_select(&mut self) {
        self.open = true;
        self.leave_settings();
        self.front = FrontScreen::MissionSelect;
        self.front_selected = 0;
        self.front_message = None;
    }

    /// Opens the MAP. Markers come from [`PauseMenu::set_map_markers`].
    pub fn open_map(&mut self) {
        self.open = true;
        self.leave_settings();
        self.front = FrontScreen::Map;
        self.front_selected = 0;
        self.front_message = None;
    }

    /// Opens the slot browser and refreshes it from `slots`.
    pub fn open_slots<S: SlotStore + ?Sized>(&mut self, mode: SlotMode, slots: &S) {
        self.open = true;
        self.leave_settings();
        self.front = FrontScreen::Slots;
        self.slot_mode = mode;
        self.front_selected = 0;
        self.front_message = None;
        self.refresh_slots(slots);
    }

    /// Opens the read-only INVENTORY screen.
    ///
    /// The screen draws the last [`PauseMenu::set_status`] view; with none set
    /// it shows one disabled placeholder row, exactly like the other empty
    /// front-end lists.
    pub fn open_inventory(&mut self) {
        self.open = true;
        self.leave_settings();
        self.front = FrontScreen::Inventory;
        self.front_selected = 0;
        self.front_message = None;
    }

    /// Replaces the live status the INVENTORY screen shows.
    ///
    /// The app refreshes it from the values the HUD draws; the menu owns no
    /// gameplay state. The weapon list is capped like every other front-end
    /// list and every field is sanitised when it is drawn. `None` hides the
    /// INVENTORY row from the pause list again.
    pub fn set_status(&mut self, status: Option<StatusView>) {
        self.status = status.map(|mut status| {
            status.weapons.truncate(STATUS_WEAPON_MAX);
            status
        });
        // The pause list may have just shrunk under the cursor.
        self.selected = self.selected.min(self.pause_row_count() - 1);
        self.clamp_front_selection();
    }

    /// Live status shown by the INVENTORY screen, if one was set.
    pub fn status(&self) -> Option<&StatusView> {
        self.status.as_ref()
    }

    /// Re-reads the slot list from the store.
    ///
    /// The menu refreshes itself after every save or load it performs; call
    /// this when the store changed behind its back (another process wrote a
    /// slot, the app switched profiles). At most [`MAX_SLOTS`] slots are read.
    pub fn refresh_slots<S: SlotStore + ?Sized>(&mut self, slots: &S) {
        let count = slots.slot_count().min(MAX_SLOTS);
        self.slot_views = (0..count).map(|index| slots.state(index)).collect();
        if self.front == FrontScreen::Slots {
            self.clamp_front_selection();
        }
    }

    /// Mission list shown by MISSION SELECT.
    pub fn missions(&self) -> &[MissionEntry] {
        &self.missions
    }

    /// Replaces the mission list; at most [`FRONT_LIST_MAX`] entries are kept.
    pub fn set_missions(&mut self, missions: Vec<MissionEntry>) {
        self.missions = missions.into_iter().take(FRONT_LIST_MAX).collect();
        self.clamp_front_selection();
    }

    /// Markers shown by MAP.
    pub fn map_markers(&self) -> &[MapMarker] {
        &self.map_markers
    }

    /// Replaces the map markers; at most [`FRONT_LIST_MAX`] entries are kept
    /// and non-finite positions are replaced with the origin.
    pub fn set_map_markers(&mut self, markers: Vec<MapMarker>) {
        self.map_markers = markers
            .into_iter()
            .take(FRONT_LIST_MAX)
            .map(|mut marker| {
                if !marker.position.0.is_finite() || !marker.position.1.is_finite() {
                    marker.position = (0.0, 0.0);
                }
                marker
            })
            .collect();
        if self
            .active_waypoint
            .is_some_and(|index| index >= self.map_markers.len())
        {
            self.active_waypoint = None;
        }
        self.clamp_front_selection();
    }

    /// Marker currently set as the waypoint.
    pub fn active_waypoint(&self) -> Option<usize> {
        self.active_waypoint
    }

    /// Sanitised MAP zoom factor.
    pub fn map_zoom(&self) -> f32 {
        self.map_zoom_value()
    }

    /// Whether the slot screen is in save or load mode.
    pub fn slot_mode(&self) -> SlotMode {
        self.slot_mode
    }

    /// Last status line of a front-end screen.
    pub fn front_message(&self) -> Option<&str> {
        self.front_message.as_deref()
    }

    /// Cursor inside the active front-end screen.
    pub fn front_selected(&self) -> usize {
        self.front_selected
    }

    /// Takes the one-shot front-end outcome, if any.
    ///
    /// The app polls this after every [`PauseMenu::handle`] /
    /// [`PauseMenu::handle_with`] call; the menu queues at most one command.
    pub fn take_command(&mut self) -> Option<MenuCommand> {
        self.command.take()
    }

    fn map_zoom_value(&self) -> f32 {
        finite_clamp(self.map_zoom, MAP_ZOOM_MIN, MAP_ZOOM_MAX, 1.0)
    }

    fn clamp_front_selection(&mut self) {
        let count = self.front_row_count();
        self.front_selected = if count == 0 {
            0
        } else {
            self.front_selected.min(count - 1)
        };
    }

    /// Selectable rows of the active front-end screen (a placeholder counts).
    fn front_row_count(&self) -> usize {
        match self.front {
            FrontScreen::None => 0,
            FrontScreen::MainMenu => MAIN_MENU_ENTRIES.len(),
            FrontScreen::MissionSelect => self.missions.len().max(1),
            FrontScreen::Map => self.map_markers.len().max(1),
            FrontScreen::Slots => self.slot_views.len().max(1),
            FrontScreen::Inventory => self.status_row_count(),
        }
    }

    /// Rows the INVENTORY screen draws: five status rows plus one row per
    /// weapon (or the empty placeholder).
    fn status_row_count(&self) -> usize {
        match &self.status {
            Some(status) => 5 + status.weapons.len().clamp(1, STATUS_WEAPON_MAX),
            None => 1,
        }
    }

    /// The front-end screen as a plain-data model, or `None` when the pause
    /// list is showing.
    fn front_model(&self) -> Option<crate::ui::MenuModel> {
        use crate::ui::MenuRow;

        let (title, subtitle, rows, hints): (String, String, Vec<MenuRow>, &str) =
            match self.front {
                FrontScreen::None => return None,
                FrontScreen::MainMenu => (
                    "FERGE".to_string(),
                    "MAIN MENU - PROLOGUE".to_string(),
                    MAIN_MENU_ENTRIES
                        .iter()
                        .map(|entry| MenuRow {
                            label: entry.label().to_string(),
                            value: String::new(),
                            enabled: true,
                        })
                        .collect(),
                    "UP/DOWN SELECT   ENTER CONFIRM   ESC BACK",
                ),
                FrontScreen::MissionSelect => (
                    "MISSION SELECT".to_string(),
                    "CHOOSE A MISSION".to_string(),
                    if self.missions.is_empty() {
                        vec![MenuRow {
                            label: "NO MISSIONS".to_string(),
                            value: String::new(),
                            enabled: false,
                        }]
                    } else {
                        self.missions
                            .iter()
                            .map(|mission| MenuRow {
                                label: mission.title.clone(),
                                value: if mission.locked {
                                    "LOCKED".to_string()
                                } else {
                                    mission.detail.clone()
                                },
                                enabled: !mission.locked,
                            })
                            .collect()
                    },
                    "UP/DOWN SELECT   ENTER START   ESC BACK",
                ),
                FrontScreen::Map => (
                    "MAP".to_string(),
                    format!("LUDENDORFF - ZOOM {:.2}X", self.map_zoom_value()),
                    if self.map_markers.is_empty() {
                        vec![MenuRow {
                            label: "NO MAP MARKERS".to_string(),
                            value: String::new(),
                            enabled: false,
                        }]
                    } else {
                        self.map_markers
                            .iter()
                            .enumerate()
                            .map(|(index, marker)| MenuRow {
                                label: marker.name.clone(),
                                value: if self.active_waypoint == Some(index) {
                                    if marker.detail.is_empty() {
                                        "ACTIVE".to_string()
                                    } else {
                                        format!("ACTIVE  {}", marker.detail)
                                    }
                                } else {
                                    marker.detail.clone()
                                },
                                enabled: true,
                            })
                            .collect()
                    },
                    "UP/DOWN MARKER   LEFT/RIGHT ZOOM   ENTER SET WAYPOINT   ESC BACK",
                ),
                FrontScreen::Slots => (
                    match self.slot_mode {
                        SlotMode::Save => "SAVE GAME",
                        SlotMode::Load => "LOAD GAME",
                    }
                    .to_string(),
                    if self.slot_views.is_empty() {
                        "NO SAVE SLOTS".to_string()
                    } else {
                        format!(
                            "SLOT {} OF {}",
                            self.slot_index().unwrap_or(0) + 1,
                            self.slot_views.len()
                        )
                    },
                    if self.slot_views.is_empty() {
                        vec![MenuRow {
                            label: "NO SAVE SLOTS".to_string(),
                            value: String::new(),
                            enabled: false,
                        }]
                    } else {
                        self.slot_views
                            .iter()
                            .enumerate()
                            .map(|(index, state)| MenuRow {
                                label: format!("SLOT {}", index + 1),
                                value: match state {
                                    SlotState::Empty => "EMPTY".to_string(),
                                    SlotState::Occupied(header) => header.summary(),
                                    SlotState::Corrupt => "CORRUPT".to_string(),
                                },
                                enabled: match self.slot_mode {
                                    SlotMode::Save => true,
                                    SlotMode::Load => matches!(state, SlotState::Occupied(_)),
                                },
                            })
                            .collect()
                    },
                    "UP/DOWN SLOT   LEFT/RIGHT SAVE OR LOAD   ENTER CONFIRM   ESC BACK",
                ),
                FrontScreen::Inventory => (
                    "INVENTORY".to_string(),
                    "PLAYER STATUS".to_string(),
                    match &self.status {
                        Some(status) => status.rows(),
                        None => vec![MenuRow {
                            label: "NO STATUS".to_string(),
                            value: String::new(),
                            enabled: false,
                        }],
                    },
                    "UP/DOWN SELECT   ESC BACK",
                ),
            };

        Some(crate::ui::MenuModel {
            title,
            subtitle,
            selected: self.front_selected.min(rows.len().saturating_sub(1)),
            rows,
            footer: match &self.front_message {
                Some(message) => format!("{message}   {hints}"),
                None => hints.to_string(),
            },
            settings: None,
            settings_selected: 0,
        })
    }

    /// Consumes one frame of front-end navigation.
    fn handle_front(
        &mut self,
        up: bool,
        down: bool,
        left: bool,
        right: bool,
        enter: bool,
        services: &mut MenuServices<'_>,
    ) -> MenuAction {
        if up || down || left || right {
            self.front_message = None;
        }
        let count = self.front_row_count();
        if count > 0 {
            // Clamp first: a hostile caller can set the cursor past the list,
            // and `(usize::MAX + 1) % count` would overflow in debug builds.
            let current = self.front_selected.min(count - 1);
            if up {
                self.front_selected = (current + count - 1) % count;
            } else if down {
                self.front_selected = (current + 1) % count;
            } else {
                self.front_selected = current;
            }
        } else {
            self.front_selected = 0;
        }

        match self.front {
            FrontScreen::None => MenuAction::None,
            FrontScreen::MainMenu => self.activate_main_menu(enter, services),
            FrontScreen::MissionSelect => {
                if enter {
                    self.activate_mission();
                }
                MenuAction::None
            }
            FrontScreen::Map => {
                if left || right {
                    self.adjust_map_zoom(if right { 1.0 } else { -1.0 });
                }
                if enter {
                    self.activate_waypoint();
                }
                MenuAction::None
            }
            FrontScreen::Slots => {
                if left || right {
                    self.slot_mode = match self.slot_mode {
                        SlotMode::Save => SlotMode::Load,
                        SlotMode::Load => SlotMode::Save,
                    };
                    self.front_message = None;
                }
                if enter {
                    self.activate_slot(services);
                }
                MenuAction::None
            }
            // Read-only: the cursor still moves, but no row changes state.
            FrontScreen::Inventory => MenuAction::None,
        }
    }

    fn activate_main_menu(
        &mut self,
        enter: bool,
        services: &mut MenuServices<'_>,
    ) -> MenuAction {
        if !enter {
            return MenuAction::None;
        }
        let entry = MAIN_MENU_ENTRIES[self.front_selected.min(MAIN_MENU_ENTRIES.len() - 1)];
        match entry {
            MainMenuEntry::Continue => {
                self.close_menu();
                MenuAction::Resume
            }
            MainMenuEntry::NewGame => {
                self.command = Some(MenuCommand::NewGame);
                self.close_menu();
                MenuAction::None
            }
            MainMenuEntry::LoadGame => {
                match services.slots.as_deref() {
                    Some(slots) => self.open_slots(SlotMode::Load, slots),
                    None => {
                        self.front = FrontScreen::Slots;
                        self.slot_mode = SlotMode::Load;
                        self.front_selected = 0;
                        self.slot_views.clear();
                        self.front_message = Some("NO SAVE STORE".to_string());
                    }
                }
                MenuAction::None
            }
            MainMenuEntry::MissionSelect => {
                self.front = FrontScreen::MissionSelect;
                self.front_selected = 0;
                MenuAction::None
            }
            MainMenuEntry::Map => {
                self.front = FrontScreen::Map;
                self.front_selected = 0;
                MenuAction::None
            }
            MainMenuEntry::Settings => {
                self.settings_open = true;
                self.settings_page = AUDIO_PAGE;
                self.settings_selected = 0;
                MenuAction::None
            }
            MainMenuEntry::Quit => {
                self.close_menu();
                MenuAction::Quit
            }
        }
    }

    fn activate_mission(&mut self) {
        if self.missions.is_empty() {
            self.front_message = Some("NO MISSIONS".to_string());
            return;
        }
        let index = self.front_selected.min(self.missions.len() - 1);
        if self.missions[index].locked {
            self.front_message = Some("MISSION LOCKED".to_string());
            return;
        }
        self.command = Some(MenuCommand::StartMission(index));
        self.close_menu();
    }

    fn adjust_map_zoom(&mut self, direction: f32) {
        let current = self.map_zoom_value();
        self.map_zoom = finite_clamp(
            current + direction * MAP_ZOOM_STEP,
            MAP_ZOOM_MIN,
            MAP_ZOOM_MAX,
            1.0,
        );
    }

    fn activate_waypoint(&mut self) {
        if self.map_markers.is_empty() {
            self.front_message = Some("NO MAP MARKERS".to_string());
            return;
        }
        let index = self.front_selected.min(self.map_markers.len() - 1);
        self.active_waypoint = Some(index);
        self.command = Some(MenuCommand::SetWaypoint(index));
        self.front_message = Some(format!("WAYPOINT: {}", self.map_markers[index].name));
    }

    /// Selected slot, or `None` when the store has no slots.
    fn slot_index(&self) -> Option<usize> {
        if self.slot_views.is_empty() {
            None
        } else {
            Some(self.front_selected.min(self.slot_views.len() - 1))
        }
    }

    fn activate_slot(&mut self, services: &mut MenuServices<'_>) {
        let Some(index) = self.slot_index() else {
            self.front_message = Some("NO SAVE SLOTS".to_string());
            return;
        };
        match self.slot_mode {
            SlotMode::Save => self.save_slot(index, services),
            SlotMode::Load => self.load_slot(index, services),
        }
        if let Some(slots) = services.slots.as_deref() {
            self.refresh_slots(slots);
        }
    }

    fn save_slot(&mut self, index: usize, services: &mut MenuServices<'_>) {
        let MenuServices { slots, session } = services;
        let (Some(slots), Some(session)) = (slots.as_deref_mut(), session.as_deref_mut()) else {
            self.front_message = Some("SAVE UNAVAILABLE".to_string());
            return;
        };
        let payload = session.snapshot();
        let header = session.header();
        self.front_message = Some(match slots.write(index, header, &payload) {
            Ok(()) => format!("SAVED SLOT {}", index + 1),
            Err(error) => error.text().to_string(),
        });
    }

    fn load_slot(&mut self, index: usize, services: &mut MenuServices<'_>) {
        match self.slot_views.get(index) {
            Some(SlotState::Occupied(_)) => {}
            Some(SlotState::Corrupt) => {
                self.front_message = Some("SLOT IS CORRUPT".to_string());
                return;
            }
            Some(SlotState::Empty) => {
                self.front_message = Some("SLOT IS EMPTY".to_string());
                return;
            }
            None => {
                self.front_message = Some(SlotError::OutOfRange.text().to_string());
                return;
            }
        }
        let MenuServices { slots, session } = services;
        let (Some(slots), Some(session)) = (slots.as_deref_mut(), session.as_deref_mut()) else {
            self.front_message = Some("LOAD UNAVAILABLE".to_string());
            return;
        };
        self.front_message = Some(match slots.read(index) {
            Ok(payload) => match session.restore(&payload) {
                Ok(()) => format!("LOADED SLOT {}", index + 1),
                Err(error) => error.text().to_string(),
            },
            Err(error) => error.text().to_string(),
        });
    }

    /// Hash of every value the front-end rows draw.
    ///
    /// [`MenuFingerprint`] is `Copy`, so strings are folded into one stable
    /// FNV-1a value instead of being stored.
    fn front_data_fingerprint(&self) -> u64 {
        const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut hash = OFFSET;
        let mut eat = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(PRIME);
            }
        };
        for mission in &self.missions {
            eat(mission.title.as_bytes());
            eat(&[0]);
            eat(mission.detail.as_bytes());
            eat(&[u8::from(mission.locked)]);
        }
        for marker in &self.map_markers {
            eat(marker.name.as_bytes());
            eat(&[0]);
            eat(marker.detail.as_bytes());
            eat(&marker.position.0.to_bits().to_le_bytes());
            eat(&marker.position.1.to_bits().to_le_bytes());
        }
        eat(&self.active_waypoint.unwrap_or(usize::MAX).to_le_bytes());
        eat(&self.map_zoom.to_bits().to_le_bytes());
        eat(&[match self.slot_mode {
            SlotMode::Save => 0,
            SlotMode::Load => 1,
        }]);
        for state in &self.slot_views {
            match state {
                SlotState::Empty => eat(&[0]),
                SlotState::Corrupt => eat(&[1]),
                SlotState::Occupied(header) => {
                    eat(&[2]);
                    eat(header.title.as_bytes());
                    eat(&[0]);
                    eat(header.detail.as_bytes());
                    eat(&header.play_time_secs.to_le_bytes());
                }
            }
        }
        if let Some(message) = &self.front_message {
            eat(message.as_bytes());
        }
        // The pause list only changes when a status appears or disappears, so
        // its bit is always hashed; the values themselves only shape the
        // INVENTORY screen and are hashed while it is showing.
        if let Some(status) = &self.status {
            eat(&[1]);
            if self.front == FrontScreen::Inventory {
                for weapon in &status.weapons {
                    eat(weapon.slot.as_bytes());
                    eat(&[0]);
                    eat(weapon.name.as_bytes());
                    eat(&[0]);
                    eat(&weapon.magazine.to_le_bytes());
                    eat(&weapon.reserve.to_le_bytes());
                }
                eat(&status.health.to_bits().to_le_bytes());
                eat(&status.max_health.to_bits().to_le_bytes());
                eat(&status.cash.to_le_bytes());
                eat(&status.wanted.to_le_bytes());
                if let Some(activity) = &status.activity {
                    eat(activity.as_bytes());
                }
                eat(&[0xff]);
                eat(status.mission.as_bytes());
            }
        }
        hash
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
            render_scale: self.render_scale.to_bits(),
            overlay_in_hdr: self.overlay_in_hdr,
            invert_y: self.invert_y,
            master_bus: self.master_bus.enabled,
            eq_low_db: self.master_bus.eq_low_db.to_bits(),
            eq_mid_db: self.master_bus.eq_mid_db.to_bits(),
            eq_high_db: self.master_bus.eq_high_db.to_bits(),
            limiter: self.master_bus.limiter,
            limiter_threshold: self.master_bus.limiter_threshold.to_bits(),
            binding_action: self.binding_action,
            bindings: bindings_fingerprint(&self.bindings),
            capturing: self.capturing,
            binding_message: self.binding_message,
            reset_armed: self.reset_armed,
            restart_enabled,
            front: self.front,
            front_selected: self.front_selected,
            front_data: self.front_data_fingerprint(),
        }
    }

    /// Consumes one frame. Returns the action the app should perform.
    ///
    /// The main item list behaves exactly as before. Tab opens the settings
    /// pages; there Tab/Shift-Tab switch pages, Up/Down move the row cursor
    /// and Left/Right edit the row through the same option logic as the main
    /// items. Escape closes the settings view first. A front-end screen (see
    /// [`PauseMenu::open_main_menu`]) takes the same navigation before the
    /// pause list.
    pub fn handle(&mut self, keys: MenuKeys) -> MenuAction {
        self.handle_with(keys, MenuServices::default())
    }

    /// [`PauseMenu::handle`] with the services the save/load screens need.
    ///
    /// The app keeps calling `handle` (or `update`) for the pause list; it
    /// passes its slot store and live session here while the front-end save or
    /// load screens are in use.
    pub fn handle_with(
        &mut self,
        keys: MenuKeys,
        mut services: MenuServices<'_>,
    ) -> MenuAction {
        // `selected` is a public field: clamp it before any branch indexes or
        // wraps it, so a hostile write never survives a frame - even while the
        // menu is closed or another screen owns the input.
        self.selected = self.selected.min(self.pause_row_count() - 1);
        let esc_key = keys.esc && !self.prev.esc;
        let up_key = keys.up && !self.prev.up;
        let down_key = keys.down && !self.prev.down;
        let left_key = keys.left && !self.prev.left;
        let right_key = keys.right && !self.prev.right;
        let enter_key = keys.enter && !self.prev.enter;
        let tab = keys.tab && !self.prev.tab;
        let shift = keys.shift;
        let pressed = keys.held & !self.prev.held;
        self.prev = keys;

        // The pad backend feeds gamepad buttons through `held`; a press is an
        // edge like any key, so the pad drives the same navigation as the
        // keyboard without a second code path.
        let pad = |key: Key| pressed & (1u128 << key.key_code()) != 0;
        let esc = esc_key || pad(Key::GamepadB);
        let up = up_key || pad(Key::GamepadDPadUp);
        let down = down_key || pad(Key::GamepadDPadDown);
        let left = left_key || pad(Key::GamepadDPadLeft);
        let right = right_key || pad(Key::GamepadDPadRight);
        let enter = enter_key || pad(Key::GamepadA);

        // Capture mode swallows every key: Escape cancels, anything else is
        // the new binding. Navigation resumes on the next frame. A capture can
        // never outlive its menu: a closed menu drops it instead of consuming
        // keys invisibly (the menu's `open` field is public).
        if self.capturing {
            if !self.open {
                self.capturing = false;
            } else {
                if esc {
                    self.capturing = false;
                    self.binding_message = Some(BindingMessage::Cancelled);
                } else if let Some(key) = first_pressed_key(pressed) {
                    self.finish_capture(key);
                }
                return MenuAction::None;
            }
        }

        // RESET DEFAULTS is armed by the first Enter and only fires on the
        // second; any other key press disarms it. Both the held-mask diff and
        // the discrete navigation edges count, since synthetic key frames
        // (menu callers, tests) may set one without the other.
        let any_press = pressed != 0 || esc || up || down || left || right || tab || enter;
        if self.reset_armed && any_press && !enter {
            self.reset_armed = false;
        }

        if esc {
            if self.settings_open {
                self.settings_open = false;
                return MenuAction::None;
            }
            if self.front != FrontScreen::None {
                if self.front == FrontScreen::MainMenu {
                    self.close_menu();
                    return MenuAction::Resume;
                }
                // The inventory is opened from the pause list, so closing it
                // returns there instead of to the main menu.
                self.front = if self.front == FrontScreen::Inventory {
                    FrontScreen::None
                } else {
                    FrontScreen::MainMenu
                };
                self.front_selected = 0;
                self.front_message = None;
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

        if self.front != FrontScreen::None {
            return self.handle_front(up, down, left, right, enter, &mut services);
        }

        // The frame-wide clamp above keeps this wrap arithmetic in range.
        let count = self.pause_row_count();
        if up {
            self.selected = (self.selected + count - 1) % count;
        }
        if down {
            self.selected = (self.selected + 1) % count;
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
            MenuItem::Inventory => {
                if enter {
                    self.open_inventory();
                }
            }
            MenuItem::TemporalAa => {
                if enter || left || right {
                    self.taa = !self.taa;
                    self.dirty = true;
                }
            }
            MenuItem::RenderScale => {
                if left || right {
                    let delta = if right {
                        RENDER_SCALE_STEP
                    } else {
                        -RENDER_SCALE_STEP
                    };
                    self.render_scale = stepped_render_scale(self.render_scale, delta);
                    self.dirty = true;
                }
            }
            MenuItem::OverlayInHdr => {
                if enter || left || right {
                    self.overlay_in_hdr = !self.overlay_in_hdr;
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
                    if self.reset_armed {
                        self.reset_armed = false;
                        self.bindings = default_action_map();
                        self.binding_load_report = BindingLoadReport::default();
                        self.binding_touched.clear();
                        self.bindings_reset = true;
                        self.arm_edges_from_held();
                        self.binding_message = Some(BindingMessage::DefaultsRestored);
                        self.dirty = true;
                    } else {
                        self.reset_armed = true;
                    }
                }
            }
            MenuItem::EqLow => {
                if left || right {
                    let delta = if right { EQ_GAIN_STEP_DB } else { -EQ_GAIN_STEP_DB };
                    self.master_bus.eq_low_db = snap_eq_gain(self.master_bus.eq_low_db + delta);
                    self.dirty = true;
                }
            }
            MenuItem::EqMid => {
                if left || right {
                    let delta = if right { EQ_GAIN_STEP_DB } else { -EQ_GAIN_STEP_DB };
                    self.master_bus.eq_mid_db = snap_eq_gain(self.master_bus.eq_mid_db + delta);
                    self.dirty = true;
                }
            }
            MenuItem::EqHigh => {
                if left || right {
                    let delta = if right { EQ_GAIN_STEP_DB } else { -EQ_GAIN_STEP_DB };
                    self.master_bus.eq_high_db = snap_eq_gain(self.master_bus.eq_high_db + delta);
                    self.dirty = true;
                }
            }
            MenuItem::Limiter => {
                if enter || left || right {
                    self.master_bus.limiter = !self.master_bus.limiter;
                    self.dirty = true;
                }
            }
            MenuItem::LimiterThreshold => {
                if left || right {
                    let delta = if right {
                        LIMITER_THRESHOLD_STEP
                    } else {
                        -LIMITER_THRESHOLD_STEP
                    };
                    self.master_bus.limiter_threshold =
                        snap_limiter_threshold(self.master_bus.limiter_threshold + delta);
                    self.dirty = true;
                }
            }
            MenuItem::MasterBus => {
                if enter || left || right {
                    self.master_bus.enabled = !self.master_bus.enabled;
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
    /// Entries are applied one at a time in name order. Unknown names are
    /// reported and skipped; a hand-edited INI cannot silently put two
    /// prologue actions on one key (the first action keeps the key, the later
    /// override is refused and reported); reserved keys and gamepad keys (no
    /// prologue input path) are refused so an entry can never silently unbind
    /// an action. When the effective value of a repeated action names no key,
    /// earlier values from the settings file are tried newest-first, so an
    /// invalid later line cannot destroy an earlier valid binding. The report
    /// is available through [`PauseMenu::binding_load_report`] and summarized
    /// on the BINDINGS row.
    pub fn load_bindings<O: BindingOverrideSource + ?Sized>(&mut self, overrides: &O) {
        self.bindings = default_action_map();
        self.binding_touched.clear();
        self.bindings_reset = false;
        self.reset_armed = false;
        self.binding_load_report = BindingLoadReport::default();

        // Actions outside the prologue's rebindable set are loaded last: they
        // are never resolved by the prologue input path, so letting them share
        // a key must not refuse a legitimate prologue override.
        let mut unmanaged: Vec<(&str, &str)> = Vec::new();
        for (action_name, key_name) in overrides.active_overrides() {
            let Some(action) = Action::from_name(action_name) else {
                self.binding_load_report
                    .unknown_actions
                    .push(action_name.clone());
                if Key::from_name(key_name).is_none() {
                    self.binding_load_report
                        .unknown_keys
                        .push(key_name.clone());
                }
                continue;
            };
            // The effective value first, then the earlier duplicates
            // newest-first: a later line that names no key must not hide an
            // earlier valid one. Each rejected name is reported.
            let mut accepted = None;
            for candidate in std::iter::once(key_name.as_str()).chain(
                overrides
                    .superseded(action_name)
                    .iter()
                    .rev()
                    .map(String::as_str),
            ) {
                match Key::from_name(candidate) {
                    Some(key) => {
                        accepted = Some((candidate, key));
                        break;
                    }
                    None => self
                        .binding_load_report
                        .unknown_keys
                        .push(candidate.to_string()),
                }
            }
            let Some((key_name, key)) = accepted else {
                continue;
            };
            if reserved_label(key).is_some() {
                self.binding_load_report
                    .reserved
                    .push((action_name.clone(), key));
                continue;
            }
            if key_vkey(key).is_none() {
                self.binding_load_report
                    .unsupported_devices
                    .push((action_name.clone(), key));
                continue;
            }
            if !REBINDABLE_ACTIONS.contains(&action) {
                unmanaged.push((action_name.as_str(), key_name));
                continue;
            }
            if let Some(other) = self.bindings.conflicting_action(key, action) {
                self.binding_load_report
                    .conflicts
                    .push((action_name.clone(), key, other));
                continue;
            }
            // The conflict was checked above, so this cannot fail.
            let _ = self.bindings.rebind_action(action, key);
        }
        if !unmanaged.is_empty() {
            self.bindings.apply_overrides(unmanaged);
        }

        let by_name_and_key = |a: &(String, Key), b: &(String, Key)| {
            (a.0.as_str(), a.1.key_code()).cmp(&(b.0.as_str(), b.1.key_code()))
        };
        self.binding_load_report.unknown_actions.sort();
        self.binding_load_report.unknown_actions.dedup();
        self.binding_load_report.unknown_keys.sort();
        self.binding_load_report.unknown_keys.dedup();
        self.binding_load_report.conflicts.sort_by(|a, b| {
            (a.0.as_str(), a.1.key_code(), a.2.name())
                .cmp(&(b.0.as_str(), b.1.key_code(), b.2.name()))
        });
        self.binding_load_report.conflicts.dedup();
        self.binding_load_report.reserved.sort_by(by_name_and_key);
        self.binding_load_report.reserved.dedup();
        self.binding_load_report.unsupported_devices.sort_by(by_name_and_key);
        self.binding_load_report.unsupported_devices.dedup();

        self.binding_message = if self.binding_load_report.is_empty() {
            None
        } else {
            Some(BindingMessage::LoadWarning)
        };
        // Re-arming from the held snapshot (not an all-false reset) keeps a
        // key that is already down from manufacturing a fresh Jump/Interact/
        // Reload edge on the next resolve after a reload.
        self.arm_edges_from_held();
        self.capturing = false;
    }

    /// Problems found by the last [`PauseMenu::load_bindings`].
    pub fn binding_load_report(&self) -> &BindingLoadReport {
        &self.binding_load_report
    }

    /// Minimal binding overrides relative to the defaults, sorted by action.
    ///
    /// The persisted format stores one key per action, so a multi-key action
    /// is represented by its first key (see
    /// [`ActionMap::binding_overrides`]).
    pub fn binding_overrides(&self) -> Vec<(String, String)> {
        self.bindings.binding_overrides(&default_action_map())
    }

    /// Folds the live binding state into persisted overrides without dropping
    /// entries the live map does not manage.
    ///
    /// Only actions the player actually rebound (or every action the prologue
    /// owns after a confirmed RESET) are replaced; unknown action names,
    /// unknown key names, gamepad entries, other engine actions and other
    /// forward-compatible lines survive an unrelated save such as a volume
    /// change.
    pub fn merge_binding_overrides<S: BindingOverrideStore + ?Sized>(
        &mut self,
        persisted: &mut S,
    ) {
        if self.bindings_reset {
            // RESET DEFAULTS only owns the prologue's rebindable actions.
            // Entries for other engine actions (vehicle, camera, custom)
            // are not shown or edited here and must survive like unknown
            // future ones.
            let managed: Vec<String> = persisted
                .active_overrides()
                .keys()
                .filter(|action| match Action::from_name(action) {
                    Some(action) => REBINDABLE_ACTIONS.contains(&action),
                    None => false,
                })
                .cloned()
                .collect();
            for action in managed {
                persisted.remove_override(&action);
                persisted.clear_superseded(&action);
            }
        } else {
            for action in &self.binding_touched {
                persisted.remove_override(action);
                persisted.clear_superseded(action);
            }
        }
        for (action, key) in self.binding_overrides() {
            // The menu resolved this action against the real vocabulary, so
            // every older candidate is dead once its choice is written back.
            persisted.clear_superseded(&action);
            persisted.set_override(action, key);
        }
        self.binding_touched.clear();
        self.bindings_reset = false;
    }

    /// Action currently shown on the BINDINGS row.
    fn selected_binding_action(&self) -> Action {
        REBINDABLE_ACTIONS[self.binding_action.min(REBINDABLE_ACTIONS.len() - 1)]
    }

    /// Whether the next key press is being captured.
    pub fn is_capturing(&self) -> bool {
        self.capturing
    }

    /// Applies a captured key to the selected action and records the outcome.
    ///
    /// Re-capturing a key the action already owns keeps every other key: the
    /// most common capture is pressing the key that is already bound, and it
    /// must not silently collapse Move Forward's `W`+`Arrow Up` to one key.
    /// A genuinely new key replaces the action's key set; the persisted format
    /// stores one key per action, so that limit is shown in the message.
    fn finish_capture(&mut self, key: Key) {
        let action = self.selected_binding_action();
        if let Some(purpose) = reserved_label(key) {
            self.binding_message = Some(BindingMessage::Reserved { key, purpose });
            self.capturing = false;
            return;
        }
        if self.bindings.is_bound(action, key) {
            self.binding_message = Some(BindingMessage::Bound { action, key });
            self.arm_edges_from_held();
            self.capturing = false;
            return;
        }
        match self.bindings.rebind_action(action, key) {
            Ok(()) => {
                self.binding_message = Some(BindingMessage::Bound { action, key });
                self.binding_touched.insert(action.name());
                self.arm_edges_from_held();
                self.dirty = true;
            }
            Err(RebindError::Conflict { action: other }) => {
                self.binding_message = Some(BindingMessage::Conflict { key, action: other });
            }
        }
        self.capturing = false;
    }

    /// Seeds the edge-trigger state from the keys already held this frame, so
    /// finishing a capture (or resetting/loading bindings) cannot manufacture
    /// a press of Jump/Interact/Reload on the frame the mission resumes.
    fn arm_edges_from_held(&mut self) {
        let edge = |action: Action| {
            self.bindings
                .keys_for_action(action)
                .into_iter()
                .any(|key| self.prev.held & (1u128 << key.key_code()) != 0)
        };
        let edges = BindingEdges {
            jump: edge(Action::Jump),
            interact: edge(Action::Interact),
            reload: edge(Action::Reload),
        };
        self.binding_edges = edges;
    }

    /// Every effective key of `action`, joined for display.
    fn keys_display(&self, action: Action) -> String {
        let keys = self.bindings.keys_for_action(action);
        if keys.is_empty() {
            "UNBOUND".to_string()
        } else {
            keys.iter()
                .map(|key| key.display_name())
                .collect::<Vec<_>>()
                .join(" / ")
        }
    }

    /// Right-hand text of the BINDINGS row.
    fn binding_row_value(&self) -> String {
        if self.capturing {
            return format!(
                "PRESS KEY FOR {} - ESC CANCELS",
                self.selected_binding_action().display_name()
            );
        }
        // A successful capture shows the resulting key set, not just the key
        // that was pressed (which may have been added to a multi-key action).
        if let Some(BindingMessage::Bound { action, .. }) = self.binding_message {
            return format!("{}: {}", action.display_name(), self.keys_display(action));
        }
        if let Some(message) = self.binding_message {
            return message.text();
        }
        let action = self.selected_binding_action();
        format!("{}: {}", action.display_name(), self.keys_display(action))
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
    ///
    /// A front-end screen (main menu, mission select, map, slots) replaces the
    /// pause list unless the settings pages are open on top of it.
    pub fn model(&self, restart_enabled: bool) -> crate::ui::MenuModel {
        use crate::ui::MenuRow;

        if !self.settings_open {
            if let Some(model) = self.front_model() {
                return model;
            }
        }

        let rows = (0..self.pause_row_count())
            .filter_map(|index| self.pause_item(index))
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
    fn new_sanitises_non_finite_options() {
        let menu = PauseMenu::new(f32::NAN, false, f32::NAN);
        assert_eq!(menu.master_volume, 1.0);
        assert_eq!(menu.sensitivity, 1.0);

        let menu = PauseMenu::new(f32::INFINITY, false, f32::NEG_INFINITY);
        assert_eq!(menu.master_volume, 1.0);
        assert_eq!(menu.sensitivity, 0.25);

        let menu = PauseMenu::new(-0.5, false, 0.0);
        assert_eq!(menu.master_volume, 0.0);
        assert_eq!(menu.sensitivity, 0.25);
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
    fn audio_page_renders_the_master_bus_rows() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.handle(tab_keys(false));
        menu.handle(MenuKeys::default());

        let page = texts(&menu, viewport);
        for expected in [
            "MASTER BUS",
            "EQ LOW",
            "EQ MID",
            "EQ HIGH",
            "LIMITER",
            "LIMITER THRESHOLD",
            "-2.5 DB",
            "-1.0 DB",
            "+0.5 DB",
            "0.80",
        ] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }
    }

    #[test]
    fn master_bus_rows_edit_sliders_and_toggles() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.handle(tab_keys(false));
        menu.handle(MenuKeys::default());

        // Rows 3..=8 are EQ LOW, EQ MID, EQ HIGH, LIMITER, THRESHOLD, MASTER BUS.
        select_row(&mut menu, 3);
        let before = menu.fingerprint(true);
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!((menu.master_bus.eq_low_db - -2.0).abs() < 1e-5);
        assert!(menu.take_dirty());
        assert_ne!(before, menu.fingerprint(true), "fingerprint tracks EQ low");

        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!((menu.master_bus.eq_mid_db - -0.5).abs() < 1e-5);

        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, true, false, false));
        menu.handle(MenuKeys::default());
        assert!((menu.master_bus.eq_high_db - 0.0).abs() < 1e-5);

        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        assert!(!menu.master_bus.limiter, "Enter toggles the limiter");

        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!((menu.master_bus.limiter_threshold - 0.81).abs() < 1e-5);

        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        assert!(!menu.master_bus.enabled, "Enter toggles the master bus");
        assert!(menu.take_dirty());
    }

    #[test]
    fn master_bus_values_round_trip_through_the_settings_ini() {
        use ow_platform::settings::EngineSettings;

        let options = MasterBusOptions {
            enabled: false,
            eq_low_db: -6.0,
            eq_mid_db: 3.5,
            eq_high_db: 1.0,
            limiter: false,
            limiter_threshold: 0.55,
        };
        let base = EngineSettings::default();
        let text = options.merge_into_ini(&base.to_ini());

        // The engine still parses its own values from the merged file.
        let parsed = EngineSettings::from_ini(&text);
        assert_eq!(parsed.audio.master_volume, base.audio.master_volume);
        assert_eq!(parsed.audio.muted, base.audio.muted);
        // The master-bus keys live in the audio section and round-trip.
        assert_eq!(MasterBusOptions::from_ini(&text), options);

        // Merging again replaces the keys instead of duplicating them.
        let again = options.merge_into_ini(&text);
        assert_eq!(again.matches("eq_low_db=").count(), 1, "{again}");
        assert_eq!(MasterBusOptions::from_ini(&again), options);

        // A file without an audio section gains one.
        let bare = options.merge_into_ini("[engine]\nlast_slot=2\n");
        assert!(bare.contains("[audio]"), "{bare}");
        assert_eq!(MasterBusOptions::from_ini(&bare), options);
    }

    #[test]
    fn master_bus_ini_ignores_malformed_values_and_clamps() {
        let defaults = MasterBusOptions::default();
        let text = "\
[audio]
master_bus=maybe
eq_low_db=not_a_number
eq_mid_db=99
limiter_threshold=NaN
limiter=yes
";
        let options = MasterBusOptions::from_ini(text);
        assert_eq!(options.enabled, defaults.enabled);
        assert_eq!(options.eq_low_db, defaults.eq_low_db);
        assert_eq!(options.eq_mid_db, EQ_GAIN_MAX_DB, "out of range gains clamp");
        assert_eq!(options.limiter_threshold, defaults.limiter_threshold);
        assert!(options.limiter);

        // Keys outside [audio] are not ours and stay ignored.
        let elsewhere = MasterBusOptions::from_ini("[input]\nmaster_bus=0\n");
        assert_eq!(elsewhere.enabled, defaults.enabled);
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
    fn video_settings_page_toggles_overlay_hdr() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.handle(tab_keys(false)); // open settings on AUDIO
        menu.handle(MenuKeys::default());
        menu.handle(tab_keys(false)); // AUDIO -> VIDEO
        menu.handle(MenuKeys::default());

        let page = texts(&menu, viewport);
        for expected in ["VIDEO", "RENDERING", "OVERLAYS IN HDR", "ON"] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }

        // Row 1 is OVERLAYS IN HDR (row 0 is TEMPORAL AA); Right toggles it.
        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        let before = menu.fingerprint(true);
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert!(!menu.overlay_in_hdr, "Right must toggle overlays out of HDR");
        assert!(
            menu.take_dirty(),
            "toggling the overlay policy must flag the settings dirty"
        );
        assert_ne!(
            before,
            menu.fingerprint(true),
            "fingerprint tracks the overlay policy"
        );

        let page = texts(&menu, viewport);
        assert!(
            page.iter().filter(|text| *text == "OFF").count() >= 2,
            "both video toggles must read OFF: {page:?}"
        );

        // Enter toggles it back exactly like the other rows.
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        assert!(menu.overlay_in_hdr);
    }

    #[test]
    fn video_settings_page_edits_render_scale() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.handle(tab_keys(false)); // open settings on AUDIO
        menu.handle(MenuKeys::default());
        menu.handle(tab_keys(false)); // AUDIO -> VIDEO
        menu.handle(MenuKeys::default());

        let page = texts(&menu, viewport);
        for expected in ["RENDERING", "RENDER SCALE", "1.00X"] {
            assert!(
                page.iter().any(|text| text == expected),
                "missing {expected}: {page:?}"
            );
        }

        // Row 2 is RENDER SCALE (rows 0/1 are the two toggles).
        for _ in 0..2 {
            menu.handle(keys(false, false, true, false, false, false));
            menu.handle(MenuKeys::default());
        }
        let before = menu.fingerprint(true);
        menu.handle(keys(false, false, false, false, true, false));
        menu.handle(MenuKeys::default());
        assert_eq!(menu.render_scale, 1.05, "Right steps the scale up");
        assert!(menu.take_dirty(), "editing the scale must flag settings dirty");
        assert_ne!(
            before,
            menu.fingerprint(true),
            "fingerprint tracks render scale"
        );

        // Left walks it back and the row clamps at the schema minimum.
        menu.render_scale = RENDER_SCALE_MIN;
        menu.handle(keys(false, false, false, true, false, false));
        menu.handle(MenuKeys::default());
        assert_eq!(menu.render_scale, RENDER_SCALE_MIN);
        let page = texts(&menu, viewport);
        assert!(
            page.iter().any(|text| text == "0.25X"),
            "missing 0.25X: {page:?}"
        );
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
        menu.render_scale = 0.5;
        assert_ne!(base, menu.fingerprint(true), "render_scale");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.overlay_in_hdr = false;
        assert_ne!(base, menu.fingerprint(true), "overlay_in_hdr");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.invert_y = true;
        assert_ne!(base, menu.fingerprint(true), "invert_y");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.master_bus.enabled = false;
        assert_ne!(base, menu.fingerprint(true), "master_bus");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.master_bus.eq_low_db = 1.0;
        assert_ne!(base, menu.fingerprint(true), "eq_low_db");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.master_bus.eq_mid_db = 1.0;
        assert_ne!(base, menu.fingerprint(true), "eq_mid_db");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.master_bus.eq_high_db = 1.0;
        assert_ne!(base, menu.fingerprint(true), "eq_high_db");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.master_bus.limiter = false;
        assert_ne!(base, menu.fingerprint(true), "limiter");

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.master_bus.limiter_threshold = 0.5;
        assert_ne!(base, menu.fingerprint(true), "limiter_threshold");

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

    #[test]
    fn fingerprint_tracks_the_binding_map() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let before = menu.fingerprint(true);
        assert_eq!(menu.binding_message, None);

        menu.load_bindings(&BTreeMap::from([(
            "move_forward".to_string(),
            "j".to_string(),
        )]));
        assert_eq!(
            menu.binding_message, None,
            "a clean load leaves no message to change the fingerprint"
        );
        assert_ne!(
            before,
            menu.fingerprint(true),
            "the BINDINGS row now shows a different key set"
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
    fn capture_skips_keys_the_window_cannot_poll() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());

        // A gamepad bit has no window input path: it is ignored, not captured.
        menu.handle(MenuKeys {
            held: 1u128 << Key::GamepadA.key_code(),
            ..MenuKeys::default()
        });
        assert!(menu.is_capturing(), "a gamepad key must not finish the capture");
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::W, Key::ArrowUp]
        );

        // When both arrive together the usable key still wins.
        menu.handle(MenuKeys {
            held: (1u128 << Key::GamepadA.key_code()) | (1u128 << Key::J.key_code()),
            ..MenuKeys::default()
        });
        assert!(!menu.is_capturing());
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
        assert!(menu.reset_armed, "the first Enter only arms the reset");
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::J],
            "nothing is restored before confirmation"
        );
        assert!(!menu.take_dirty(), "arming must not persist");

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
    fn reset_confirmation_is_disarmed_by_another_key() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true)); // start capture
        menu.handle(MenuKeys::default());
        press(&mut menu, Key::J);
        menu.take_dirty();

        menu.handle(keys(false, false, true, false, false, false)); // RESET DEFAULTS
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true)); // arm
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, true, false, false, false, false)); // Up
        assert!(!menu.reset_armed);
        menu.handle(MenuKeys::default());

        // A later Enter on the row only arms again instead of resetting.
        menu.handle(keys(false, false, true, false, false, false));
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true));
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::J]
        );
    }

    #[test]
    fn moving_the_selection_disarms_reset_confirmation() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, true, false, false, false)); // RESET DEFAULTS
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true)); // arm
        assert!(menu.reset_armed);

        menu.set_selected(0); // mouse hover moved to another row
        assert!(!menu.reset_armed, "the confirm gesture belongs to its row");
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
    fn a_later_unknown_binding_falls_back_to_the_earlier_valid_one() {
        use ow_platform::settings::EngineSettings;

        let settings = EngineSettings::from_ini("[input]\nbind.jump=j\nbind.jump=garbage\n");
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.load_bindings(&settings.input.bindings);

        assert_eq!(
            menu.bindings().keys_for_action(Action::Jump),
            vec![Key::J],
            "the later unknown key must not discard the earlier valid one"
        );
        assert!(
            menu.binding_load_report()
                .unknown_keys
                .contains(&"garbage".to_string()),
            "the rejected value is reported: {:?}",
            menu.binding_load_report()
        );
        assert_eq!(menu.binding_message, Some(BindingMessage::LoadWarning));

        // Saving keeps the value the menu resolved to and forgets the bad
        // candidate instead of writing it back.
        let mut persisted = settings;
        menu.merge_binding_overrides(&mut persisted.input.bindings);
        let reparsed = EngineSettings::from_ini(&persisted.to_ini());
        assert_eq!(reparsed.input.bindings.get("jump"), Some(&"j".to_string()));
        assert!(reparsed.input.bindings.superseded("jump").is_empty());
    }

    #[test]
    fn valid_binding_duplicates_still_take_the_last_value_in_the_menu() {
        use ow_platform::settings::EngineSettings;

        for (text, expected) in [
            ("[input]\nbind.jump=j\nbind.jump=k\n", Key::K),
            ("[input]\nbind.jump=garbage\nbind.jump=j\n", Key::J),
        ] {
            let settings = EngineSettings::from_ini(text);
            let mut menu = PauseMenu::new(0.8, false, 1.0);
            menu.load_bindings(&settings.input.bindings);
            assert_eq!(
                menu.bindings().keys_for_action(Action::Jump),
                vec![expected],
                "{text}"
            );
        }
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

    #[test]
    fn recapturing_an_existing_key_keeps_the_other_keys() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);

        // Move Forward already owns W and Arrow Up: pressing W again must not
        // collapse it to one key, and it must not mark the settings dirty.
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        press(&mut menu, Key::W);
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::W, Key::ArrowUp]
        );
        assert!(!menu.take_dirty(), "a same-key recapture is a no-op");

        // Sprint has two shifts; re-capturing either keeps both.
        menu.binding_action = 5;
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        press(&mut menu, Key::ShiftRight);
        assert_eq!(
            menu.bindings().keys_for_action(Action::Sprint),
            vec![Key::ShiftLeft, Key::ShiftRight]
        );
        assert!(!menu.take_dirty());
    }

    #[test]
    fn capturing_a_new_key_replaces_the_set_and_reports_it() {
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
        assert_eq!(
            menu.binding_row_value(),
            "MOVE FORWARD: J",
            "the row shows the resulting key set"
        );
        assert!(menu.take_dirty());
    }

    #[test]
    fn reserved_keys_are_refused_by_capture() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());

        // F is enter_exit in InputState; binding it would double-trigger.
        press(&mut menu, Key::F);
        assert_eq!(
            menu.binding_message,
            Some(BindingMessage::Reserved {
                key: Key::F,
                purpose: "ENTER/EXIT"
            })
        );
        assert!(menu.binding_message.unwrap().text().contains("RESERVED"));
        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::W, Key::ArrowUp]
        );
        assert!(!menu.take_dirty());
    }

    #[test]
    fn loading_refuses_gamepad_and_reserved_overrides() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.load_bindings(&BTreeMap::from([
            ("jump".to_string(), "gamepad_a".to_string()),
            ("attack".to_string(), "f".to_string()),
        ]));

        assert_eq!(
            menu.bindings().keys_for_action(Action::Jump),
            vec![Key::Space],
            "a dead gamepad key must not unbind jump"
        );
        assert_eq!(
            menu.bindings().keys_for_action(Action::Attack),
            vec![Key::MouseLeft],
            "the reserved F key must not be bound"
        );
        let report = menu.binding_load_report();
        assert_eq!(
            report.unsupported_devices,
            vec![("jump".to_string(), Key::GamepadA)]
        );
        assert_eq!(report.reserved, vec![("attack".to_string(), Key::F)]);
        assert_eq!(menu.binding_message, Some(BindingMessage::LoadWarning));
    }

    #[test]
    fn loading_refuses_a_shared_key_override() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.load_bindings(&BTreeMap::from([(
            "move_forward".to_string(),
            "space".to_string(),
        )]));

        assert_eq!(
            menu.bindings().keys_for_action(Action::MoveForward),
            vec![Key::W, Key::ArrowUp],
            "the later override is refused, the default stays"
        );
        assert_eq!(
            menu.bindings().keys_for_action(Action::Jump),
            vec![Key::Space]
        );
        assert_eq!(
            menu.binding_load_report().conflicts,
            vec![("move_forward".to_string(), Key::Space, Action::Jump)]
        );
        assert!(menu.binding_load_report().summary().is_some());
    }

    #[test]
    fn merge_keeps_entries_the_live_map_does_not_manage() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut persisted = BTreeMap::from([
            ("jump".to_string(), "k".to_string()),
            ("future_action".to_string(), "q".to_string()),
            ("reload".to_string(), "not_a_key".to_string()),
        ]);
        menu.load_bindings(&persisted);
        assert_eq!(menu.bindings().keys_for_action(Action::Jump), vec![Key::K]);

        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        press(&mut menu, Key::J); // rebind Move Forward only
        assert!(menu.take_dirty());

        menu.merge_binding_overrides(&mut persisted);
        assert_eq!(persisted.get("move_forward"), Some(&"j".to_string()));
        assert_eq!(persisted.get("jump"), Some(&"k".to_string()));
        assert_eq!(
            persisted.get("future_action"),
            Some(&"q".to_string()),
            "unknown actions survive an unrelated save"
        );
        assert_eq!(
            persisted.get("reload"),
            Some(&"not_a_key".to_string()),
            "unknown keys survive an unrelated save"
        );
    }

    #[test]
    fn confirmed_reset_drops_known_entries_but_keeps_future_ones() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut persisted = BTreeMap::from([
            ("jump".to_string(), "j".to_string()),
            ("future_action".to_string(), "q".to_string()),
        ]);
        menu.load_bindings(&persisted);
        assert_eq!(menu.bindings().keys_for_action(Action::Jump), vec![Key::J]);

        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, true, false, false, false)); // RESET DEFAULTS
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true)); // arm
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true)); // confirm
        assert!(menu.take_dirty());

        menu.merge_binding_overrides(&mut persisted);
        assert!(!persisted.contains_key("jump"), "{persisted:?}");
        assert_eq!(persisted.get("future_action"), Some(&"q".to_string()));
    }

    #[test]
    fn confirmed_reset_keeps_known_actions_the_prologue_does_not_manage() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut persisted = BTreeMap::from([
            ("jump".to_string(), "j".to_string()),
            ("vehicle_accelerate".to_string(), "k".to_string()),
            ("custom:7".to_string(), "q".to_string()),
        ]);
        menu.load_bindings(&persisted);

        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, true, false, false, false)); // RESET DEFAULTS
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true)); // arm
        menu.handle(MenuKeys::default());
        menu.handle(keys(false, false, false, false, false, true)); // confirm
        assert!(menu.take_dirty());

        menu.merge_binding_overrides(&mut persisted);
        assert!(!persisted.contains_key("jump"), "{persisted:?}");
        assert_eq!(
            persisted.get("vehicle_accelerate"),
            Some(&"k".to_string()),
            "an engine action the prologue never edits survives"
        );
        assert_eq!(persisted.get("custom:7"), Some(&"q".to_string()));
    }

    #[test]
    fn menu_keys_derive_every_edge_from_one_snapshot() {
        let held = |keys: &[Key]| {
            keys.iter()
                .fold(0u128, |mask, key| mask | (1u128 << key.key_code()))
        };

        let keys = MenuKeys::from_held(held(&[Key::W]));
        assert!(keys.up && !keys.down);
        let keys = MenuKeys::from_held(held(&[Key::ArrowDown, Key::A]));
        assert!(keys.down && keys.left && !keys.up);
        let keys = MenuKeys::from_held(held(&[Key::Enter, Key::Tab, Key::ShiftLeft]));
        assert!(keys.enter && keys.tab && keys.shift);
        let keys = MenuKeys::from_held(held(&[Key::E]));
        assert!(keys.enter, "E is the alternate confirm key");
        let keys = MenuKeys::from_held(held(&[Key::Escape]));
        assert!(keys.esc);
    }

    #[test]
    fn capture_does_not_leak_a_jump_edge_on_resume() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.binding_action = 4; // Jump

        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        press(&mut menu, Key::J);
        assert_eq!(menu.bindings().keys_for_action(Action::Jump), vec![Key::J]);

        // J is still held on the frames after the capture: no fresh jump edge.
        let mut held = std::collections::HashSet::from([Key::J]);
        assert!(!menu.resolve_input(|key| held.contains(&key)).jump);
        assert!(!menu.resolve_input(|key| held.contains(&key)).jump);

        held.clear();
        menu.resolve_input(|key| held.contains(&key));
        held.insert(Key::J);
        assert!(menu.resolve_input(|key| held.contains(&key)).jump);
    }

    #[test]
    fn loading_bindings_does_not_leak_an_edge_for_a_held_key() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        // One frame with Jump's default Space held: `prev.held` now knows it.
        menu.handle(key_press(Key::Space));

        menu.load_bindings(&BTreeMap::new());
        let held = std::collections::HashSet::from([Key::Space]);
        assert!(
            !menu.resolve_input(|key| held.contains(&key)).jump,
            "loading bindings must arm edges from the held snapshot"
        );

        // Releasing and pressing again still reports the real edge.
        menu.resolve_input(|_| false);
        assert!(menu.resolve_input(|key| held.contains(&key)).jump);
    }

    /// The pointer path must not steer a capture. The app already returns
    /// before its hover/click handling while capturing; enforcing it here too
    /// means the guarantee holds for every caller of the public
    /// [`PauseMenu::set_selected`], not just for that one.
    #[test]
    fn capture_freezes_pointer_selection() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        assert!(menu.is_capturing());

        let row = menu.settings_selected;
        let action = menu.selected_binding_action();
        menu.set_selected(0);
        assert!(
            menu.is_capturing(),
            "a pointer move must not cancel an open capture"
        );
        assert_eq!(
            menu.settings_selected, row,
            "a pointer move must not move the cursor away from the captured row"
        );

        // The captured key lands on the row the player started the capture on.
        press(&mut menu, Key::J);
        assert_eq!(menu.settings_selected, row);
        assert_eq!(menu.bindings().keys_for_action(action), vec![Key::J]);
    }

    #[test]
    fn closed_menu_drops_a_zombie_capture() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        assert!(menu.is_capturing());

        menu.open = false; // external close, bypassing close_menu
        menu.handle(MenuKeys::default());
        assert!(
            !menu.is_capturing(),
            "a capture must not consume keys while the menu is hidden"
        );
    }

    #[test]
    fn opening_another_screen_drops_a_capture() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        open_input_page(&mut menu);
        select_row(&mut menu, 2);
        menu.handle(keys(false, false, false, false, false, true));
        menu.handle(MenuKeys::default());
        assert!(menu.is_capturing(), "Enter on BINDINGS starts a capture");

        // The capture belongs to the settings page; replacing that page with
        // another screen must not leave it consuming keys invisibly.
        menu.open_main_menu();
        menu.handle(MenuKeys::default());
        assert!(
            !menu.is_capturing(),
            "a capture must not outlive the settings page it was opened on"
        );
    }

    // -- Deterministic hostile sweep ---------------------------------------
    //
    // A fixed-seed xorshift drives the menu's public inputs through their
    // hostile classes (inconsistent key frames, reserved keys, unknown vkeys,
    // simultaneous capture, huge selections, duplicate/many items, poisoned
    // sliders, garbage binding overrides, degenerate viewports and rapid
    // open/close/capture interleavings). Every frame re-checks the menu's
    // invariants; the per-frame observable dump makes a same-seed replay
    // comparable bit for bit. A failure names the seed and step, so it
    // reproduces exactly.

    /// Deterministic xorshift64 generator: the same seed replays the same run.
    struct SweepRng(u64);

    impl SweepRng {
        fn new(seed: u64) -> Self {
            Self(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next_u64() % n as u64) as usize
        }

        fn chance(&mut self, one_in: u64) -> bool {
            self.next_u64().is_multiple_of(one_in)
        }

        fn flip(&mut self) -> bool {
            self.next_u64() & 1 != 0
        }

        /// A float from the raw bit space, biased toward the hostile classes.
        fn hostile_f32(&mut self) -> f32 {
            match self.below(10) {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                3 => -0.0,
                4 => f32::MAX,
                5 => f32::MIN,
                6 => f32::MIN_POSITIVE,
                7 => f32::EPSILON,
                _ => f32::from_bits(self.next_u64() as u32),
            }
        }
    }

    /// A string with every class of hostile content a caller can hand over.
    fn hostile_text(rng: &mut SweepRng, max_chars: usize) -> String {
        let len = rng.below(max_chars + 1);
        (0..len)
            .map(|_| match rng.below(10) {
                0 => '\n',
                1 => '\u{7}',
                2 => '\u{0}',
                3 => 'é',
                4 => '中',
                5 => ' ',
                6 => '-',
                _ => char::from(b'a' + rng.below(26) as u8),
            })
            .collect()
    }

    /// A selection index from every hostile class: past the end, saturated,
    /// absurdly large and ordinary.
    fn hostile_index(rng: &mut SweepRng) -> usize {
        match rng.below(8) {
            0 => usize::MAX,
            1 => usize::MAX - rng.below(4),
            2 => 1_000_000,
            3 => 0,
            _ => rng.next_u64() as usize,
        }
    }

    /// One hostile key frame.
    ///
    /// Covers everything held, everything released, every bit (including
    /// vkeys no `Key` knows), reserved keys, pad buttons and - while a capture
    /// is open - several keys (reserved, pad and usable) in the same frame.
    /// The discrete fields are sometimes scrambled independently of `held`,
    /// because they are public and a caller can set them out of sync.
    fn hostile_keys(rng: &mut SweepRng, capturing: bool) -> MenuKeys {
        let held = match rng.below(14) {
            0 => 0,
            1 => (1u128 << 91) - 1,
            2 => u128::MAX,
            3 => 1u128 << Key::Escape.key_code(),
            4 => (1u128 << Key::Enter.key_code()) | (1u128 << Key::Escape.key_code()),
            5 => (1u128 << Key::GamepadA.key_code()) | (1u128 << Key::GamepadB.key_code()),
            6 => (1u128 << Key::Tab.key_code()) | (1u128 << Key::ShiftLeft.key_code()),
            7 => (1u128 << Key::F.key_code()) | (1u128 << Key::J.key_code()),
            8 => 1u128 << 127,
            9 => 1u128 << 91,
            _ => (rng.next_u64() as u128) & (rng.next_u64() as u128),
        };
        let mut keys = MenuKeys::from_held(held);
        if capturing && rng.chance(2) {
            keys.held |= 1u128 << Key::Escape.key_code();
            keys.held |= 1u128 << Key::GamepadA.key_code();
            keys.held |= 1u128 << Key::K.key_code();
        }
        if rng.chance(3) {
            keys.esc = rng.flip();
            keys.up = rng.flip();
            keys.down = rng.flip();
            keys.left = rng.flip();
            keys.right = rng.flip();
            keys.enter = rng.flip();
            keys.tab = rng.flip();
            keys.shift = rng.flip();
        }
        keys
    }

    /// Persisted overrides with unknown actions, shared keys, pad keys,
    /// reserved keys, unknown keys, empty names and oversized names.
    fn hostile_overrides(rng: &mut SweepRng) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for _ in 0..rng.below(6) {
            let action = match rng.below(9) {
                0 => Action::ALL[rng.below(Action::ALL.len())].name(),
                1 => REBINDABLE_ACTIONS[rng.below(REBINDABLE_ACTIONS.len())].name(),
                2 => "not_an_action".to_string(),
                3 => format!("custom:{}", rng.below(9)),
                4 => "A".repeat(64 + rng.below(4096)),
                5 => "jump".to_string(),
                6 => String::new(),
                _ => hostile_text(rng, 16),
            };
            let key = match rng.below(12) {
                0 => match Key::from_key_code(rng.below(91) as u32) {
                    Some(key) => key.name().to_string(),
                    None => "not_a_key".to_string(),
                },
                1 => "gamepad_a".to_string(),
                2 => "f".to_string(),
                3 => "not_a_key".to_string(),
                4 => "K".repeat(64 + rng.below(4096)),
                5 => "j".to_string(),
                6 => "space".to_string(),
                7 => "escape".to_string(),
                8 => "tab".to_string(),
                9 => String::new(),
                _ => hostile_text(rng, 12),
            };
            map.insert(action, key);
        }
        map
    }

    /// A viewport from every hostile class: degenerate, 1x1, reference,
    /// compact floor, non-finite, huge, negative and random.
    fn hostile_viewport(rng: &mut SweepRng) -> ow_math::Vec2 {
        match rng.below(16) {
            0 => ow_math::Vec2::new(0.0, 0.0),
            1 => ow_math::Vec2::new(1.0, 1.0),
            2 => ow_math::Vec2::new(320.0, 200.0),
            3 => ow_math::Vec2::new(1280.0, 720.0),
            4 => ow_math::Vec2::new(1280.0, crate::hud::PAUSE_MIN_VIEWPORT_H),
            5 => ow_math::Vec2::new(f32::NAN, 720.0),
            6 => ow_math::Vec2::new(1280.0, f32::NAN),
            7 => ow_math::Vec2::new(f32::INFINITY, f32::INFINITY),
            8 => ow_math::Vec2::new(f32::NEG_INFINITY, 240.0),
            9 => ow_math::Vec2::new(1e30, 1e30),
            10 => ow_math::Vec2::new(f32::MAX, f32::MAX),
            11 => ow_math::Vec2::new(-32.0, -32.0),
            12 => ow_math::Vec2::new(0.0, 720.0),
            13 => ow_math::Vec2::new(1280.0, 0.0),
            _ => ow_math::Vec2::new(rng.hostile_f32(), rng.hostile_f32()),
        }
    }

    /// Every number a laid-out command carries must be finite.
    fn assert_finite_commands(commands: &[crate::ui::UiCommand], viewport: ow_math::Vec2) {
        use crate::ui::UiCommand;
        for command in commands {
            let numbers: Vec<f32> = match command {
                UiCommand::Rect { rect, color } => {
                    vec![rect.x, rect.y, rect.w, rect.h, color[0], color[1], color[2], color[3]]
                }
                UiCommand::Outline {
                    rect,
                    width,
                    color,
                } => vec![
                    rect.x, rect.y, rect.w, rect.h, *width, color[0], color[1], color[2], color[3],
                ],
                UiCommand::Text {
                    position,
                    scale,
                    color,
                    ..
                } => vec![
                    position.x,
                    position.y,
                    *scale,
                    color[0],
                    color[1],
                    color[2],
                    color[3],
                ],
                UiCommand::TextRight {
                    right,
                    y,
                    scale,
                    color,
                    ..
                } => vec![*right, *y, *scale, color[0], color[1], color[2], color[3]],
                UiCommand::TextCentered {
                    center_x,
                    y,
                    scale,
                    color,
                    ..
                } => vec![*center_x, *y, *scale, color[0], color[1], color[2], color[3]],
            };
            for number in numbers {
                assert!(
                    number.is_finite(),
                    "{command:?} carries a non-finite number on {viewport:?}"
                );
            }
        }
    }

    /// Lays the current screen out for `viewport` and hit-tests hostile
    /// pointer positions (non-finite, far outside the panel, huge).
    fn check_layout(menu: &PauseMenu, viewport: ow_math::Vec2) {
        let tree = menu.model(true).tree(viewport);
        let commands = tree.layout(viewport);
        if viewport.x.is_finite() && viewport.y.is_finite() {
            assert_finite_commands(&commands, viewport);
        }
        for point in [
            ow_math::Vec2::new(f32::NAN, f32::NAN),
            ow_math::Vec2::new(f32::INFINITY, f32::NEG_INFINITY),
            ow_math::Vec2::new(1e30, -1e30),
            ow_math::Vec2::new(-1.0, -1.0),
            ow_math::Vec2::new(viewport.x * 0.5, viewport.y * 0.5),
            ow_math::Vec2::new(viewport.x + 1e6, viewport.y + 1e6),
        ] {
            if let Some(rect) = tree.hit_test(viewport, point) {
                assert!(
                    rect.x.is_finite()
                        && rect.y.is_finite()
                        && rect.w.is_finite()
                        && rect.h.is_finite(),
                    "hit {rect:?} for {point:?} on {viewport:?}"
                );
            }
        }
    }

    /// State invariants every frame must leave behind.
    fn check_menu_invariants(menu: &PauseMenu) {
        assert!(
            menu.binding_action < REBINDABLE_ACTIONS.len(),
            "binding action {} is past {}",
            menu.binding_action,
            REBINDABLE_ACTIONS.len()
        );
        assert!(menu.missions.len() <= FRONT_LIST_MAX);
        assert!(menu.map_markers.len() <= FRONT_LIST_MAX);
        assert!(menu.slot_views.len() <= MAX_SLOTS);
        if let Some(index) = menu.active_waypoint {
            assert!(index < menu.map_markers.len(), "waypoint {index} is gone");
        }
        let rows = menu.front_row_count();
        if rows > 0 {
            assert!(
                menu.front_selected < rows,
                "front selection {} is past {rows} rows",
                menu.front_selected
            );
        }
        if menu.settings_open() {
            let router = menu.settings();
            assert!(!router.pages().is_empty());
            assert!(router.page_index() < router.pages().len());
            assert!(router.selected() < router.row_count().max(1));
        }
        // The pause selection is recovered by every frame, whichever screen
        // owns the input.
        assert!(
            menu.selected < MENU_ITEMS.len(),
            "pause selection {} is past {} items",
            menu.selected,
            MENU_ITEMS.len()
        );
        // A capture is a mode of the settings page and never outlives it or
        // the menu that owns it.
        assert!(!menu.is_capturing() || menu.settings_open());
        assert!(!menu.is_capturing() || menu.open);
        // Sliders always render a finite fraction in range.
        for page in menu.settings().pages() {
            for row in page.rows() {
                if let SettingsKind::Slider { value } = row.kind {
                    assert!(
                        value.is_finite() && (0.0..=1.0).contains(&value),
                        "{} renders a hostile slider fraction {value}",
                        row.label
                    );
                }
            }
        }
        let alpha = menu.fade_alpha();
        assert!(
            alpha.is_finite() && (0.0..=1.0).contains(&alpha),
            "fade {alpha}"
        );
        let zoom = menu.map_zoom();
        assert!(
            zoom.is_finite() && (MAP_ZOOM_MIN..=MAP_ZOOM_MAX).contains(&zoom),
            "map zoom {zoom}"
        );
    }

    /// One exact, replayable description of the whole menu state after a frame.
    fn observable(menu: &PauseMenu, action: MenuAction) -> String {
        format!(
            "open={open} selected={selected} volume={volume:08x} muted={muted} \
             sensitivity={sensitivity:08x} taa={taa} overlay={overlay} invert_y={invert_y} bus={bus:?} \
             settings_open={settings_open} page={page} row={row} front={front:?} \
             front_selected={front_selected} missions={missions:?} markers={markers:?} \
             waypoint={waypoint:?} zoom={zoom:08x} slots={slots:?} slot_mode={slot_mode:?} \
             capturing={capturing} binding_action={binding_action} message={message:?} \
             bindings={bindings:?} load_report={load_report:?} reset_armed={reset_armed} \
             bindings_reset={bindings_reset} touched={touched:?} edges={edges:?} \
             prev={prev:?} fade={fade:?} fingerprint={fingerprint:?} action={action:?} \
             command={command:?} dirty={dirty}",
            open = menu.open,
            selected = menu.selected,
            volume = menu.master_volume.to_bits(),
            muted = menu.muted,
            sensitivity = menu.sensitivity.to_bits(),
            taa = menu.taa,
            overlay = menu.overlay_in_hdr,
            invert_y = menu.invert_y,
            bus = (
                menu.master_bus.enabled,
                menu.master_bus.eq_low_db.to_bits(),
                menu.master_bus.eq_mid_db.to_bits(),
                menu.master_bus.eq_high_db.to_bits(),
                menu.master_bus.limiter,
                menu.master_bus.limiter_threshold.to_bits(),
            ),
            settings_open = menu.settings_open,
            page = menu.settings_page,
            row = menu.settings_selected,
            front = menu.screen(),
            front_selected = menu.front_selected,
            missions = menu.missions,
            markers = menu.map_markers,
            waypoint = menu.active_waypoint,
            zoom = menu.map_zoom.to_bits(),
            slots = menu.slot_views,
            slot_mode = menu.slot_mode,
            capturing = menu.capturing,
            binding_action = menu.binding_action,
            message = menu.binding_message,
            // `bindings_snapshot` is sorted; `ActionMap`'s Debug prints a
            // HashMap whose order is not stable between instances.
            bindings = menu.bindings.bindings_snapshot(),
            load_report = menu.binding_load_report,
            reset_armed = menu.reset_armed,
            bindings_reset = menu.bindings_reset,
            touched = menu.binding_touched,
            edges = menu.binding_edges,
            prev = menu.prev,
            fade = menu.fade,
            fingerprint = menu.fingerprint(true),
            action = action,
            command = menu.command,
            dirty = menu.dirty,
        )
    }

    /// What a seeded run actually covered, so a silent no-op run is caught.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct SweepCoverage {
        frames: usize,
        layouts: usize,
        capturing: usize,
        settings: usize,
        front_main: usize,
        front_mission: usize,
        front_map: usize,
        front_slots: usize,
        waypoints: usize,
        commands: usize,
        actions: usize,
        dirty: usize,
        closed: usize,
    }

    /// One seeded run: `steps` hostile frames, invariants checked every frame.
    fn run_sweep(seed: u64, steps: usize) -> (Vec<String>, SweepCoverage) {
        let mut rng = SweepRng::new(seed);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut slots = FakeSlots::with_saved(3, b"CHECKPOINT");
        let mut session = FakeSession::new(b"LIVE");
        let mut persisted: BTreeMap<String, String> = BTreeMap::new();
        let mut coverage = SweepCoverage::default();
        let mut lines = Vec::with_capacity(steps);

        for step in 0..steps {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                for _ in 0..1 + rng.below(3) {
                    match rng.below(17) {
                        0 => menu.open = rng.flip(),
                        1 => menu.set_selected(hostile_index(&mut rng)),
                        2 => menu.selected = hostile_index(&mut rng),
                        3 => {
                            let count = rng.below(13);
                            menu.set_missions(
                                (0..count)
                                    .map(|_| MissionEntry {
                                        title: if rng.chance(2) {
                                            "DUPLICATE".to_string()
                                        } else {
                                            hostile_text(&mut rng, 30)
                                        },
                                        detail: hostile_text(&mut rng, 20),
                                        locked: rng.flip(),
                                    })
                                    .collect(),
                            );
                        }
                        4 => {
                            let count = rng.below(13);
                            menu.set_map_markers(
                                (0..count)
                                    .map(|_| MapMarker {
                                        name: if rng.chance(2) {
                                            "DUPLICATE".to_string()
                                        } else {
                                            hostile_text(&mut rng, 30)
                                        },
                                        detail: hostile_text(&mut rng, 20),
                                        position: (rng.hostile_f32(), rng.hostile_f32()),
                                    })
                                    .collect(),
                            );
                        }
                        5 => {
                            menu.master_volume = rng.hostile_f32();
                            menu.sensitivity = rng.hostile_f32();
                            menu.muted = rng.flip();
                        }
                        6 => {
                            menu.master_bus.eq_low_db = rng.hostile_f32();
                            menu.master_bus.eq_mid_db = rng.hostile_f32();
                            menu.master_bus.eq_high_db = rng.hostile_f32();
                            menu.master_bus.limiter_threshold = rng.hostile_f32();
                            menu.master_bus.limiter = rng.flip();
                            menu.master_bus.enabled = rng.flip();
                        }
                        7 => {
                            menu.taa = rng.flip();
                            menu.overlay_in_hdr = rng.flip();
                            menu.invert_y = rng.flip();
                        }
                        8 => menu.load_bindings(&hostile_overrides(&mut rng)),
                        9 => {
                            menu.merge_binding_overrides(&mut persisted);
                            if persisted.len() > 32 {
                                persisted.clear();
                            }
                        }
                        10 => match rng.below(6) {
                            0 => menu.open_main_menu(),
                            1 => menu.open_mission_select(),
                            2 => menu.open_map(),
                            3 => menu.open_slots(SlotMode::Load, &slots),
                            4 => menu.open_slots(SlotMode::Save, &slots),
                            _ => menu.refresh_slots(&slots),
                        },
                        11 => menu.advance_fade(rng.hostile_f32()),
                        12 => {
                            let _ = menu.take_command();
                            let _ = menu.take_dirty();
                        }
                        13 => {
                            // Start a capture through the real navigation path,
                            // then sometimes yank the settings page out from
                            // under it: the capture must not survive that.
                            open_input_page(&mut menu);
                            select_row(&mut menu, 2);
                            let _ = menu.handle(keys(false, false, false, false, false, true));
                            let _ = menu.handle(MenuKeys::default());
                            if rng.flip() {
                                match rng.below(4) {
                                    0 => menu.open_main_menu(),
                                    1 => menu.open_mission_select(),
                                    2 => menu.open_map(),
                                    _ => menu.open_slots(SlotMode::Save, &slots),
                                }
                            }
                        }
                        14 => {
                            let mask = (rng.next_u64() as u128) & (rng.next_u64() as u128);
                            let input =
                                menu.resolve_input(|key| mask & (1u128 << key.key_code()) != 0);
                            for value in [input.forward, input.right] {
                                assert!(value.is_finite(), "resolved axis {value}");
                            }
                        }
                        15 => {
                            // Directed interleaving: a real waypoint, mission
                            // or slot activation, so the data-carrying
                            // commands are always exercised, not only when
                            // the random keys happen to line up.
                            match rng.below(3) {
                                0 => {
                                    if menu.map_markers().is_empty() {
                                        menu.set_map_markers(vec![MapMarker {
                                            name: "FUZZ".to_string(),
                                            detail: String::new(),
                                            position: (0.0, 0.0),
                                        }]);
                                    }
                                    menu.open_map();
                                    let _ = menu.handle(MenuKeys::default());
                                    let _ = menu.handle(keys(
                                        false, false, false, false, false, true,
                                    ));
                                    let _ = menu.handle(MenuKeys::default());
                                }
                                1 => {
                                    menu.open_mission_select();
                                    if menu.missions.iter().all(|mission| mission.locked) {
                                        menu.set_missions(vec![MissionEntry {
                                            title: "FUZZ".to_string(),
                                            detail: String::new(),
                                            locked: false,
                                        }]);
                                    }
                                    if let Some(index) = menu
                                        .missions()
                                        .iter()
                                        .position(|mission| !mission.locked)
                                    {
                                        menu.set_selected(index);
                                        let _ = menu.handle(MenuKeys::default());
                                        let _ = menu.handle(keys(
                                            false, false, false, false, false, true,
                                        ));
                                        let _ = menu.handle(MenuKeys::default());
                                    }
                                }
                                _ => {
                                    menu.open_slots(SlotMode::Save, &slots);
                                    let _ = menu.handle(MenuKeys::default());
                                    let _ = menu.handle_with(
                                        keys(false, false, false, false, false, true),
                                        services(&mut slots, &mut session),
                                    );
                                    let _ = menu.handle(MenuKeys::default());
                                }
                            }
                        }
                        _ => {
                            let keys = hostile_keys(&mut rng, menu.is_capturing());
                            let _ = menu.handle(keys);
                        }
                    }
                }

                let keys = hostile_keys(&mut rng, menu.is_capturing());
                let action = menu.handle_with(keys, services(&mut slots, &mut session));
                check_menu_invariants(&menu);

                let viewport = if step % 3 == 0 {
                    let viewport = hostile_viewport(&mut rng);
                    check_layout(&menu, viewport);
                    coverage.layouts += 1;
                    Some(viewport)
                } else {
                    None
                };

                coverage.frames += 1;
                coverage.capturing += usize::from(menu.is_capturing());
                coverage.settings += usize::from(menu.settings_open());
                coverage.front_main += usize::from(menu.front == FrontScreen::MainMenu);
                coverage.front_mission += usize::from(menu.front == FrontScreen::MissionSelect);
                coverage.front_map += usize::from(menu.front == FrontScreen::Map);
                coverage.front_slots += usize::from(menu.front == FrontScreen::Slots);
                coverage.waypoints += usize::from(menu.active_waypoint.is_some());
                coverage.commands += usize::from(menu.command.is_some());
                coverage.actions += usize::from(action != MenuAction::None);
                coverage.dirty += usize::from(menu.dirty);
                coverage.closed += usize::from(!menu.open);

                let mut line = observable(&menu, action);
                if let Some(viewport) = viewport {
                    line.push_str(&format!(" viewport={viewport:?}"));
                }
                line
            }));
            match outcome {
                Ok(line) => lines.push(line),
                Err(payload) => {
                    let message = payload
                        .downcast_ref::<&str>()
                        .map(|text| text.to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "<non-string panic>".to_string());
                    panic!("hostile sweep panicked at seed {seed:#x} step {step}: {message}");
                }
            }
        }
        (lines, coverage)
    }

    /// Frames each seeded sweep runs.
    const SWEEP_STEPS: usize = 256;

    #[test]
    fn hostile_menu_sweep_never_panics_and_keeps_its_invariants() {
        for seed in [0x1, 0x2, 0x3, 0x4] {
            let (lines, coverage) = run_sweep(seed, SWEEP_STEPS);
            assert_eq!(lines.len(), SWEEP_STEPS, "seed {seed:#x}");
            assert_eq!(coverage.frames, SWEEP_STEPS);
            assert!(coverage.layouts > 0, "seed {seed:#x} never laid out a screen");
        }
    }

    #[test]
    fn hostile_menu_sweep_replays_bit_exactly() {
        const SEED: u64 = 0x00C0_FFEE_1984_2E71;
        let first = run_sweep(SEED, SWEEP_STEPS);
        let second = run_sweep(SEED, SWEEP_STEPS);
        assert_eq!(first, second, "the same seed must replay bit-exactly");
        assert_ne!(
            first,
            run_sweep(SEED ^ 1, SWEEP_STEPS),
            "a different seed must drive a different run"
        );

        // The run is not vacuous: it really visited the hostile surfaces.
        let coverage = first.1;
        assert!(coverage.capturing > 0, "the sweep never held a capture");
        assert!(coverage.settings > 0, "the sweep never opened settings");
        assert!(coverage.front_main > 0, "the sweep never opened the main menu");
        assert!(coverage.front_mission > 0, "the sweep never opened missions");
        assert!(coverage.front_map > 0, "the sweep never opened the map");
        assert!(coverage.front_slots > 0, "the sweep never opened the slots");
        assert!(coverage.waypoints > 0, "the sweep never set a waypoint");
        assert!(coverage.commands > 0, "the sweep never queued a command");
        assert!(coverage.actions > 0, "the sweep never returned an action");
        assert!(coverage.dirty > 0, "the sweep never edited an option");
        assert!(coverage.closed > 0, "the sweep never closed the menu");
    }

    /// Exact digest of the default pause screen's 1280x720 command stream.
    ///
    /// The stream is flattened with `Debug`, which round-trips every f32 and
    /// string exactly, then folded with FNV-1a; `(count, digest)` therefore
    /// pins every command, not a tolerance. The anchors below name the content
    /// so a failure report is readable.
    const DEFAULT_720_COMMANDS: usize = 25;
    const DEFAULT_720_DIGEST: u64 = 0x4873_124e_ade3_24b9;

    #[test]
    fn default_pause_command_stream_at_1280x720_is_unchanged() {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        let commands = menu.model(true).tree(viewport).layout(viewport);

        let mut digest = FNV_OFFSET;
        let mut stream = String::new();
        for command in &commands {
            let line = format!("{command:?}\n");
            for byte in line.bytes() {
                digest ^= u64::from(byte);
                digest = digest.wrapping_mul(FNV_PRIME);
            }
            stream.push_str(&line);
        }

        assert_eq!(
            commands.len(),
            DEFAULT_720_COMMANDS,
            "the default pause command count moved"
        );
        assert_eq!(
            digest, DEFAULT_720_DIGEST,
            "the default 1280x720 pause command stream moved"
        );

        // Readable anchors: the panel, the title, the selected row and its
        // value, and the footer still describe the same screen.
        assert!(stream.contains("text: \"PAUSED\""), "{stream}");
        assert!(stream.contains("text: \"PROLOGUE - LUDENDORFF 2004\""));
        assert!(stream.contains("text: \"RESUME\""));
        assert!(stream.contains("text: \"80%\""));
        assert!(stream.contains("text: \"1.00X\""));
        assert!(stream.contains("UP/DOWN SELECT   LEFT/RIGHT ADJUST   ENTER CONFIRM"));
        assert_eq!(
            commands.first(),
            Some(&crate::ui::UiCommand::Rect {
                rect: crate::hud::pause_panel_rect(viewport),
                color: [0.035, 0.04, 0.05, 0.94],
            }),
            "the panel must stay the first command"
        );
    }

    // -- Front-end flows ---------------------------------------------------

    /// In-memory [`SlotStore`] with the same hostile corners a real one can
    /// report: empty slots, corrupt headers, refused writes and a store that
    /// claims more slots than it holds.
    #[derive(Default)]
    struct FakeSlots {
        entries: Vec<Option<Vec<u8>>>,
        headers: Vec<SlotHeader>,
        corrupt: BTreeSet<usize>,
        refuse_writes: bool,
        reported_slots: Option<usize>,
    }

    impl FakeSlots {
        fn with_slots(count: usize) -> Self {
            Self {
                entries: vec![None; count],
                headers: vec![SlotHeader::default(); count],
                ..Self::default()
            }
        }

        fn with_saved(count: usize, payload: &[u8]) -> Self {
            let mut slots = Self::with_slots(count);
            slots.entries[0] = Some(payload.to_vec());
            slots.headers[0] = SlotHeader {
                title: "BANK STREET".to_string(),
                detail: "STAGE 3".to_string(),
                play_time_secs: 754,
            };
            slots
        }

        fn mark_corrupt(&mut self, index: usize) {
            self.corrupt.insert(index);
        }
    }

    impl SlotStore for FakeSlots {
        fn slot_count(&self) -> usize {
            self.reported_slots.unwrap_or(self.entries.len())
        }

        fn state(&self, index: usize) -> SlotState {
            assert!(
                index < self.slot_count().min(MAX_SLOTS),
                "the menu asked for slot {index} past its own cap"
            );
            if self.corrupt.contains(&index) {
                return SlotState::Corrupt;
            }
            match self.entries.get(index) {
                Some(Some(_)) => SlotState::Occupied(
                    self.headers.get(index).cloned().unwrap_or_default(),
                ),
                Some(None) | None => SlotState::Empty,
            }
        }

        fn read(&self, index: usize) -> Result<Vec<u8>, SlotError> {
            assert!(
                index < self.slot_count().min(MAX_SLOTS),
                "the menu read slot {index} past its own cap"
            );
            match self.entries.get(index) {
                Some(Some(data)) => Ok(data.clone()),
                _ => Err(SlotError::Corrupt),
            }
        }

        fn write(
            &mut self,
            index: usize,
            header: SlotHeader,
            payload: &[u8],
        ) -> Result<(), SlotError> {
            assert!(index < MAX_SLOTS, "the menu wrote slot {index} past its cap");
            if self.refuse_writes {
                return Err(SlotError::WriteRefused);
            }
            if index >= self.entries.len() {
                return Err(SlotError::OutOfRange);
            }
            self.corrupt.remove(&index);
            self.entries[index] = Some(payload.to_vec());
            if index >= self.headers.len() {
                self.headers.resize(index + 1, SlotHeader::default());
            }
            self.headers[index] = header;
            Ok(())
        }
    }

    /// Live session fake: `state` is what a save snapshots and a load restores.
    struct FakeSession {
        state: Vec<u8>,
        loads: usize,
    }

    impl FakeSession {
        fn new(state: &[u8]) -> Self {
            Self {
                state: state.to_vec(),
                loads: 0,
            }
        }
    }

    impl SaveSession for FakeSession {
        fn snapshot(&self) -> Vec<u8> {
            self.state.clone()
        }

        fn restore(&mut self, payload: &[u8]) -> Result<(), SlotError> {
            if payload.first() == Some(&0xff) {
                return Err(SlotError::Corrupt);
            }
            self.state = payload.to_vec();
            self.loads += 1;
            Ok(())
        }

        fn header(&self) -> SlotHeader {
            SlotHeader {
                title: "TEST SAVE".to_string(),
                detail: format!("{} BYTES", self.state.len()),
                play_time_secs: 61,
            }
        }
    }

    fn mission(title: &str, locked: bool) -> MissionEntry {
        MissionEntry {
            title: title.to_string(),
            detail: "DETAIL".to_string(),
            locked,
        }
    }

    fn marker(name: &str, x: f32, y: f32) -> MapMarker {
        MapMarker {
            name: name.to_string(),
            detail: "120 M".to_string(),
            position: (x, y),
        }
    }

    /// Services for one `handle_with` frame.
    fn services<'a>(
        slots: &'a mut FakeSlots,
        session: &'a mut FakeSession,
    ) -> MenuServices<'a> {
        MenuServices {
            slots: Some(slots),
            session: Some(session),
        }
    }

    /// One press through `handle`: the held frame plus the release frame.
    fn press_keys(menu: &mut PauseMenu, keys: MenuKeys) {
        menu.handle(keys);
        menu.handle(MenuKeys::default());
    }

    /// One press through `handle_with`, with services.
    fn press_with(menu: &mut PauseMenu, keys: MenuKeys, services: MenuServices<'_>) {
        menu.handle_with(keys, services);
        menu.handle(MenuKeys::default());
    }

    /// Every command of a tree, as the box it paints.
    fn command_boxes(
        tree: &crate::ui::UiTree,
        viewport: ow_math::Vec2,
    ) -> Vec<crate::ui::Rect> {
        use crate::ui::UiCommand;
        let mut out = Vec::new();
        for command in tree.layout(viewport) {
            match command {
                UiCommand::Rect { rect, .. } | UiCommand::Outline { rect, .. } => out.push(rect),
                UiCommand::Text {
                    text,
                    position,
                    scale,
                    ..
                } => out.push(crate::ui::Rect::new(
                    position.x,
                    position.y,
                    crate::hud::text_width(&text, scale),
                    crate::hud::CHAR_H * scale,
                )),
                UiCommand::TextRight {
                    text,
                    right,
                    y,
                    scale,
                    ..
                } => {
                    let width = crate::hud::text_width(&text, scale);
                    out.push(crate::ui::Rect::new(
                        right - width,
                        y,
                        width,
                        crate::hud::CHAR_H * scale,
                    ));
                }
                UiCommand::TextCentered {
                    text,
                    center_x,
                    y,
                    scale,
                    ..
                } => {
                    let width = crate::hud::text_width(&text, scale);
                    out.push(crate::ui::Rect::new(
                        center_x - width * 0.5,
                        y,
                        width,
                        crate::hud::CHAR_H * scale,
                    ));
                }
            }
        }
        out
    }

    /// The fit-or-refuse contract for one surface.
    ///
    /// Every command - panel, title, rows, footer - stays inside the pause
    /// panel and the window, and its boxes are finite. On a window below the
    /// full-layout floor the documented compact layout takes over: it scrolls
    /// a whole-item window instead of clipping, so the selected row must
    /// still be emitted whole and highlighted.
    fn assert_fit_or_refuse(name: &str, menu: &PauseMenu, viewport: ow_math::Vec2) {
        use crate::hud::{pause_menu_fit, pause_panel_rect, PauseFit};
        use crate::ui::UiCommand;

        let panel = pause_panel_rect(viewport);
        let tree = menu.model(true).tree(viewport);
        for rect in command_boxes(&tree, viewport) {
            assert!(
                rect.x.is_finite()
                    && rect.y.is_finite()
                    && rect.w.is_finite()
                    && rect.h.is_finite(),
                "{name} painted a non-finite box {rect:?} on {viewport:?}"
            );
            assert!(
                rect.x >= -0.001
                    && rect.y >= -0.001
                    && rect.x + rect.w <= viewport.x + 0.001
                    && rect.y + rect.h <= viewport.y + 0.001,
                "{name} draws {rect:?} outside a {viewport:?} window"
            );
            assert!(
                rect.x >= panel.x - 0.001
                    && rect.y >= panel.y - 0.001
                    && rect.x + rect.w <= panel.x + panel.w + 0.001
                    && rect.y + rect.h <= panel.y + panel.h + 0.001,
                "{name} draws {rect:?} outside its panel {panel:?} on {viewport:?}"
            );
        }

        let interactive = tree.interactive_rects(viewport);
        assert!(
            !interactive.is_empty(),
            "{name} shows no selectable row on {viewport:?}"
        );
        if pause_menu_fit(viewport) == PauseFit::TooSmall {
            let commands = tree.layout(viewport);
            let selected: Vec<crate::ui::Rect> = commands
                .iter()
                .filter_map(|command| match command {
                    UiCommand::Rect { rect, color } if *color == [0.94, 0.78, 0.32, 0.16] => {
                        Some(*rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                selected.len(),
                1,
                "{name} must highlight exactly the selected row on {viewport:?}"
            );
            assert!(
                interactive.iter().any(|rect| crate::ui::Rect::new(
                    rect.x - 8.0,
                    rect.y - 4.0,
                    rect.w + 16.0,
                    rect.h + 6.0
                ) == selected[0]),
                "{name} scrolled the selected row out of the window on {viewport:?}"
            );
        }
    }

    /// DoD: a navigation pass over every page, at the reference size and on a
    /// window below the full-layout floor, asserting fit-or-refuse each step.
    #[test]
    fn navigation_walks_every_page_and_keeps_fit_or_refuse() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let store = FakeSlots::with_saved(3, b"SAVE");
        menu.open = true;

        for viewport in [
            ow_math::Vec2::new(320.0, 200.0),
            ow_math::Vec2::new(1280.0, crate::hud::PAUSE_MIN_VIEWPORT_H),
            ow_math::Vec2::new(1280.0, 720.0),
        ] {
            let fits = crate::hud::pause_menu_fit(viewport) == crate::hud::PauseFit::Fits;
            assert_eq!(
                fits,
                viewport.y >= crate::hud::PAUSE_MIN_VIEWPORT_H,
                "{viewport:?}"
            );
            menu.front = FrontScreen::None;
            menu.settings_open = false;

            // The pause list, every row.
            for index in 0..MENU_ITEMS.len() {
                menu.selected = index;
                assert_fit_or_refuse("PAUSE", &menu, viewport);
            }

            // Every settings page, walking every row.
            menu.selected = 0;
            press_keys(&mut menu, tab_keys(false)); // open AUDIO
            for page in 0..4 {
                let rows = menu.settings().row_count();
                assert!(rows > 0, "settings page {page} has no rows");
                for _ in 0..rows {
                    assert_fit_or_refuse(&format!("SETTINGS PAGE {page}"), &menu, viewport);
                    press_keys(&mut menu, keys(false, false, true, false, false, false));
                }
                press_keys(&mut menu, tab_keys(false));
            }
            press_keys(&mut menu, keys(true, false, false, false, false, false));
            assert!(!menu.settings_open());

            // Main menu, every row.
            menu.open_main_menu();
            for _ in 0..MAIN_MENU_ENTRIES.len() {
                assert_fit_or_refuse("MAIN MENU", &menu, viewport);
                press_keys(&mut menu, keys(false, false, true, false, false, false));
            }

            // Mission select, map and slots, every row.
            menu.set_missions(vec![mission("BANK HEIST", false), mission("DOCKS", true)]);
            menu.open_mission_select();
            for _ in 0..menu.missions().len() {
                assert_fit_or_refuse("MISSION SELECT", &menu, viewport);
                press_keys(&mut menu, keys(false, false, true, false, false, false));
            }

            menu.set_map_markers(vec![marker("BANK", 10.0, 2.0), marker("DOCKS", -4.0, 8.0)]);
            menu.open_map();
            for _ in 0..menu.map_markers().len() {
                assert_fit_or_refuse("MAP", &menu, viewport);
                press_keys(&mut menu, keys(false, false, true, false, false, false));
            }

            menu.open_slots(SlotMode::Save, &store);
            for _ in 0..MAX_SLOTS.min(store.slot_count()) {
                assert_fit_or_refuse("SLOTS SAVE", &menu, viewport);
                press_keys(&mut menu, keys(false, false, true, false, false, false));
            }
            menu.open_slots(SlotMode::Load, &store);
            assert_fit_or_refuse("SLOTS LOAD", &menu, viewport);

            // Hostile corners still render inside the panel.
            menu.set_missions(Vec::new());
            menu.open_mission_select();
            assert_fit_or_refuse("EMPTY MISSIONS", &menu, viewport);

            menu.set_map_markers(Vec::new());
            menu.open_map();
            assert_fit_or_refuse("EMPTY MAP", &menu, viewport);

            let empty = FakeSlots::with_slots(0);
            menu.open_slots(SlotMode::Load, &empty);
            assert_fit_or_refuse("EMPTY SLOTS", &menu, viewport);

            let mut corrupt = FakeSlots::with_slots(2);
            corrupt.mark_corrupt(1);
            menu.open_slots(SlotMode::Load, &corrupt);
            menu.front_selected = 1;
            assert_fit_or_refuse("CORRUPT SLOT", &menu, viewport);

            // Inventory, every row, from hostile live values down to none.
            menu.set_status(Some(hostile_status()));
            menu.open_inventory();
            for _ in 0..menu.front_row_count() {
                assert_fit_or_refuse("INVENTORY HOSTILE", &menu, viewport);
                press_keys(&mut menu, keys(false, false, true, false, false, false));
            }
            menu.set_status(Some(status()));
            menu.open_inventory();
            assert_fit_or_refuse("INVENTORY LIVE", &menu, viewport);

            menu.set_status(None);
            menu.open_inventory();
            assert_fit_or_refuse("EMPTY INVENTORY", &menu, viewport);
        }
    }

    #[test]
    fn main_menu_routes_every_entry() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open_main_menu();
        assert_eq!(menu.screen(), MenuScreen::MainMenu);
        let labels: Vec<String> = menu
            .model(true)
            .rows
            .iter()
            .map(|row| row.label.clone())
            .collect();
        assert_eq!(
            labels,
            MAIN_MENU_ENTRIES
                .iter()
                .map(|entry| entry.label().to_string())
                .collect::<Vec<_>>()
        );

        let row = |entry: MainMenuEntry| {
            MAIN_MENU_ENTRIES
                .iter()
                .position(|candidate| *candidate == entry)
                .expect("main menu entry")
        };

        // SETTINGS opens the settings pages; Escape returns to the main menu.
        menu.front_selected = row(MainMenuEntry::Settings);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.screen(), MenuScreen::Settings);
        press_keys(&mut menu, keys(true, false, false, false, false, false));
        assert_eq!(
            menu.screen(),
            MenuScreen::MainMenu,
            "leaving settings returns to the screen that opened it"
        );

        // LOAD GAME opens the slots in load mode (no store wired: it says so).
        menu.front_selected = row(MainMenuEntry::LoadGame);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.screen(), MenuScreen::Slots(SlotMode::Load));
        assert_eq!(menu.front_message(), Some("NO SAVE STORE"));

        // MISSION SELECT and MAP are reachable screens.
        menu.open_main_menu();
        menu.front_selected = row(MainMenuEntry::MissionSelect);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.screen(), MenuScreen::MissionSelect);
        menu.open_main_menu();
        menu.front_selected = row(MainMenuEntry::Map);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.screen(), MenuScreen::Map);

        // NEW GAME queues a command and closes the surface.
        menu.open_main_menu();
        menu.front_selected = row(MainMenuEntry::NewGame);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.take_command(), Some(MenuCommand::NewGame));
        assert!(!menu.open);

        // CONTINUE resumes, QUIT is the existing action.
        menu.open_main_menu();
        menu.front_selected = row(MainMenuEntry::Continue);
        assert_eq!(
            menu.handle(keys(false, false, false, false, false, true)),
            MenuAction::Resume
        );
        menu.handle(MenuKeys::default()); // release Enter
        menu.open_main_menu();
        menu.front_selected = row(MainMenuEntry::Quit);
        assert_eq!(
            menu.handle(keys(false, false, false, false, false, true)),
            MenuAction::Quit
        );
        assert!(!menu.open);

        // Escape on the main menu closes the surface.
        menu.open_main_menu();
        assert_eq!(
            menu.handle(keys(true, false, false, false, false, false)),
            MenuAction::Resume
        );
        assert!(!menu.open);
    }

    #[test]
    fn mission_select_starts_unlocked_missions_and_refuses_locked_or_empty() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.set_missions(vec![mission("BANK HEIST", false), mission("DOCKS", true)]);
        menu.open_mission_select();
        assert_eq!(menu.screen(), MenuScreen::MissionSelect);

        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.take_command(), Some(MenuCommand::StartMission(0)));
        assert!(!menu.open, "starting a mission closes the pause surface");

        // A locked mission is refused and the menu stays open.
        menu.open_mission_select();
        press_keys(&mut menu, keys(false, false, true, false, false, false));
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.front_message(), Some("MISSION LOCKED"));
        assert_eq!(menu.take_command(), None);
        assert!(menu.open);

        // No missions: a placeholder row that refuses confirm.
        menu.set_missions(Vec::new());
        menu.open_mission_select();
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.front_message(), Some("NO MISSIONS"));
        assert_eq!(menu.take_command(), None);
    }

    #[test]
    fn map_screen_sets_a_waypoint_and_sanitises_zoom_and_positions() {
        let viewport = ow_math::Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.set_map_markers(vec![
            marker("BANK", 10.0, 20.0),
            MapMarker {
                name: "BROKEN".to_string(),
                detail: String::new(),
                position: (f32::NAN, f32::INFINITY),
            },
        ]);
        assert_eq!(
            menu.map_markers()[1].position,
            (0.0, 0.0),
            "non-finite marker positions are replaced on insert"
        );

        menu.open_map();
        assert_eq!(menu.map_zoom(), 1.0);
        press_keys(&mut menu, keys(false, false, false, false, true, false));
        assert_eq!(menu.map_zoom(), 1.25);

        // A hostile NaN is sanitised before the step is applied.
        menu.map_zoom = f32::NAN;
        press_keys(&mut menu, keys(false, false, false, true, false, false));
        assert_eq!(
            menu.map_zoom(),
            0.75,
            "NaN falls back to 1x before the -0.25 step"
        );

        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.active_waypoint(), Some(0));
        assert_eq!(menu.take_command(), Some(MenuCommand::SetWaypoint(0)));
        assert!(
            texts(&menu, viewport)
                .iter()
                .any(|text| text == "ACTIVE  120 M"),
            "the active marker is marked in the row"
        );

        // Zoom cannot leave its range, even from a hostile start.
        menu.map_zoom = f32::INFINITY;
        press_keys(&mut menu, keys(false, false, false, false, true, false));
        assert_eq!(menu.map_zoom(), MAP_ZOOM_MAX);
        for _ in 0..40 {
            press_keys(&mut menu, keys(false, false, false, true, false, false));
        }
        assert_eq!(menu.map_zoom(), MAP_ZOOM_MIN);

        // An empty map refuses and drops the now out-of-range waypoint.
        menu.set_map_markers(Vec::new());
        assert_eq!(menu.active_waypoint(), None);
        menu.open_map();
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.front_message(), Some("NO MAP MARKERS"));
    }

    #[test]
    fn save_and_load_round_trip_through_the_menu() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut store = FakeSlots::with_slots(3);
        let mut session = FakeSession::new(b"CHECKPOINT-A");

        // SAVE into slot 1 through the menu.
        menu.open_slots(SlotMode::Save, &store);
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(
            store.entries[0].as_deref(),
            Some(b"CHECKPOINT-A".as_slice()),
            "the menu wrote the session snapshot"
        );
        assert_eq!(store.headers[0].title, "TEST SAVE");
        assert_eq!(menu.front_message(), Some("SAVED SLOT 1"));

        // The live state moves on, then LOAD restores the saved bytes.
        session.state = b"MOVED-ON".to_vec();
        menu.open_slots(SlotMode::Load, &store);
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(session.state, b"CHECKPOINT-A");
        assert_eq!(session.loads, 1);
        assert_eq!(menu.front_message(), Some("LOADED SLOT 1"));

        // A second slot round-trips independently.
        session.state = b"CHECKPOINT-B".to_vec();
        menu.open_slots(SlotMode::Save, &store);
        press_with(
            &mut menu,
            keys(false, false, true, false, false, false),
            services(&mut store, &mut session),
        );
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(store.entries[1].as_deref(), Some(b"CHECKPOINT-B".as_slice()));

        session.state = b"ELSEWHERE".to_vec();
        menu.open_slots(SlotMode::Load, &store);
        press_with(
            &mut menu,
            keys(false, false, true, false, false, false),
            services(&mut store, &mut session),
        );
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(session.state, b"CHECKPOINT-B");

        // Left/Right switches mode on the same screen.
        menu.open_slots(SlotMode::Load, &store);
        press_keys(&mut menu, keys(false, false, false, false, true, false));
        assert_eq!(menu.slot_mode(), SlotMode::Save);
        press_keys(&mut menu, keys(false, false, false, true, false, false));
        assert_eq!(menu.slot_mode(), SlotMode::Load);
    }

    #[test]
    fn slot_screen_refuses_empty_and_corrupt_slots_and_saves_over_corrupt() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut store = FakeSlots::with_slots(2);
        store.mark_corrupt(1);
        store.entries[1] = Some(b"GARBAGE".to_vec());
        let mut session = FakeSession::new(b"LIVE");

        // Empty slot: refused, session untouched.
        menu.open_slots(SlotMode::Load, &store);
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(menu.front_message(), Some("SLOT IS EMPTY"));
        assert_eq!(session.state, b"LIVE");

        // Corrupt slot: refused even though the store holds bytes.
        press_with(
            &mut menu,
            keys(false, false, true, false, false, false),
            services(&mut store, &mut session),
        );
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(menu.front_message(), Some("SLOT IS CORRUPT"));
        assert_eq!(session.state, b"LIVE");

        // Saving over it recovers the slot.
        press_with(
            &mut menu,
            keys(false, false, false, false, true, false),
            services(&mut store, &mut session),
        );
        assert_eq!(menu.slot_mode(), SlotMode::Save);
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(menu.front_message(), Some("SAVED SLOT 2"));
        assert!(!store.corrupt.contains(&1));
        assert_eq!(store.entries[1].as_deref(), Some(b"LIVE".as_slice()));

        // A refused write is reported.
        store.refuse_writes = true;
        press_with(
            &mut menu,
            keys(false, false, false, false, false, true),
            services(&mut store, &mut session),
        );
        assert_eq!(menu.front_message(), Some("SLOT WRITE REFUSED"));

        // No slots at all: placeholder row and a refusal.
        let empty = FakeSlots::with_slots(0);
        menu.open_slots(SlotMode::Save, &empty);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.front_message(), Some("NO SAVE SLOTS"));

        // Without services the slots still navigate but refuse the operation.
        let store = FakeSlots::with_slots(2);
        menu.open_slots(SlotMode::Save, &store);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.front_message(), Some("SAVE UNAVAILABLE"));
        assert!(store.entries.iter().all(Option::is_none));
    }

    #[test]
    fn slot_selection_and_store_sizes_are_clamped() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let mut store = FakeSlots::with_slots(3);
        store.reported_slots = Some(usize::MAX);
        menu.open_slots(SlotMode::Save, &store);
        assert_eq!(
            menu.slot_views.len(),
            MAX_SLOTS,
            "a store claiming usize::MAX slots still yields a bounded list"
        );

        menu.front_selected = usize::MAX;
        press_keys(&mut menu, keys(false, false, true, false, false, false));
        assert!(
            menu.front_selected < MAX_SLOTS,
            "wrapping brings a hostile cursor back in range"
        );

        menu.set_selected(usize::MAX);
        assert_eq!(menu.front_selected, MAX_SLOTS - 1, "direct selection clamps");

        // Shrinking the store clamps the cursor instead of panicking.
        let small = FakeSlots::with_slots(1);
        menu.open_slots(SlotMode::Load, &small);
        assert_eq!(menu.front_selected, 0);

        // A header with control characters and a huge string is sanitised.
        let hostile = SlotHeader {
            title: "A\nB\tC\u{7}".repeat(100),
            detail: "D".repeat(1000),
            play_time_secs: 65,
        };
        let summary = hostile.summary();
        assert!(summary.chars().all(|ch| !ch.is_control()), "{summary:?}");
        assert!(
            summary.chars().count() <= 24 + 3 + 24 + 3 + 5,
            "{summary:?}"
        );

        // The pause list clamps a hostile cursor before wrapping.
        menu.front = FrontScreen::None;
        menu.selected = usize::MAX;
        press_keys(&mut menu, keys(false, false, true, false, false, false));
        assert_eq!(menu.selected, 0, "Quit clamped, then wrapped to Resume");
    }

    #[test]
    fn non_finite_options_never_reach_the_widget_tree() {
        use crate::ui::SettingsKind;

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        menu.master_volume = f32::NAN;
        menu.sensitivity = f32::INFINITY;
        menu.master_bus.eq_low_db = f32::NAN;
        menu.master_bus.eq_mid_db = f32::INFINITY;
        menu.master_bus.eq_high_db = f32::NEG_INFINITY;
        menu.master_bus.limiter_threshold = f32::NAN;

        for page in menu.settings().pages() {
            for row in page.rows() {
                if let SettingsKind::Slider { value } = row.kind {
                    assert!(value.is_finite(), "{}: {value}", row.label);
                    assert!((0.0..=1.0).contains(&value), "{}: {value}", row.label);
                }
            }
        }
        for viewport in [
            ow_math::Vec2::new(320.0, 200.0),
            ow_math::Vec2::new(1280.0, 720.0),
        ] {
            // Every settings page is laid out, not just the one on screen.
            for page in 0..menu.settings().pages().len() {
                menu.settings_open = true;
                menu.settings_page = page;
                menu.settings_selected = 0;
                let rows = menu.settings().row_count();
                for selected in 0..rows {
                    menu.settings_selected = selected;
                    for rect in command_boxes(&menu.model(true).tree(viewport), viewport) {
                        assert!(
                            rect.x.is_finite()
                                && rect.y.is_finite()
                                && rect.w.is_finite()
                                && rect.h.is_finite(),
                            "a non-finite option painted {rect:?} on {viewport:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn pad_edges_navigate_like_the_keyboard() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        let pad_press = |key: Key| MenuKeys {
            held: 1u128 << key.key_code(),
            ..MenuKeys::default()
        };

        menu.open_main_menu();
        menu.handle(pad_press(Key::GamepadDPadDown));
        assert_eq!(menu.front_selected, 1, "d-pad down moves the cursor");

        // A held button is one edge, exactly like a key.
        menu.handle(pad_press(Key::GamepadDPadDown));
        assert_eq!(menu.front_selected, 1, "a held button must not repeat");
        menu.handle(MenuKeys::default());

        menu.handle(pad_press(Key::GamepadA));
        menu.handle(MenuKeys::default());
        assert_eq!(menu.take_command(), Some(MenuCommand::NewGame));

        // B backs out of a sub-screen and then closes the main menu.
        menu.open_main_menu();
        menu.front_selected = 3; // MISSION SELECT
        menu.handle(pad_press(Key::GamepadA));
        menu.handle(MenuKeys::default());
        assert_eq!(menu.screen(), MenuScreen::MissionSelect);
        menu.handle(pad_press(Key::GamepadB));
        menu.handle(MenuKeys::default());
        assert_eq!(menu.screen(), MenuScreen::MainMenu);
        assert_eq!(
            menu.handle(pad_press(Key::GamepadB)),
            MenuAction::Resume,
            "B closes the main menu like Escape"
        );
    }

    #[test]
    fn fingerprint_tracks_front_end_state() {
        let base = PauseMenu::new(0.8, false, 1.0).fingerprint(true);

        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open_main_menu();
        let opened = menu.fingerprint(true);
        assert_ne!(base, opened, "front screen");

        menu.front_selected = 1;
        let moved = menu.fingerprint(true);
        assert_ne!(opened, moved, "front selection");

        menu.set_missions(vec![mission("BANK HEIST", false)]);
        let with_missions = menu.fingerprint(true);
        assert_ne!(moved, with_missions, "mission list");

        menu.set_map_markers(vec![marker("BANK", 1.0, 2.0)]);
        let with_map = menu.fingerprint(true);
        assert_ne!(with_missions, with_map, "map markers");

        menu.map_zoom = 2.0;
        let zoomed = menu.fingerprint(true);
        assert_ne!(with_map, zoomed, "map zoom");

        menu.front_message = Some("STATUS".to_string());
        assert_ne!(zoomed, menu.fingerprint(true), "status line");

        let mut store = FakeSlots::with_slots(2);
        menu.open_slots(SlotMode::Load, &store);
        let slots = menu.fingerprint(true);
        store.entries[0] = Some(vec![1]);
        menu.refresh_slots(&store);
        assert_ne!(slots, menu.fingerprint(true), "slot states");

        let before_mode = menu.fingerprint(true);
        menu.slot_mode = SlotMode::Save;
        assert_ne!(before_mode, menu.fingerprint(true), "slot mode");

        menu.open_inventory();
        let before_status = menu.fingerprint(true);
        menu.set_status(Some(status()));
        assert_ne!(before_status, menu.fingerprint(true), "inventory status");
        let with_status = menu.fingerprint(true);
        let mut live = status();
        live.cash += 1;
        menu.set_status(Some(live));
        assert_ne!(with_status, menu.fingerprint(true), "live inventory values");
    }

    fn weapon(slot: &str, name: &str, magazine: u32, reserve: u32) -> WeaponStatus {
        WeaponStatus {
            slot: slot.to_string(),
            name: name.to_string(),
            magazine,
            reserve,
        }
    }

    /// Ordinary live values the app hands to the INVENTORY screen.
    fn status() -> StatusView {
        StatusView {
            weapons: vec![
                weapon("PISTOL", "M9", 12, 48),
                weapon("CARBINE", "AK", 30, 90),
            ],
            health: 75.0,
            max_health: 100.0,
            cash: 1_234,
            wanted: 3,
            activity: Some("street-race".to_string()),
            mission: "COLLECT CASH".to_string(),
        }
    }

    /// Every hostile class the INVENTORY screen can receive.
    fn hostile_status() -> StatusView {
        StatusView {
            weapons: (0..=STATUS_WEAPON_MAX)
                .map(|index| {
                    weapon(
                        &format!("SLOT\n{index}"),
                        &"W".repeat(64),
                        u32::MAX,
                        u32::MAX,
                    )
                })
                .collect(),
            health: f32::NAN,
            max_health: f32::NEG_INFINITY,
            cash: i64::MIN,
            wanted: u32::MAX,
            activity: Some("A\nB\u{7}".repeat(40)),
            mission: "M".repeat(4096),
        }
    }

    fn row_value(model: &crate::ui::MenuModel, label: &str) -> String {
        model
            .rows
            .iter()
            .find(|row| row.label == label)
            .unwrap_or_else(|| panic!("no {label} row: {:?}", model.rows))
            .value
            .clone()
    }

    #[test]
    fn inventory_opens_from_the_pause_list_and_shows_live_values() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.open = true;
        let labels = |menu: &PauseMenu| -> Vec<String> {
            menu.model(true)
                .rows
                .iter()
                .map(|row| row.label.clone())
                .collect()
        };

        // A fresh menu keeps the six fixed rows: no live status, no row.
        assert_eq!(labels(&menu).len(), MENU_ITEMS.len());
        menu.set_status(Some(status()));
        let rows = labels(&menu);
        assert_eq!(rows.len(), MENU_ITEMS.len() + 1);
        assert_eq!(rows.last().map(String::as_str), Some("INVENTORY"));

        // Walk to the row with the keyboard and open it with Enter.
        for _ in 0..MENU_ITEMS.len() {
            press_keys(&mut menu, keys(false, false, true, false, false, false));
        }
        assert_eq!(menu.selected_item(), MenuItem::Inventory);
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.screen(), MenuScreen::Inventory);

        // Every row comes from the live view.
        let model = menu.model(true);
        assert_eq!(model.title, "INVENTORY");
        assert_eq!(row_value(&model, "HEALTH"), "75 / 100");
        assert_eq!(row_value(&model, "PISTOL"), "M9  12 / 48");
        assert_eq!(row_value(&model, "CARBINE"), "AK  30 / 90");
        assert_eq!(row_value(&model, "CASH"), "$1,234");
        assert_eq!(row_value(&model, "WANTED"), "3 STARS");
        assert_eq!(row_value(&model, "ACTIVITY"), "street-race");
        assert_eq!(row_value(&model, "MISSION"), "COLLECT CASH");

        // The pad moves the cursor inside the screen like the keyboard.
        menu.handle(MenuKeys {
            held: 1u128 << Key::GamepadDPadDown.key_code(),
            ..MenuKeys::default()
        });
        menu.handle(MenuKeys::default());
        assert_eq!(menu.front_selected, 1);

        // The app refreshes the view while the screen is open; the rows follow.
        let mut live = status();
        live.cash = 9_000;
        live.health = 20.0;
        live.weapons[0].magazine = 1;
        menu.set_status(Some(live));
        let model = menu.model(true);
        assert_eq!(row_value(&model, "CASH"), "$9,000");
        assert_eq!(row_value(&model, "HEALTH"), "20 / 100");
        assert_eq!(row_value(&model, "PISTOL"), "M9  1 / 48");

        // Closing returns to the pause list, not the main menu.
        press_keys(&mut menu, keys(true, false, false, false, false, false));
        assert_eq!(menu.screen(), MenuScreen::Pause);
        assert!(menu.open);

        // The pad's B closes it the same way.
        press_keys(&mut menu, keys(false, false, false, false, false, true));
        assert_eq!(menu.screen(), MenuScreen::Inventory);
        menu.handle(MenuKeys {
            held: 1u128 << Key::GamepadB.key_code(),
            ..MenuKeys::default()
        });
        menu.handle(MenuKeys::default());
        assert_eq!(menu.screen(), MenuScreen::Pause);

        // Clearing the status removes the row again and re-clamps a cursor
        // that was sitting on it.
        menu.set_status(None);
        assert_eq!(labels(&menu).len(), MENU_ITEMS.len());
        assert!(
            menu.selected < MENU_ITEMS.len(),
            "the pause cursor is back inside the fixed rows"
        );
    }

    #[test]
    fn inventory_refuses_at_a_narrow_viewport_instead_of_clipping() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.set_status(Some(status()));
        menu.open_inventory();
        let narrow = ow_math::Vec2::new(320.0, 200.0);
        assert_eq!(
            crate::hud::pause_menu_fit(narrow),
            crate::hud::PauseFit::TooSmall,
            "320x200 is below the full-layout floor: the compact layout must take over"
        );

        // Every row, on the compact window and at the full sizes: every
        // command stays inside its panel instead of clipping.
        for viewport in [
            narrow,
            ow_math::Vec2::new(1280.0, crate::hud::PAUSE_MIN_VIEWPORT_H),
            ow_math::Vec2::new(1280.0, 720.0),
        ] {
            menu.front_selected = 0;
            for _ in 0..menu.front_row_count() {
                assert_fit_or_refuse("INVENTORY", &menu, viewport);
                press_keys(&mut menu, keys(false, false, true, false, false, false));
            }
        }

        // Degenerate windows paint nothing outside the panel and keep every
        // command finite (the same contract the hostile sweep checks).
        for viewport in [
            ow_math::Vec2::new(0.0, 0.0),
            ow_math::Vec2::new(1.0, 1.0),
            ow_math::Vec2::new(f32::NAN, 200.0),
        ] {
            let commands = menu.model(true).tree(viewport).layout(viewport);
            if viewport.x.is_finite() && viewport.y.is_finite() {
                assert_finite_commands(&commands, viewport);
            }
        }

        // No status at all: one disabled placeholder row that still fits.
        menu.set_status(None);
        menu.open_inventory();
        assert_fit_or_refuse("NO STATUS", &menu, narrow);
    }

    #[test]
    fn inventory_hostile_values_follow_the_documented_policy() {
        let mut menu = PauseMenu::new(0.8, false, 1.0);
        menu.set_status(Some(hostile_status()));
        menu.open_inventory();
        let model = menu.model(true);

        // Hostile numbers are sanitised, never wrapped or propagated.
        assert_eq!(
            row_value(&model, "HEALTH"),
            "0 / 100",
            "NaN health reads 0 and a non-finite ceiling falls back"
        );
        assert_eq!(
            row_value(&model, "CASH"),
            "-$9,223,372,036,854,775,808",
            "i64::MIN keeps its sign instead of overflowing"
        );
        assert_eq!(row_value(&model, "WANTED"), "5 STARS", "wanted is capped");
        assert_eq!(
            model
                .rows
                .iter()
                .filter(|row| row.label.starts_with("SLOT"))
                .count(),
            STATUS_WEAPON_MAX,
            "the weapon list is capped like every front-end list"
        );
        for row in &model.rows {
            assert!(!row.label.chars().any(char::is_control), "{row:?}");
            assert!(!row.value.chars().any(char::is_control), "{row:?}");
            assert!(row.label.chars().count() <= STATUS_SLOT_CHARS, "{row:?}");
            assert!(row.value.chars().count() <= 64, "{row:?}");
        }
        for viewport in [
            ow_math::Vec2::new(320.0, 200.0),
            ow_math::Vec2::new(1280.0, 720.0),
        ] {
            assert_fit_or_refuse("HOSTILE INVENTORY", &menu, viewport);
        }

        // An empty view is the documented placeholder, not an empty panel.
        menu.set_status(Some(StatusView::default()));
        let model = menu.model(true);
        assert!(
            model
                .rows
                .iter()
                .any(|row| row.label == "NO WEAPONS" && !row.enabled),
            "an empty inventory shows one disabled placeholder"
        );
        assert_eq!(row_value(&model, "HEALTH"), "0 / 100");
        assert_eq!(row_value(&model, "CASH"), "$0");
        assert_eq!(row_value(&model, "WANTED"), "CLEAR");
        assert_eq!(row_value(&model, "ACTIVITY"), "NONE");
        assert_eq!(row_value(&model, "MISSION"), "FREE ROAM");

        // Infinite health clamps to the ceiling; a negative ceiling falls back.
        menu.set_status(Some(StatusView {
            health: f32::INFINITY,
            max_health: 50.0,
            ..StatusView::default()
        }));
        assert_eq!(row_value(&menu.model(true), "HEALTH"), "50 / 50");
        menu.set_status(Some(StatusView {
            health: 25.0,
            max_health: -10.0,
            ..StatusView::default()
        }));
        assert_eq!(row_value(&menu.model(true), "HEALTH"), "25 / 100");
    }
}
