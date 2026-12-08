//! Retained-mode UI: a widget tree, a small layout engine and data-driven
//! screens.
//!
//! The HUD's specialised immediate-mode primitives (crosshair, minimap,
//! compass) stay in [`crate::hud`]; menus and panels are described as a tree of
//! widgets, laid out into absolute rectangles and flattened into draw commands.
//! Screens are rebuilt from plain data models (for example the pause menu
//! state), so the same tree code serves any screen.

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
    Label {
        text: String,
        scale: f32,
        color: [f32; 4],
    },
    /// Menu row: label on the left, value on the right, optional highlight.
    Row {
        label: String,
        value: String,
        selected: bool,
        enabled: bool,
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
            Widget::Row { .. } => Vec2::new(available.x, hud::CHAR_H * 1.6),
            Widget::Spacer { height } => Vec2::new(0.0, *height),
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
        let mut commands = Vec::new();
        let size = self.root.measure(viewport);
        let rect = anchored_rect(viewport, self.anchor, self.offset, size);
        place(&self.root, rect, &mut commands);
        commands
    }
}

fn place(widget: &Widget, rect: Rect, commands: &mut Vec<UiCommand>) {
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
                place(child, child_rect, commands);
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
        Widget::Label { text, scale, color } => commands.push(UiCommand::Text {
            text: text.clone(),
            position: Vec2::new(rect.x, rect.y),
            scale: *scale,
            color: *color,
        }),
        Widget::Row {
            label,
            value,
            selected,
            enabled,
        } => {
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
}

impl MenuModel {
    /// Builds the retained widget tree for a 640-wide centred panel.
    pub fn tree(&self, viewport: Vec2) -> UiTree {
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
}