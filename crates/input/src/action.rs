//! Action binding model.
//!
//! An [`ActionMap`] stores bindings keyed by [`Key`]. The map deliberately
//! allows *shared* keys: several actions may live on one key and one action
//! may have several keys (for example a keyboard and a gamepad binding).
//!
//! Rebinding policy ([`ActionMap::rebind`], [`ActionMap::rebind_action`]):
//! - A rebind is atomic: it either fully applies or leaves the map untouched.
//! - Moving an action onto a key held by the *same* action de-duplicates and
//!   removes *every* duplicate of the action on the old key.
//! - Moving an action onto a key held by a *different* action is refused with
//!   [`RebindError::Conflict`]; the caller shows the message and can rebind
//!   the other action first if the swap is intended.
//! - The map's own multi-action/multi-key capability stays available through
//!   [`ActionMap::bind`]; only the rebind helpers enforce one action per key.
//! - When an action is not bound to the old key, `rebind` still creates a plain
//!   binding on the new key (it grows the action's key set instead of failing).
//!
//! Name-based overrides ([`ActionMap::apply_overrides`]) are the persisted
//! form (`bind.<action>=<key>`): unknown action or key names are reported and
//! skipped, and the last valid override for an action wins (custom ids are
//! compared canonically, so `custom:7` and `custom:07` are the same action).
//! Both helpers keep the modifiers, dead zone and device restriction of the
//! binding they replace; only the key changes.

use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    MoveForward,
    MoveBackward,
    MoveLeft,
    MoveRight,
    Jump,
    Crouch,
    Sprint,
    Interact,
    Attack,
    Aim,
    Reload,
    Inventory,
    Map,
    Pause,
    CameraUp,
    CameraDown,
    CameraLeft,
    CameraRight,
    CameraZoomIn,
    CameraZoomOut,
    VehicleAccelerate,
    VehicleBrake,
    VehicleSteerLeft,
    VehicleSteerRight,
    VehicleHorn,
    VehicleExit,
    Custom(u32),
}

impl Action {
    /// Every built-in action, in declaration order. Custom actions are not
    /// included because their ids are open-ended.
    pub const ALL: [Action; 26] = [
        Action::MoveForward,
        Action::MoveBackward,
        Action::MoveLeft,
        Action::MoveRight,
        Action::Jump,
        Action::Crouch,
        Action::Sprint,
        Action::Interact,
        Action::Attack,
        Action::Aim,
        Action::Reload,
        Action::Inventory,
        Action::Map,
        Action::Pause,
        Action::CameraUp,
        Action::CameraDown,
        Action::CameraLeft,
        Action::CameraRight,
        Action::CameraZoomIn,
        Action::CameraZoomOut,
        Action::VehicleAccelerate,
        Action::VehicleBrake,
        Action::VehicleSteerLeft,
        Action::VehicleSteerRight,
        Action::VehicleHorn,
        Action::VehicleExit,
    ];

    /// Stable lowercase name used by settings files and the UI
    /// (`move_forward`, ..., `custom:7`).
    pub fn name(self) -> String {
        match self {
            Action::MoveForward => "move_forward",
            Action::MoveBackward => "move_backward",
            Action::MoveLeft => "move_left",
            Action::MoveRight => "move_right",
            Action::Jump => "jump",
            Action::Crouch => "crouch",
            Action::Sprint => "sprint",
            Action::Interact => "interact",
            Action::Attack => "attack",
            Action::Aim => "aim",
            Action::Reload => "reload",
            Action::Inventory => "inventory",
            Action::Map => "map",
            Action::Pause => "pause",
            Action::CameraUp => "camera_up",
            Action::CameraDown => "camera_down",
            Action::CameraLeft => "camera_left",
            Action::CameraRight => "camera_right",
            Action::CameraZoomIn => "camera_zoom_in",
            Action::CameraZoomOut => "camera_zoom_out",
            Action::VehicleAccelerate => "vehicle_accelerate",
            Action::VehicleBrake => "vehicle_brake",
            Action::VehicleSteerLeft => "vehicle_steer_left",
            Action::VehicleSteerRight => "vehicle_steer_right",
            Action::VehicleHorn => "vehicle_horn",
            Action::VehicleExit => "vehicle_exit",
            Action::Custom(id) => return format!("custom:{id}"),
        }
        .to_string()
    }

    /// Parses a name produced by [`Action::name`]. Case-insensitive; custom
    /// actions use `custom:<id>`.
    pub fn from_name(name: &str) -> Option<Action> {
        let name = name.trim().to_ascii_lowercase();
        if let Some(id) = name.strip_prefix("custom:") {
            return id.trim().parse::<u32>().ok().map(Action::Custom);
        }
        Action::ALL
            .into_iter()
            .find(|action| action.name() == name)
    }

    /// Human-readable label for menus (`MOVE FORWARD`).
    pub fn display_name(self) -> String {
        self.name().replace('_', " ").to_ascii_uppercase()
    }

