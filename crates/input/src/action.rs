use std::collections::HashMap;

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
    /// Only consulted for keyboard-driven bindings; an empty [`Modifiers`]
    /// means "no modifier required".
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
    /// reports `Pressed` once instead of `Held` forever.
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

impl Key {
    pub fn key_code(&self) -> u32 {
        *self as u32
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
}
