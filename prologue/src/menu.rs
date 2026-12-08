//! Pause / settings menu.
//!
//! The menu is a small immediate-mode state machine: [`PauseMenu::handle`]
//! consumes one frame of key state and returns an action for the app. Keeping
//! it independent of the window makes the navigation and option editing fully
//! testable without a desktop session.

use ow_platform::NativeWindow;

use crate::ui::Transition;

/// Seconds the pause menu takes to fade in or out.
pub const MENU_FADE_SECONDS: f32 = 0.15;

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
}

impl MenuKeys {
    pub fn read(window: &NativeWindow) -> Self {
        Self {
            esc: window.is_key_down(0x1B),
            up: window.is_key_down(0x26) || window.is_w_down(),
            down: window.is_key_down(0x28) || window.is_s_down(),
            left: window.is_key_down(0x25) || window.is_a_down(),
            right: window.is_key_down(0x27) || window.is_d_down(),
            enter: window.is_key_down(0x0D) || window.is_key_down(0x45),
        }
    }
}

pub struct PauseMenu {
    pub open: bool,
    pub selected: usize,
    pub master_volume: f32,
    pub muted: bool,
    pub sensitivity: f32,
    prev: MenuKeys,
    dirty: bool,
    fade: Transition,
}

impl PauseMenu {
    pub fn new(master_volume: f32, muted: bool, sensitivity: f32) -> Self {
        Self {
            open: false,
            selected: 0,
            master_volume: master_volume.clamp(0.0, 1.0),
            muted,
            sensitivity: sensitivity.clamp(0.25, 3.0),
            prev: MenuKeys::default(),
            dirty: false,
            fade: Transition::new(0.0, 0.0, 0.0),
        }
    }

    pub fn selected_item(&self) -> MenuItem {
        MENU_ITEMS[self.selected.min(MENU_ITEMS.len() - 1)]
    }

    /// Selects `index`, clamped to the available menu items.
    pub fn set_selected(&mut self, index: usize) {
        self.selected = index.min(MENU_ITEMS.len() - 1);
    }

    /// Advances the open/close fade; call once per frame with the frame time.
    ///
    /// The fade follows [`Self::open`] rather than the individual key paths,
    /// so every way of opening or closing the menu (Escape, Resume, Restart)
    /// gets the same transition, and a reversal continues from the current
    /// alpha instead of snapping.
    pub fn advance_fade(&mut self, dt: f32) {
        let target = if self.open { 1.0 } else { 0.0 };
        if self.fade.to != target {
            self.fade = Transition::new(self.fade.value(), target, MENU_FADE_SECONDS);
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

    /// Consumes one frame. Returns the action the app should perform.
    pub fn handle(&mut self, keys: MenuKeys) -> MenuAction {
        let esc = keys.esc && !self.prev.esc;
        let up = keys.up && !self.prev.up;
        let down = keys.down && !self.prev.down;
        let left = keys.left && !self.prev.left;
        let right = keys.right && !self.prev.right;
        let enter = keys.enter && !self.prev.enter;
        self.prev = keys;

        if esc {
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

        if up {
            self.selected = (self.selected + MENU_ITEMS.len() - 1) % MENU_ITEMS.len();
        }
        if down {
            self.selected = (self.selected + 1) % MENU_ITEMS.len();
        }

        match self.selected_item() {
            MenuItem::Resume => {
                if enter {
                    self.open = false;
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
                    self.open = false;
                    return MenuAction::RestartCheckpoint;
                }
            }
            MenuItem::Quit => {
                if enter {
                    return MenuAction::Quit;
                }
            }
        }
        MenuAction::None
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

        crate::ui::MenuModel {
            title: "PAUSED".to_string(),
            subtitle: "PROLOGUE - LUDENDORFF 2004".to_string(),
            rows,
            selected: self.selected,
            footer: "UP/DOWN SELECT   LEFT/RIGHT ADJUST   ENTER CONFIRM   ESC RESUME"
                .to_string(),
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
        }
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
}
