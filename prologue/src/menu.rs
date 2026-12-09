//! Pause / settings menu.
//!
//! The menu is a small immediate-mode state machine: [`PauseMenu::handle`]
//! consumes one frame of key state and returns an action for the app. Keeping
//! it independent of the window makes the navigation and option editing fully
//! testable without a desktop session.

use ow_platform::NativeWindow;

use crate::ui::{
    Easing, SettingsKind, SettingsPage, SettingsRouter, SettingsRow, SettingsSection, Tween,
};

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
    /// Settings-page-only toggle; never part of the main item list.
    TemporalAa,
    /// Settings-page-only toggle for the persisted Y-axis inversion.
    InvertY,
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
            tab: window.is_key_down(0x09),
            shift: window.is_key_down(0x10),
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
                sections: vec![SettingsSection {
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
                }],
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
            .chain([MenuItem::TemporalAa, MenuItem::InvertY])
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
        self.prev = keys;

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
            tab: false,
            shift: false,
        }
    }

    fn tab_keys(shift: bool) -> MenuKeys {
        MenuKeys {
            tab: true,
            shift,
            ..MenuKeys::default()
        }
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
}