    /// Returns the action that represents the opposite direction of this one,
    /// if it has one. Used to cancel opposing inputs on an axis.
    pub fn opposite(self) -> Option<Action> {
        use Action::*;
        Some(match self {
            MoveForward => MoveBackward,
            MoveBackward => MoveForward,
            MoveLeft => MoveRight,
            MoveRight => MoveLeft,
            CameraUp => CameraDown,
            CameraDown => CameraUp,
            CameraLeft => CameraRight,
            CameraRight => CameraLeft,
            CameraZoomIn => CameraZoomOut,
            CameraZoomOut => CameraZoomIn,
            VehicleAccelerate => VehicleBrake,
            VehicleBrake => VehicleAccelerate,
            VehicleSteerLeft => VehicleSteerRight,
            VehicleSteerRight => VehicleSteerLeft,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionState {
    Pressed,
    Released,
    Held,
    DoubleTap,
}

#[derive(Debug, Clone)]
pub struct ActionBinding {
    pub action: Action,
    pub key: Key,
    /// Required keyboard modifiers for this binding.
    ///
    /// Modifiers are read from the keyboards in the binding's device scope
    /// (see [`ActionBinding::device_id`]); an empty [`Modifiers`] means "no
    /// modifier required".
    pub modifiers: Modifiers,
    /// Analog activation threshold for trigger/stick keys.
    ///
    /// A trigger is active when its value exceeds this threshold; a stick is
    /// active when its deflection exceeds it (falling back to the device's
    /// own dead zone when this is `0.0`). Digital keys ignore it.
    pub dead_zone: f32,
    /// Restricts the binding to a single device id. `None` accepts any device
    /// of the type implied by [`ActionBinding::key`].
    pub device_id: Option<u32>,
    /// Set when the binding is first added so a key that is already held
    /// reports `Pressed` once instead of `Held` forever. Also re-armed after a
    /// frame in which the binding matched nothing (key idle, modifier
    /// released, device gone), so re-engaging a chord is a new press.
    pub(crate) fresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    A, B, C, D, E, F, G, H, I, J, K, L, M,
    N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    Num0, Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9,
    F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12,
    Escape, Tab, CapsLock, ShiftLeft, ShiftRight,
    ControlLeft, ControlRight, AltLeft, AltRight,
    Space, Enter, Backspace, Delete, Insert,
    Home, End, PageUp, PageDown,
    ArrowUp, ArrowDown, ArrowLeft, ArrowRight,
    MouseLeft, MouseRight, MouseMiddle,
    MouseButton4, MouseButton5,
    GamepadA, GamepadB, GamepadX, GamepadY,
    GamepadLeftShoulder, GamepadRightShoulder,
    GamepadLeftTrigger, GamepadRightTrigger,
    GamepadDPadUp, GamepadDPadDown, GamepadDPadLeft, GamepadDPadRight,
    GamepadLeftStick, GamepadRightStick,
    GamepadStart, GamepadBack,
}

/// Canonical persistence names for every [`Key`], indexed by key code.
///
/// A test asserts every key code round-trips, so a new [`Key`] variant cannot
/// silently fall back to `"unknown"`.
const KEY_NAMES: [&str; 91] = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
    "s", "t", "u", "v", "w", "x", "y", "z",
    "num0", "num1", "num2", "num3", "num4", "num5", "num6", "num7", "num8", "num9",
    "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
    "escape", "tab", "caps_lock", "shift_left", "shift_right", "control_left", "control_right",
    "alt_left", "alt_right", "space", "enter", "backspace", "delete", "insert",
    "home", "end", "page_up", "page_down",
    "arrow_up", "arrow_down", "arrow_left", "arrow_right",
    "mouse_left", "mouse_right", "mouse_middle", "mouse_button4", "mouse_button5",
    "gamepad_a", "gamepad_b", "gamepad_x", "gamepad_y",
    "gamepad_left_shoulder", "gamepad_right_shoulder",
    "gamepad_left_trigger", "gamepad_right_trigger",
    "gamepad_dpad_up", "gamepad_dpad_down", "gamepad_dpad_left", "gamepad_dpad_right",
    "gamepad_left_stick", "gamepad_right_stick",
    "gamepad_start", "gamepad_back",
];

impl Key {
    pub fn key_code(&self) -> u32 {
        *self as u32
    }

    /// Stable lowercase name used by settings files and the UI (`space`,
    /// `arrow_up`, `mouse_left`, ...).
    pub fn name(self) -> &'static str {
        KEY_NAMES.get(self.key_code() as usize).copied().unwrap_or("unknown")
    }

    /// Parses a name produced by [`Key::name`]. Case-insensitive.
    pub fn from_name(name: &str) -> Option<Key> {
        let name = name.trim().to_ascii_lowercase();
        (0..=90u32)
            .filter_map(Key::from_key_code)
            .find(|key| key.name() == name)
    }

    /// Compact label for menus (`W`, `UP`, `SPACE`, `LMB`, ...).
    pub fn display_name(self) -> String {
        match self {
            Key::ArrowUp => "UP",
            Key::ArrowDown => "DOWN",
            Key::ArrowLeft => "LEFT",
            Key::ArrowRight => "RIGHT",
            Key::Space => "SPACE",
            Key::Enter => "ENTER",
            Key::Escape => "ESC",
            Key::Tab => "TAB",
            Key::Backspace => "BACKSPACE",
            Key::ShiftLeft | Key::ShiftRight => "SHIFT",
            Key::ControlLeft | Key::ControlRight => "CTRL",
            Key::AltLeft | Key::AltRight => "ALT",
            Key::MouseLeft => "LMB",
            Key::MouseRight => "RMB",
            Key::MouseMiddle => "MMB",
            Key::PageUp => "PAGE UP",
            Key::PageDown => "PAGE DOWN",
            Key::CapsLock => "CAPS",
            _ => return self.name().replace('_', " ").to_ascii_uppercase(),
        }
        .to_string()
    }

    pub fn from_key_code(code: u32) -> Option<Key> {
        use Key::*;
        Some(match code {
            0 => A, 1 => B, 2 => C, 3 => D, 4 => E, 5 => F, 6 => G, 7 => H, 8 => I,
            9 => J, 10 => K, 11 => L, 12 => M, 13 => N, 14 => O, 15 => P, 16 => Q,
            17 => R, 18 => S, 19 => T, 20 => U, 21 => V, 22 => W, 23 => X, 24 => Y,
            25 => Z, 26 => Num0, 27 => Num1, 28 => Num2, 29 => Num3, 30 => Num4,
            31 => Num5, 32 => Num6, 33 => Num7, 34 => Num8, 35 => Num9,
            36 => F1, 37 => F2, 38 => F3, 39 => F4, 40 => F5, 41 => F6, 42 => F7,
            43 => F8, 44 => F9, 45 => F10, 46 => F11, 47 => F12,
            48 => Escape, 49 => Tab, 50 => CapsLock, 51 => ShiftLeft, 52 => ShiftRight,
            53 => ControlLeft, 54 => ControlRight, 55 => AltLeft, 56 => AltRight,
            57 => Space, 58 => Enter, 59 => Backspace, 60 => Delete, 61 => Insert,
            62 => Home, 63 => End, 64 => PageUp, 65 => PageDown,
            66 => ArrowUp, 67 => ArrowDown, 68 => ArrowLeft, 69 => ArrowRight,
            70 => MouseLeft, 71 => MouseRight, 72 => MouseMiddle,
            73 => MouseButton4, 74 => MouseButton5,
            75 => GamepadA, 76 => GamepadB, 77 => GamepadX, 78 => GamepadY,
            79 => GamepadLeftShoulder, 80 => GamepadRightShoulder,
            81 => GamepadLeftTrigger, 82 => GamepadRightTrigger,
            83 => GamepadDPadUp, 84 => GamepadDPadDown, 85 => GamepadDPadLeft, 86 => GamepadDPadRight,
            87 => GamepadLeftStick, 88 => GamepadRightStick,
            89 => GamepadStart, 90 => GamepadBack,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl ActionBinding {
    pub fn new(action: Action, key: Key) -> Self {
        Self {
            action,
            key,
            modifiers: Modifiers::default(),
            dead_zone: 0.0,
            device_id: None,
            fresh: true,
        }
    }

    pub fn with_modifiers(mut self, modifiers: Modifiers) -> Self {
        self.modifiers = modifiers;
        self
    }

    pub fn with_dead_zone(mut self, dead_zone: f32) -> Self {
        self.dead_zone = dead_zone;
        self
    }

    pub fn with_device_id(mut self, device_id: u32) -> Self {
        self.device_id = Some(device_id);
        self
    }
}

/// Result of a successful [`ActionMap::rebind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebindOutcome {
    /// The binding moved to the new key. `previous` is the key it came from,
    /// or `None` when the action was not bound to the requested old key.
    Rebound { previous: Option<Key> },
    /// The action was already on the new key; nothing changed.
    Unchanged,
}

/// Why a rebind request was rejected. The map is unchanged on error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebindError {
    /// The requested key already belongs to another action.
    Conflict { action: Action },
}

impl std::fmt::Display for RebindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RebindError::Conflict { action } => {
                write!(f, "key is already used by {}", action.display_name())
            }
        }
    }
}

impl std::error::Error for RebindError {}

/// What [`ActionMap::apply_overrides`] did with a list of name-based entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverrideReport {
    /// Number of actions that received an override.
    pub applied: usize,
    /// Unrecognised action names (sorted, unique).
    pub unknown_actions: Vec<String>,
    /// Unrecognised key names (sorted, unique).
    pub unknown_keys: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ActionMap {
    bindings: HashMap<u32, Vec<ActionBinding>>,
}

impl ActionMap {
    pub fn new() -> Self {
        Self {
            bindings: HashMap::new(),
        }
    }

