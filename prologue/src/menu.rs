//! Pause / settings menu.
//!
//! The menu is a small immediate-mode state machine: [`PauseMenu::handle`]
//! consumes one frame of key state and returns an action for the app. Keeping
//! it independent of the window makes the navigation and option editing fully
//! testable without a desktop session.

use std::collections::{BTreeMap, BTreeSet};

use ow_audio::EqBand;
use ow_input::action::{Action, ActionBinding, ActionMap, Key, RebindError};
use ow_platform::settings::BindingOverrides;
use ow_platform::NativeWindow;

use crate::audio::{MasterChainSettings, DEFAULT_LIMITER_THRESHOLD};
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
    /// Settings-page-only toggle; never part of the main item list.
    TemporalAa,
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
            MenuItem::TemporalAa => "TEMPORAL AA",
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
        }
    }

    pub fn selected_item(&self) -> MenuItem {
        MENU_ITEMS[self.selected.min(MENU_ITEMS.len() - 1)]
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
        self.reset_armed = false;
        self.binding_message = None;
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
                    },
                    SettingsSection {
                        header: "MASTER BUS".to_string(),
                        rows: vec![
                            SettingsRow {
                                label: "EQ LOW".to_string(),
                                value: format!("{:+.1} DB", self.master_bus.eq_low_db),
                                kind: SettingsKind::Slider {
                                    value: MasterBusOptions::eq_fraction(
                                        self.master_bus.eq_low_db,
                                    ),
                                },
                            },
                            SettingsRow {
                                label: "EQ MID".to_string(),
                                value: format!("{:+.1} DB", self.master_bus.eq_mid_db),
                                kind: SettingsKind::Slider {
                                    value: MasterBusOptions::eq_fraction(
                                        self.master_bus.eq_mid_db,
                                    ),
                                },
                            },
                            SettingsRow {
                                label: "EQ HIGH".to_string(),
                                value: format!("{:+.1} DB", self.master_bus.eq_high_db),
                                kind: SettingsKind::Slider {
                                    value: MasterBusOptions::eq_fraction(
                                        self.master_bus.eq_high_db,
                                    ),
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
                                    value: MasterBusOptions::threshold_fraction(
                                        self.master_bus.limiter_threshold,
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
}
