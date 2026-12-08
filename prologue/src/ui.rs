//! Retained-mode UI: a widget tree, a small layout engine and data-driven
//! screens.
//!
//! The HUD's specialised immediate-mode primitives (crosshair, minimap,
//! compass) stay in [`crate::hud`]; menus and panels are described as a tree of
//! widgets, laid out into absolute rectangles and flattened into draw commands.
//! Screens are rebuilt from plain data models (for example the pause menu
//! state), so the same tree code serves any screen.

use ow_asset::json::{parse_json, JsonError, JsonValue};
use ow_math::Vec2;

use crate::hud;

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.w, self.h)
    }

    pub fn inset(&self, padding: f32) -> Self {
        Self {
            x: self.x + padding,
            y: self.y + padding,
            w: (self.w - padding * 2.0).max(0.0),
            h: (self.h - padding * 2.0).max(0.0),
        }
    }

    pub fn contains(&self, point: Vec2) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x <= self.x + self.w
            && point.y <= self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    TopCenter,
    TopRight,
    LeftCenter,
    Center,
    RightCenter,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

/// Places a rectangle of a known size inside a viewport.
pub fn anchored_rect(viewport: Vec2, anchor: Anchor, offset: Vec2, size: Vec2) -> Rect {
    use Anchor::*;
    let x = match anchor {
        TopLeft | LeftCenter | BottomLeft => 0.0,
        TopCenter | Center | BottomCenter => (viewport.x - size.x) * 0.5,
        TopRight | RightCenter | BottomRight => viewport.x - size.x,
    };
    let y = match anchor {
        TopLeft | TopCenter | TopRight => 0.0,
        LeftCenter | Center | RightCenter => (viewport.y - size.y) * 0.5,
        BottomLeft | BottomCenter | BottomRight => viewport.y - size.y,
    };
    Rect::new(x + offset.x, y + offset.y, size.x, size.y)
}

// ---------------------------------------------------------------------------
// Text wrapping
// ---------------------------------------------------------------------------