    pub fn bind(&mut self, mut binding: ActionBinding) {
        binding.fresh = true;
        self.bindings
            .entry(binding.key.key_code())
            .or_default()
            .push(binding);
    }

    pub fn unbind(&mut self, key_code: u32) {
        self.bindings.remove(&key_code);
    }

    pub fn unbind_key(&mut self, key: Key) {
        self.bindings.remove(&key.key_code());
    }

    /// Removes every binding of `action` on `key`, leaving other actions on
    /// the same key untouched. Returns whether anything was removed.
    pub fn unbind_binding(&mut self, key: Key, action: Action) -> bool {
        let key_code = key.key_code();
        let Some(bindings) = self.bindings.get_mut(&key_code) else {
            return false;
        };
        let before = bindings.len();
        bindings.retain(|binding| binding.action != action);
        let removed = bindings.len() != before;
        let empty = bindings.is_empty();
        if empty {
            self.bindings.remove(&key_code);
        }
        removed
    }

    pub fn has_action(&self, action: Action) -> bool {
        self.bindings
            .values()
            .flatten()
            .any(|binding| binding.action == action)
    }

    pub fn get_bindings(&self, key_code: u32) -> Option<&Vec<ActionBinding>> {
        self.bindings.get(&key_code)
    }

    pub fn get_bindings_mut(&mut self, key_code: u32) -> Option<&mut Vec<ActionBinding>> {
        self.bindings.get_mut(&key_code)
    }

    pub fn binding_count(&self) -> usize {
        self.bindings.values().map(|v| v.len()).sum()
    }

    /// All bound key codes in ascending order.
    ///
    /// Device polling uses this instead of iterating the internal `HashMap`
    /// directly so that action resolution is deterministic.
    pub fn key_codes(&self) -> Vec<u32> {
        let mut codes: Vec<u32> = self.bindings.keys().copied().collect();
        codes.sort_unstable();
        codes
    }

    pub fn clear(&mut self) {
        self.bindings.clear();
    }

    /// Sorted, de-duplicated keys bound to `action`.
    pub fn keys_for_action(&self, action: Action) -> Vec<Key> {
        let mut keys: Vec<Key> = self
            .bindings
            .values()
            .flatten()
            .filter(|binding| binding.action == action)
            .map(|binding| binding.key)
            .collect();
        keys.sort_by_key(|key| key.key_code());
        keys.dedup();
        keys
    }

    /// Whether `action` is bound to `key`.
    pub fn is_bound(&self, action: Action, key: Key) -> bool {
        self.bindings
            .get(&key.key_code())
            .is_some_and(|bindings| bindings.iter().any(|binding| binding.action == action))
    }

    /// First action other than `action` bound to `key`, ordered by name.
    ///
    /// The map allows shared keys, so this reports the conflict a rebind would
    /// create without changing anything.
    pub fn conflicting_action(&self, key: Key, action: Action) -> Option<Action> {
        self.bindings
            .get(&key.key_code())?
            .iter()
            .map(|binding| binding.action)
            .filter(|bound| *bound != action)
            .min_by_key(|bound| bound.name())
    }

    /// Every action with at least one key, sorted by action name, with each
    /// key list sorted by key code and de-duplicated.
    ///
    /// This is the stable shape used by the settings UI and persistence. It
    /// intentionally collapses modifiers, dead zones and device restrictions:
    /// two bindings of the same action/key with different shapes appear once.
    pub fn bindings_snapshot(&self) -> Vec<(Action, Vec<Key>)> {
        let mut by_action: HashMap<Action, Vec<Key>> = HashMap::new();
        for binding in self.bindings.values().flatten() {
            by_action.entry(binding.action).or_default().push(binding.key);
        }
        let mut snapshot: Vec<(Action, Vec<Key>)> = by_action.into_iter().collect();
        for (_, keys) in &mut snapshot {
            keys.sort_by_key(|key| key.key_code());
            keys.dedup();
        }
        snapshot.sort_by_key(|(action, _)| action.name());
        snapshot
    }

    /// Removes every binding of `action`.
    pub fn clear_action(&mut self, action: Action) {
        for bindings in self.bindings.values_mut() {
            bindings.retain(|binding| binding.action != action);
        }
        self.bindings.retain(|_, bindings| !bindings.is_empty());
    }

    /// Moves one binding of `action` from `old_key` to `new_key`.
    ///
    /// The binding keeps its modifiers, dead zone and device restriction. When
    /// `action` was not bound to `old_key` a plain binding is created, so the
    /// call still works for an unbound action. See the module docs for the
    /// conflict and duplicate policy.
    pub fn rebind(
        &mut self,
        action: Action,
        old_key: Key,
        new_key: Key,
    ) -> Result<RebindOutcome, RebindError> {
        // A rebind onto the key the action already owns changes nothing, even
        // when another action shares that key: no conflict is created.
        if old_key == new_key && self.is_bound(action, new_key) {
            return Ok(RebindOutcome::Unchanged);
        }
        if let Some(conflict) = self.conflicting_action(new_key, action) {
            return Err(RebindError::Conflict { action: conflict });
        }
        if old_key == new_key {
            self.bind(ActionBinding::new(action, new_key));
            return Ok(RebindOutcome::Rebound { previous: None });
        }
        if self.is_bound(action, new_key) {
            let removed = self.take_binding(action, old_key).is_some();
            // The surviving binding on `new_key` is re-armed so a key that is
            // still held reports one fresh press instead of staying `Held`.
            // Only an actual move re-arms it: an unchanged rebind must not
            // manufacture a press edge.
            if removed {
                if let Some(bindings) = self.bindings.get_mut(&new_key.key_code()) {
                    for binding in bindings
                        .iter_mut()
                        .filter(|binding| binding.action == action)
                    {
                        binding.fresh = true;
                    }
                }
            }
            return Ok(if removed {
                RebindOutcome::Rebound {
                    previous: Some(old_key),
                }
            } else {
                RebindOutcome::Unchanged
            });
        }
        let previous = self.take_binding(action, old_key);
        let previous_key = previous.as_ref().map(|binding| binding.key);
        let mut binding = previous.unwrap_or_else(|| ActionBinding::new(action, new_key));
        binding.key = new_key;
        binding.fresh = true;
        self.bind(binding);
        Ok(RebindOutcome::Rebound {
            previous: previous_key,
        })
    }

    /// Replaces every key of `action` with `new_key` (used by the capture UI,
    /// so an action with keyboard and gamepad bindings ends up on one key).
    ///
    /// The replacement keeps the modifiers, dead zone and device restriction
    /// of the binding it replaces: the one already on `new_key` when present,
    /// otherwise the action's binding with the lowest key code. Only the key
    /// changes.
    ///
    /// When `action` is already bound only to `new_key` this is a no-op and
    /// the binding keeps its consumed press edge (`fresh`), so confirming the
    /// current key in the capture UI cannot manufacture a new `Pressed`.
    ///
    /// Refused with [`RebindError::Conflict`] when `new_key` belongs to a
    /// different action; the map is unchanged on error.
    pub fn rebind_action(&mut self, action: Action, new_key: Key) -> Result<(), RebindError> {
        if self.keys_for_action(action) == vec![new_key] {
            return Ok(());
        }
        if let Some(conflict) = self.conflicting_action(new_key, action) {
            return Err(RebindError::Conflict { action: conflict });
        }
        let shape = self.shape_for(action, new_key);
        self.clear_action(action);
        let mut binding = shape.unwrap_or_else(|| ActionBinding::new(action, new_key));
        binding.action = action;
        binding.key = new_key;
        self.bind(binding);
        Ok(())
    }