/// Splits `text` on whitespace into lines that fit `max_width` at `scale`.
///
/// A word wider than `max_width` is kept whole on its own line; words are
/// never dropped. Empty input yields a single empty line.
pub fn wrap_text(text: &str, scale: f32, max_width: f32) -> Vec<String> {
    let max_width = max_width.max(0.0);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate_width = if current.is_empty() {
            hud::text_width(word, scale)
        } else {
            hud::text_width(&current, scale)
                + hud::text_width(" ", scale)
                + hud::text_width(word, scale)
        };
        if current.is_empty() || candidate_width <= max_width {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

// ---------------------------------------------------------------------------
// Transitions
// ---------------------------------------------------------------------------

/// A timed, eased interpolation between two scalar values.
///
/// Used for menu fades: [`Self::value`] is smoothstep-eased, so the endpoints
/// are exact and the curve is flat at both ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transition {
    pub from: f32,
    pub to: f32,
    pub elapsed: f32,
    pub duration: f32,
}

impl Transition {
    pub fn new(from: f32, to: f32, duration: f32) -> Self {
        Self {
            from,
            to,
            elapsed: 0.0,
            duration,
        }
    }

    /// Fraction of the transition completed, clamped to 0..=1.
    pub fn progress(&self) -> f32 {
        if self.duration <= 0.0 {
            1.0
        } else {
            (self.elapsed / self.duration).clamp(0.0, 1.0)
        }
    }

    /// Advances the clock; negative deltas are ignored and the end is never
    /// overshot.
    pub fn advance(&mut self, dt: f32) {
        self.elapsed = (self.elapsed + dt.max(0.0)).min(self.duration.max(0.0));
    }

    /// Eased value between `from` and `to` (smoothstep).
    pub fn value(&self) -> f32 {
        let t = self.progress();
        let eased = t * t * (3.0 - 2.0 * t);
        self.from + (self.to - self.from) * eased
    }

    pub fn is_done(&self) -> bool {
        self.duration <= 0.0 || self.elapsed >= self.duration
    }
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Row,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StackLayout {
    pub direction: Direction,
    pub gap: f32,
    pub padding: f32,
    pub align: Align,
}

impl Default for StackLayout {
    fn default() -> Self {
        Self {
            direction: Direction::Column,
            gap: 8.0,
            padding: 16.0,
            align: Align::Start,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Widget {
    Panel {
        color: [f32; 4],
        accent: Option<[f32; 4]>,
        size: Option<Vec2>,
        layout: StackLayout,
        children: Vec<Widget>,
    },
    Outline {
        size: Vec2,
        width: f32,
        color: [f32; 4],
    },
    /// Solid rectangle covering all available layout space (fade overlays).
    Fill {
        color: [f32; 4],
    },
    Label {
        text: String,
        scale: f32,
        color: [f32; 4],
    },
    /// Word-wrapped body text.
    Paragraph {
        text: String,
        scale: f32,
        color: [f32; 4],
        max_width: f32,
    },
    /// Menu row: label on the left, value on the right, optional highlight.
    Row {
        label: String,
        value: String,
        selected: bool,
        enabled: bool,
    },
    /// Progress bar (health, armour).
    Bar {
        fraction: f32,
        fill: [f32; 4],
        background: [f32; 4],
        size: Vec2,
    },
    Spacer {
        height: f32,
    },
}

impl Widget {
    fn measure(&self, available: Vec2) -> Vec2 {
        match self {
            Widget::Label { text, scale, .. } => {
                Vec2::new(hud::text_width(text, *scale), hud::CHAR_H * *scale)
            }
            Widget::Paragraph {
                text,
                scale,
                max_width,
                ..
            } => {
                let lines = wrap_text(text, *scale, *max_width);
                let width = lines
                    .iter()
                    .map(|line| hud::text_width(line, *scale))
                    .fold(0.0, f32::max)
                    .min((*max_width).max(0.0));
                Vec2::new(width, lines.len() as f32 * hud::CHAR_H * *scale)
            }
            Widget::Row { .. } => Vec2::new(available.x, hud::CHAR_H * 1.6),
            Widget::Bar { size, .. } => *size,
            Widget::Spacer { height } => Vec2::new(0.0, *height),
            Widget::Fill { .. } => available,
            Widget::Outline { size, .. } => *size,
            Widget::Panel {
                size,
                layout,
                children,
                ..
            } => {
                if let Some(size) = size {
                    return *size;
                }
                let inner_width = (available.x - layout.padding * 2.0).max(0.0);
                let mut width: f32 = 0.0;
                let mut height: f32 = 0.0;
                for (index, child) in children.iter().enumerate() {
                    let child_size = child.measure(Vec2::new(inner_width, available.y));
                    width = width.max(child_size.x);
                    height += child_size.y;
                    if index + 1 < children.len() {
                        height += layout.gap;
                    }
                }
                Vec2::new(
                    width + layout.padding * 2.0,
                    height + layout.padding * 2.0,
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Draw commands
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum UiCommand {
    Rect {
        rect: Rect,
        color: [f32; 4],
    },
    Outline {
        rect: Rect,
        width: f32,
        color: [f32; 4],
    },
    Text {
        text: String,
        position: Vec2,
        scale: f32,
        color: [f32; 4],
    },
    TextRight {
        text: String,
        right: f32,
        y: f32,
        scale: f32,
        color: [f32; 4],
    },
    TextCentered {
        text: String,
        center_x: f32,
        y: f32,
        scale: f32,
        color: [f32; 4],
    },
}

/// Multiplies every command's colour alpha by `opacity`, clamped to 0..=1.
pub fn apply_opacity(commands: &mut [UiCommand], opacity: f32) {
    for command in commands {
        let color = match command {
            UiCommand::Rect { color, .. }
            | UiCommand::Outline { color, .. }
            | UiCommand::Text { color, .. }
            | UiCommand::TextRight { color, .. }
            | UiCommand::TextCentered { color, .. } => color,
        };
        color[3] = (color[3] * opacity).clamp(0.0, 1.0);
    }
}

/// A widget tree anchored in the viewport.
#[derive(Debug, Clone, PartialEq)]
pub struct UiTree {
    pub root: Widget,
    pub anchor: Anchor,
    pub offset: Vec2,
}

impl UiTree {
    pub fn new(root: Widget) -> Self {
        Self {
            root,
            anchor: Anchor::Center,
            offset: Vec2::ZERO,
        }
    }

    pub fn with_anchor(mut self, anchor: Anchor, offset: Vec2) -> Self {
        self.anchor = anchor;
        self.offset = offset;
        self
    }

    /// Lays the tree out for a viewport and flattens it into draw commands.
    pub fn layout(&self, viewport: Vec2) -> Vec<UiCommand> {
        self.layout_with_interactive(viewport).0
    }

    /// Lays the tree out and multiplies every command's alpha by `opacity`.
    pub fn layout_with_opacity(&self, viewport: Vec2, opacity: f32) -> Vec<UiCommand> {
        let mut commands = self.layout(viewport);
        apply_opacity(&mut commands, opacity);
        commands
    }

    /// Lays the tree out once, returning draw commands and interactive rects
    /// in draw order.
    fn layout_with_interactive(&self, viewport: Vec2) -> (Vec<UiCommand>, Vec<Rect>) {
        let mut commands = Vec::new();
        let mut interactive = Vec::new();
        let size = self.root.measure(viewport);
        let rect = anchored_rect(viewport, self.anchor, self.offset, size);
        place(&self.root, rect, &mut commands, &mut interactive);
        (commands, interactive)
    }

    /// Rects of the interactive widgets in draw order.
    ///
    /// Only [`Widget::Row`] is interactive; panels, labels, bars, outlines,
    /// fills and spacers are decoration. Disabled rows stay interactive so
    /// keyboard focus can still land on them; the activation handler decides
    /// whether to act.
    pub fn interactive_rects(&self, viewport: Vec2) -> Vec<Rect> {
        self.layout_with_interactive(viewport).1
    }

    /// Returns the rect of the top-most interactive widget containing `point`.
    ///
    /// The tree is laid out for `viewport` on the fly (there is no cache).
    /// Later widgets are drawn on top, so the search runs back to front.
    pub fn hit_test(&self, viewport: Vec2, point: Vec2) -> Option<Rect> {
        self.interactive_rects(viewport)
            .into_iter()
            .rev()
            .find(|rect| rect.contains(point))
    }
}

fn place(
    widget: &Widget,
    rect: Rect,
    commands: &mut Vec<UiCommand>,
    interactive: &mut Vec<Rect>,
) {
    match widget {
        Widget::Panel {
            color,
            accent,
            layout,
            children,
            ..
        } => {
            commands.push(UiCommand::Rect {
                rect,
                color: *color,
            });
            if let Some(accent) = accent {
                commands.push(UiCommand::Rect {
                    rect: Rect::new(rect.x, rect.y, rect.w, 3.0),
                    color: *accent,
                });
            }
            let content = rect.inset(layout.padding);
            let mut cursor = match layout.direction {
                Direction::Column => content.y,
                Direction::Row => content.x,
            };
            for (index, child) in children.iter().enumerate() {
                let available = match layout.direction {
                    Direction::Column => Vec2::new(content.w, content.h),
                    Direction::Row => Vec2::new(content.w, content.h),
                };
                let child_size = child.measure(available);
                let child_rect = match layout.direction {
                    Direction::Column => {
                        let x = match layout.align {
                            Align::Start => content.x,
                            Align::Center => content.x + (content.w - child_size.x) * 0.5,
                            Align::End => content.x + content.w - child_size.x,
                        };
                        Rect::new(x, cursor, child_size.x, child_size.y)
                    }
                    Direction::Row => Rect::new(cursor, content.y, child_size.x, child_size.y),
                };
                place(child, child_rect, commands, interactive);
                match layout.direction {
                    Direction::Column => cursor += child_size.y,
                    Direction::Row => cursor += child_size.x,
                }
                if index + 1 < children.len() {
                    cursor += layout.gap;
                }
            }
        }
        Widget::Outline { width, color, .. } => commands.push(UiCommand::Outline {
            rect,
            width: *width,
            color: *color,
        }),
        Widget::Fill { color } => commands.push(UiCommand::Rect {
            rect,
            color: *color,
        }),
        Widget::Label { text, scale, color } => commands.push(UiCommand::Text {
            text: text.clone(),
            position: Vec2::new(rect.x, rect.y),
            scale: *scale,
            color: *color,
        }),
        Widget::Paragraph {
            text,
            scale,
            color,
            max_width,
        } => {
            // The enclosing panel aligns the paragraph's block rect; lines
            // flow left-to-right inside it.
            for (index, line) in wrap_text(text, *scale, *max_width).into_iter().enumerate() {
                commands.push(UiCommand::Text {
                    text: line,
                    position: Vec2::new(rect.x, rect.y + index as f32 * hud::CHAR_H * *scale),
                    scale: *scale,
                    color: *color,
                });
            }
        }
        Widget::Row {
            label,
            value,
            selected,
            enabled,
        } => {
            interactive.push(rect);
            let highlight = if *selected {
                [0.94, 0.78, 0.32, 0.16]
            } else {
                [0.0, 0.0, 0.0, 0.0]
            };
            commands.push(UiCommand::Rect {
                rect: Rect::new(rect.x - 8.0, rect.y - 4.0, rect.w + 16.0, rect.h + 6.0),
                color: highlight,
            });
            if *selected {
                commands.push(UiCommand::Rect {
                    rect: Rect::new(rect.x - 8.0, rect.y - 4.0, 3.0, rect.h + 6.0),
                    color: [0.94, 0.78, 0.32, 1.0],
                });
                commands.push(UiCommand::Text {
                    text: ">".to_string(),
                    position: Vec2::new(rect.x - 20.0, rect.y),
                    scale: 1.5,
                    color: [0.94, 0.78, 0.32, 1.0],
                });
            }
            let color = if !enabled {
                [0.45, 0.46, 0.5, 1.0]
            } else if *selected {
                [0.94, 0.78, 0.32, 1.0]
            } else {
                [0.96, 0.96, 0.96, 1.0]
            };
            commands.push(UiCommand::Text {
                text: label.clone(),
                position: Vec2::new(rect.x, rect.y),
                scale: 1.5,
                color,
            });
            commands.push(UiCommand::TextRight {
                text: value.clone(),
                right: rect.x + rect.w,
                y: rect.y,
                scale: 1.3,
                color,
            });
        }
        Widget::Spacer { .. } => {}
        Widget::Bar {
            fraction,
            fill,
            background,
            ..
        } => {
            commands.push(UiCommand::Rect {
                rect,
                color: *background,
            });
            let filled = rect.w * fraction.clamp(0.0, 1.0);
            if filled > 0.0 {
                commands.push(UiCommand::Rect {
                    rect: Rect::new(rect.x, rect.y, filled, rect.h),
                    color: *fill,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Focus
// ---------------------------------------------------------------------------

/// A key the focus ring understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusKey {
    Up,
    Down,
    Left,
    Right,
    Activate,
}

/// Keyboard focus over an ordered list of interactive rects.
///
/// Up/Left move to the previous rect, Down/Right to the next; both wrap at the
/// ends. Activate is a no-op here: the caller reads [`Self::focused_rect`] and
/// performs the action.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FocusState {
    pub rects: Vec<Rect>,
    pub index: usize,
}

impl FocusState {
    pub fn new(rects: Vec<Rect>) -> Self {
        Self { rects, index: 0 }
    }

    /// Builds focus over `rects` with `index` selected (clamped into range).
    pub fn with_index(rects: Vec<Rect>, index: usize) -> Self {
        let mut state = Self::new(rects);
        state.set_index(index);
        state
    }

    pub fn len(&self) -> usize {
        self.rects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// Selects `index`, clamped to the last rect (or 0 when empty).
    pub fn set_index(&mut self, index: usize) {
        self.index = index.min(self.rects.len().saturating_sub(1));
    }

    pub fn focus_next(&mut self) {
        if !self.rects.is_empty() {
            self.index = (self.index + 1) % self.rects.len();
        }
    }

    pub fn focus_previous(&mut self) {
        if !self.rects.is_empty() {
            self.index = (self.index + self.rects.len() - 1) % self.rects.len();
        }
    }

    pub fn focused_rect(&self) -> Option<Rect> {
        self.rects.get(self.index).copied()
    }

    /// Index of the interactive rect containing `point`, top-most first.
    pub fn hit_index(&self, point: Vec2) -> Option<usize> {
        self.rects.iter().rposition(|rect| rect.contains(point))
    }

    /// Moves focus to the rect under `point`; returns whether one was hit.
    pub fn focus_at(&mut self, point: Vec2) -> bool {
        match self.hit_index(point) {
            Some(index) => {
                self.index = index;
                true
            }
            None => false,
        }
    }

    pub fn handle_key(&mut self, key: FocusKey) {
        match key {
            FocusKey::Up | FocusKey::Left => self.focus_previous(),
            FocusKey::Down | FocusKey::Right => self.focus_next(),
            FocusKey::Activate => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Data-driven menu screen
// ---------------------------------------------------------------------------

/// One row of a menu screen.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuRow {
    pub label: String,
    pub value: String,
    pub enabled: bool,
}

/// Plain-data description of a menu; the widget tree is derived from it.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuModel {
    pub title: String,
    pub subtitle: String,
    pub rows: Vec<MenuRow>,
    pub selected: usize,
    pub footer: String,
    /// When set, the tree draws this settings page instead of the menu rows.
    pub settings: Option<SettingsPage>,
    /// Selected row inside [`Self::settings`].
    pub settings_selected: usize,
}

impl MenuModel {
    /// Builds the retained widget tree for a 640-wide centred panel.
    pub fn tree(&self, viewport: Vec2) -> UiTree {
        if let Some(settings) = &self.settings {
            return settings.tree(self.settings_selected, viewport);
        }
        let gold = [0.94, 0.78, 0.32, 1.0];
        let dim = [0.72, 0.74, 0.78, 1.0];

        let mut children = vec![
            Widget::Label {
                text: self.title.clone(),
                scale: 2.6,
                color: gold,
            },
            Widget::Label {
                text: self.subtitle.clone(),
                scale: 1.1,
                color: dim,
            },
            Widget::Spacer { height: 10.0 },
        ];
        for (index, row) in self.rows.iter().enumerate() {
            children.push(Widget::Row {
                label: row.label.clone(),
                value: row.value.clone(),
                selected: index == self.selected,
                enabled: row.enabled,
            });
        }
        children.push(Widget::Spacer { height: 14.0 });
        children.push(Widget::Label {
            text: self.footer.clone(),
            scale: 1.0,
            color: dim,
        });

        let width = 640.0f32.min(viewport.x - 32.0);
        let panel = Widget::Panel {
            color: [0.035, 0.04, 0.05, 0.94],
            accent: Some(gold),
            size: Some(Vec2::new(width, 460.0)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 10.0,
                padding: 24.0,
                align: Align::Start,
            },
            children,
        };
        UiTree::new(panel).with_anchor(Anchor::Center, Vec2::ZERO)
    }

    /// Keyboard focus over the menu rows, starting on the selected row.
    pub fn focus_state(&self, viewport: Vec2) -> FocusState {
        let rects = self.tree(viewport).interactive_rects(viewport);
        FocusState::with_index(rects, self.selected)
    }
}

// ---------------------------------------------------------------------------
// Settings pages
// ---------------------------------------------------------------------------

/// How a settings row is presented and edited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingsKind {
    /// A one-shot command (restart, quit, rebind).
    Action,
    /// A boolean switch; the row's value reads ON or OFF.
    Toggle,
    /// A continuous 0..=1 value drawn as a bar.
    Slider { value: f32 },
}

/// One editable line inside a [`SettingsSection`].
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsRow {
    pub label: String,
    pub value: String,
    pub kind: SettingsKind,
}

impl SettingsRow {
    /// Text drawn on the right of the row. Toggles always read ON or OFF.
    pub fn display_value(&self) -> String {
        match self.kind {
            SettingsKind::Toggle => {
                if self.value.eq_ignore_ascii_case("ON") {
                    "ON".to_string()
                } else {
                    "OFF".to_string()
                }
            }
            _ => self.value.clone(),
        }
    }
}

/// A titled group of related rows.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsSection {
    pub header: String,
    pub rows: Vec<SettingsRow>,
}

/// Plain-data description of one settings page; the tree is derived from it.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsPage {
    pub title: String,
    pub sections: Vec<SettingsSection>,
}

impl SettingsPage {
    /// Total number of rows across every section.
    pub fn row_count(&self) -> usize {
        self.sections.iter().map(|section| section.rows.len()).sum()
    }

    /// Every row in draw order (sections flattened).
    pub fn rows(&self) -> impl Iterator<Item = &SettingsRow> {
        self.sections.iter().flat_map(|section| section.rows.iter())
    }

    /// Builds the retained widget tree for a 640-wide centred panel.
    ///
    /// `selected` is a flat row index across all sections and is clamped into
    /// range. Sliders draw a bar under their row; toggles show ON/OFF.
    pub fn tree(&self, selected: usize, viewport: Vec2) -> UiTree {
        let gold = [0.94, 0.78, 0.32, 1.0];
        let dim = [0.72, 0.74, 0.78, 1.0];
        let header = [0.55, 0.75, 0.95, 1.0];
        let bar_fill = [0.32, 0.62, 0.90, 1.0];
        let bar_background = [0.08, 0.09, 0.10, 1.0];

        let selected = selected.min(self.row_count().saturating_sub(1));
        let mut children = vec![
            Widget::Label {
                text: self.title.clone(),
                scale: 2.4,
                color: gold,
            },
            Widget::Spacer { height: 6.0 },
        ];
        let mut index = 0;
        for section in &self.sections {
            children.push(Widget::Label {
                text: section.header.clone(),
                scale: 1.3,
                color: header,
            });
            for row in &section.rows {
                children.push(Widget::Row {
                    label: row.label.clone(),
                    value: row.display_value(),
                    selected: index == selected,
                    enabled: true,
                });
                if let SettingsKind::Slider { value } = row.kind {
                    children.push(Widget::Bar {
                        fraction: value,
                        fill: bar_fill,
                        background: bar_background,
                        size: Vec2::new(320.0, 6.0),
                    });
                }
                index += 1;
            }
            children.push(Widget::Spacer { height: 8.0 });
        }
        children.push(Widget::Spacer { height: 4.0 });
        children.push(Widget::Label {
            text: "TAB NEXT PAGE   SHIFT+TAB PREVIOUS   ESC BACK".to_string(),
            scale: 1.0,
            color: dim,
        });

        let width = 640.0f32.min(viewport.x - 32.0);
        let panel = Widget::Panel {
            color: [0.035, 0.04, 0.05, 0.94],
            accent: Some(gold),
            size: Some(Vec2::new(width, 460.0)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 8.0,
                padding: 24.0,
                align: Align::Start,
            },
            children,
        };
        UiTree::new(panel).with_anchor(Anchor::Center, Vec2::ZERO)
    }
}

/// Page navigation plus a per-page row cursor.
///
/// Pages wrap in both directions (Tab / Shift-Tab semantics) and the row
/// selection is clamped whenever the current page gets shorter.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsRouter {
    pages: Vec<SettingsPage>,
    page: usize,
    selected: usize,
}

impl SettingsRouter {
    pub fn new(pages: Vec<SettingsPage>) -> Self {
        let mut router = Self {
            pages,
            page: 0,
            selected: 0,
        };
        router.clamp();
        router
    }

    pub fn pages(&self) -> &[SettingsPage] {
        &self.pages
    }

    pub fn page_index(&self) -> usize {
        self.page
    }

    /// The page under the cursor, or `None` when the router has no pages.
    pub fn current(&self) -> Option<&SettingsPage> {
        self.pages.get(self.page)
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Number of rows on the current page.
    pub fn row_count(&self) -> usize {
        self.current().map_or(0, SettingsPage::row_count)
    }

    fn clamp(&mut self) {
        if self.pages.is_empty() {
            self.page = 0;
            self.selected = 0;
            return;
        }
        self.page = self.page.min(self.pages.len() - 1);
        let rows = self.row_count();
        self.selected = self.selected.min(rows.saturating_sub(1));
    }

    /// Selects a page (clamped) and re-clamps the row cursor for its size.
    pub fn set_page(&mut self, page: usize) {
        self.page = page;
        self.clamp();
    }

    /// Selects a row (clamped) on the current page.
    pub fn set_selected(&mut self, selected: usize) {
        self.selected = selected;
        self.clamp();
    }

    /// Moves to the next page, wrapping past the last one.
    pub fn next_page(&mut self) {
        if self.pages.is_empty() {
            return;
        }
        self.page = (self.page + 1) % self.pages.len();
        self.clamp();
    }

    /// Moves to the previous page, wrapping before the first one.
    pub fn previous_page(&mut self) {
        if self.pages.is_empty() {
            return;
        }
        self.page = (self.page + self.pages.len() - 1) % self.pages.len();
        self.clamp();
    }

    /// Moves the row cursor down, wrapping at the end of the page.
    pub fn select_next(&mut self) {
        let rows = self.row_count();
        if rows > 0 {
            self.selected = (self.selected + 1) % rows;
        }
    }

    /// Moves the row cursor up, wrapping at the start of the page.
    pub fn select_previous(&mut self) {
        let rows = self.row_count();
        if rows > 0 {
            self.selected = (self.selected + rows - 1) % rows;
        }
    }
}

// ---------------------------------------------------------------------------
// Mission result screens
// ---------------------------------------------------------------------------

fn result_panel_width(viewport: Vec2, preferred: f32) -> f32 {
    preferred.min((viewport.x - 32.0).max(0.0))
}

/// Retained panel for the "mission passed" screen.
pub fn mission_passed_tree(
    elapsed: f32,
    cash: u32,
    kills: u32,
    accuracy: f32,
    viewport: Vec2,
) -> UiTree {
    let white = [0.96, 0.96, 0.96, 1.0];
    let gold = [0.94, 0.78, 0.32, 1.0];
    let body = [0.88, 0.90, 0.92, 1.0];
    let dim = [0.72, 0.74, 0.78, 1.0];

    let mut children = vec![
        Widget::Label {
            text: "MISSION PASSED".into(),
            scale: 3.0,
            color: white,
        },
        Widget::Label {
            text: "PROLOGUE".into(),
            scale: 1.6,
            color: gold,
        },
        Widget::Spacer { height: 8.0 },
    ];
    for line in [
        format!("TIME:      {}", hud::format_time(elapsed)),
        format!("HAUL:      ${}", hud::format_money(cash)),
        format!("HOSTILES:  {}", kills),
        format!("ACCURACY:  {:.0}%", accuracy * 100.0),
    ] {
        children.push(Widget::Label {
            text: line,
            scale: 1.5,
            color: body,
        });
    }
    children.push(Widget::Spacer { height: 12.0 });
    children.push(Widget::Label {
        text: "PRESS ENTER".into(),
        scale: 1.4,
        color: dim,
    });

    let panel = Widget::Panel {
        color: [0.03, 0.04, 0.05, 0.86],
        accent: Some(gold),
        size: Some(Vec2::new(result_panel_width(viewport, 520.0), 260.0)),
        layout: StackLayout {
            direction: Direction::Column,
            gap: 8.0,
            padding: 24.0,
            align: Align::Center,
        },
        children,
    };
    UiTree::new(panel).with_anchor(Anchor::Center, Vec2::ZERO)
}

/// Retained panel for the "mission failed" screen.
pub fn mission_failed_tree(reason: &str, checkpoint: &str, viewport: Vec2) -> UiTree {
    let white = [0.96, 0.96, 0.96, 1.0];
    let red = [0.88, 0.24, 0.20, 1.0];
    let reason_color = [0.90, 0.80, 0.80, 1.0];
    let dim = [0.72, 0.74, 0.78, 1.0];
    let gold = [0.94, 0.78, 0.32, 1.0];

    let panel = Widget::Panel {
        color: [0.03, 0.03, 0.04, 0.88],
        accent: Some(red),
        size: Some(Vec2::new(result_panel_width(viewport, 480.0), 168.0)),
        layout: StackLayout {
            direction: Direction::Column,
            gap: 8.0,
            padding: 24.0,
            align: Align::Center,
        },
        children: vec![
            Widget::Label {
                text: "MISSION FAILED".into(),
                scale: 2.8,
                color: white,
            },
            Widget::Label {
                text: reason.into(),
                scale: 1.5,
                color: reason_color,
            },
            Widget::Label {
                text: format!("CHECKPOINT: {}", checkpoint),
                scale: 1.2,
                color: dim,
            },
            Widget::Spacer { height: 8.0 },
            Widget::Label {
                text: "PRESS R TO RETRY".into(),
                scale: 1.5,
                color: gold,
            },
        ],
    };
    UiTree::new(panel).with_anchor(Anchor::Center, Vec2::ZERO)
}

// ---------------------------------------------------------------------------
// HUD panels
// ---------------------------------------------------------------------------

/// Plain data for the HUD panels rendered through the UI tree.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HudPanels {
    pub objective: String,
    pub objective_sub: Option<String>,
    pub money: u32,
    pub money_required: u32,
    pub health: f32,
    pub max_health: f32,
    pub weapon: String,
    pub ammo: u32,
    pub magazine: u32,
    pub wanted: u32,
    pub cops_remaining: u32,
}

const HUD_GOLD: [f32; 4] = [0.94, 0.78, 0.32, 1.0];
const HUD_WHITE: [f32; 4] = [0.96, 0.96, 0.96, 1.0];
const HUD_DIM: [f32; 4] = [0.72, 0.74, 0.78, 1.0];
const HUD_RED: [f32; 4] = [0.88, 0.24, 0.20, 1.0];

/// Horizontal HUD margin used by the corner panels.
const HUD_MARGIN: f32 = 18.0;
/// Preferred wrap width for the objective text.
const OBJECTIVE_MAX_WIDTH: f32 = 420.0;
/// Reference viewport for the viewport-less [`hud_trees`] entry point.
const DEFAULT_HUD_VIEWPORT: Vec2 = Vec2::new(1280.0, 720.0);

/// Widest objective paragraph: about 420 px, clamped to the viewport width
/// minus the HUD margins on narrow windows.
fn objective_max_width(viewport: Vec2) -> f32 {
    OBJECTIVE_MAX_WIDTH.min((viewport.x - HUD_MARGIN * 2.0).max(0.0))
}

fn hud_panel(align: Align, children: Vec<Widget>) -> Widget {
    Widget::Panel {
        color: [0.02, 0.02, 0.03, 0.55],
        accent: None,
        size: None,
        layout: StackLayout {
            direction: Direction::Column,
            gap: 4.0,
            padding: 10.0,
            align,
        },
        children,
    }
}

/// Builds the retained HUD panels: objective, money/police, health, weapon.
///
/// The objective text wraps at [`OBJECTIVE_MAX_WIDTH`]. Callers that know the
/// real viewport should prefer [`hud_trees_for_viewport`], which clamps the
/// wrap width on narrow windows.
pub fn hud_trees(h: &HudPanels) -> Vec<UiTree> {
    hud_trees_for_viewport(h, DEFAULT_HUD_VIEWPORT)
}

/// Builds the retained HUD panels for a concrete viewport.
pub fn hud_trees_for_viewport(h: &HudPanels, viewport: Vec2) -> Vec<UiTree> {
    let margin = HUD_MARGIN;
    let objective_width = objective_max_width(viewport);

    let mut objective = vec![
        Widget::Label {
            text: "PROLOGUE - LUDENDORFF 2004".into(),
            scale: 1.4,
            color: HUD_GOLD,
        },
        Widget::Paragraph {
            text: h.objective.clone(),
            scale: 1.4,
            color: HUD_WHITE,
            max_width: objective_width,
        },
    ];
    if let Some(sub) = &h.objective_sub {
        objective.push(Widget::Paragraph {
            text: sub.clone(),
            scale: 1.0,
            color: HUD_DIM,
            max_width: objective_width,
        });
    }

    let wanted = if h.wanted == 0 {
        String::new()
    } else {
        vec!["*"; h.wanted.min(5) as usize].join(" ")
    };
    let money = hud_panel(
        Align::End,
        vec![
            Widget::Label {
                text: hud::format_money(h.money),
                scale: 1.6,
                color: [0.55, 0.85, 0.45, 1.0],
            },
            Widget::Label {
                text: format!("TARGET {}", hud::format_money(h.money_required)),
                scale: 0.9,
                color: HUD_DIM,
            },
            Widget::Label {
                text: wanted,
                scale: 1.4,
                color: HUD_RED,
            },
            Widget::Label {
                text: if h.cops_remaining > 0 {
                    format!("COPS {}", h.cops_remaining)
                } else {
                    String::new()
                },
                scale: 0.9,
                color: HUD_DIM,
            },
        ],
    );

    let health_fraction = if h.max_health > 0.0 {
        h.health / h.max_health
    } else {
        0.0
    };
    let health = hud_panel(
        Align::Start,
        vec![
            Widget::Label {
                text: "HEALTH".into(),
                scale: 1.0,
                color: HUD_DIM,
            },
            Widget::Bar {
                fraction: health_fraction,
                fill: [0.32, 0.78, 0.38, 1.0],
                background: [0.08, 0.09, 0.10, 1.0],
                size: Vec2::new(180.0, 8.0),
            },
            Widget::Label {
                text: format!("{:.0}/{:.0}", h.health.max(0.0), h.max_health.max(0.0)),
                scale: 0.9,
                color: HUD_WHITE,
            },
        ],
    );

    let weapon = hud_panel(
        Align::End,
        vec![
            Widget::Label {
                text: h.weapon.to_uppercase(),
                scale: 1.2,
                color: HUD_WHITE,
            },
            Widget::Label {
                text: format!("{}/{}", h.magazine, h.ammo),
                scale: 1.4,
                color: HUD_GOLD,
            },
        ],
    );

    vec![
        UiTree::new(hud_panel(Align::Start, objective))
            .with_anchor(Anchor::TopLeft, Vec2::new(margin, margin)),
        UiTree::new(money).with_anchor(Anchor::TopRight, Vec2::new(-margin, margin)),
        UiTree::new(health).with_anchor(Anchor::BottomLeft, Vec2::new(margin, -margin)),
        UiTree::new(weapon).with_anchor(Anchor::BottomRight, Vec2::new(-margin, -margin)),
    ]
}

/// Lays out several trees and draws them in one 2D pass.
///
/// # Safety
/// Requires a current GL context; the caller owns the window lifetime.
pub unsafe fn draw_trees(trees: &[UiTree], viewport: Vec2) {
    let mut commands = Vec::new();
    for tree in trees {
        commands.extend(tree.layout(viewport));
    }
    draw_commands(&commands, viewport);
}

/// Executes flattened commands with the bitmap font primitives.
///
/// # Safety
/// Requires a current GL context; the caller owns the window lifetime.
pub unsafe fn draw_commands(commands: &[UiCommand], viewport: Vec2) {
    use ow_platform::gl;

    crate::render::begin_2d(viewport.x, viewport.y);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
    for command in commands {
        match command {
            UiCommand::Rect { rect, color } => {
                hud::rect(rect.x, rect.y, rect.w, rect.h, *color);
            }
            UiCommand::Outline { rect, width, color } => {
                hud::rect_outline(rect.x, rect.y, rect.w, rect.h, *width, *color);
            }
            UiCommand::Text {
                text,
                position,
                scale,
                color,
            } => hud::text(text, position.x, position.y, *scale, *color),
            UiCommand::TextRight {
                text,
                right,
                y,
                scale,
                color,
            } => hud::text(
                text,
                right - hud::text_width(text, *scale),
                *y,
                *scale,
                *color,
            ),
            UiCommand::TextCentered {
                text,
                center_x,
                y,
                scale,
                color,
            } => hud::text(
                text,
                center_x - hud::text_width(text, *scale) * 0.5,
                *y,
                *scale,
                *color,
            ),
        }
    }
    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    crate::render::end_2d();
}

// ---------------------------------------------------------------------------
// Screen stack
// ---------------------------------------------------------------------------

/// A named retained-mode screen: a widget tree plus a stable name for
/// debugging and stack management.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub name: String,
    pub tree: UiTree,
}

impl Screen {
    pub fn new(name: impl Into<String>, tree: UiTree) -> Self {
        Self {
            name: name.into(),
            tree,
        }
    }
}

/// A stack of screens; only the top screen is current.
///
/// Screens are pushed when a menu or overlay opens and popped when it closes.
/// Popping an empty stack is a no-op.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenStack {
    screens: Vec<Screen>,
}

impl ScreenStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, screen: Screen) {
        self.screens.push(screen);
    }

    /// Removes and returns the current screen, or `None` when the stack is empty.
    pub fn pop(&mut self) -> Option<Screen> {
        self.screens.pop()
    }

    pub fn current(&self) -> Option<&Screen> {
        self.screens.last()
    }

    pub fn depth(&self) -> usize {
        self.screens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.screens.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Data-driven screens (JSON)
// ---------------------------------------------------------------------------

/// Error raised while loading a [`Screen`] from JSON.
#[derive(Debug, Clone, PartialEq)]
pub enum UiError {
    /// The document is not well-formed JSON.
    Json(JsonError),
    /// A field is missing or has the wrong shape or value.
    Schema { path: String, message: String },
    /// A widget `type` the loader does not know.
    UnknownWidget { path: String, kind: String },
}

impl UiError {
    fn schema(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Schema {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for UiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UiError::Json(error) => write!(f, "ui screen JSON error: {error}"),
            UiError::Schema { path, message } => {
                write!(f, "ui screen schema error at {path}: {message}")
            }
            UiError::UnknownWidget { path, kind } => {
                write!(f, "ui screen error at {path}: unknown widget type `{kind}`")
            }
        }
    }
}

impl std::error::Error for UiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            UiError::Json(error) => Some(error),
            UiError::Schema { .. } | UiError::UnknownWidget { .. } => None,
        }
    }
}

fn ui_object(value: &JsonValue, path: &str) -> Result<(), UiError> {
    match value {
        JsonValue::Object(_) => Ok(()),
        _ => Err(UiError::schema(path, "expected an object")),
    }
}

fn ui_required<'a>(
    object: &'a JsonValue,
    key: &str,
    path: &str,
) -> Result<&'a JsonValue, UiError> {
    object.get(key).ok_or_else(|| {
        UiError::schema(
            format!("{path}.{key}"),
            format!("missing required field `{key}`"),
        )
    })
}

fn ui_string<'a>(value: &'a JsonValue, path: &str) -> Result<&'a str, UiError> {
    value
        .as_str()
        .ok_or_else(|| UiError::schema(path, "expected a string"))
}

fn ui_bool(value: &JsonValue, path: &str) -> Result<bool, UiError> {
    value
        .as_bool()
        .ok_or_else(|| UiError::schema(path, "expected a boolean"))
}

fn ui_f32(value: &JsonValue, path: &str) -> Result<f32, UiError> {
    let number = value
        .as_f64()
        .ok_or_else(|| UiError::schema(path, "expected a number"))? as f32;
    if !number.is_finite() {
        return Err(UiError::schema(path, "expected a finite number"));
    }
    Ok(number)
}

fn ui_non_negative(value: &JsonValue, path: &str, what: &str) -> Result<f32, UiError> {
    let number = ui_f32(value, path)?;
    if number < 0.0 {
        return Err(UiError::schema(
            path,
            format!("{what} must be non-negative, got {number}"),
        ));
    }
    Ok(number)
}

fn ui_array<'a>(value: &'a JsonValue, path: &str) -> Result<&'a [JsonValue], UiError> {
    value
        .as_array()
        .ok_or_else(|| UiError::schema(path, "expected an array"))
}

fn optional_f32(
    object: &JsonValue,
    key: &str,
    path: &str,
    default: f32,
) -> Result<f32, UiError> {
    match object.get(key) {
        Some(value) => ui_f32(value, &format!("{path}.{key}")),
        None => Ok(default),
    }
}

fn optional_non_negative(
    object: &JsonValue,
    key: &str,
    path: &str,
    default: f32,
) -> Result<f32, UiError> {
    match object.get(key) {
        Some(value) => ui_non_negative(value, &format!("{path}.{key}"), key),
        None => Ok(default),
    }
}

fn optional_bool(
    object: &JsonValue,
    key: &str,
    path: &str,
    default: bool,
) -> Result<bool, UiError> {
    match object.get(key) {
        Some(value) => ui_bool(value, &format!("{path}.{key}")),
        None => Ok(default),
    }
}

fn optional_string(
    object: &JsonValue,
    key: &str,
    path: &str,
    default: &str,
) -> Result<String, UiError> {
    match object.get(key) {
        Some(value) => Ok(ui_string(value, &format!("{path}.{key}"))?.to_string()),
        None => Ok(default.to_string()),
    }
}

fn optional_color(
    object: &JsonValue,
    key: &str,
    path: &str,
    default: [f32; 4],
) -> Result<[f32; 4], UiError> {
    match object.get(key) {
        Some(value) => color_from_json(value, &format!("{path}.{key}")),
        None => Ok(default),
    }
}

fn color_from_json(value: &JsonValue, path: &str) -> Result<[f32; 4], UiError> {
    let items = ui_array(value, path)?;
    if items.len() != 4 {
        return Err(UiError::schema(
            path,
            format!("expected 4 colour components, got {}", items.len()),
        ));
    }
    let mut color = [0.0; 4];
    for (index, item) in items.iter().enumerate() {
        let component_path = format!("{path}[{index}]");
        let component = ui_f32(item, &component_path)?;
        if !(0.0..=1.0).contains(&component) {
            return Err(UiError::schema(
                component_path,
                format!("colour component {component} is outside 0..=1"),
            ));
        }
        color[index] = component;
    }
    Ok(color)
}

/// Reads exactly two finite numbers; sizes additionally reject negatives.
fn numbers2_from_json(value: &JsonValue, path: &str) -> Result<[f32; 2], UiError> {
    let items = ui_array(value, path)?;
    if items.len() != 2 {
        return Err(UiError::schema(
            path,
            format!("expected 2 numbers, got {}", items.len()),
        ));
    }
    Ok([
        ui_f32(&items[0], &format!("{path}[0]"))?,
        ui_f32(&items[1], &format!("{path}[1]"))?,
    ])
}

fn size_from_json(value: &JsonValue, path: &str) -> Result<Vec2, UiError> {
    let [x, y] = numbers2_from_json(value, path)?;
    if x < 0.0 || y < 0.0 {
        return Err(UiError::schema(
            path,
            format!("size must be non-negative, got [{x}, {y}]"),
        ));
    }
    Ok(Vec2::new(x, y))
}

fn anchor_from_str(text: &str, path: &str) -> Result<Anchor, UiError> {
    let normalised = text.trim().to_ascii_lowercase().replace('-', "_");
    let anchor = match normalised.as_str() {
        "top_left" => Anchor::TopLeft,
        "top_center" | "top_centre" => Anchor::TopCenter,
        "top_right" => Anchor::TopRight,
        "left_center" | "left_centre" => Anchor::LeftCenter,
        "center" | "centre" => Anchor::Center,
        "right_center" | "right_centre" => Anchor::RightCenter,
        "bottom_left" => Anchor::BottomLeft,
        "bottom_center" | "bottom_centre" => Anchor::BottomCenter,
        "bottom_right" => Anchor::BottomRight,
        _ => {
            return Err(UiError::schema(
                path,
                format!("unknown anchor `{text}`"),
            ))
        }
    };
    Ok(anchor)
}

fn direction_from_str(text: &str, path: &str) -> Result<Direction, UiError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "row" => Ok(Direction::Row),
        "column" | "col" => Ok(Direction::Column),
        _ => Err(UiError::schema(
            path,
            format!("unknown direction `{text}` (expected `row` or `column`)"),
        )),
    }
}

fn align_from_str(text: &str, path: &str) -> Result<Align, UiError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "start" => Ok(Align::Start),
        "center" | "centre" => Ok(Align::Center),
        "end" => Ok(Align::End),
        _ => Err(UiError::schema(
            path,
            format!("unknown align `{text}` (expected `start`, `center` or `end`)"),
        )),
    }
}

fn layout_from_json(value: &JsonValue, path: &str) -> Result<StackLayout, UiError> {
    ui_object(value, path)?;
    let defaults = StackLayout::default();
    let direction = match value.get("direction") {
        Some(direction) => {
            let direction_path = format!("{path}.direction");
            direction_from_str(ui_string(direction, &direction_path)?, &direction_path)?
        }
        None => defaults.direction,
    };
    let align = match value.get("align") {
        Some(align) => {
            let align_path = format!("{path}.align");
            align_from_str(ui_string(align, &align_path)?, &align_path)?
        }
        None => defaults.align,
    };
    Ok(StackLayout {
        direction,
        gap: optional_non_negative(value, "gap", path, defaults.gap)?,
        padding: optional_non_negative(value, "padding", path, defaults.padding)?,
        align,
    })
}

fn children_from_json(value: &JsonValue, path: &str) -> Result<Vec<Widget>, UiError> {
    let Some(children) = value.get("children") else {
        return Ok(Vec::new());
    };
    let children_path = format!("{path}.children");
    let items = ui_array(children, &children_path)?;
    items
        .iter()
        .enumerate()
        .map(|(index, child)| widget_from_json(child, &format!("{children_path}[{index}]")))
        .collect()
}