    /// Binding whose shape (modifiers/dead zone/device) a collapsed rebind
    /// keeps: the one on `target` if it exists, else the action's binding with
    /// the lowest key code (the first one in [`ActionMap::keys_for_action`]
    /// order).
    ///
    /// The fallback is ordered explicitly instead of taking the first entry of
    /// the internal `HashMap`, whose iteration order is not stable.
    fn shape_for(&self, action: Action, target: Key) -> Option<ActionBinding> {
        if let Some(binding) = self
            .bindings
            .get(&target.key_code())
            .and_then(|bindings| bindings.iter().find(|binding| binding.action == action))
        {
            return Some(binding.clone());
        }
        self.bindings
            .iter()
            .filter_map(|(key_code, bindings)| {
                bindings
                    .iter()
                    .find(|binding| binding.action == action)
                    .map(|binding| (*key_code, binding))
            })
            .min_by_key(|(key_code, _)| *key_code)
            .map(|(_, binding)| binding.clone())
    }

    /// Removes every binding of `action` on `key`, returning the first one.
    ///
    /// All duplicates are removed (matching [`ActionMap::unbind_binding`]) so a
    /// rebind cannot leave a stale copy of the action on the old key. The
    /// returned binding is the first in insertion order; the others are
    /// dropped because the rebind helpers keep one binding per action/target.
    fn take_binding(&mut self, action: Action, key: Key) -> Option<ActionBinding> {
        let key_code = key.key_code();
        let bindings = self.bindings.get_mut(&key_code)?;
        let mut taken = None;
        let mut index = 0;
        while index < bindings.len() {
            if bindings[index].action == action {
                let binding = bindings.remove(index);
                taken.get_or_insert(binding);
            } else {
                index += 1;
            }
        }
        let empty = bindings.is_empty();
        if empty {
            self.bindings.remove(&key_code);
        }
        taken
    }

    /// Applies `(action_name, key_name)` overrides on top of the current map.
    ///
    /// Tolerant by design, matching the settings INI: unknown action or key
    /// names are skipped and reported, and for an action that appears several
    /// times the last valid entry wins. Entries are keyed by the canonical
    /// action name, so aliases such as `custom:7` and `custom:07` count as one
    /// action instead of racing in lexicographic order. Each applied override
    /// replaces all of that action's keys with the single overridden key,
    /// keeping the replaced binding's modifiers, dead zone and device
    /// restriction; other actions keep their bindings even if the key ends up
    /// shared (the map supports that, see the module docs). An override that
    /// names the action's only current key is already in effect: it is counted
    /// as applied, but the binding keeps its consumed press edge instead of
    /// being re-armed.
    pub fn apply_overrides<I, A, K>(&mut self, overrides: I) -> OverrideReport
    where
        I: IntoIterator<Item = (A, K)>,
        A: AsRef<str>,
        K: AsRef<str>,
    {
        let mut report = OverrideReport::default();
        let mut pending: BTreeMap<String, (Action, Key)> = BTreeMap::new();
        for (action_name, key_name) in overrides {
            let action_name = action_name.as_ref().trim().to_ascii_lowercase();
            let key_name = key_name.as_ref().trim().to_ascii_lowercase();
            match (Action::from_name(&action_name), Key::from_name(&key_name)) {
                (Some(action), Some(key)) => {
                    // Canonical name: `custom:7` and `custom:07` are one
                    // action, and the last entry in input order wins.
                    pending.insert(action.name(), (action, key));
                }
                (action, key) => {
                    if action.is_none() {
                        report.unknown_actions.push(action_name);
                    }
                    if key.is_none() {
                        report.unknown_keys.push(key_name);
                    }
                }
            }
        }
        report.unknown_actions.sort();
        report.unknown_actions.dedup();
        report.unknown_keys.sort();
        report.unknown_keys.dedup();

        for (_, (action, key)) in pending {
            if self.keys_for_action(action) == vec![key] {
                // Already in effect: keep the binding and its consumed press
                // edge instead of re-arming a new `Pressed`.
                report.applied += 1;
                continue;
            }
            let shape = self.shape_for(action, key);
            self.clear_action(action);
            let mut binding = shape.unwrap_or_else(|| ActionBinding::new(action, key));
            binding.action = action;
            binding.key = key;
            self.bind(binding);
            report.applied += 1;
        }
        report
    }

    /// The minimal override list that turns `defaults` into this map, sorted
    /// by action name.
    ///
    /// Only actions whose key set differs are emitted, and each action is
    /// represented by its first key (the persisted `bind.<action>=<key>`
    /// format holds one key per action). An action removed entirely cannot be
    /// expressed and is skipped.
    pub fn binding_overrides(&self, defaults: &ActionMap) -> Vec<(String, String)> {
        let mut overrides = Vec::new();
        for (action, keys) in self.bindings_snapshot() {
            if keys == defaults.keys_for_action(action) {
                continue;
            }
            if let Some(key) = keys.first() {
                overrides.push((action.name(), key.name().to_string()));
            }
        }
        overrides
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_codes_round_trip_for_every_variant() {
        for code in 0..=90u32 {
            let key = Key::from_key_code(code).expect("all enum codes should map back");
            assert_eq!(key.key_code(), code);
        }
        assert_eq!(Key::from_key_code(91), None);
        assert_eq!(Key::from_key_code(u32::MAX), None);
    }

    #[test]
    fn action_map_supports_multiple_keys_per_action_and_multiple_actions_per_key() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Jump, Key::GamepadA));
        map.bind(ActionBinding::new(Action::Interact, Key::Space));