fn widget_from_json(value: &JsonValue, path: &str) -> Result<Widget, UiError> {
    ui_object(value, path)?;
    let kind = ui_string(ui_required(value, "type", path)?, &format!("{path}.type"))?;
    match kind {
        "panel" => {
            let color = color_from_json(
                ui_required(value, "color", path)?,
                &format!("{path}.color"),
            )?;
            let accent = match value.get("accent") {
                Some(JsonValue::Null) | None => None,
                Some(accent) => Some(color_from_json(accent, &format!("{path}.accent"))?),
            };
            let size = match value.get("size") {
                Some(JsonValue::Null) | None => None,
                Some(size) => Some(size_from_json(size, &format!("{path}.size"))?),
            };
            let layout = match value.get("layout") {
                Some(layout) => layout_from_json(layout, &format!("{path}.layout"))?,
                None => StackLayout::default(),
            };
            Ok(Widget::Panel {
                color,
                accent,
                size,
                layout,
                children: children_from_json(value, path)?,
            })
        }
        "outline" => Ok(Widget::Outline {
            size: size_from_json(ui_required(value, "size", path)?, &format!("{path}.size"))?,
            width: optional_non_negative(value, "width", path, 1.0)?,
            color: color_from_json(ui_required(value, "color", path)?, &format!("{path}.color"))?,
        }),
        "fill" => Ok(Widget::Fill {
            color: color_from_json(ui_required(value, "color", path)?, &format!("{path}.color"))?,
        }),
        "label" => Ok(Widget::Label {
            text: ui_string(ui_required(value, "text", path)?, &format!("{path}.text"))?
                .to_string(),
            scale: optional_f32(value, "scale", path, 1.0)?,
            color: optional_color(value, "color", path, [1.0; 4])?,
        }),
        "paragraph" => Ok(Widget::Paragraph {
            text: ui_string(ui_required(value, "text", path)?, &format!("{path}.text"))?
                .to_string(),
            scale: optional_f32(value, "scale", path, 1.0)?,
            color: optional_color(value, "color", path, [1.0; 4])?,
            max_width: optional_non_negative(value, "max_width", path, 480.0)?,
        }),
        "row" => Ok(Widget::Row {
            label: ui_string(ui_required(value, "label", path)?, &format!("{path}.label"))?
                .to_string(),
            value: optional_string(value, "value", path, "")?,
            selected: optional_bool(value, "selected", path, false)?,
            enabled: optional_bool(value, "enabled", path, true)?,
        }),
        "bar" => Ok(Widget::Bar {
            fraction: ui_f32(
                ui_required(value, "fraction", path)?,
                &format!("{path}.fraction"),
            )?,
            fill: optional_color(value, "fill", path, [1.0; 4])?,
            background: optional_color(value, "background", path, [0.0, 0.0, 0.0, 1.0])?,
            size: match value.get("size") {
                Some(size) => size_from_json(size, &format!("{path}.size"))?,
                None => Vec2::new(100.0, 8.0),
            },
        }),
        "spacer" => Ok(Widget::Spacer {
            height: ui_non_negative(
                ui_required(value, "height", path)?,
                &format!("{path}.height"),
                "height",
            )?,
        }),
        other => Err(UiError::UnknownWidget {
            path: path.to_string(),
            kind: other.to_string(),
        }),
    }
}

/// Loads a named screen from a small declarative JSON schema.
///
/// The document is an object with an optional `name` (which must match the
/// `name` argument), an optional `anchor` (default `"center"`), an optional
/// `offset` (default `[0, 0]`) and a required `root` widget. Every widget names
/// its variant with a `type` field: `panel`, `outline`, `fill`, `label`,
/// `paragraph`, `row`, `bar` or `spacer`. Colours are `[r, g, b, a]` arrays in
/// 0..=1 and sizes are `[width, height]` arrays.
///
/// Errors carry the JSON path of the offending value (for example
/// `$.root.children[0].color`) so data files can be fixed without guessing.
pub fn screen_from_json(name: &str, source: &str) -> Result<Screen, UiError> {
    let document = parse_json(source).map_err(UiError::Json)?;
    ui_object(&document, "$")?;
    if let Some(document_name) = document.get("name") {
        let document_name = ui_string(document_name, "$.name")?;
        if document_name != name {
            return Err(UiError::schema(
                "$.name",
                format!("screen name `{document_name}` does not match `{name}`"),
            ));
        }
    }
    let anchor = match document.get("anchor") {
        Some(anchor) => anchor_from_str(ui_string(anchor, "$.anchor")?, "$.anchor")?,
        None => Anchor::Center,
    };
    let offset = match document.get("offset") {
        Some(offset) => {
            let [x, y] = numbers2_from_json(offset, "$.offset")?;
            Vec2::new(x, y)
        }
        None => Vec2::ZERO,
    };
    let root = widget_from_json(ui_required(&document, "root", "$")?, "$.root")?;
    Ok(Screen::new(
        name,
        UiTree::new(root).with_anchor(anchor, offset),
    ))
}

// ---------------------------------------------------------------------------
// Pause menu screen
// ---------------------------------------------------------------------------

/// The pause menu as a named screen, ready to be pushed on a [`ScreenStack`].
pub fn pause_menu_screen(model: MenuModel, viewport: Vec2) -> Screen {
    Screen::new("pause", model.tree(viewport))
}

// ---------------------------------------------------------------------------
// Full-screen cards
// ---------------------------------------------------------------------------

/// The engine title card: logo, mission name and the start prompt.
///
/// The panel fills `viewport`, so the card is a complete screen at any window
/// size, with its text block centred.
pub fn title_card_screen(viewport: Vec2) -> Screen {
    let gold = [0.96, 0.80, 0.34, 1.0];
    let light = [0.86, 0.88, 0.92, 1.0];
    let dim = [0.70, 0.72, 0.76, 1.0];

    let title_scale = 3.4;
    let subtitle_scale = 1.8;
    let prompt_scale = 1.5;
    let gap = 18.0;
    let block_height = hud::CHAR_H * (title_scale + subtitle_scale + prompt_scale) + gap * 2.0;
    let top = ((viewport.y - block_height) * 0.5).max(0.0);

    let panel = Widget::Panel {
        color: [0.02, 0.03, 0.05, 1.0],
        accent: None,
        size: Some(viewport),
        layout: StackLayout {
            direction: Direction::Column,
            gap,
            padding: 0.0,
            align: Align::Center,
        },
        children: vec![
            Widget::Spacer { height: top },
            Widget::Label {
                text: "FERGE ENGINE".into(),
                scale: title_scale,
                color: gold,
            },
            Widget::Label {
                text: "PROLOGUE - LUDENDORFF 2004".into(),
                scale: subtitle_scale,
                color: light,
            },
            Widget::Label {
                text: "PRESS ENTER TO BEGIN".into(),
                scale: prompt_scale,
                color: dim,
            },
        ],
    };
    Screen::new("title_card", UiTree::new(panel))
}