        assert_eq!(map.binding_count(), 3);
        assert_eq!(map.get_bindings(Key::Space.key_code()).unwrap().len(), 2);
        assert_eq!(map.get_bindings(Key::GamepadA.key_code()).unwrap().len(), 1);
    }

    #[test]
    fn action_map_key_codes_are_sorted_and_unique() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::GamepadA));
        map.bind(ActionBinding::new(Action::Jump, Key::A));
        map.bind(ActionBinding::new(Action::Interact, Key::A));

        assert_eq!(
            map.key_codes(),
            vec![Key::A.key_code(), Key::GamepadA.key_code()]
        );
    }

    #[test]
    fn action_map_unbind_removes_every_binding_for_a_key() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Interact, Key::Space));
        map.bind(ActionBinding::new(Action::Jump, Key::GamepadA));

        map.unbind_key(Key::Space);
        assert_eq!(map.binding_count(), 1);
        assert!(map.get_bindings(Key::Space.key_code()).is_none());
        assert!(map.get_bindings(Key::GamepadA.key_code()).is_some());

        map.unbind(Key::GamepadA.key_code());
        assert_eq!(map.binding_count(), 0);
    }

    #[test]
    fn action_map_clear_empties_everything() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.clear();
        assert_eq!(map.binding_count(), 0);
        assert!(map.key_codes().is_empty());
    }

    #[test]
    fn opposite_actions_are_symmetric_and_custom_has_none() {
        let directions = [
            Action::MoveForward,
            Action::MoveBackward,
            Action::MoveLeft,
            Action::MoveRight,
            Action::CameraUp,
            Action::CameraDown,
            Action::CameraLeft,
            Action::CameraRight,
            Action::CameraZoomIn,
            Action::CameraZoomOut,
            Action::VehicleAccelerate,
            Action::VehicleBrake,
            Action::VehicleSteerLeft,
            Action::VehicleSteerRight,
        ];
        for action in directions {
            let opposite = action.opposite().expect("direction should have an opposite");
            assert_ne!(opposite, action);
            assert_eq!(opposite.opposite(), Some(action));
        }
        assert_eq!(Action::Jump.opposite(), None);
        assert_eq!(Action::Custom(7).opposite(), None);
    }

    #[test]
    fn binding_builder_sets_modifiers_and_dead_zone() {
        let binding = ActionBinding::new(Action::Aim, Key::MouseRight)
            .with_modifiers(Modifiers {
                shift: true,
                ctrl: false,
                alt: true,
            })
            .with_dead_zone(0.25)
            .with_device_id(3);
        assert_eq!(binding.action, Action::Aim);
        assert_eq!(binding.key, Key::MouseRight);
        assert!(binding.modifiers.shift);
        assert!(!binding.modifiers.ctrl);
        assert!(binding.modifiers.alt);
        assert_eq!(binding.dead_zone, 0.25);
        assert_eq!(binding.device_id, Some(3));
    }

    #[test]
    fn action_map_unbind_binding_only_removes_the_requested_action() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Interact, Key::Space));

        assert!(map.unbind_binding(Key::Space, Action::Jump));
        assert!(!map.unbind_binding(Key::Space, Action::Jump));
        assert_eq!(map.binding_count(), 1);
        assert!(map.has_action(Action::Interact));
        assert!(!map.has_action(Action::Jump));

        assert!(map.unbind_binding(Key::Space, Action::Interact));
        assert!(map.get_bindings(Key::Space.key_code()).is_none());
    }

    #[test]
    fn rebinding_marks_the_binding_fresh() {
        let mut map = ActionMap::new();
        let mut binding = ActionBinding::new(Action::Jump, Key::Space);
        binding.fresh = false;
        map.bind(binding);
        assert!(map.get_bindings(Key::Space.key_code()).unwrap()[0].fresh);
    }

    #[test]
    fn action_names_round_trip_for_every_builtin_and_custom_ids() {
        for code in 0..=90u32 {
            let key = Key::from_key_code(code).unwrap();
            assert_ne!(key.name(), "unknown", "missing name for {key:?}");
            assert_eq!(Key::from_name(key.name()), Some(key));
            assert_eq!(Key::from_name(&key.name().to_uppercase()), Some(key));
        }
        assert_eq!(Key::from_name("not_a_key"), None);

        for action in Action::ALL {
            assert_eq!(Action::from_name(&action.name()), Some(action));
            assert_eq!(Action::from_name(&action.name().to_uppercase()), Some(action));
        }
        assert_eq!(Action::from_name("custom:7"), Some(Action::Custom(7)));
        assert_eq!(Action::from_name(" CUSTOM:42 "), Some(Action::Custom(42)));
        assert_eq!(Action::from_name("custom:x"), None);
        assert_eq!(Action::from_name("no_such_action"), None);
        assert_eq!(Action::Custom(7).display_name(), "CUSTOM:7");
        assert_eq!(Action::MoveForward.display_name(), "MOVE FORWARD");
        assert_eq!(Key::ArrowUp.display_name(), "UP");
    }

    #[test]
    fn rebind_moves_a_binding_and_preserves_its_shape() {
        let mut map = ActionMap::new();
        map.bind(
            ActionBinding::new(Action::Aim, Key::MouseRight)
                .with_modifiers(Modifiers {
                    shift: true,
                    ctrl: false,
                    alt: false,
                })
                .with_dead_zone(0.4)
                .with_device_id(2),
        );
        assert_eq!(map.keys_for_action(Action::Aim), vec![Key::MouseRight]);

        let outcome = map.rebind(Action::Aim, Key::MouseRight, Key::Q).unwrap();
        assert_eq!(
            outcome,
            RebindOutcome::Rebound {
                previous: Some(Key::MouseRight)
            }
        );
        assert!(map.keys_for_action(Action::Aim) == vec![Key::Q]);
        assert!(!map.is_bound(Action::Aim, Key::MouseRight));
        let moved = &map.get_bindings(Key::Q.key_code()).unwrap()[0];
        assert!(moved.modifiers.shift);
        assert_eq!(moved.dead_zone, 0.4);
        assert_eq!(moved.device_id, Some(2));
        assert!(moved.fresh, "a rebound key must re-arm its pressed edge");
    }

    #[test]
    fn rebind_deduplicates_and_reports_unchanged() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Jump, Key::J));

        // Moving J onto the already-bound Space removes the J duplicate.
        let outcome = map.rebind(Action::Jump, Key::J, Key::Space).unwrap();
        assert_eq!(
            outcome,
            RebindOutcome::Rebound {
                previous: Some(Key::J)
            }
        );
        assert_eq!(map.keys_for_action(Action::Jump), vec![Key::Space]);

        // Rebinding the same pair again changes nothing.
        let outcome = map.rebind(Action::Jump, Key::Space, Key::Space).unwrap();
        assert_eq!(outcome, RebindOutcome::Unchanged);
        assert_eq!(map.keys_for_action(Action::Jump), vec![Key::Space]);
    }

    #[test]
    fn rebind_conflict_is_refused_atomically() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Interact, Key::E));

        let err = map.rebind(Action::Jump, Key::Space, Key::E).unwrap_err();
        assert_eq!(
            err,
            RebindError::Conflict {
                action: Action::Interact
            }
        );
        assert!(err.to_string().contains("INTERACT"));
        assert_eq!(map.keys_for_action(Action::Jump), vec![Key::Space]);
        assert_eq!(map.keys_for_action(Action::Interact), vec![Key::E]);
        assert_eq!(map.binding_count(), 2);

        // Rebinding an unbound action onto a busy key is refused as well.
        let err = map
            .rebind(Action::Reload, Key::R, Key::Space)
            .unwrap_err();
        assert_eq!(
            err,
            RebindError::Conflict {
                action: Action::Jump
            }
        );
        assert!(!map.has_action(Action::Reload));
    }

    #[test]
    fn rebind_action_replaces_every_key_of_the_action() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::MoveForward, Key::W));
        map.bind(ActionBinding::new(Action::MoveForward, Key::ArrowUp));
        map.bind(ActionBinding::new(Action::Jump, Key::Space));

        map.rebind_action(Action::MoveForward, Key::I).unwrap();
        assert_eq!(map.keys_for_action(Action::MoveForward), vec![Key::I]);

        assert_eq!(
            map.rebind_action(Action::MoveForward, Key::Space),
            Err(RebindError::Conflict {
                action: Action::Jump
            })
        );
        assert_eq!(map.keys_for_action(Action::MoveForward), vec![Key::I]);
    }

    #[test]
    fn bindings_snapshot_is_sorted_and_deduplicated() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::MoveForward, Key::W));
        map.bind(ActionBinding::new(Action::Jump, Key::GamepadA));
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Attack, Key::MouseLeft));

        let snapshot = map.bindings_snapshot();
        let names: Vec<String> = snapshot.iter().map(|(action, _)| action.name()).collect();
        assert_eq!(names, vec!["attack", "jump", "move_forward"]);
        assert_eq!(snapshot[1].1, vec![Key::Space, Key::GamepadA]);
        assert_eq!(snapshot[2].1, vec![Key::W]);
        assert!(map.bindings_snapshot() == map.bindings_snapshot());
    }

    #[test]
    fn overrides_skip_unknown_names_and_keep_the_last_duplicate() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));

        let report = map.apply_overrides([
            ("jump", "j"),
            ("no_such_action", "k"),
            ("move_forward", "not_a_key"),
            ("jump", "space"),
            ("jump", "k"),
            ("", ""),
        ]);

        assert_eq!(report.applied, 1);
        assert_eq!(report.unknown_actions, vec!["".to_string(), "no_such_action".to_string()]);
        assert_eq!(report.unknown_keys, vec!["".to_string(), "not_a_key".to_string()]);
        assert_eq!(map.keys_for_action(Action::Jump), vec![Key::K]);
    }

    #[test]
    fn overrides_replace_an_actions_keys_and_allow_shared_keys() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::MoveForward, Key::W));
        map.bind(ActionBinding::new(Action::MoveForward, Key::ArrowUp));
        map.bind(ActionBinding::new(Action::Jump, Key::Space));

        // Two actions may end up on one key when the file says so; the map
        // documents shared keys, and the rebind UI is what refuses conflicts.
        let report = map.apply_overrides([("move_forward", "space")]);
        assert_eq!(report.applied, 1);
        assert_eq!(map.keys_for_action(Action::MoveForward), vec![Key::Space]);
        assert_eq!(map.keys_for_action(Action::Jump), vec![Key::Space]);
        assert_eq!(
            map.conflicting_action(Key::Space, Action::Jump),
            Some(Action::MoveForward)
        );
    }

    #[test]
    fn binding_overrides_are_minimal_and_sorted() {
        let mut defaults = ActionMap::new();
        defaults.bind(ActionBinding::new(Action::Jump, Key::Space));
        defaults.bind(ActionBinding::new(Action::MoveForward, Key::W));
        defaults.bind(ActionBinding::new(Action::MoveForward, Key::ArrowUp));

        let mut map = defaults.clone();
        assert!(map.binding_overrides(&defaults).is_empty());

        map.rebind_action(Action::Jump, Key::J).unwrap();
        map.rebind_action(Action::MoveForward, Key::I).unwrap();
        assert_eq!(
            map.binding_overrides(&defaults),
            vec![
                ("jump".to_string(), "j".to_string()),
                ("move_forward".to_string(), "i".to_string()),
            ]
        );

        // Re-applying the overrides reproduces the same map.
        let mut restored = defaults.clone();
        let report = restored.apply_overrides(map.binding_overrides(&defaults));
        assert_eq!(report.applied, 2);
        assert_eq!(restored.binding_overrides(&defaults), map.binding_overrides(&defaults));
    }

    #[test]
    fn rebind_action_keeps_the_replaced_binding_shape() {
        let mut map = ActionMap::new();
        map.bind(
            ActionBinding::new(Action::Aim, Key::MouseRight)
                .with_modifiers(Modifiers {
                    shift: true,
                    ctrl: false,
                    alt: false,
                })
                .with_dead_zone(0.3)
                .with_device_id(4),
        );

        map.rebind_action(Action::Aim, Key::Q).unwrap();
        let moved = &map.get_bindings(Key::Q.key_code()).unwrap()[0];
        assert_eq!(moved.action, Action::Aim);
        assert_eq!(moved.key, Key::Q);
        assert!(moved.modifiers.shift, "modifiers survive the collapse");
        assert_eq!(moved.dead_zone, 0.3);
        assert_eq!(moved.device_id, Some(4));
    }

    #[test]
    fn apply_overrides_keeps_the_replaced_binding_shape() {
        let mut map = ActionMap::new();
        map.bind(
            ActionBinding::new(Action::Jump, Key::Space)
                .with_dead_zone(0.2)
                .with_device_id(1),
        );

        map.apply_overrides([("jump", "j")]);
        let moved = &map.get_bindings(Key::J.key_code()).unwrap()[0];
        assert_eq!(moved.action, Action::Jump);
        assert_eq!(moved.dead_zone, 0.2);
        assert_eq!(moved.device_id, Some(1));
    }

    #[test]
    fn custom_action_aliases_are_one_pending_override() {
        let mut map = ActionMap::new();
        let report = map.apply_overrides([("custom:7", "k"), ("custom:07", "j")]);
        assert_eq!(report.applied, 1, "one canonical action, not two");
        assert_eq!(map.keys_for_action(Action::Custom(7)), vec![Key::J]);
        assert_eq!(map.binding_count(), 1);
    }

    #[test]
    fn rebind_moves_every_duplicate_binding_of_the_action() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Jump, Key::Space).with_dead_zone(0.4));

        let outcome = map.rebind(Action::Jump, Key::Space, Key::J).unwrap();
        assert_eq!(
            outcome,
            RebindOutcome::Rebound {
                previous: Some(Key::Space)
            }
        );
        assert!(map.get_bindings(Key::Space.key_code()).is_none());
        assert_eq!(map.keys_for_action(Action::Jump), vec![Key::J]);
        assert_eq!(map.binding_count(), 1, "no stale duplicate left behind");
    }

    #[test]
    fn rebind_dedup_rearms_the_surviving_binding() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Jump, Key::J));
        let bindings = map.get_bindings_mut(Key::Space.key_code()).unwrap();
        bindings[0].fresh = false;

        map.rebind(Action::Jump, Key::J, Key::Space).unwrap();
        let surviving = &map.get_bindings(Key::Space.key_code()).unwrap()[0];
        assert_eq!(surviving.action, Action::Jump);
        assert!(surviving.fresh, "the dedup target must report a fresh press");
    }

    #[test]
    fn unchanged_rebind_does_not_rearm_the_target_binding() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.get_bindings_mut(Key::Space.key_code()).unwrap()[0].fresh = false;

        // `J` is not bound, so this is a no-op on the already-bound target.
        let outcome = map.rebind(Action::Jump, Key::J, Key::Space).unwrap();
        assert_eq!(outcome, RebindOutcome::Unchanged);
        let untouched = &map.get_bindings(Key::Space.key_code()).unwrap()[0];
        assert!(
            !untouched.fresh,
            "an unchanged rebind must not manufacture a press edge"
        );
    }

    #[test]
    fn rebind_action_to_the_already_sole_key_does_not_rearm_fresh() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.get_bindings_mut(Key::Space.key_code()).unwrap()[0].fresh = false;

        map.rebind_action(Action::Jump, Key::Space).unwrap();

        let binding = &map.get_bindings(Key::Space.key_code()).unwrap()[0];
        assert_eq!(binding.action, Action::Jump);
        assert!(
            !binding.fresh,
            "confirming the same key must not manufacture a press edge"
        );
        assert_eq!(map.binding_count(), 1);
    }

    #[test]
    fn apply_overrides_to_the_already_sole_key_does_not_rearm_fresh() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.get_bindings_mut(Key::Space.key_code()).unwrap()[0].fresh = false;

        let report = map.apply_overrides([("jump", "space")]);

        assert_eq!(report.applied, 1);
        let binding = &map.get_bindings(Key::Space.key_code()).unwrap()[0];
        assert!(
            !binding.fresh,
            "an override that is already in effect must not manufacture a press edge"
        );
    }

    #[test]
    fn no_op_rebind_on_a_shared_key_reports_unchanged() {
        let mut map = ActionMap::new();
        map.bind(ActionBinding::new(Action::Jump, Key::Space));
        map.bind(ActionBinding::new(Action::Interact, Key::Space));

        assert_eq!(
            map.rebind(Action::Jump, Key::Space, Key::Space),
            Ok(RebindOutcome::Unchanged),
            "rebinding a binding to the key it already owns changes nothing"
        );
        assert_eq!(map.binding_count(), 2);
    }

    #[test]
    fn collapsed_rebind_uses_the_lowest_key_shape() {
        // The HashMap behind the map has no stable order; the preserved shape
        // must be the one on the lowest key code (the first key in
        // `keys_for_action` order), not an arbitrary entry.
        for _ in 0..64 {
            let mut map = ActionMap::new();
            map.bind(ActionBinding::new(Action::Aim, Key::Z).with_dead_zone(0.9));
            map.bind(ActionBinding::new(Action::Aim, Key::A).with_dead_zone(0.2));

            map.rebind_action(Action::Aim, Key::Q).unwrap();
            let moved = &map.get_bindings(Key::Q.key_code()).unwrap()[0];
            assert_eq!(
                moved.dead_zone, 0.2,
                "the shape of the lowest key code is canonical"
            );
        }
    }
}