/// A full-viewport dark overlay; `alpha` is clamped to 0..1.
pub fn fade_screen(alpha: f32) -> Screen {
    let panel = Widget::Fill {
        color: [0.0, 0.0, 0.0, alpha.clamp(0.0, 1.0)],
    };
    Screen::new("fade", UiTree::new(panel))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(text: &str, scale: f32) -> Widget {
        Widget::Label {
            text: text.to_string(),
            scale,
            color: [1.0; 4],
        }
    }

    #[test]
    fn anchors_place_a_rect_in_each_corner_and_centre() {
        let viewport = Vec2::new(1920.0, 1080.0);
        let size = Vec2::new(640.0, 460.0);
        assert_eq!(
            anchored_rect(viewport, Anchor::Center, Vec2::ZERO, size),
            Rect::new(640.0, 310.0, 640.0, 460.0)
        );
        assert_eq!(
            anchored_rect(viewport, Anchor::TopLeft, Vec2::new(5.0, 7.0), size),
            Rect::new(5.0, 7.0, 640.0, 460.0)
        );
        assert_eq!(
            anchored_rect(viewport, Anchor::BottomRight, Vec2::ZERO, size),
            Rect::new(1280.0, 620.0, 640.0, 460.0)
        );
        assert_eq!(
            anchored_rect(viewport, Anchor::RightCenter, Vec2::ZERO, size),
            Rect::new(1280.0, 310.0, 640.0, 460.0)
        );
    }

    #[test]
    fn a_column_stacks_children_with_gaps() {
        let panel = Widget::Panel {
            color: [1.0; 4],
            accent: None,
            size: Some(Vec2::new(200.0, 200.0)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 10.0,
                padding: 20.0,
                align: Align::Start,
            },
            children: vec![
                label("A", 1.0),
                label("B", 1.0),
                Widget::Spacer { height: 5.0 },
            ],
        };
        let commands = UiTree::new(panel).with_anchor(Anchor::TopLeft, Vec2::ZERO).layout(Vec2::new(200.0, 200.0));
        let texts: Vec<(&str, Vec2)> = commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, position, .. } => Some((text.as_str(), *position)),
                _ => None,
            })
            .collect();
        assert_eq!(texts[0], ("A", Vec2::new(20.0, 20.0)));
        assert_eq!(texts[1], ("B", Vec2::new(20.0, 20.0 + hud::CHAR_H + 10.0)));
    }

    #[test]
    fn centre_alignment_centres_labels_in_the_content_box() {
        let panel = Widget::Panel {
            color: [1.0; 4],
            accent: None,
            size: Some(Vec2::new(200.0, 100.0)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 0.0,
                padding: 10.0,
                align: Align::Center,
            },
            children: vec![label("HI", 1.0)],
        };
        let commands = UiTree::new(panel).with_anchor(Anchor::TopLeft, Vec2::ZERO).layout(Vec2::new(200.0, 100.0));
        let (text, position) = commands
            .iter()
            .find_map(|command| match command {
                UiCommand::Text { text, position, .. } => Some((text.clone(), *position)),
                _ => None,
            })
            .unwrap();
        let expected = 10.0 + (180.0 - hud::text_width(&text, 1.0)) * 0.5;
        assert!((position.x - expected).abs() < 1.0e-3);
    }

    #[test]
    fn menu_model_builds_rows_from_state() {
        let model = MenuModel {
            title: "PAUSED".into(),
            subtitle: "PROLOGUE".into(),
            rows: vec![
                MenuRow { label: "RESUME".into(), value: String::new(), enabled: true },
                MenuRow { label: "MASTER VOLUME".into(), value: "80%".into(), enabled: true },
                MenuRow { label: "MUTE".into(), value: "OFF".into(), enabled: true },
            ],
            selected: 1,
            footer: "ESC RESUME".into(),
            settings: None,
            settings_selected: 0,
        };
        let commands = model.tree(Vec2::new(1280.0, 720.0)).layout(Vec2::new(1280.0, 720.0));
        let labels: Vec<&str> = commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. } | UiCommand::TextRight { text, .. } => {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"PAUSED"));
        assert!(labels.contains(&"MASTER VOLUME"));
        // The selected row draws the cursor and both its label and value.
        assert!(labels.contains(&">"));
        assert!(labels.contains(&"80%"));
    }

    #[test]
    fn hud_trees_expose_the_core_panels() {
        let panels = HudPanels {
            objective: "PLANT THE C4".into(),
            objective_sub: Some("REACH THE VAULT".into()),
            money: 179_000,
            money_required: 170_000,
            health: 75.0,
            max_health: 100.0,
            weapon: "carbine".into(),
            ammo: 120,
            magazine: 24,
            wanted: 3,
            cops_remaining: 6,
        };
        let trees = hud_trees(&panels);
        assert_eq!(trees.len(), 4);
        let viewport = Vec2::new(1280.0, 720.0);
        let mut commands = Vec::new();
        for tree in &trees {
            commands.extend(tree.layout(viewport));
        }
        let texts: Vec<&str> = commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. } | UiCommand::TextRight { text, .. } => {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect();
        for expected in [
            "PLANT THE C4",
            "REACH THE VAULT",
            "179,000",
            "TARGET 170,000",
            "* * *",
            "COPS 6",
            "HEALTH",
            "CARBINE",
            "24/120",
        ] {
            assert!(texts.contains(&expected), "missing {expected}: {texts:?}");
        }
    }

    #[test]
    fn health_bar_fills_proportionally_and_clamps() {
        let panel = |fraction: f32| Widget::Panel {
            color: [0.0; 4],
            accent: None,
            size: Some(Vec2::new(200.0, 50.0)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 0.0,
                padding: 10.0,
                align: Align::Start,
            },
            children: vec![Widget::Bar {
                fraction,
                fill: [1.0; 4],
                background: [0.0; 4],
                size: Vec2::new(100.0, 8.0),
            }],
        };
        let rects = |fraction: f32| -> Vec<Rect> {
            UiTree::new(panel(fraction))
                .with_anchor(Anchor::TopLeft, Vec2::ZERO)
                .layout(Vec2::new(200.0, 50.0))
                .into_iter()
                .filter_map(|command| match command {
                    UiCommand::Rect { rect, .. } => Some(rect),
                    _ => None,
                })
                .collect()
        };
        let half = rects(0.5);
        assert_eq!(half[0], Rect::new(0.0, 0.0, 200.0, 50.0));
        assert_eq!(half[1], Rect::new(10.0, 10.0, 100.0, 8.0));
        assert_eq!(half[2], Rect::new(10.0, 10.0, 50.0, 8.0));
        // Out-of-range fractions clamp to the bar.
        assert_eq!(rects(2.0)[2].w, 100.0);
        assert_eq!(rects(-1.0).len(), 2); // no fill rect at all
    }

    fn menu_model(row_count: usize, selected: usize) -> MenuModel {
        MenuModel {
            title: "PAUSED".into(),
            subtitle: "PROLOGUE".into(),
            rows: (0..row_count)
                .map(|index| MenuRow {
                    label: format!("ROW {index}"),
                    value: String::new(),
                    enabled: true,
                })
                .collect(),
            selected,
            footer: "ESC RESUME".into(),
            settings: None,
            settings_selected: 0,
        }
    }

    #[test]
    fn hit_test_matches_rows_and_ignores_panels() {
        let viewport = Vec2::new(1280.0, 720.0);
        let tree = menu_model(3, 0).tree(viewport);
        let rows = tree.interactive_rects(viewport);
        assert_eq!(rows.len(), 3);

        let centre = Vec2::new(rows[1].x + rows[1].w * 0.5, rows[1].y + rows[1].h * 0.5);
        assert_eq!(tree.hit_test(viewport, centre), Some(rows[1]));

        // Inside the panel but in the gap above the first row: panels are not
        // interactive, so nothing is hit.
        let gap = Vec2::new(rows[0].x + 1.0, rows[0].y - 5.0);
        assert_eq!(tree.hit_test(viewport, gap), None);

        // Far outside the panel.
        assert_eq!(tree.hit_test(viewport, Vec2::new(0.0, 0.0)), None);
    }

    #[test]
    fn focus_navigation_wraps_in_both_directions() {
        let rects = vec![
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 20.0, 10.0, 10.0),
            Rect::new(0.0, 40.0, 10.0, 10.0),
        ];
        let mut focus = FocusState::new(rects.clone());
        assert_eq!(focus.focused_rect(), Some(rects[0]));

        focus.focus_previous();
        assert_eq!(focus.index, 2);
        focus.focus_next();
        assert_eq!(focus.index, 0);

        focus.handle_key(FocusKey::Down);
        assert_eq!(focus.index, 1);
        focus.handle_key(FocusKey::Up);
        assert_eq!(focus.index, 0);
        focus.handle_key(FocusKey::Left);
        assert_eq!(focus.index, 2);
        focus.handle_key(FocusKey::Right);
        assert_eq!(focus.index, 0);
        focus.handle_key(FocusKey::Activate);
        assert_eq!(focus.index, 0);

        let mut empty = FocusState::default();
        empty.focus_next();
        empty.focus_previous();
        assert_eq!(empty.focused_rect(), None);
    }

    #[test]
    fn focus_state_starts_on_the_selected_row() {
        let viewport = Vec2::new(1280.0, 720.0);
        let model = menu_model(4, 2);
        let rows = model.tree(viewport).interactive_rects(viewport);
        let focus = model.focus_state(viewport);
        assert_eq!(focus.index, 2);
        assert_eq!(focus.focused_rect(), Some(rows[2]));
    }

    #[test]
    fn interactive_rect_count_matches_menu_rows() {
        let viewport = Vec2::new(1280.0, 720.0);
        for row_count in [1usize, 3, 6] {
            let model = menu_model(row_count, 0);
            assert_eq!(
                model.tree(viewport).interactive_rects(viewport).len(),
                model.rows.len()
            );
        }
    }

    fn texts(tree: &UiTree, viewport: Vec2) -> Vec<String> {
        tree.layout(viewport)
            .into_iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. }
                | UiCommand::TextRight { text, .. }
                | UiCommand::TextCentered { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn mission_passed_tree_shows_time_money_and_accuracy() {
        let viewport = Vec2::new(1280.0, 720.0);
        let texts = texts(&mission_passed_tree(95.0, 179_000, 12, 0.5, viewport), viewport);
        for expected in [
            "MISSION PASSED".to_string(),
            format!("TIME:      {}", hud::format_time(95.0)),
            format!("HAUL:      ${}", hud::format_money(179_000)),
            "HOSTILES:  12".to_string(),
            "ACCURACY:  50%".to_string(),
        ] {
            assert!(texts.contains(&expected), "missing {expected}: {texts:?}");
        }
    }

    #[test]
    fn mission_failed_tree_shows_reason_and_checkpoint() {
        let viewport = Vec2::new(1280.0, 720.0);
        let texts = texts(
            &mission_failed_tree("THE COPS GOT YOU", "LOADING DOCK", viewport),
            viewport,
        );
        for expected in [
            "MISSION FAILED",
            "THE COPS GOT YOU",
            "CHECKPOINT: LOADING DOCK",
            "PRESS R TO RETRY",
        ] {
            assert!(texts.iter().any(|text| text == expected), "missing {expected}: {texts:?}");
        }
    }

    #[test]
    fn mission_result_trees_anchor_at_the_centre() {
        let viewport = Vec2::new(1280.0, 720.0);
        for tree in [
            mission_passed_tree(10.0, 0, 0, 0.0, viewport),
            mission_failed_tree("OUT OF TIME", "STREET", viewport),
        ] {
            assert_eq!(tree.anchor, Anchor::Center);
            assert_eq!(tree.offset, Vec2::ZERO);
            let rect = match tree.layout(viewport).first() {
                Some(UiCommand::Rect { rect, .. }) => *rect,
                other => panic!("expected a panel rect, got {other:?}"),
            };
            assert_eq!(rect.x + rect.w * 0.5, viewport.x * 0.5);
            assert_eq!(rect.y + rect.h * 0.5, viewport.y * 0.5);
        }
    }

    #[test]
    fn wrap_text_breaks_a_long_line_on_words() {
        let text = "STEAL THE CASH FROM THE VAULT";
        let max_width = hud::CHAR_W * 10.0;
        let lines = wrap_text(text, 1.0, max_width);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(
                hud::text_width(line, 1.0) <= max_width,
                "{line:?} is wider than {max_width}"
            );
        }
        assert_eq!(lines.join(" "), text);
    }

    #[test]
    fn wrap_text_keeps_an_overlong_word_on_its_own_line() {
        let word = "SUPERCALIFRAGILISTICEXPIALIDOCIOUS";
        let lines = wrap_text(&format!("SHORT {word} TAIL"), 1.0, hud::CHAR_W * 10.0);
        assert_eq!(
            lines,
            vec!["SHORT".to_string(), word.to_string(), "TAIL".to_string()]
        );
    }

    #[test]
    fn wrap_text_keeps_words_that_exactly_fit() {
        let max_width = hud::text_width("AB CD", 1.0);
        assert_eq!(wrap_text("AB CD", 1.0, max_width), vec!["AB CD".to_string()]);
        assert_eq!(
            wrap_text("AB CD EF", 1.0, max_width),
            vec!["AB CD".to_string(), "EF".to_string()]
        );
        // One pixel less and the second word no longer fits.
        assert_eq!(
            wrap_text("AB CD", 1.0, max_width - 0.1),
            vec!["AB".to_string(), "CD".to_string()]
        );
    }

    #[test]
    fn wrap_text_of_empty_input_is_one_empty_line() {
        assert_eq!(wrap_text("", 1.0, 100.0), vec![String::new()]);
        assert_eq!(wrap_text("   ", 1.0, 100.0), vec![String::new()]);
    }

    #[test]
    fn paragraph_lines_stack_and_grow_the_panel() {
        let viewport = Vec2::new(1280.0, 720.0);
        let panel = |text: &str| Widget::Panel {
            color: [0.0; 4],
            accent: None,
            size: None,
            layout: StackLayout {
                direction: Direction::Column,
                gap: 0.0,
                padding: 0.0,
                align: Align::Start,
            },
            children: vec![Widget::Paragraph {
                text: text.to_string(),
                scale: 2.0,
                color: [1.0; 4],
                max_width: hud::CHAR_W * 2.0 * 12.0,
            }],
        };

        let short = UiTree::new(panel("ONE LINE"))
            .with_anchor(Anchor::TopLeft, Vec2::ZERO)
            .layout(viewport);
        let long = UiTree::new(panel("THIS SENTENCE WRAPS OVER SEVERAL LINES"))
            .with_anchor(Anchor::TopLeft, Vec2::ZERO)
            .layout(viewport);

        let lines: Vec<(String, Vec2)> = long
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, position, .. } => Some((text.clone(), *position)),
                _ => None,
            })
            .collect();
        assert!(lines.len() > 1, "expected wrapping: {lines:?}");
        for (index, (_, position)) in lines.iter().enumerate() {
            assert_eq!(position.y, index as f32 * hud::CHAR_H * 2.0);
        }

        let panel_height = |commands: &[UiCommand]| match commands.first() {
            Some(UiCommand::Rect { rect, .. }) => rect.h,
            other => panic!("expected a panel rect, got {other:?}"),
        };
        assert_eq!(panel_height(&short), hud::CHAR_H * 2.0);
        assert!(panel_height(&long) > panel_height(&short));
    }

    /// Objective paragraph lines: every text command after the header label.
    fn objective_lines(panels: &HudPanels, viewport: Vec2) -> Vec<String> {
        let trees = hud_trees_for_viewport(panels, viewport);
        texts(&trees[0], viewport).into_iter().skip(1).collect()
    }

    #[test]
    fn hud_objective_wraps_long_text_and_keeps_short_text_on_one_line() {
        let viewport = Vec2::new(1280.0, 720.0);
        let max_width = objective_max_width(viewport);
        assert_eq!(max_width, OBJECTIVE_MAX_WIDTH);

        let long = "STEAL THE CASH FROM THE VAULT AND ESCAPE BEFORE THE POLICE ARRIVE";
        let panels = HudPanels {
            objective: long.into(),
            ..HudPanels::default()
        };
        let lines = objective_lines(&panels, viewport);
        assert!(lines.len() > 1, "expected wrapping: {lines:?}");
        for line in &lines {
            assert!(
                hud::text_width(line, 1.4) <= max_width,
                "{line:?} is wider than {max_width}"
            );
        }
        assert_eq!(lines.join(" "), long);

        let short = HudPanels {
            objective: "PLANT THE C4".into(),
            ..HudPanels::default()
        };
        assert_eq!(objective_lines(&short, viewport), vec!["PLANT THE C4".to_string()]);
    }

    #[test]
    fn hud_objective_wrap_width_clamps_on_narrow_viewports() {
        let viewport = Vec2::new(240.0, 720.0);
        let max_width = objective_max_width(viewport);
        assert_eq!(max_width, 240.0 - HUD_MARGIN * 2.0);

        let panels = HudPanels {
            objective: "A LONG OBJECTIVE THAT MUST WRAP SEVERAL TIMES".into(),
            ..HudPanels::default()
        };
        let lines = objective_lines(&panels, viewport);
        assert!(lines.len() > 1, "expected wrapping: {lines:?}");
        for line in &lines {
            assert!(
                hud::text_width(line, 1.4) <= max_width,
                "{line:?} is wider than {max_width}"
            );
        }
    }

    #[test]
    fn screen_stack_pushes_and_pops_in_order() {
        let viewport = Vec2::new(320.0, 200.0);
        let mut stack = ScreenStack::new();
        assert_eq!(stack.depth(), 0);
        assert_eq!(stack.current(), None);

        stack.push(title_card_screen(viewport));
        stack.push(fade_screen(0.5));
        assert_eq!(stack.depth(), 2);
        assert_eq!(
            stack.current().map(|screen| screen.name.as_str()),
            Some("fade")
        );

        let popped = stack.pop().expect("the fade screen pops");
        assert_eq!(popped.name, "fade");
        assert_eq!(
            stack.current().map(|screen| screen.name.as_str()),
            Some("title_card")
        );
        assert_eq!(stack.depth(), 1);
    }

    #[test]
    fn popping_an_empty_screen_stack_is_a_no_op() {
        let mut stack = ScreenStack::default();
        assert_eq!(stack.pop(), None);
        assert_eq!(stack.pop(), None);
        assert!(stack.is_empty());
        assert_eq!(stack.depth(), 0);
    }

    #[test]
    fn title_card_lists_its_three_lines_and_is_anchored_centre() {
        let viewport = Vec2::new(1280.0, 720.0);
        let screen = title_card_screen(viewport);
        assert_eq!(screen.name, "title_card");
        assert_eq!(screen.tree.anchor, Anchor::Center);
        assert_eq!(screen.tree.offset, Vec2::ZERO);

        let texts = texts(&screen.tree, viewport);
        for expected in [
            "FERGE ENGINE",
            "PROLOGUE - LUDENDORFF 2004",
            "PRESS ENTER TO BEGIN",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected}: {texts:?}"
            );
        }
    }

    #[test]
    fn pause_menu_screen_is_named_and_contains_title_and_selected_row() {
        let viewport = Vec2::new(1280.0, 720.0);
        let model = menu_model(4, 2);
        let screen = pause_menu_screen(model.clone(), viewport);
        assert_eq!(screen.name, "pause");

        let texts = texts(&screen.tree, viewport);
        assert!(
            texts.iter().any(|text| text == &model.title),
            "missing title {}: {texts:?}",
            model.title
        );
        let selected = &model.rows[model.selected].label;
        assert!(
            texts.iter().any(|text| text == selected),
            "missing selected row {selected}: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == ">"),
            "missing selection cursor: {texts:?}"
        );
    }

    #[test]
    fn fade_screen_covers_the_viewport_and_clamps_alpha() {
        let viewport = Vec2::new(1280.0, 720.0);
        let rect_and_alpha = |alpha: f32| -> (Rect, f32) {
            let commands = fade_screen(alpha).tree.layout(viewport);
            match commands.first() {
                Some(UiCommand::Rect { rect, color }) => (*rect, color[3]),
                other => panic!("expected a fill rect, got {other:?}"),
            }
        };

        let (rect, alpha) = rect_and_alpha(0.5);
        assert_eq!(rect, Rect::new(0.0, 0.0, viewport.x, viewport.y));
        assert_eq!(alpha, 0.5);

        assert_eq!(rect_and_alpha(-0.5).1, 0.0);
        assert_eq!(rect_and_alpha(2.0).1, 1.0);
    }

    #[test]
    fn transition_progress_is_monotonic_and_clamped() {
        let mut transition = Transition::new(0.0, 1.0, 0.5);
        assert_eq!(transition.progress(), 0.0);
        assert!(!transition.is_done());

        let mut last_value = transition.value();
        for _ in 0..10 {
            transition.advance(0.06);
            let progress = transition.progress();
            assert!((0.0..=1.0).contains(&progress), "progress {progress}");
            let value = transition.value();
            assert!(value >= last_value, "{value} < {last_value}");
            last_value = value;
        }
        assert!(transition.is_done());
        assert_eq!(transition.progress(), 1.0);
        assert_eq!(transition.value(), 1.0);

        // Negative dt never moves the transition backwards.
        let mut backwards = Transition::new(0.0, 1.0, 1.0);
        backwards.advance(0.25);
        let progress = backwards.progress();
        backwards.advance(-0.5);
        assert_eq!(backwards.progress(), progress);
    }

    #[test]
    fn transition_value_uses_smoothstep_endpoints() {
        let mut transition = Transition::new(2.0, 4.0, 1.0);
        assert_eq!(transition.value(), 2.0);
        transition.advance(0.5);
        assert!((transition.value() - 3.0).abs() < 1e-6);
        transition.advance(0.5);
        assert_eq!(transition.value(), 4.0);

        // A zero-duration transition is complete immediately.
        let instant = Transition::new(1.0, 0.0, 0.0);
        assert!(instant.is_done());
        assert_eq!(instant.progress(), 1.0);
        assert_eq!(instant.value(), 0.0);
    }

    #[test]
    fn apply_opacity_scales_and_clamps_command_alpha() {
        let mut commands = vec![
            UiCommand::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                color: [1.0, 1.0, 1.0, 0.8],
            },
            UiCommand::Text {
                text: "A".into(),
                position: Vec2::ZERO,
                scale: 1.0,
                color: [1.0, 1.0, 1.0, 0.5],
            },
        ];

        apply_opacity(&mut commands, 0.5);
        let alphas: Vec<f32> = commands
            .iter()
            .map(|command| match command {
                UiCommand::Rect { color, .. }
                | UiCommand::Outline { color, .. }
                | UiCommand::Text { color, .. }
                | UiCommand::TextRight { color, .. }
                | UiCommand::TextCentered { color, .. } => color[3],
            })
            .collect();
        assert!((alphas[0] - 0.4).abs() < 1e-6);
        assert!((alphas[1] - 0.25).abs() < 1e-6);

        // Applying a factor above 1 clamps every alpha at 1.
        apply_opacity(&mut commands, 10.0);
        for command in &commands {
            let alpha = match command {
                UiCommand::Rect { color, .. }
                | UiCommand::Outline { color, .. }
                | UiCommand::Text { color, .. }
                | UiCommand::TextRight { color, .. }
                | UiCommand::TextCentered { color, .. } => color[3],
            };
            assert_eq!(alpha, 1.0);
        }

        // A negative factor fades everything out.
        apply_opacity(&mut commands, -1.0);
        for command in &commands {
            let alpha = match command {
                UiCommand::Rect { color, .. }
                | UiCommand::Outline { color, .. }
                | UiCommand::Text { color, .. }
                | UiCommand::TextRight { color, .. }
                | UiCommand::TextCentered { color, .. } => color[3],
            };
            assert_eq!(alpha, 0.0);
        }
    }

    #[test]
    fn layout_with_opacity_scales_a_menu_tree() {
        let viewport = Vec2::new(1280.0, 720.0);
        let tree = menu_model(2, 0).tree(viewport);
        let opaque = tree.layout(viewport);
        let faded = tree.layout_with_opacity(viewport, 0.5);
        assert_eq!(opaque.len(), faded.len());
        for (full, half) in opaque.iter().zip(&faded) {
            let alpha = |command: &UiCommand| match command {
                UiCommand::Rect { color, .. }
                | UiCommand::Outline { color, .. }
                | UiCommand::Text { color, .. }
                | UiCommand::TextRight { color, .. }
                | UiCommand::TextCentered { color, .. } => color[3],
            };
            assert!((alpha(half) - alpha(full) * 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn focus_follows_hover_on_a_synthetic_point() {
        let rects = vec![
            Rect::new(0.0, 0.0, 100.0, 20.0),
            Rect::new(0.0, 30.0, 100.0, 20.0),
            Rect::new(0.0, 60.0, 100.0, 20.0),
        ];
        let mut focus = FocusState::new(rects);

        let over_second = Vec2::new(50.0, 40.0);
        assert_eq!(focus.hit_index(over_second), Some(1));
        assert!(focus.focus_at(over_second));
        assert_eq!(focus.index, 1);

        // Off every row: focus is unchanged.
        assert!(!focus.focus_at(Vec2::new(500.0, 500.0)));
        assert_eq!(focus.index, 1);

        assert!(focus.focus_at(Vec2::new(50.0, 70.0)));
        assert_eq!(focus.index, 2);
    }

    fn settings_row(label: &str, value: &str, kind: SettingsKind) -> SettingsRow {
        SettingsRow {
            label: label.to_string(),
            value: value.to_string(),
            kind,
        }
    }

    fn settings_page(title: &str, rows_per_section: &[(&str, usize)]) -> SettingsPage {
        SettingsPage {
            title: title.to_string(),
            sections: rows_per_section
                .iter()
                .map(|(header, rows)| SettingsSection {
                    header: header.to_string(),
                    rows: (0..*rows)
                        .map(|index| {
                            settings_row(
                                &format!("{header} ROW {index}"),
                                &format!("VALUE {index}"),
                                SettingsKind::Action,
                            )
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    fn settings_router() -> SettingsRouter {
        SettingsRouter::new(vec![
            settings_page("AUDIO", &[("SOUND", 3)]),
            settings_page("INPUT", &[("MOUSE", 3), ("KEYBOARD", 2)]),
            settings_page("GAME", &[("SESSION", 2)]),
        ])
    }

    #[test]
    fn settings_page_tree_contains_section_headers_and_row_values() {
        let viewport = Vec2::new(1280.0, 720.0);
        let page = SettingsPage {
            title: "AUDIO".into(),
            sections: vec![
                SettingsSection {
                    header: "SOUND".into(),
                    rows: vec![
                        settings_row(
                            "MASTER VOLUME",
                            "80%",
                            SettingsKind::Slider { value: 0.8 },
                        ),
                        settings_row("MUTE", "ON", SettingsKind::Toggle),
                    ],
                },
                SettingsSection {
                    header: "DEVICE".into(),
                    rows: vec![settings_row("OUTPUT", "SPEAKERS", SettingsKind::Action)],
                },
            ],
        };
        let texts = texts(&page.tree(0, viewport), viewport);
        for expected in [
            "AUDIO",
            "SOUND",
            "MASTER VOLUME",
            "80%",
            "MUTE",
            "ON",
            "DEVICE",
            "OUTPUT",
            "SPEAKERS",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected}: {texts:?}"
            );
        }
    }

    #[test]
    fn settings_page_renders_toggles_as_on_off_and_sliders_as_bars() {
        let viewport = Vec2::new(1280.0, 720.0);
        let page = SettingsPage {
            title: "AUDIO".into(),
            sections: vec![SettingsSection {
                header: "SOUND".into(),
                rows: vec![
                    settings_row("VOLUME", "0.25", SettingsKind::Slider { value: 0.25 }),
                    settings_row("MUTE", "on", SettingsKind::Toggle),
                    settings_row("INVERT", "anything", SettingsKind::Toggle),
                ],
            }],
        };
        let tree = page.tree(0, viewport);
        let texts = texts(&tree, viewport);
        assert!(texts.contains(&"ON".to_string()));
        assert!(texts.contains(&"OFF".to_string()));
        assert!(!texts.contains(&"anything".to_string()));

        fn bars(widget: &Widget, out: &mut Vec<f32>) {
            match widget {
                Widget::Panel { children, .. } => {
                    for child in children {
                        bars(child, out);
                    }
                }
                Widget::Bar { fraction, .. } => out.push(*fraction),
                _ => {}
            }
        }
        let mut fractions = Vec::new();
        bars(&tree.root, &mut fractions);
        assert_eq!(fractions, vec![0.25]);
    }

    #[test]
    fn settings_router_wraps_pages_in_both_directions() {
        let mut router = settings_router();
        assert_eq!(router.page_index(), 0);
        assert_eq!(router.current().map(|page| page.title.as_str()), Some("AUDIO"));

        router.next_page();
        assert_eq!(router.current().map(|page| page.title.as_str()), Some("INPUT"));
        router.next_page();
        assert_eq!(router.current().map(|page| page.title.as_str()), Some("GAME"));
        router.next_page();
        assert_eq!(router.page_index(), 0, "next wraps past the last page");

        router.previous_page();
        assert_eq!(router.page_index(), 2, "previous wraps before the first page");
        router.previous_page();
        assert_eq!(router.page_index(), 1);
    }

    #[test]
    fn settings_router_clamps_selection_when_switching_to_a_shorter_page() {
        let mut router = settings_router();
        router.set_page(1);
        assert_eq!(router.row_count(), 5);
        router.set_selected(4);
        assert_eq!(router.selected(), 4);

        router.next_page(); // GAME has two rows
        assert_eq!(router.page_index(), 2);
        assert_eq!(router.row_count(), 2);
        assert_eq!(router.selected(), 1, "selection clamps to the shorter page");

        router.previous_page(); // INPUT again: selection stays in range
        assert_eq!(router.selected(), 1);

        router.set_selected(usize::MAX);
        assert_eq!(router.selected(), 4);
        router.set_page(0);
        assert_eq!(router.selected(), 2, "AUDIO only has three rows");
    }

    #[test]
    fn screen_from_json_builds_every_widget_variant() {
        let source = r#"{
            "name": "loader_test",
            "anchor": "top-left",
            "offset": [12, -4],
            "root": {
                "type": "panel",
                "color": [0.25, 0.5, 0.75, 1],
                "accent": [1, 1, 1, 1],
                "size": [320, 240],
                "layout": {"direction": "row", "gap": 5, "padding": 8, "align": "center"},
                "children": [
                    {"type": "outline", "size": [10, 10], "width": 2, "color": [1, 0, 0, 1]},
                    {"type": "fill", "color": [0, 0, 0, 0.5]},
                    {"type": "label", "text": "HI", "scale": 2, "color": [1, 1, 1, 1]},
                    {"type": "paragraph", "text": "BODY", "scale": 1, "color": [1, 1, 1, 1], "max_width": 100},
                    {"type": "row", "label": "A", "value": "B", "selected": true, "enabled": false},
                    {"type": "bar", "fraction": 0.5, "fill": [1, 1, 1, 1], "background": [0, 0, 0, 1], "size": [50, 4]},
                    {"type": "spacer", "height": 7}
                ]
            }
        }"#;
        let screen = screen_from_json("loader_test", source).expect("valid screen");
        assert_eq!(screen.name, "loader_test");
        assert_eq!(screen.tree.anchor, Anchor::TopLeft);
        assert_eq!(screen.tree.offset, Vec2::new(12.0, -4.0));

        let Widget::Panel {
            color,
            accent,
            size,
            layout,
            children,
        } = &screen.tree.root
        else {
            panic!("expected a panel root, got {:?}", screen.tree.root);
        };
        assert_eq!(*color, [0.25, 0.5, 0.75, 1.0]);
        assert_eq!(*accent, Some([1.0; 4]));
        assert_eq!(*size, Some(Vec2::new(320.0, 240.0)));
        assert_eq!(layout.direction, Direction::Row);
        assert_eq!(layout.gap, 5.0);
        assert_eq!(layout.padding, 8.0);
        assert_eq!(layout.align, Align::Center);
        assert_eq!(children.len(), 7);
        assert!(matches!(&children[0], Widget::Outline { .. }));
        assert!(matches!(&children[1], Widget::Fill { .. }));
        assert!(matches!(&children[2], Widget::Label { text, .. } if text == "HI"));
        assert!(matches!(&children[3], Widget::Paragraph { text, .. } if text == "BODY"));
        assert!(matches!(
            &children[4],
            Widget::Row { label, value, selected, enabled }
                if label == "A" && value == "B" && *selected && !*enabled
        ));
        assert!(matches!(&children[5], Widget::Bar { fraction, .. } if *fraction == 0.5));
        assert!(matches!(&children[6], Widget::Spacer { height } if *height == 7.0));
    }

    #[test]
    fn screen_from_json_rejects_an_unknown_widget_type() {
        let source = r#"{
            "root": {
                "type": "panel",
                "color": [0, 0, 0, 1],
                "children": [{"type": "marquee"}]
            }
        }"#;
        let error = screen_from_json("bad", source).unwrap_err();
        assert!(
            matches!(
                &error,
                UiError::UnknownWidget { path, kind }
                    if path == "$.root.children[0]" && kind == "marquee"
            ),
            "unexpected error: {error:?}"
        );
        assert!(error.to_string().contains("marquee"));
    }

    #[test]
    fn screen_from_json_rejects_missing_required_fields() {
        let error = screen_from_json("bad", r#"{"root": {"type": "label"}}"#).unwrap_err();
        assert!(
            matches!(&error, UiError::Schema { path, .. } if path == "$.root.text"),
            "unexpected error: {error:?}"
        );
        assert!(error.to_string().contains("text"));

        let error = screen_from_json("bad", r#"{"anchor": "center"}"#).unwrap_err();
        assert!(
            matches!(&error, UiError::Schema { path, .. } if path == "$.root"),
            "unexpected error: {error:?}"
        );

        let error = screen_from_json("bad", r#"{"root": {"color": [0, 0, 0, 1]}}"#).unwrap_err();
        assert!(
            matches!(&error, UiError::Schema { path, .. } if path == "$.root.type"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn screen_from_json_rejects_invalid_colours_and_sizes() {
        let error = screen_from_json(
            "bad",
            r#"{"root": {"type": "label", "text": "X", "color": [1, 0, 0]}}"#,
        )
        .unwrap_err();
        assert!(
            matches!(&error, UiError::Schema { path, .. } if path == "$.root.color"),
            "unexpected error: {error:?}"
        );
        assert!(error.to_string().contains("$.root.color"));

        let error = screen_from_json(
            "bad",
            r#"{"root": {"type": "label", "text": "X", "color": [1, 0, 0, 2]}}"#,
        )
        .unwrap_err();
        assert!(
            matches!(&error, UiError::Schema { path, .. } if path == "$.root.color[3]"),
            "unexpected error: {error:?}"
        );

        let error = screen_from_json(
            "bad",
            r#"{"root": {"type": "bar", "fraction": 0.5, "size": [10, -2]}}"#,
        )
        .unwrap_err();
        assert!(
            matches!(&error, UiError::Schema { path, .. } if path == "$.root.size"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn screen_from_json_wraps_json_syntax_errors() {
        let error = screen_from_json("bad", "{\"root\": ").unwrap_err();
        assert!(matches!(&error, UiError::Json(_)), "unexpected error: {error:?}");
        assert!(error.to_string().contains("JSON"));
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn screen_from_json_checks_the_document_name() {
        let source = r#"{"name": "other", "root": {"type": "spacer", "height": 1}}"#;
        let error = screen_from_json("pause", source).unwrap_err();
        assert!(
            matches!(&error, UiError::Schema { path, .. } if path == "$.name"),
            "unexpected error: {error:?}"
        );

        // Without a name field the argument is used as-is.
        let screen =
            screen_from_json("pause", r#"{"root": {"type": "spacer", "height": 1}}"#).unwrap();
        assert_eq!(screen.name, "pause");
    }

    #[test]
    fn pause_menu_screen_loads_from_the_sample_asset() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("ui")
            .join("pausemenu.json");
        if !path.exists() {
            return;
        }
        let source = std::fs::read_to_string(&path).expect("read pausemenu.json");
        let screen = screen_from_json("pause", &source).expect("pausemenu.json parses");
        assert_eq!(screen.name, "pause");
        assert_eq!(screen.tree.anchor, Anchor::Center);
        assert_eq!(screen.tree.offset, Vec2::ZERO);

        let viewport = Vec2::new(1280.0, 720.0);
        let texts = texts(&screen.tree, viewport);
        for expected in [
            "PAUSED",
            "PROLOGUE - LUDENDORFF 2004",
            "RESUME",
            "SETTINGS",
            "QUIT MISSION",
            "ESC RESUME",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected}: {texts:?}"
            );
        }
        // The three menu rows are the interactive widgets.
        assert_eq!(screen.tree.interactive_rects(viewport).len(), 3);
    }

    #[test]
    fn settings_router_row_cursor_wraps_and_handles_empty_pages() {
        let mut router = settings_router();
        router.set_page(0);
        router.select_previous();
        assert_eq!(router.selected(), 2);
        router.select_next();
        assert_eq!(router.selected(), 0);

        let mut empty = SettingsRouter::new(Vec::new());
        assert_eq!(empty.current(), None);
        empty.next_page();
        empty.previous_page();
        empty.select_next();
        empty.select_previous();
        empty.set_selected(5);
        assert_eq!(empty.page_index(), 0);
        assert_eq!(empty.selected(), 0);
        assert_eq!(empty.row_count(), 0);
    }
}
