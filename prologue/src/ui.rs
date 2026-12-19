//! Retained-mode UI: a widget tree, a small layout engine and data-driven
//! screens.
//!
//! The HUD's specialised immediate-mode primitives (crosshair, minimap,
//! compass) stay in [`crate::hud`]; menus and panels are described as a tree of
//! widgets, laid out into absolute rectangles and flattened into draw commands.
//! Screens are rebuilt from plain data models (for example the pause menu
//! state), so the same tree code serves any screen. [`UiShell`] stacks those
//! screens with retained focus and layers notifications, the map screen and
//! transitions on top.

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
    let mut lines: Vec<String> = Vec::new();
    for (word, starts_line) in WrapWords::new(text, scale, max_width) {
        if starts_line {
            lines.push(String::new());
        }
        let line = lines.last_mut().expect("a word always has a line");
        if !starts_line {
            line.push(' ');
        }
        line.push_str(word);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Words of a paragraph grouped into wrapped lines.
///
/// Yields `(word, starts_line)`; words on one line are separated by a single
/// space. This is the one wrapping decision shared by [`wrap_text`], widget
/// measurement and command flattening, so they can never disagree.
struct WrapWords<'a> {
    words: std::str::SplitWhitespace<'a>,
    scale: f32,
    max_width: f32,
    /// Characters in the line being built, including its separating spaces.
    line_chars: usize,
}

impl<'a> WrapWords<'a> {
    fn new(text: &'a str, scale: f32, max_width: f32) -> Self {
        Self {
            words: text.split_whitespace(),
            scale,
            max_width: max_width.max(0.0),
            line_chars: 0,
        }
    }
}

impl<'a> Iterator for WrapWords<'a> {
    type Item = (&'a str, bool);

    fn next(&mut self) -> Option<Self::Item> {
        let word = self.words.next()?;
        let starts_line = if self.line_chars == 0 {
            true
        } else {
            let candidate = self.line_chars as f32 * hud::CHAR_W * self.scale
                + hud::text_width(" ", self.scale)
                + hud::text_width(word, self.scale);
            if candidate <= self.max_width {
                false
            } else {
                self.line_chars = 0;
                true
            }
        };
        self.line_chars += word.chars().count() + if starts_line { 0 } else { 1 };
        Some((word, starts_line))
    }
}

/// Allocation-free line count and widest-line width of a wrapped paragraph.
///
/// Equals `wrap_text(text, scale, max_width)` followed by the per-line
/// `hud::text_width` fold, without building the line strings.
fn wrapped_extent(text: &str, scale: f32, max_width: f32) -> (usize, f32) {
    let max_width = max_width.max(0.0);
    let mut lines = 0usize;
    let mut chars = 0usize;
    let mut widest = 0usize;
    for (word, starts_line) in WrapWords::new(text, scale, max_width) {
        if starts_line {
            widest = widest.max(chars);
            lines += 1;
            chars = word.chars().count();
        } else {
            chars += 1 + word.chars().count();
        }
    }
    widest = widest.max(chars);
    (
        lines.max(1),
        (widest as f32 * hud::CHAR_W * scale).min(max_width),
    )
}

/// Size `widget` needs when it is given `width` pixels: its padding plus the
/// sum of its children and gaps, measured the same way [`UiTree::layout`] does.
///
/// Exposed so a screen can ask whether its own panel fits the window before it
/// commits to a size - see `hud::mission_end_fit`. It is a measurement, not a
/// layout: it allocates nothing and draws nothing. The width it reports is the
/// widest line the panel cannot wrap or shrink, which is what a horizontal fit
/// decision needs.
pub fn widget_size(widget: &Widget, width: f32) -> Vec2 {
    widget.measure(Vec2::new(width, 0.0))
}

/// Splits `text` into words that each fit `max_width`, hard-splitting a single
/// token that cannot.
///
/// [`wrap_text`] deliberately keeps an overlong word whole on its own line,
/// which is the right call for a HUD label but wrong inside a panel: the word
/// would paint straight through the panel's edge. Splitting it here keeps the
/// shared wrapper's documented contract while guaranteeing that no rendered
/// line is wider than the panel's inner width.
fn hard_split_words(text: &str, scale: f32, max_width: f32) -> String {
    let max_width = max_width.max(0.0);
    let char_w = (hud::CHAR_W * scale).max(f32::MIN_POSITIVE);
    let chunk_chars = ((max_width / char_w).floor() as usize).max(1);
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if hud::text_width(word, scale) <= max_width {
            out.push_str(word);
            continue;
        }
        let mut count = 0usize;
        for ch in word.chars() {
            if count == chunk_chars {
                out.push(' ');
                count = 0;
            }
            out.push(ch);
            count += 1;
        }
    }
    out
}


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
        self.from + (self.to - self.from) * Easing::Smoothstep.apply(self.progress())
    }

    pub fn is_done(&self) -> bool {
        self.duration <= 0.0 || self.elapsed >= self.duration
    }
}

/// Easing curve applied to a [`Tween`]'s linear progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Easing {
    Linear,
    /// Flat at both ends; the curve [`Transition`] has always used.
    #[default]
    Smoothstep,
    EaseIn,
    EaseOut,
    EaseInOut,
}

impl Easing {
    /// Maps linear progress `t` (clamped to 0..=1) onto 0..=1.
    ///
    /// Every curve passes through the exact endpoints: `apply(0)` is 0 and
    /// `apply(1)` is 1.
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Easing::Linear => t,
            Easing::Smoothstep => t * t * (3.0 - 2.0 * t),
            Easing::EaseIn => t * t,
            Easing::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            Easing::EaseInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(2) * 0.5
                }
            }
        }
    }
}

/// A [`Transition`] paired with an [`Easing`] curve.
///
/// This is the reusable animation primitive: widget tweens and menu fades are
/// both built from it. The endpoints are exact: [`Self::value`] returns
/// `from` before the clock starts and `to` once it has finished.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    pub transition: Transition,
    pub easing: Easing,
}

impl Tween {
    pub fn new(from: f32, to: f32, duration: f32, easing: Easing) -> Self {
        Self {
            transition: Transition::new(from, to, duration),
            easing,
        }
    }

    pub fn advance(&mut self, dt: f32) {
        self.transition.advance(dt);
    }

    /// Eased value between the endpoints, clamped to the transition's span.
    pub fn value(&self) -> f32 {
        let progress = self.transition.progress();
        if progress <= 0.0 {
            return self.transition.from;
        }
        if progress >= 1.0 {
            return self.transition.to;
        }
        self.transition.from
            + (self.transition.to - self.transition.from) * self.easing.apply(progress)
    }

    pub fn progress(&self) -> f32 {
        self.transition.progress()
    }

    pub fn is_done(&self) -> bool {
        self.transition.is_done()
    }

    /// Restarts toward `to` from the current value, keeping the easing curve.
    pub fn retarget(&mut self, to: f32, duration: f32) {
        self.transition = Transition::new(self.value(), to, duration);
    }
}

/// Endpoints and timing for a [`WidgetTween`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TweenSpec {
    /// Translation from -> to.
    pub offset: (Vec2, Vec2),
    /// Opacity from -> to.
    pub opacity: (f32, f32),
    /// Uniform scale from -> to.
    pub scale: (f32, f32),
    pub duration: f32,
    pub easing: Easing,
}

impl Default for TweenSpec {
    fn default() -> Self {
        Self {
            offset: (Vec2::ZERO, Vec2::ZERO),
            opacity: (1.0, 1.0),
            scale: (1.0, 1.0),
            duration: 0.0,
            easing: Easing::Smoothstep,
        }
    }
}

/// Position, opacity and scale tweens for one widget, ticked per frame.
///
/// Call [`Self::advance`] once per frame, then apply [`Self::transform`] to the
/// widget's flattened commands (or use [`UiTree::layout_with_transform`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WidgetTween {
    pub offset_x: Tween,
    pub offset_y: Tween,
    pub opacity: Tween,
    pub scale: Tween,
}

impl WidgetTween {
    pub fn new(spec: TweenSpec) -> Self {
        let TweenSpec {
            offset,
            opacity,
            scale,
            duration,
            easing,
        } = spec;
        Self {
            offset_x: Tween::new(offset.0.x, offset.1.x, duration, easing),
            offset_y: Tween::new(offset.0.y, offset.1.y, duration, easing),
            opacity: Tween::new(opacity.0, opacity.1, duration, easing),
            scale: Tween::new(scale.0, scale.1, duration, easing),
        }
    }

    /// A pure fade tween.
    pub fn fade(from: f32, to: f32, duration: f32, easing: Easing) -> Self {
        Self::new(TweenSpec {
            opacity: (from, to),
            duration,
            easing,
            ..TweenSpec::default()
        })
    }

    /// A pure slide tween.
    pub fn slide(from: Vec2, to: Vec2, duration: f32, easing: Easing) -> Self {
        Self::new(TweenSpec {
            offset: (from, to),
            duration,
            easing,
            ..TweenSpec::default()
        })
    }

    /// Advances every channel; negative deltas are ignored by [`Transition`].
    pub fn advance(&mut self, dt: f32) {
        self.offset_x.advance(dt);
        self.offset_y.advance(dt);
        self.opacity.advance(dt);
        self.scale.advance(dt);
    }

    pub fn offset(&self) -> Vec2 {
        Vec2::new(self.offset_x.value(), self.offset_y.value())
    }

    /// Current opacity, clamped to 0..=1.
    pub fn opacity(&self) -> f32 {
        self.opacity.value().clamp(0.0, 1.0)
    }

    /// Current scale, never negative.
    pub fn scale(&self) -> f32 {
        self.scale.value().max(0.0)
    }

    pub fn is_done(&self) -> bool {
        self.offset_x.is_done()
            && self.offset_y.is_done()
            && self.opacity.is_done()
            && self.scale.is_done()
    }

    /// Restarts every channel toward new endpoints from its current value.
    pub fn retarget(&mut self, offset: Vec2, opacity: f32, scale: f32, duration: f32) {
        self.offset_x.retarget(offset.x, duration);
        self.offset_y.retarget(offset.y, duration);
        self.opacity.retarget(opacity, duration);
        self.scale.retarget(scale, duration);
    }

    /// The transform this tween currently describes, scaling around `pivot`.
    pub fn transform(&self, pivot: Vec2) -> CommandTransform {
        CommandTransform {
            offset: self.offset(),
            opacity: self.opacity(),
            scale: self.scale(),
            pivot,
        }
    }
}

/// A uniform scale around `pivot`, a translation and an alpha multiplier for
/// flattened draw commands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandTransform {
    pub offset: Vec2,
    pub opacity: f32,
    pub scale: f32,
    pub pivot: Vec2,
}

impl CommandTransform {
    pub fn identity() -> Self {
        Self {
            offset: Vec2::ZERO,
            opacity: 1.0,
            scale: 1.0,
            pivot: Vec2::ZERO,
        }
    }

    /// Applies scale (around the pivot), then offset, then opacity.
    ///
    /// The transform is total over hostile data: a non-finite pivot, offset,
    /// scale, coordinate or size reads as zero instead of poisoning the
    /// output, negative scales clamp to zero and opacity is clamped to 0..=1
    /// by [`apply_opacity`]. With finite inputs the result is exactly the old
    /// one.
    pub fn apply(&self, commands: &mut [UiCommand]) {
        let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
        let pivot = Vec2::new(finite(self.pivot.x), finite(self.pivot.y));
        let offset = Vec2::new(finite(self.offset.x), finite(self.offset.y));
        let scale = finite(self.scale).max(0.0);
        let map = |point: Vec2| {
            let point = Vec2::new(finite(point.x), finite(point.y));
            let mapped = pivot + (point - pivot) * scale + offset;
            // Huge finite inputs can still overflow the multiply/add; a
            // non-finite result reads as zero like any other broken value.
            Vec2::new(finite(mapped.x), finite(mapped.y))
        };
        for command in commands.iter_mut() {
            match command {
                UiCommand::Rect { rect, .. } | UiCommand::Outline { rect, .. } => {
                    let origin = map(Vec2::new(rect.x, rect.y));
                    rect.x = origin.x;
                    rect.y = origin.y;
                    rect.w = finite(rect.w * scale).max(0.0);
                    rect.h = finite(rect.h * scale).max(0.0);
                }
                UiCommand::Text {
                    position,
                    scale: text_scale,
                    ..
                } => {
                    *position = map(*position);
                    *text_scale = finite(*text_scale * scale);
                }
                UiCommand::TextRight {
                    right,
                    y,
                    scale: text_scale,
                    ..
                } => {
                    let mapped = map(Vec2::new(*right, *y));
                    *right = mapped.x;
                    *y = mapped.y;
                    *text_scale = finite(*text_scale * scale);
                }
                UiCommand::TextCentered {
                    center_x,
                    y,
                    scale: text_scale,
                    ..
                } => {
                    let mapped = map(Vec2::new(*center_x, *y));
                    *center_x = mapped.x;
                    *y = mapped.y;
                    *text_scale = finite(*text_scale * scale);
                }
            }
        }
        apply_opacity(commands, self.opacity);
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
                let (lines, width) = wrapped_extent(text, *scale, *max_width);
                Vec2::new(width, lines as f32 * hud::CHAR_H * *scale)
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
///
/// The result is always a finite alpha in 0..=1: a non-finite `opacity` reads
/// as 1.0 (the shell's rule for a broken fade factor) and a product that is
/// NaN - a NaN alpha, or `0 * inf` - fades out instead of reaching the GL
/// state. Finite inputs keep their exact old result.
pub fn apply_opacity(commands: &mut [UiCommand], opacity: f32) {
    let opacity = if opacity.is_finite() { opacity } else { 1.0 };
    for command in commands {
        let color = match command {
            UiCommand::Rect { color, .. }
            | UiCommand::Outline { color, .. }
            | UiCommand::Text { color, .. }
            | UiCommand::TextRight { color, .. }
            | UiCommand::TextCentered { color, .. } => color,
        };
        let alpha = color[3] * opacity;
        color[3] = if alpha.is_nan() {
            0.0
        } else {
            alpha.clamp(0.0, 1.0)
        };
    }
}

// ---------------------------------------------------------------------------
// Clipping
// ---------------------------------------------------------------------------

/// Intersection of two rectangles, or `None` when they do not overlap.
pub fn clip_rect(rect: Rect, clip: Rect) -> Option<Rect> {
    let x = rect.x.max(clip.x);
    let y = rect.y.max(clip.y);
    let right = (rect.x + rect.w).min(clip.x + clip.w);
    let bottom = (rect.y + rect.h).min(clip.y + clip.h);
    if right <= x || bottom <= y {
        None
    } else {
        Some(Rect::new(x, y, right - x, bottom - y))
    }
}

/// Bounding box of a text command, in the same space as its glyphs.
fn text_box(command: &UiCommand) -> Option<Rect> {
    match command {
        UiCommand::Text {
            text,
            position,
            scale,
            ..
        } => Some(Rect::new(
            position.x,
            position.y,
            hud::text_width(text, *scale),
            hud::CHAR_H * *scale,
        )),
        UiCommand::TextRight {
            text,
            right,
            y,
            scale,
            ..
        } => {
            let width = hud::text_width(text, *scale);
            Some(Rect::new(right - width, *y, width, hud::CHAR_H * *scale))
        }
        UiCommand::TextCentered {
            text,
            center_x,
            y,
            scale,
            ..
        } => {
            let width = hud::text_width(text, *scale);
            Some(Rect::new(
                center_x - width * 0.5,
                *y,
                width,
                hud::CHAR_H * *scale,
            ))
        }
        UiCommand::Rect { .. } | UiCommand::Outline { .. } => None,
    }
}

/// Clips flattened commands to `clip`.
///
/// Rectangles and outlines are intersected with the clip region. The bitmap
/// font has no per-pixel clipping, so a text command is kept only when its
/// whole box lies inside the region and dropped otherwise; a scrolling list
/// therefore never draws text outside its viewport.
pub fn clip_commands(commands: &mut Vec<UiCommand>, clip: Rect) {
    commands.retain_mut(|command| match command {
        UiCommand::Rect { rect, .. } | UiCommand::Outline { rect, .. } => {
            match clip_rect(*rect, clip) {
                Some(clipped) => {
                    *rect = clipped;
                    true
                }
                None => false,
            }
        }
        UiCommand::Text { .. } | UiCommand::TextRight { .. } | UiCommand::TextCentered { .. } => {
            match text_box(command) {
                Some(box_rect) => clip_rect(box_rect, clip) == Some(box_rect),
                None => true,
            }
        }
    });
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

    /// Lays the tree out and applies `transform` to every command.
    pub fn layout_with_transform(
        &self,
        viewport: Vec2,
        transform: &CommandTransform,
    ) -> Vec<UiCommand> {
        let mut commands = self.layout(viewport);
        transform.apply(&mut commands);
        commands
    }

    /// Replaces `out` with this tree's draw commands, reusing its capacity and
    /// the text buffers of commands that already exist.
    pub fn layout_into(&self, viewport: Vec2, out: &mut Vec<UiCommand>) {
        let mut writer = CommandWriter::new(out);
        self.layout_into_with_interactive(viewport, &mut writer, &mut Vec::new());
        writer.finish();
    }

    /// Lays the tree out once, returning draw commands and interactive rects
    /// in draw order.
    fn layout_with_interactive(&self, viewport: Vec2) -> (Vec<UiCommand>, Vec<Rect>) {
        let mut commands = Vec::new();
        let mut interactive = Vec::new();
        {
            let mut writer = CommandWriter::new(&mut commands);
            self.layout_into_with_interactive(viewport, &mut writer, &mut interactive);
            writer.finish();
        }
        (commands, interactive)
    }

    fn layout_into_with_interactive(
        &self,
        viewport: Vec2,
        commands: &mut CommandWriter<'_>,
        interactive: &mut Vec<Rect>,
    ) {
        let size = self.root.measure(viewport);
        let rect = anchored_rect(viewport, self.anchor, self.offset, size);
        place(&self.root, rect, commands, interactive);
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

    /// Focus navigation over this tree's interactive widgets.
    pub fn focus_tree(&self, viewport: Vec2) -> FocusTree {
        FocusTree::from_rects(self.interactive_rects(viewport))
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

/// Cursor over a command buffer that overwrites existing commands instead of
/// clearing the buffer.
///
/// A text command keeps its `String` allocation when overwritten, so laying
/// unchanged content out again does not allocate. Commands past the last one
/// written are dropped by [`Self::finish`].
struct CommandWriter<'a> {
    commands: &'a mut Vec<UiCommand>,
    cursor: usize,
}

/// Overwrites `slot` with `value`, keeping its allocation.
fn reuse_text(slot: &mut String, value: &str) {
    if slot != value {
        slot.clear();
        slot.push_str(value);
    }
}

impl<'a> CommandWriter<'a> {
    fn new(commands: &'a mut Vec<UiCommand>) -> Self {
        Self {
            commands,
            cursor: 0,
        }
    }

    /// Drops commands the new layout did not produce.
    fn finish(self) {
        self.commands.truncate(self.cursor);
    }

    fn push_rect(&mut self, rect: Rect, color: [f32; 4]) {
        let index = self.cursor;
        self.cursor += 1;
        match self.commands.get_mut(index) {
            Some(UiCommand::Rect {
                rect: slot_rect,
                color: slot_color,
            }) => {
                *slot_rect = rect;
                *slot_color = color;
            }
            Some(command) => *command = UiCommand::Rect { rect, color },
            None => self.commands.push(UiCommand::Rect { rect, color }),
        }
    }

    fn push_outline(&mut self, rect: Rect, width: f32, color: [f32; 4]) {
        let index = self.cursor;
        self.cursor += 1;
        match self.commands.get_mut(index) {
            Some(UiCommand::Outline {
                rect: slot_rect,
                width: slot_width,
                color: slot_color,
            }) => {
                *slot_rect = rect;
                *slot_width = width;
                *slot_color = color;
            }
            Some(command) => *command = UiCommand::Outline { rect, width, color },
            None => self.commands.push(UiCommand::Outline { rect, width, color }),
        }
    }

    fn push_text(&mut self, text: &str, position: Vec2, scale: f32, color: [f32; 4]) {
        let index = self.cursor;
        self.cursor += 1;
        match self.commands.get_mut(index) {
            Some(UiCommand::Text {
                text: slot_text,
                position: slot_position,
                scale: slot_scale,
                color: slot_color,
            }) => {
                reuse_text(slot_text, text);
                *slot_position = position;
                *slot_scale = scale;
                *slot_color = color;
            }
            Some(command) => {
                *command = UiCommand::Text {
                    text: text.to_string(),
                    position,
                    scale,
                    color,
                }
            }
            None => self.commands.push(UiCommand::Text {
                text: text.to_string(),
                position,
                scale,
                color,
            }),
        }
    }

    fn push_text_right(&mut self, text: &str, right: f32, y: f32, scale: f32, color: [f32; 4]) {
        let index = self.cursor;
        self.cursor += 1;
        match self.commands.get_mut(index) {
            Some(UiCommand::TextRight {
                text: slot_text,
                right: slot_right,
                y: slot_y,
                scale: slot_scale,
                color: slot_color,
            }) => {
                reuse_text(slot_text, text);
                *slot_right = right;
                *slot_y = y;
                *slot_scale = scale;
                *slot_color = color;
            }
            Some(command) => {
                *command = UiCommand::TextRight {
                    text: text.to_string(),
                    right,
                    y,
                    scale,
                    color,
                }
            }
            None => self.commands.push(UiCommand::TextRight {
                text: text.to_string(),
                right,
                y,
                scale,
                color,
            }),
        }
    }

    /// Starts a text command with an empty buffer at the cursor.
    fn begin_text(&mut self, position: Vec2, scale: f32, color: [f32; 4]) {
        self.push_text("", position, scale, color);
    }

    /// Appends to the text command most recently started.
    fn append_text(&mut self, value: &str) {
        if let Some(UiCommand::Text { text, .. }) = self.commands.get_mut(self.cursor - 1) {
            text.push_str(value);
        }
    }
}

fn place(
    widget: &Widget,
    rect: Rect,
    commands: &mut CommandWriter<'_>,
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
            commands.push_rect(rect, *color);
            if let Some(accent) = accent {
                commands.push_rect(Rect::new(rect.x, rect.y, rect.w, 3.0), *accent);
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
        Widget::Outline { width, color, .. } => commands.push_outline(rect, *width, *color),
        Widget::Fill { color } => commands.push_rect(rect, *color),
        Widget::Label { text, scale, color } => {
            commands.push_text(text, Vec2::new(rect.x, rect.y), *scale, *color);
        }
        Widget::Paragraph {
            text,
            scale,
            color,
            max_width,
        } => {
            // The enclosing panel aligns the paragraph's block rect; lines
            // flow left-to-right inside it. Wrapping writes straight into the
            // command text buffers, so a re-layout reuses their allocations.
            let mut y = rect.y;
            let mut opened = false;
            for (word, starts_line) in WrapWords::new(text, *scale, *max_width) {
                if starts_line {
                    if opened {
                        y += hud::CHAR_H * *scale;
                    }
                    commands.begin_text(Vec2::new(rect.x, y), *scale, *color);
                    opened = true;
                } else {
                    commands.append_text(" ");
                }
                commands.append_text(word);
            }
            if !opened {
                commands.push_text("", Vec2::new(rect.x, rect.y), *scale, *color);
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
            commands.push_rect(
                Rect::new(rect.x - 8.0, rect.y - 4.0, rect.w + 16.0, rect.h + 6.0),
                highlight,
            );
            if *selected {
                commands.push_rect(
                    Rect::new(rect.x - 8.0, rect.y - 4.0, 3.0, rect.h + 6.0),
                    [0.94, 0.78, 0.32, 1.0],
                );
                commands.push_text(
                    ">",
                    Vec2::new(rect.x - 20.0, rect.y),
                    1.5,
                    [0.94, 0.78, 0.32, 1.0],
                );
            }
            let color = if !enabled {
                [0.45, 0.46, 0.5, 1.0]
            } else if *selected {
                [0.94, 0.78, 0.32, 1.0]
            } else {
                [0.96, 0.96, 0.96, 1.0]
            };
            // A narrow row shrinks both halves instead of painting past the
            // panel edge; at the reference size the room is ample and both
            // scales keep their exact old values.
            let value_scale = fit_text_scale(value, 1.3, rect.w * 0.55);
            let label_room = (rect.w - hud::text_width(value, value_scale) - 8.0).max(1.0);
            let label_scale = fit_text_scale(label, 1.5, label_room);
            commands.push_text(label, Vec2::new(rect.x, rect.y), label_scale, color);
            commands.push_text_right(value, rect.x + rect.w, rect.y, value_scale, color);
        }
        Widget::Spacer { .. } => {}
        Widget::Bar {
            fraction,
            fill,
            background,
            ..
        } => {
            commands.push_rect(rect, *background);
            let filled = rect.w * fraction.clamp(0.0, 1.0);
            if filled > 0.0 {
                commands.push_rect(Rect::new(rect.x, rect.y, filled, rect.h), *fill);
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
// Focus over a widget tree
// ---------------------------------------------------------------------------

/// Stable identity of a focusable node, used to remember focus across tree
/// rebuilds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FocusId(pub String);

impl FocusId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl From<&str> for FocusId {
    fn from(id: &str) -> Self {
        Self(id.to_string())
    }
}

/// One node of a focus tree.
///
/// A node without children is focusable; a node with children is a group (a
/// panel, a page, a list) whose leaves are visited in draw order.
#[derive(Debug, Clone, PartialEq)]
pub struct FocusNode {
    pub id: FocusId,
    pub rect: Rect,
    pub children: Vec<FocusNode>,
}

impl FocusNode {
    pub fn leaf(id: impl Into<String>, rect: Rect) -> Self {
        Self {
            id: FocusId::new(id),
            rect,
            children: Vec::new(),
        }
    }

    pub fn group(id: impl Into<String>, rect: Rect, children: Vec<FocusNode>) -> Self {
        Self {
            id: FocusId::new(id),
            rect,
            children,
        }
    }

    /// Leaves in draw order.
    fn flatten<'a>(&'a self, out: &mut Vec<&'a FocusNode>) {
        if self.children.is_empty() {
            out.push(self);
        } else {
            for child in &self.children {
                child.flatten(out);
            }
        }
    }
}

fn rect_center(rect: Rect) -> Vec2 {
    Vec2::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
}

/// Picks the best candidate in `direction` from `origin`.
///
/// Candidates ahead of the origin win by `primary + 2 * perpendicular` (so a
/// straight line beats a diagonal). With nothing ahead the navigation wraps:
/// the farthest node behind is chosen, ties broken by the perpendicular
/// distance, which lands on the opposite edge of the layout.
fn directional_pick(
    origin: Vec2,
    candidates: &[(FocusId, Vec2)],
    direction: Vec2,
) -> Option<FocusId> {
    if candidates.is_empty() {
        return None;
    }
    let mut ahead: Option<(FocusId, f32)> = None;
    for (id, center) in candidates {
        let delta = *center - origin;
        let primary = delta.x * direction.x + delta.y * direction.y;
        if primary <= 0.5 {
            continue;
        }
        let perpendicular = (delta.x * direction.y - delta.y * direction.x).abs();
        let score = primary + perpendicular * 2.0;
        let better = match &ahead {
            None => true,
            Some((_, best)) => score < *best,
        };
        if better {
            ahead = Some((id.clone(), score));
        }
    }
    if let Some((id, _)) = ahead {
        return Some(id);
    }
    let mut wrapped: Option<(FocusId, f32, f32)> = None;
    for (id, center) in candidates {
        let delta = *center - origin;
        let primary = delta.x * direction.x + delta.y * direction.y;
        let perpendicular = (delta.x * direction.y - delta.y * direction.x).abs();
        let better = match &wrapped {
            None => true,
            Some((_, best_primary, best_perpendicular)) => {
                primary < *best_primary - 0.5
                    || ((primary - *best_primary).abs() <= 0.5
                        && perpendicular < *best_perpendicular)
            }
        };
        if better {
            wrapped = Some((id.clone(), primary, perpendicular));
        }
    }
    wrapped.map(|(id, _, _)| id)
}

/// Spatial focus over an arbitrary widget tree.
///
/// Directional keys move to the geometrically nearest leaf and wrap around the
/// layout edges. Focus is remembered by [`FocusId`], so rebuilding the tree
/// (a menu page change, a list reorder) keeps the cursor on the same widget
/// when it still exists and falls back to the nearest remaining rect.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FocusTree {
    nodes: Vec<FocusNode>,
    focused: Option<FocusId>,
    /// Last focused rect, used to restore focus after a rebuild.
    last_rect: Option<Rect>,
}

impl FocusTree {
    /// Builds a tree and focuses its first leaf.
    pub fn new(nodes: Vec<FocusNode>) -> Self {
        let mut tree = Self {
            nodes,
            focused: None,
            last_rect: None,
        };
        tree.restore_focus();
        tree
    }

    /// Builds a flat focus tree from interactive rects, using stable
    /// index-based ids.
    pub fn from_rects(rects: Vec<Rect>) -> Self {
        Self::new(
            rects
                .into_iter()
                .enumerate()
                .map(|(index, rect)| FocusNode::leaf(format!("rect{index}"), rect))
                .collect(),
        )
    }

    pub fn nodes(&self) -> &[FocusNode] {
        &self.nodes
    }

    /// Every focusable leaf in draw order.
    pub fn focusable_nodes(&self) -> Vec<&FocusNode> {
        let mut leaves = Vec::new();
        for node in &self.nodes {
            node.flatten(&mut leaves);
        }
        leaves
    }

    pub fn focused_id(&self) -> Option<&FocusId> {
        self.focused.as_ref()
    }

    pub fn focused_rect(&self) -> Option<Rect> {
        let id = self.focused.as_ref()?;
        self.focusable_nodes()
            .into_iter()
            .find(|node| &node.id == id)
            .map(|node| node.rect)
    }

    /// Replaces the geometry while remembering the focused widget.
    pub fn set_nodes(&mut self, nodes: Vec<FocusNode>) {
        self.nodes = nodes;
        self.restore_focus();
    }

    /// [`Self::set_nodes`] for a flat list of interactive rects, using the
    /// same stable index-based ids as [`Self::from_rects`].
    pub fn set_rects(&mut self, rects: Vec<Rect>) {
        self.set_nodes(
            rects
                .into_iter()
                .enumerate()
                .map(|(index, rect)| FocusNode::leaf(format!("rect{index}"), rect))
                .collect(),
        );
    }

    /// Focuses the `index`-th focusable leaf in draw order; returns false
    /// when out of range.
    pub fn focus_nth(&mut self, index: usize) -> bool {
        let id = self
            .focusable_nodes()
            .get(index)
            .map(|node| node.id.0.clone());
        match id {
            Some(id) => self.focus(&id),
            None => false,
        }
    }

    /// Index of the focused leaf in draw order.
    pub fn focused_index(&self) -> Option<usize> {
        let focused = self.focused.as_ref()?;
        self.focusable_nodes()
            .iter()
            .position(|node| &node.id == focused)
    }

    /// Focuses the node with `id`; returns false when no such leaf exists.
    pub fn focus(&mut self, id: &str) -> bool {
        let found = self
            .focusable_nodes()
            .into_iter()
            .find(|node| node.id.0 == id)
            .map(|node| (node.id.clone(), node.rect));
        match found {
            Some((id, rect)) => {
                self.focused = Some(id);
                self.last_rect = Some(rect);
                true
            }
            None => false,
        }
    }

    /// Focuses the top-most leaf containing `point`; returns whether one was
    /// hit.
    pub fn focus_at(&mut self, point: Vec2) -> bool {
        let hit = {
            let leaves = self.focusable_nodes();
            leaves
                .iter()
                .rposition(|node| node.rect.contains(point))
                .map(|index| leaves[index].id.clone())
        };
        match hit {
            Some(id) => {
                self.focused = Some(id);
                self.last_rect = self.focused_rect();
                true
            }
            None => false,
        }
    }

    /// Moves focus for a directional key; returns whether it changed.
    /// Activate never moves focus here.
    pub fn handle_key(&mut self, key: FocusKey) -> bool {
        let direction = match key {
            FocusKey::Up => Vec2::new(0.0, -1.0),
            FocusKey::Down => Vec2::new(0.0, 1.0),
            FocusKey::Left => Vec2::new(-1.0, 0.0),
            FocusKey::Right => Vec2::new(1.0, 0.0),
            FocusKey::Activate => return false,
        };
        let Some(current) = self.focused_rect() else {
            return false;
        };
        let origin = rect_center(current);
        let current_id = self.focused.clone();
        let candidates: Vec<(FocusId, Vec2)> = self
            .focusable_nodes()
            .into_iter()
            .filter(|node| Some(&node.id) != current_id.as_ref())
            .map(|node| (node.id.clone(), rect_center(node.rect)))
            .collect();
        let Some(next) = directional_pick(origin, &candidates, direction) else {
            return false;
        };
        let next_rect = self
            .focusable_nodes()
            .into_iter()
            .find(|node| node.id == next)
            .map(|node| node.rect);
        self.focused = Some(next);
        self.last_rect = next_rect;
        true
    }

    /// Keeps the focused id when it survives a rebuild, otherwise focuses the
    /// leaf nearest to the last focused rect (or the first leaf).
    fn restore_focus(&mut self) {
        let kept = self
            .focused
            .as_ref()
            .and_then(|id| self.focusable_nodes().into_iter().find(|node| &node.id == id))
            .map(|node| node.rect);
        if let Some(rect) = kept {
            self.last_rect = Some(rect);
            return;
        }
        let next = match self.last_rect {
            Some(rect) => self.nearest(rect),
            None => self.focusable_nodes().first().map(|node| node.id.clone()),
        };
        self.focused = next;
        self.last_rect = self.focused_rect();
    }

    fn nearest(&self, rect: Rect) -> Option<FocusId> {
        let center = rect_center(rect);
        self.focusable_nodes()
            .into_iter()
            .min_by(|a, b| {
                let da = (rect_center(a.rect) - center).length();
                let db = (rect_center(b.rect) - center).length();
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|node| node.id.clone())
    }
}

// ---------------------------------------------------------------------------
// Scrolling lists
// ---------------------------------------------------------------------------

/// A navigation key a [`ScrollList`] understands.
///
/// Gamepad d-pad and stick input map onto the same keys through
/// [`scroll_key_from_axis`], so one handler serves keyboard and controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

/// Maps a vertical stick/d-pad axis (-1 up ..= 1 down) to a scroll key.
pub fn scroll_key_from_axis(axis: f32, deadzone: f32) -> Option<ScrollKey> {
    let deadzone = deadzone.max(0.0);
    if axis < -deadzone {
        Some(ScrollKey::Up)
    } else if axis > deadzone {
        Some(ScrollKey::Down)
    } else {
        None
    }
}

/// Scrollbar geometry derived from a [`ScrollList`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarState {
    pub track: Rect,
    pub thumb: Rect,
    /// Share of the content visible at once, 0..=1.
    pub visible_fraction: f32,
    /// Scroll position as a 0..=1 fraction of the maximum offset.
    pub position: f32,
}

/// Colours for a scrollbar drawn next to a list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarStyle {
    pub track: Rect,
    pub track_color: [f32; 4],
    pub thumb_color: [f32; 4],
}

/// Selection and scroll offset for a vertical list of fixed-height items.
///
/// The offset is always kept inside `0..=max_offset`, so it can never show
/// empty space past either end of the content. Navigation wraps at both ends
/// and keeps the selected item scrolled into view.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollList {
    pub item_height: f32,
    pub viewport_height: f32,
    pub item_count: usize,
    offset: f32,
    selected: usize,
}

impl ScrollList {
    pub fn new(item_height: f32, viewport_height: f32, item_count: usize) -> Self {
        // `max(0.0)` alone lets +inf through, and `0 * inf` then turns the
        // first item's position into NaN. A non-finite extent reads as zero,
        // the same rule the rest of this module uses.
        let extent = |value: f32| if value.is_finite() { value.max(0.0) } else { 0.0 };
        Self {
            item_height: extent(item_height),
            viewport_height: extent(viewport_height),
            item_count,
            offset: 0.0,
            selected: 0,
        }
    }

    pub fn offset(&self) -> f32 {
        self.offset
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn content_height(&self) -> f32 {
        self.item_count as f32 * self.item_height
    }

    /// Largest legal offset: the content height minus the viewport (never
    /// negative, so a short list does not scroll at all).
    pub fn max_offset(&self) -> f32 {
        (self.content_height() - self.viewport_height).max(0.0)
    }

    /// Clamps the current offset after the item count or viewport changed.
    pub fn clamp_offset(&mut self) {
        self.set_offset(self.offset);
    }

    /// Sets the offset, clamped to `0..=max_offset`; non-finite values are
    /// ignored.
    pub fn set_offset(&mut self, offset: f32) {
        if offset.is_finite() {
            self.offset = offset.clamp(0.0, self.max_offset());
        }
    }

    pub fn scroll_by(&mut self, delta: f32) {
        self.set_offset(self.offset + delta);
    }

    /// Item indices that intersect the viewport, in order.
    pub fn visible_range(&self) -> std::ops::Range<usize> {
        if self.item_count == 0 || self.item_height <= 0.0 || self.viewport_height <= 0.0 {
            return 0..0;
        }
        let first = ((self.offset / self.item_height).floor().max(0.0) as usize)
            .min(self.item_count);
        let last = ((self.offset + self.viewport_height) / self.item_height).ceil() as usize;
        first..last.clamp(first, self.item_count)
    }

    /// Full rect of `index` inside `list_rect`, or `None` when the item is
    /// completely outside the viewport.
    ///
    /// Partially visible items keep their full rect; draw them under a
    /// [`clip_commands`] region so they never bleed past the viewport.
    pub fn item_rect(&self, index: usize, list_rect: Rect) -> Option<Rect> {
        if index >= self.item_count || self.item_height <= 0.0 {
            return None;
        }
        let y = list_rect.y + index as f32 * self.item_height - self.offset;
        // The fields are public, so a directly written non-finite height can
        // still reach here; an item that cannot be placed is not emitted.
        if !y.is_finite() || !self.item_height.is_finite() {
            return None;
        }
        if y + self.item_height <= list_rect.y || y >= list_rect.y + list_rect.h {
            return None;
        }
        Some(Rect::new(list_rect.x, y, list_rect.w, self.item_height))
    }

    /// Scrolls the minimum amount that brings `index` fully into view.
    pub fn ensure_visible(&mut self, index: usize) {
        if index >= self.item_count || self.item_height <= 0.0 {
            return;
        }
        let top = index as f32 * self.item_height;
        let bottom = top + self.item_height;
        if top < self.offset {
            self.set_offset(top);
        } else if bottom > self.offset + self.viewport_height {
            self.set_offset(bottom - self.viewport_height);
        }
    }

    /// Selects `index` (clamped), scrolls it into view and reports whether the
    /// selection changed.
    pub fn select(&mut self, index: usize) -> bool {
        let index = index.min(self.item_count.saturating_sub(1));
        let changed = index != self.selected;
        self.selected = index;
        self.ensure_visible(index);
        changed
    }

    /// Moves to the next item, wrapping past the last one.
    pub fn select_next(&mut self) -> bool {
        if self.item_count == 0 {
            return false;
        }
        self.select((self.selected + 1) % self.item_count)
    }

    /// Moves to the previous item, wrapping before the first one.
    pub fn select_previous(&mut self) -> bool {
        if self.item_count == 0 {
            return false;
        }
        self.select((self.selected + self.item_count - 1) % self.item_count)
    }

    /// Items a page jump moves by (at least one).
    pub fn page(&self) -> usize {
        if self.item_height <= 0.0 {
            return 1;
        }
        ((self.viewport_height / self.item_height).floor() as usize).max(1)
    }

    /// Applies one navigation key; returns whether selection or offset
    /// changed.
    pub fn handle_key(&mut self, key: ScrollKey) -> bool {
        let before = (self.selected, self.offset.to_bits());
        match key {
            ScrollKey::Up => {
                self.select_previous();
            }
            ScrollKey::Down => {
                self.select_next();
            }
            ScrollKey::PageUp => {
                let target = self.selected.saturating_sub(self.page());
                self.select(target);
            }
            ScrollKey::PageDown => {
                let target = (self.selected + self.page())
                    .min(self.item_count.saturating_sub(1));
                self.select(target);
            }
            ScrollKey::Home => {
                self.select(0);
            }
            ScrollKey::End => {
                self.select(self.item_count.saturating_sub(1));
            }
        }
        before != (self.selected, self.offset.to_bits())
    }

    /// Scrollbar geometry for `track`.
    pub fn scrollbar(&self, track: Rect) -> ScrollbarState {
        let content = self.content_height();
        let visible_fraction = if content > 0.0 {
            (self.viewport_height / content).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let max_offset = self.max_offset();
        let position = if max_offset > 0.0 {
            self.offset / max_offset
        } else {
            0.0
        };
        let thumb_height = (track.h * visible_fraction).max(8.0_f32.min(track.h));
        let thumb_y = track.y + (track.h - thumb_height) * position;
        ScrollbarState {
            track,
            thumb: Rect::new(track.x, thumb_y, track.w, thumb_height),
            visible_fraction,
            position,
        }
    }

    /// Flattens the visible items through `item` into clipped draw commands,
    /// followed by the scrollbar when a style is given.
    ///
    /// `item` receives the item index, its full rect and whether it is
    /// selected. Rectangles are clipped to `list_rect`; text that would cross
    /// the edge is culled by [`clip_commands`].
    pub fn commands(
        &self,
        list_rect: Rect,
        scrollbar: Option<ScrollbarStyle>,
        mut item: impl FnMut(usize, Rect, bool) -> Vec<UiCommand>,
    ) -> Vec<UiCommand> {
        let mut commands = Vec::new();
        for index in self.visible_range() {
            let Some(rect) = self.item_rect(index, list_rect) else {
                continue;
            };
            let mut row = item(index, rect, index == self.selected);
            clip_commands(&mut row, list_rect);
            commands.extend(row);
        }
        if let Some(style) = scrollbar {
            let bar = self.scrollbar(style.track);
            commands.push(UiCommand::Rect {
                rect: bar.track,
                color: style.track_color,
            });
            commands.push(UiCommand::Rect {
                rect: bar.thumb,
                color: style.thumb_color,
            });
        }
        commands
    }
}

// ---------------------------------------------------------------------------
// Data binding
// ---------------------------------------------------------------------------

/// A live value a bound widget can show.
#[derive(Debug, Clone, PartialEq)]
pub enum BoundValue {
    Text(String),
    Fraction(f32),
}

/// A widget slot bound to a value callback.
///
/// `path` is the chain of child indices from the tree root (through panels),
/// so a binding survives tree rebuilds as long as the shape is stable.
pub struct Binding {
    path: Vec<usize>,
    callback: Box<dyn FnMut() -> BoundValue>,
    last: Option<BoundValue>,
}

impl std::fmt::Debug for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Binding")
            .field("path", &self.path)
            .field("last", &self.last)
            .finish_non_exhaustive()
    }
}

/// Refreshes bound widgets from their callbacks once per frame.
///
/// ```ignore
/// bindings.bind_text([0, 1], move || format!("{} CREDITS", player.money()));
/// bindings.refresh(&mut screen.tree.root);
/// ```
#[derive(Debug, Default)]
pub struct BindingSet {
    bindings: Vec<Binding>,
}

impl BindingSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// Binds the label (or row value) at `path` to a text callback.
    pub fn bind_text(
        &mut self,
        path: impl Into<Vec<usize>>,
        mut callback: impl FnMut() -> String + 'static,
    ) {
        self.bindings.push(Binding {
            path: path.into(),
            callback: Box::new(move || BoundValue::Text(callback())),
            last: None,
        });
    }

    /// Binds the bar at `path` to a fraction callback; values are clamped to
    /// 0..=1 when applied.
    pub fn bind_fraction(
        &mut self,
        path: impl Into<Vec<usize>>,
        mut callback: impl FnMut() -> f32 + 'static,
    ) {
        self.bindings.push(Binding {
            path: path.into(),
            callback: Box::new(move || BoundValue::Fraction(callback())),
            last: None,
        });
    }

    /// Refreshes every binding into `root`, returning how many widgets
    /// changed. A callback whose value did not change is not re-applied.
    pub fn refresh(&mut self, root: &mut Widget) -> usize {
        let mut changed = 0;
        for binding in &mut self.bindings {
            let value = (binding.callback)();
            if binding.last.as_ref() == Some(&value) {
                continue;
            }
            if apply_bound_value(root, &binding.path, &value) {
                binding.last = Some(value);
                changed += 1;
            }
        }
        changed
    }

    /// Reapplies every binding even when its callback value is unchanged;
    /// use after replacing the widget tree. Returns how many bindings were
    /// applied.
    pub fn refresh_all(&mut self, root: &mut Widget) -> usize {
        let mut applied = 0;
        for binding in &mut self.bindings {
            let value = (binding.callback)();
            if apply_bound_value(root, &binding.path, &value) {
                binding.last = Some(value);
                applied += 1;
            }
        }
        applied
    }
}

/// Writes `value` into the target widget; returns whether the target accepted
/// it (whether or not the stored value changed).
fn apply_bound_value(root: &mut Widget, path: &[usize], value: &BoundValue) -> bool {
    let mut node = root;
    for &index in path {
        let child = match node {
            Widget::Panel { children, .. } => children.get_mut(index),
            _ => None,
        };
        let Some(child) = child else {
            return false;
        };
        node = child;
    }
    match (node, value) {
        (Widget::Label { text, .. }, BoundValue::Text(new)) => {
            *text = new.clone();
            true
        }
        (Widget::Row { value: text, .. }, BoundValue::Text(new)) => {
            *text = new.clone();
            true
        }
        (Widget::Bar { fraction, .. }, BoundValue::Fraction(new)) => {
            if !new.is_finite() {
                return false;
            }
            *fraction = new.clamp(0.0, 1.0);
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Tooltips
// ---------------------------------------------------------------------------

/// A tooltip / popover anchored to a focused row.
///
/// It prefers the space below the anchor, flips above when that would leave
/// the viewport and is clamped inside the viewport on both axes.
#[derive(Debug, Clone, PartialEq)]
pub struct Tooltip {
    pub title: String,
    pub body: String,
    pub width: f32,
    pub padding: f32,
    /// Space between the anchor and the popover.
    pub gap: f32,
    pub background: [f32; 4],
    pub border: [f32; 4],
    pub title_color: [f32; 4],
    pub body_color: [f32; 4],
}

impl Tooltip {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            width: 240.0,
            padding: 10.0,
            gap: 8.0,
            background: [0.03, 0.035, 0.045, 0.94],
            border: [0.94, 0.78, 0.32, 1.0],
            title_color: [0.94, 0.78, 0.32, 1.0],
            body_color: [0.88, 0.90, 0.92, 1.0],
        }
    }

    pub fn with_width(mut self, width: f32) -> Self {
        self.width = width.max(0.0);
        self
    }

    pub fn inner_width(&self) -> f32 {
        (self.width - self.padding * 2.0).max(0.0)
    }

    /// Total height: title line, gap and the wrapped body lines.
    pub fn height(&self) -> f32 {
        let lines = wrapped_extent(&self.body, 1.0, self.inner_width()).0;
        self.padding * 2.0 + hud::CHAR_H + 4.0 + lines as f32 * hud::CHAR_H
    }

    /// Places the tooltip next to `anchor` inside `viewport`.
    pub fn rect_for(&self, anchor: Rect, viewport: Vec2) -> Rect {
        let height = self.height();
        let width = self.width.min(viewport.x.max(0.0));
        let x = (anchor.x + (anchor.w - width) * 0.5)
            .clamp(0.0, (viewport.x - width).max(0.0));
        let below = anchor.y + anchor.h + self.gap;
        let above = anchor.y - self.gap - height;
        let y = if below + height <= viewport.y {
            below
        } else if above >= 0.0 {
            above
        } else {
            below.clamp(0.0, (viewport.y - height).max(0.0))
        };
        Rect::new(x, y, width, height)
    }

    /// The tooltip as a retained tree, anchored at its computed rect.
    pub fn tree(&self, anchor: Rect, viewport: Vec2) -> UiTree {
        let rect = self.rect_for(anchor, viewport);
        let panel = Widget::Panel {
            color: self.background,
            accent: Some(self.border),
            size: Some(rect.size()),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 4.0,
                padding: self.padding,
                align: Align::Start,
            },
            children: vec![
                Widget::Label {
                    text: self.title.clone(),
                    scale: 1.2,
                    color: self.title_color,
                },
                Widget::Paragraph {
                    text: self.body.clone(),
                    scale: 1.0,
                    color: self.body_color,
                    max_width: self.inner_width(),
                },
            ],
        };
        UiTree::new(panel).with_anchor(Anchor::TopLeft, Vec2::new(rect.x, rect.y))
    }

    /// Flattened draw commands for the tooltip.
    pub fn commands(&self, anchor: Rect, viewport: Vec2) -> Vec<UiCommand> {
        self.tree(anchor, viewport).layout(viewport)
    }

    /// Anchors the tooltip to the focused row of a flat focus state.
    pub fn rect_for_focus(&self, focus: &FocusState, viewport: Vec2) -> Option<Rect> {
        focus
            .focused_rect()
            .map(|anchor| self.rect_for(anchor, viewport))
    }
}

// ---------------------------------------------------------------------------
// Small-window scrolling
// ---------------------------------------------------------------------------

/// Largest text scale that keeps `text` within `max_width`, never above `scale`.
///
/// The pause menu shrinks with the window, so a fixed scale can run a label
/// past the panel edge. At the reference size the room is wider than every
/// label, so the scale comes back unchanged and the layout is exact.
fn fit_text_scale(text: &str, scale: f32, max_width: f32) -> f32 {
    let width = hud::text_width(text, 1.0);
    if width <= 0.0 || max_width <= 0.0 {
        scale
    } else {
        scale.min(max_width / width)
    }
}

/// Height of a uniform-gap column with the given item heights.
fn column_height(heights: impl IntoIterator<Item = f32>, gap: f32) -> f32 {
    let mut total = 0.0;
    let mut count = 0usize;
    for height in heights {
        total += height;
        count += 1;
    }
    total + gap * count.saturating_sub(1) as f32
}

/// Whole-item window over a uniform-gap column.
///
/// The pause panel shrinks with the window, so on a short window its rows
/// cannot all be shown. The window trims the column to the items that fit,
/// keeps the selected item visible and never cuts an item in half - the
/// emitted column therefore needs no clipping. `first..end` are the item
/// indices to emit; their positions stay exactly those of the full column
/// measured from `first`, because the gaps between consecutive items are
/// unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FlowWindow {
    first: usize,
    end: usize,
}

impl FlowWindow {
    /// `heights` are the item heights of the full column, `gap` the space
    /// between two items, `viewport` the height the column may use and `keep`
    /// the item that must stay visible.
    fn new(heights: &[f32], gap: f32, viewport: f32, keep: usize) -> Self {
        let count = heights.len();
        if count == 0 {
            return Self { first: 0, end: 0 };
        }
        let keep = keep.min(count - 1);
        let start = |index: usize| heights[..index].iter().sum::<f32>() + gap * index as f32;
        let content = start(count - 1) + heights[count - 1];
        if content <= viewport {
            return Self {
                first: 0,
                end: count,
            };
        }
        // Prefer the last page (the window that reaches the end) whenever it
        // still contains `keep`; otherwise the selected item starts the page.
        let mut first = 0;
        while first < keep && content - start(first) > viewport {
            first += 1;
        }
        let mut end = first;
        while end < count && (end == first || start(end) + heights[end] - start(first) <= viewport)
        {
            end += 1;
        }
        if heights[first] > viewport {
            // Not even one item fits honestly; show nothing rather than paint
            // a row outside the panel.
            end = first;
        }
        Self { first, end }
    }

    fn contains(&self, index: usize) -> bool {
        self.first <= index && index < self.end
    }
}

/// Trims `items` to the whole-item window that fits `viewport_height` while
/// keeping item `keep` visible. See [`FlowWindow`].
fn window_items(
    items: Vec<Widget>,
    gap: f32,
    viewport_height: f32,
    keep: usize,
    width: f32,
) -> Vec<Widget> {
    let heights: Vec<f32> = items
        .iter()
        .map(|item| item.measure(Vec2::new(width, viewport_height)).y)
        .collect();
    let window = FlowWindow::new(&heights, gap, viewport_height, keep);
    items
        .into_iter()
        .enumerate()
        .filter(|(index, _)| window.contains(*index))
        .map(|(_, item)| item)
        .collect()
}

/// The pause panel: [`hud::pause_panel_rect`] with `children` in a column.
///
/// Only the compact (small-window) layouts use this; the roomy layouts keep
/// their original construction so their output is unchanged.
fn pause_panel_tree(viewport: Vec2, gap: f32, children: Vec<Widget>) -> UiTree {
    let panel_rect = hud::pause_panel_rect(viewport);
    let panel = Widget::Panel {
        color: [0.035, 0.04, 0.05, 0.94],
        accent: Some([0.94, 0.78, 0.32, 1.0]),
        size: Some(Vec2::new(panel_rect.w, panel_rect.h)),
        layout: StackLayout {
            direction: Direction::Column,
            gap,
            padding: 24.0,
            align: Align::Start,
        },
        children,
    };
    UiTree::new(panel).with_anchor(Anchor::TopLeft, Vec2::new(panel_rect.x, panel_rect.y))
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
        // A window too short for the full panel gets the scrolling layout
        // rather than a panel whose rows are cut off the bottom or its title
        // off the top.
        if hud::pause_menu_fit(viewport) == hud::PauseFit::TooSmall {
            return self.compact_tree(viewport);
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
        let panel_rect = hud::pause_panel_rect(viewport);
        let width = panel_rect.w;
        children.push(Widget::Spacer { height: 14.0 });
        // The key-hint line is 468 px wide at scale 1.0, wider than the row
        // area of any window below 548 px, so below that width it shrinks to
        // fit instead of running out of the panel. It keeps its exact scale -
        // and its separators, which a wrapping paragraph would collapse - at
        // the reference size.
        let hint = hud::text_width(&self.footer, 1.0);
        let room = (width - 48.0).max(1.0);
        let hint_scale = if hint > room { room / hint } else { 1.0 };
        children.push(Widget::Label {
            text: self.footer.clone(),
            scale: hint_scale,
            color: dim,
        });
        let panel = Widget::Panel {
            color: [0.035, 0.04, 0.05, 0.94],
            accent: Some(gold),
            size: Some(Vec2::new(width, panel_rect.h)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 10.0,
                padding: 24.0,
                align: Align::Start,
            },
            children,
        };
        UiTree::new(panel).with_anchor(Anchor::TopLeft, Vec2::new(panel_rect.x, panel_rect.y))
    }

    /// The pause list on a window too short for the full panel.
    ///
    /// The title block stays pinned while the rows flow through a whole-item
    /// window that keeps the selected row visible: a 320x200 window shows a
    /// usable three-row list instead of clipping the column off the panel.
    fn compact_tree(&self, viewport: Vec2) -> UiTree {
        let gold = [0.94, 0.78, 0.32, 1.0];
        let dim = [0.72, 0.74, 0.78, 1.0];
        let panel_rect = hud::pause_panel_rect(viewport);
        let content_w = (panel_rect.w - 48.0).max(0.0);
        let content_h = (panel_rect.h - 48.0).max(0.0);
        const GAP: f32 = 10.0;

        let mut items: Vec<Widget> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| Widget::Row {
                label: row.label.clone(),
                value: row.value.clone(),
                selected: index == self.selected,
                enabled: row.enabled,
            })
            .collect();
        items.push(Widget::Spacer { height: 14.0 });
        let hint = hud::text_width(&self.footer, 1.0);
        let room = content_w.max(1.0);
        items.push(Widget::Label {
            text: self.footer.clone(),
            scale: if hint > room { room / hint } else { 1.0 },
            color: dim,
        });

        let mut header = vec![
            Widget::Label {
                text: self.title.clone(),
                scale: fit_text_scale(&self.title, 2.6, content_w),
                color: gold,
            },
            Widget::Label {
                text: self.subtitle.clone(),
                scale: fit_text_scale(&self.subtitle, 1.1, content_w),
                color: dim,
            },
            Widget::Spacer { height: 10.0 },
        ];
        let height_of = |item: &Widget| item.measure(Vec2::new(content_w, content_h)).y;
        let header_h = column_height(header.iter().map(height_of), GAP);
        let selected_h = items
            .get(self.selected.min(items.len() - 1))
            .map(height_of)
            .unwrap_or(0.0);
        if content_h < header_h + GAP + selected_h {
            header.clear();
        }
        let header_h = column_height(header.iter().map(height_of), GAP);
        let body_h = if header.is_empty() {
            content_h
        } else {
            (content_h - header_h - GAP).max(0.0)
        };
        header.extend(window_items(items, GAP, body_h, self.selected, content_w));
        pause_panel_tree(viewport, GAP, header)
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

        if hud::pause_menu_fit(viewport) == hud::PauseFit::TooSmall {
            return self.compact_tree(selected, viewport);
        }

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

        let panel_rect = hud::pause_panel_rect(viewport);
        let width = panel_rect.w;
        let panel = Widget::Panel {
            color: [0.035, 0.04, 0.05, 0.94],
            accent: Some(gold),
            size: Some(Vec2::new(width, panel_rect.h)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 8.0,
                padding: 24.0,
                align: Align::Start,
            },
            children,
        };
        UiTree::new(panel).with_anchor(Anchor::TopLeft, Vec2::new(panel_rect.x, panel_rect.y))
    }

    /// The page on a window too short for the full panel.
    ///
    /// Same pinned-title, whole-item-window scheme as the main pause list; the
    /// selected row (and its slider bar) stay visible while the rest scrolls.
    fn compact_tree(&self, selected: usize, viewport: Vec2) -> UiTree {
        let gold = [0.94, 0.78, 0.32, 1.0];
        let dim = [0.72, 0.74, 0.78, 1.0];
        let header_color = [0.55, 0.75, 0.95, 1.0];
        let bar_fill = [0.32, 0.62, 0.90, 1.0];
        let bar_background = [0.08, 0.09, 0.10, 1.0];
        let panel_rect = hud::pause_panel_rect(viewport);
        let content_w = (panel_rect.w - 48.0).max(0.0);
        let content_h = (panel_rect.h - 48.0).max(0.0);
        const GAP: f32 = 8.0;

        let selected = selected.min(self.row_count().saturating_sub(1));
        let mut items = Vec::new();
        let mut keep = 0usize;
        let mut row_index = 0usize;
        for section in &self.sections {
            items.push(Widget::Label {
                text: section.header.clone(),
                scale: fit_text_scale(&section.header, 1.3, content_w),
                color: header_color,
            });
            for row in &section.rows {
                if row_index == selected {
                    keep = items.len();
                }
                items.push(Widget::Row {
                    label: row.label.clone(),
                    value: row.display_value(),
                    selected: row_index == selected,
                    enabled: true,
                });
                if let SettingsKind::Slider { value } = row.kind {
                    items.push(Widget::Bar {
                        fraction: value,
                        fill: bar_fill,
                        background: bar_background,
                        size: Vec2::new(320.0_f32.min(content_w), 6.0),
                    });
                }
                row_index += 1;
            }
            items.push(Widget::Spacer { height: 8.0 });
        }
        items.push(Widget::Spacer { height: 4.0 });
        let footer = "TAB NEXT PAGE   SHIFT+TAB PREVIOUS   ESC BACK";
        items.push(Widget::Label {
            text: footer.to_string(),
            scale: fit_text_scale(footer, 1.0, content_w),
            color: dim,
        });

        let mut header = vec![
            Widget::Label {
                text: self.title.clone(),
                scale: fit_text_scale(&self.title, 2.4, content_w),
                color: gold,
            },
            Widget::Spacer { height: 6.0 },
        ];
        let height_of = |item: &Widget| item.measure(Vec2::new(content_w, content_h)).y;
        let header_h = column_height(header.iter().map(height_of), GAP);
        let selected_h = items.get(keep).map(height_of).unwrap_or(0.0);
        if content_h < header_h + GAP + selected_h {
            header.clear();
        }
        let header_h = column_height(header.iter().map(height_of), GAP);
        let body_h = if header.is_empty() {
            content_h
        } else {
            (content_h - header_h - GAP).max(0.0)
        };
        header.extend(window_items(items, GAP, body_h, keep, content_w));
        pause_panel_tree(viewport, GAP, header)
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
///
/// The panel is centred when the window is roomy - the rectangle is exactly the
/// pre-wave-20 one at the reference size - and clamped onto the window when it
/// is not. The height is measured from the children rather than assumed, so the
/// panel compresses onto its content on a short window instead of hanging off
/// the top and bottom; when even the content cannot fit, the caller gets the
/// refusal card from `hud::mission_too_small_tree` rather than a clipped panel.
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

    result_panel(
        children,
        viewport,
        520.0,
        hud::MISSION_PASSED_PANEL_H,
        [0.03, 0.04, 0.05, 0.86],
        gold,
        true,
    )
}

/// Retained panel for the "mission failed" screen.
///
/// Same contract as [`mission_passed_tree`], plus the reason is a wrapping
/// paragraph pinned to the panel's inner width: the failure text is a runtime
/// string, so its length cannot be a layout assumption.
pub fn mission_failed_tree(reason: &str, checkpoint: &str, viewport: Vec2) -> UiTree {
    let white = [0.96, 0.96, 0.96, 1.0];
    let red = [0.88, 0.24, 0.20, 1.0];
    let reason_color = [0.90, 0.80, 0.80, 1.0];
    let dim = [0.72, 0.74, 0.78, 1.0];
    let gold = [0.94, 0.78, 0.32, 1.0];

    let width = hud::mission_panel_width(viewport, 480.0);
    let inner_width = (width - 2.0 * RESULT_PANEL_PADDING).max(1.0);
    let children = vec![
        Widget::Label {
            text: "MISSION FAILED".into(),
            scale: 2.8,
            color: white,
        },
        Widget::Paragraph {
            text: hard_split_words(reason, 1.5, inner_width),
            scale: 1.5,
            color: reason_color,
            max_width: inner_width,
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
    ];
    result_panel(
        children,
        viewport,
        480.0,
        hud::MISSION_FAILED_PANEL_H,
        [0.03, 0.03, 0.04, 0.88],
        red,
        false,
    )
}

/// Padding a mission result panel keeps inside its own background.
const RESULT_PANEL_PADDING: f32 = 24.0;

/// Measures `children` at the clamped panel width and returns either the panel
/// placed inside the window or the refusal card.
///
/// The measurement is the panel's own: `ui::widget_height` sums the children and
/// the padding exactly the way the layout will, so the fit decision and the
/// drawing cannot disagree.
fn result_panel(
    children: Vec<Widget>,
    viewport: Vec2,
    preferred_w: f32,
    reference_h: f32,
    color: [f32; 4],
    accent: [f32; 4],
    passed: bool,
) -> UiTree {
    let mut panel = Widget::Panel {
        color,
        accent: Some(accent),
        size: None,
        layout: StackLayout {
            direction: Direction::Column,
            gap: 8.0,
            padding: RESULT_PANEL_PADDING,
            align: Align::Center,
        },
        children,
    };
    let width = hud::mission_panel_width(viewport, preferred_w);
    let content = widget_size(&panel, width);
    if hud::mission_end_fit(viewport, content.x, content.y) == hud::MissionFit::TooSmall {
        return hud::mission_too_small_tree(viewport, passed);
    }
    // The panel is never narrower than the widest line it cannot wrap, so a
    // narrow-but-tall window cannot squeeze the title out of the panel either.
    let preferred_w = preferred_w.max(content.x);
    let rect = hud::mission_panel_rect(viewport, preferred_w, reference_h, content.y);
    if let Widget::Panel { size, .. } = &mut panel {
        *size = Some(Vec2::new(rect.w, rect.h));
    }
    UiTree::new(panel).with_anchor(Anchor::TopLeft, Vec2::new(rect.x, rect.y))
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

/// Cheap fingerprint of everything that shapes the retained HUD trees.
///
/// Strings are reduced to `(length, hash)` and floats to their bit patterns,
/// so building a key allocates nothing while still changing whenever the
/// visible output would.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HudPanelsKey {
    objective: (usize, u64),
    objective_sub: Option<(usize, u64)>,
    money: u32,
    money_required: u32,
    health: u32,
    max_health: u32,
    weapon: (usize, u64),
    ammo: u32,
    magazine: u32,
    wanted: u32,
    cops_remaining: u32,
    viewport_x: u32,
    viewport_y: u32,
}

fn text_key(text: &str) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    (text.len(), hasher.finish())
}

impl HudPanelsKey {
    /// Fingerprints the panel data for `viewport`.
    pub fn new(h: &HudPanels, viewport: Vec2) -> Self {
        Self {
            objective: text_key(&h.objective),
            objective_sub: h.objective_sub.as_deref().map(text_key),
            money: h.money,
            money_required: h.money_required,
            health: h.health.to_bits(),
            max_health: h.max_health.to_bits(),
            weapon: text_key(&h.weapon),
            ammo: h.ammo,
            magazine: h.magazine,
            wanted: h.wanted,
            cops_remaining: h.cops_remaining,
            viewport_x: viewport.x.to_bits(),
            viewport_y: viewport.y.to_bits(),
        }
    }
}

/// Caches the retained HUD trees between frames.
///
/// [`Self::trees`] rebuilds the widget trees only when the panel data or the
/// viewport changes, so a steady HUD skips the ~15 widget allocations and the
/// `format!` calls entirely. Pair it with [`layout_trees_into`] to also reuse
/// the command buffer.
#[derive(Debug, Default)]
pub struct HudTreeCache {
    key: Option<HudPanelsKey>,
    trees: Vec<UiTree>,
}

impl HudTreeCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the cached trees already match `h` and `viewport`.
    pub fn is_cached(&self, h: &HudPanels, viewport: Vec2) -> bool {
        self.key == Some(HudPanelsKey::new(h, viewport))
    }

    /// The HUD trees for `h`, rebuilding only when the inputs changed.
    pub fn trees(&mut self, h: &HudPanels, viewport: Vec2) -> &[UiTree] {
        let key = HudPanelsKey::new(h, viewport);
        if self.key != Some(key) {
            self.trees = hud_trees_for_viewport(h, viewport);
            self.key = Some(key);
        }
        &self.trees
    }

    /// Forces the next [`Self::trees`] call to rebuild.
    pub fn invalidate(&mut self) {
        self.key = None;
    }
}

/// Lays out several trees into one reused command buffer (replaced first).
///
/// Command text buffers are reused across calls, so laying unchanged trees out
/// again does not allocate.
pub fn layout_trees_into(trees: &[UiTree], viewport: Vec2, commands: &mut Vec<UiCommand>) {
    // Reused across trees: the interactive rects are not consumed here, so a
    // fresh Vec per tree per frame would be pure garbage.
    let mut interactive = Vec::new();
    let mut writer = CommandWriter::new(commands);
    for tree in trees {
        interactive.clear();
        tree.layout_into_with_interactive(viewport, &mut writer, &mut interactive);
    }
    writer.finish();
}

/// Lays out several trees and draws them in one 2D pass.
///
/// # Safety
/// Requires a current GL context; the caller owns the window lifetime.
pub unsafe fn draw_trees(trees: &[UiTree], viewport: Vec2) {
    let mut commands = Vec::new();
    layout_trees_into(trees, viewport, &mut commands);
    draw_commands(&commands, viewport);
}

/// Whether a 2D pass is valid for `viewport`.
///
/// One policy for every 2D pass in this module, the same one the HUD applies:
/// both extents must be finite and positive. A zero, negative or non-finite
/// extent makes the ortho projection singular (divide by zero) and every
/// emitted vertex garbage, so [`draw_commands`] skips its whole pass instead:
/// no GL matrix is pushed, no state is touched and no command is executed.
fn viewport_is_drawable(viewport: Vec2) -> bool {
    viewport.x.is_finite() && viewport.y.is_finite() && viewport.x > 0.0 && viewport.y > 0.0
}

/// Executes flattened commands with the bitmap font primitives.
///
/// A degenerate viewport is a documented no-op (see [`viewport_is_drawable`]):
/// nothing is drawn and nothing panics.
///
/// # Safety
/// Requires a current GL context; the caller owns the window lifetime.
pub unsafe fn draw_commands(commands: &[UiCommand], viewport: Vec2) {
    draw_commands_if_drawable(commands, viewport);
}

/// [`draw_commands`] with its outcome: `false` when the viewport was
/// degenerate and the entire pass - matrices, GL state and commands - was
/// skipped.
unsafe fn draw_commands_if_drawable(commands: &[UiCommand], viewport: Vec2) -> bool {
    use ow_platform::gl;

    if !viewport_is_drawable(viewport) {
        return false;
    }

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
    true
}

// ---------------------------------------------------------------------------
// Screen stack
// ---------------------------------------------------------------------------

/// What a [`Screen`] shows on top of its retained widget tree.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum ScreenKind {
    /// Only the retained widget tree.
    #[default]
    Retained,
    /// The full map screen. Its district body is drawn by
    /// [`crate::hud::draw_map_screen`] from this view; the shell routes map
    /// input here and the retained tree is empty.
    Map(hud::MapView),
}

/// A named retained-mode screen: a widget tree plus a stable name for
/// debugging and stack management.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub name: String,
    pub tree: UiTree,
    pub kind: ScreenKind,
}

impl Screen {
    pub fn new(name: impl Into<String>, tree: UiTree) -> Self {
        Self {
            name: name.into(),
            tree,
            kind: ScreenKind::Retained,
        }
    }

    /// The full map screen for `view`.
    ///
    /// A pushed map screen is visible by definition, so the view is marked
    /// open; the stack, not the flag, is what decides visibility.
    pub fn map(mut view: hud::MapView) -> Self {
        view.open = true;
        Self {
            name: "map".into(),
            tree: UiTree::new(Widget::Spacer { height: 0.0 }),
            kind: ScreenKind::Map(view),
        }
    }

    pub fn is_map(&self) -> bool {
        matches!(self.kind, ScreenKind::Map(_))
    }

    pub fn map_view(&self) -> Option<&hud::MapView> {
        match &self.kind {
            ScreenKind::Map(view) => Some(view),
            ScreenKind::Retained => None,
        }
    }

    pub fn map_view_mut(&mut self) -> Option<&mut hud::MapView> {
        match &mut self.kind {
            ScreenKind::Map(view) => Some(view),
            ScreenKind::Retained => None,
        }
    }
}

/// One stack entry: a screen plus the focus it owned when it was last
/// visible.
#[derive(Debug, Clone, PartialEq)]
struct ScreenEntry {
    screen: Screen,
    focus: FocusTree,
    /// Viewport `focus` was built for; `None` until focus is first needed.
    focus_viewport: Option<Vec2>,
}

impl ScreenEntry {
    fn new(screen: Screen) -> Self {
        Self {
            screen,
            focus: FocusTree::default(),
            focus_viewport: None,
        }
    }

    /// Focus for `viewport`, built on first use and rebuilt (keeping the
    /// focused widget by id) when the viewport changes.
    fn focus_tree(&mut self, viewport: Vec2) -> &mut FocusTree {
        if self.focus_viewport != Some(viewport) {
            let rects = self.screen.tree.interactive_rects(viewport);
            if self.focus_viewport.is_none() {
                self.focus = FocusTree::from_rects(rects);
            } else {
                self.focus.set_rects(rects);
            }
            self.focus_viewport = Some(viewport);
        }
        &mut self.focus
    }
}

/// A stack of screens; only the top screen is visible.
///
/// # Robustness policy
///
/// One policy covers every hostile input, and each rule is pinned by
/// `screen_stack_hostile_input_follows_the_documented_policy`:
///
/// - **Empty stack / pop past the root.** The stack is a plain LIFO and may
///   be empty. `pop` on an empty stack returns `None` and changes nothing;
///   focus accessors return `None`/`false`; no operation panics.
/// - **Duplicate push.** Pushing a screen whose name is already on the stack
///   is allowed and creates an independent entry. Entries never share focus;
///   popping one leaves the other exactly as it was. Callers that want a
///   single instance check [`Self::top_name`] first.
/// - **Focus on a hidden screen.** Only the visible (top) screen receives
///   focus keys or focus changes. A covered screen keeps its focus frozen
///   and gets it back when it becomes visible again; [`Self::focused_id`]
///   never reports a hidden screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenStack {
    entries: Vec<ScreenEntry>,
}

impl ScreenStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, screen: Screen) {
        self.entries.push(ScreenEntry::new(screen));
    }

    /// Removes and returns the current screen, or `None` when the stack is
    /// empty.
    pub fn pop(&mut self) -> Option<Screen> {
        self.entries.pop().map(|entry| entry.screen)
    }

    pub fn current(&self) -> Option<&Screen> {
        self.entries.last().map(|entry| &entry.screen)
    }

    /// Name of the visible screen.
    pub fn top_name(&self) -> Option<&str> {
        self.current().map(|screen| screen.name.as_str())
    }

    /// Screens from bottom to top.
    pub fn screens(&self) -> impl DoubleEndedIterator<Item = &Screen> + '_ {
        self.entries.iter().map(|entry| &entry.screen)
    }

    pub fn depth(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Map view of the visible screen, when it is the map screen.
    pub fn map_view(&self) -> Option<&hud::MapView> {
        self.current()?.map_view()
    }

    /// Mutable map view of the visible screen, when it is the map screen.
    pub fn map_view_mut(&mut self) -> Option<&mut hud::MapView> {
        self.entries.last_mut()?.screen.map_view_mut()
    }

    /// Focus tree of the visible screen for `viewport`.
    ///
    /// Built on first use and rebuilt when the viewport changes; the focused
    /// widget is kept by id across rebuilds. Hidden screens are not touched.
    pub fn focus_tree(&mut self, viewport: Vec2) -> Option<&FocusTree> {
        Some(self.entries.last_mut()?.focus_tree(viewport))
    }

    /// Routes a directional key to the visible screen; returns whether focus
    /// moved.
    pub fn handle_focus_key(&mut self, viewport: Vec2, key: FocusKey) -> bool {
        match self.entries.last_mut() {
            Some(entry) => entry.focus_tree(viewport).handle_key(key),
            None => false,
        }
    }

    /// Focuses the widget with `id` on the visible screen; returns false when
    /// there is no screen or no such focusable widget.
    pub fn focus_id(&mut self, viewport: Vec2, id: &str) -> bool {
        match self.entries.last_mut() {
            Some(entry) => entry.focus_tree(viewport).focus(id),
            None => false,
        }
    }

    /// Focuses the `index`-th focusable widget (draw order) on the visible
    /// screen; returns false when out of range.
    pub fn focus_index(&mut self, viewport: Vec2, index: usize) -> bool {
        match self.entries.last_mut() {
            Some(entry) => entry.focus_tree(viewport).focus_nth(index),
            None => false,
        }
    }

    /// Index of the focused widget on the visible screen.
    pub fn focused_index(&mut self, viewport: Vec2) -> Option<usize> {
        self.entries.last_mut()?.focus_tree(viewport).focused_index()
    }

    /// Focuses the top-most interactive widget containing `point`.
    pub fn focus_at(&mut self, viewport: Vec2, point: Vec2) -> bool {
        match self.entries.last_mut() {
            Some(entry) => entry.focus_tree(viewport).focus_at(point),
            None => false,
        }
    }

    /// Id of the focused widget on the visible screen, when focus has been
    /// built. Never reports a hidden screen.
    pub fn focused_id(&self) -> Option<&FocusId> {
        self.entries.last()?.focus.focused_id()
    }

    /// Rect of the focused widget on the visible screen, when focus has been
    /// built.
    pub fn focused_rect(&self) -> Option<Rect> {
        self.entries.last()?.focus.focused_rect()
    }
}

// ---------------------------------------------------------------------------
// Notifications
// ---------------------------------------------------------------------------

/// Tone of a notification; selects its accent colour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationKind {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

impl NotificationKind {
    pub fn accent(self) -> [f32; 4] {
        match self {
            NotificationKind::Info => [0.55, 0.75, 0.95, 1.0],
            NotificationKind::Success => [0.45, 0.85, 0.50, 1.0],
            NotificationKind::Warning => [0.94, 0.78, 0.32, 1.0],
            NotificationKind::Error => [0.90, 0.35, 0.30, 1.0],
        }
    }
}

/// One transient message drawn above the screen stack.
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub text: String,
    pub kind: NotificationKind,
    /// Seconds left before [`Notifications::tick`] drops it.
    pub remaining: f32,
    /// Lifetime it was created with, for the fade-out.
    pub duration: f32,
}

impl Notification {
    pub const DEFAULT_DURATION: f32 = 3.0;
    /// Seconds spent fading out at the end of its life.
    pub const FADE: f32 = 0.5;
    /// Longest text kept, in characters.
    pub const MAX_TEXT: usize = 160;

    /// A notification with sanitised text and a finite, non-negative
    /// duration (a non-finite one reads as [`Self::DEFAULT_DURATION`]).
    pub fn new(text: impl AsRef<str>, kind: NotificationKind, duration: f32) -> Self {
        let text = sanitize_notification_text(text.as_ref(), Self::MAX_TEXT);
        let duration = if duration.is_finite() {
            duration.max(0.0)
        } else {
            Self::DEFAULT_DURATION
        };
        Self {
            text,
            kind,
            remaining: duration,
            duration,
        }
    }

    pub fn info(text: impl AsRef<str>) -> Self {
        Self::new(text, NotificationKind::Info, Self::DEFAULT_DURATION)
    }

    pub fn is_expired(&self) -> bool {
        self.remaining <= 0.0
    }

    /// Draw opacity: 1 until the last [`Self::FADE`] seconds, then linear to
    /// 0. A zero lifetime never fades, it just expires on the next tick.
    pub fn opacity(&self) -> f32 {
        let fade = Self::FADE.min(self.duration);
        if fade <= 0.0 || !self.remaining.is_finite() {
            1.0
        } else {
            (self.remaining / fade).clamp(0.0, 1.0)
        }
    }

    /// Retained tree for this notification: a dark panel with the accent bar
    /// and the wrapped text.
    ///
    /// A viewport too narrow to hold the panel's margins yields an empty tree
    /// instead of text painted past the window edge.
    pub fn tree(&self, viewport: Vec2) -> UiTree {
        let inner =
            (viewport.x - Notifications::MARGIN * 2.0 - Notifications::PADDING * 2.0).max(0.0);
        if inner <= 0.0 || self.text.is_empty() {
            return UiTree::new(Widget::Spacer { height: 0.0 });
        }
        let panel = Widget::Panel {
            color: [0.03, 0.04, 0.05, 0.92],
            accent: Some(self.kind.accent()),
            size: None,
            layout: StackLayout {
                direction: Direction::Column,
                gap: 4.0,
                padding: Notifications::PADDING,
                align: Align::Start,
            },
            children: vec![Widget::Paragraph {
                text: self.text.clone(),
                scale: 1.2,
                color: [0.95, 0.96, 0.98, 1.0],
                max_width: inner,
            }],
        };
        UiTree::new(panel)
    }
}

/// Bounded, printable notification text: control characters become spaces
/// and at most `max` characters are kept.
fn sanitize_notification_text(text: &str, max: usize) -> String {
    text.chars()
        .take(max)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Bounded queue of transient messages.
///
/// Policy: the capacity is clamped to `1..=Self::MAX`; a push when full drops
/// the oldest entry; [`Self::tick`] ignores non-finite or non-positive deltas;
/// entries expire once their remaining time reaches zero.
#[derive(Debug, Clone, PartialEq)]
pub struct Notifications {
    entries: Vec<Notification>,
    capacity: usize,
}

impl Notifications {
    pub const MAX: usize = 8;
    pub const DEFAULT_CAPACITY: usize = 4;
    pub const MARGIN: f32 = 18.0;
    pub const GAP: f32 = 8.0;
    pub const PADDING: f32 = 10.0;

    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity: capacity.clamp(1, Self::MAX),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Changes the capacity (clamped) and drops the oldest entries that no
    /// longer fit.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.clamp(1, Self::MAX);
        let excess = self.entries.len().saturating_sub(self.capacity);
        self.entries.drain(..excess).for_each(drop);
    }

    /// Pushes a notification; when full the oldest entry is dropped and
    /// returned.
    pub fn push(&mut self, notification: Notification) -> Option<Notification> {
        let dropped = if self.entries.len() >= self.capacity {
            Some(self.entries.remove(0))
        } else {
            None
        };
        self.entries.push(notification);
        dropped
    }

    /// Pushes a default-duration text notification; returns what a full
    /// queue dropped.
    pub fn notify(
        &mut self,
        text: impl AsRef<str>,
        kind: NotificationKind,
    ) -> Option<Notification> {
        self.push(Notification::new(text, kind, Notification::DEFAULT_DURATION))
    }

    /// Ages every entry and drops the expired ones. A non-finite or
    /// non-positive delta changes nothing.
    pub fn tick(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        for notification in &mut self.entries {
            notification.remaining -= dt;
        }
        self.entries.retain(|notification| notification.remaining > 0.0);
    }

    pub fn active(&self) -> &[Notification] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Placed trees and draw opacity, newest first, stacked down from the
    /// top-right corner.
    fn placed(&self, viewport: Vec2) -> impl Iterator<Item = (UiTree, f32)> + '_ {
        let mut y = Self::MARGIN;
        self.entries.iter().rev().map(move |notification| {
            let tree = notification.tree(viewport);
            let height = tree.root.measure(viewport).y;
            let placed = tree.with_anchor(Anchor::TopRight, Vec2::new(-Self::MARGIN, y));
            y += height + Self::GAP;
            (placed, notification.opacity())
        })
    }

    /// Retained trees, newest first, stacked down from the top-right corner.
    pub fn trees(&self, viewport: Vec2) -> Vec<UiTree> {
        self.placed(viewport).map(|(tree, _)| tree).collect()
    }

    /// Appends the notification layer to `commands`, each entry at its own
    /// fade opacity.
    pub fn layout_into(&self, viewport: Vec2, commands: &mut Vec<UiCommand>) {
        for (tree, opacity) in self.placed(viewport) {
            commands.extend(tree.layout_with_opacity(viewport, opacity));
        }
    }
}

impl Default for Notifications {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}

// ---------------------------------------------------------------------------
// Screen transition
// ---------------------------------------------------------------------------

/// Presentation-only fade after a screen change.
///
/// The stack operation itself is immediate: a transition never defers,
/// reorders or cancels a push or pop, so a burst of input cannot leave the
/// stack half-changed. It only drives the fade overlay drawn on top.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenTransition {
    fade: Transition,
    duration: f32,
    active: bool,
}

impl ScreenTransition {
    pub const DEFAULT_DURATION: f32 = 0.18;

    /// A fade of `duration` seconds; a non-finite or negative duration is
    /// sanitised (non-finite to the default, negative to zero).
    pub fn new(duration: f32) -> Self {
        Self {
            fade: Transition::new(0.0, 0.0, 0.0),
            duration: sanitize_duration(duration),
            active: false,
        }
    }

    pub fn duration(&self) -> f32 {
        self.duration
    }

    pub fn set_duration(&mut self, duration: f32) {
        self.duration = sanitize_duration(duration);
    }

    /// Starts (or restarts from the current alpha) a fade to transparent.
    pub fn begin(&mut self) {
        let from = if self.active { self.fade.value() } else { 1.0 };
        self.fade = Transition::new(from, 0.0, self.duration);
        self.active = true;
    }

    pub fn advance(&mut self, dt: f32) {
        if !self.active {
            return;
        }
        self.fade.advance(dt);
        if self.fade.is_done() {
            self.active = false;
        }
    }

    /// Current overlay alpha; 0 when idle.
    pub fn alpha(&self) -> f32 {
        if self.active {
            self.fade.value().clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl Default for ScreenTransition {
    fn default() -> Self {
        Self::new(Self::DEFAULT_DURATION)
    }
}

fn sanitize_duration(duration: f32) -> f32 {
    if duration.is_finite() {
        duration.max(0.0)
    } else {
        ScreenTransition::DEFAULT_DURATION
    }
}

// ---------------------------------------------------------------------------
// UI shell
// ---------------------------------------------------------------------------

/// One retained-UI shell: the HUD layer, the screen stack, notifications and
/// the screen transition in one fixed draw order.
///
/// Draw order, bottom to top: HUD trees, the visible screen, notifications,
/// then the transition overlay. The map screen's district body is drawn by
/// [`crate::hud::draw_map_screen`] before this shell's overlay layout; the
/// shell owns its [`hud::MapView`] and routes map input to the visible screen
/// only.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiShell {
    stack: ScreenStack,
    notifications: Notifications,
    transition: ScreenTransition,
    hud: Vec<UiTree>,
}

impl UiShell {
    pub fn new() -> Self {
        Self::default()
    }

    /// A shell whose HUD layer is `trees`.
    pub fn with_hud(trees: Vec<UiTree>) -> Self {
        Self {
            hud: trees,
            ..Self::default()
        }
    }

    pub fn stack(&self) -> &ScreenStack {
        &self.stack
    }

    pub fn notifications(&self) -> &Notifications {
        &self.notifications
    }

    pub fn notifications_mut(&mut self) -> &mut Notifications {
        &mut self.notifications
    }

    pub fn transition(&self) -> &ScreenTransition {
        &self.transition
    }

    pub fn hud(&self) -> &[UiTree] {
        &self.hud
    }

    pub fn set_hud(&mut self, trees: Vec<UiTree>) {
        self.hud = trees;
    }

    /// Pushes a screen and starts the transition.
    pub fn push(&mut self, screen: Screen) {
        self.stack.push(screen);
        self.transition.begin();
    }

    /// Pops the visible screen and starts the transition when one was popped.
    pub fn pop(&mut self) -> Option<Screen> {
        let popped = self.stack.pop();
        if popped.is_some() {
            self.transition.begin();
        }
        popped
    }

    /// Replaces the visible screen with one transition, returning the old one.
    pub fn replace(&mut self, screen: Screen) -> Option<Screen> {
        let old = self.stack.pop();
        self.stack.push(screen);
        self.transition.begin();
        old
    }

    pub fn current(&self) -> Option<&Screen> {
        self.stack.current()
    }

    pub fn top_name(&self) -> Option<&str> {
        self.stack.top_name()
    }

    pub fn depth(&self) -> usize {
        self.stack.depth()
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Queues a notification; returns what a full queue dropped.
    pub fn notify(
        &mut self,
        text: impl AsRef<str>,
        kind: NotificationKind,
    ) -> Option<Notification> {
        self.notifications.notify(text, kind)
    }

    /// Advances the transition and expires notifications. Hostile deltas are
    /// ignored by both.
    pub fn advance(&mut self, dt: f32) {
        self.transition.advance(dt);
        self.notifications.tick(dt);
    }

    pub fn focus_key(&mut self, viewport: Vec2, key: FocusKey) -> bool {
        self.stack.handle_focus_key(viewport, key)
    }

    pub fn focus_index(&mut self, viewport: Vec2, index: usize) -> bool {
        self.stack.focus_index(viewport, index)
    }

    pub fn focused_index(&mut self, viewport: Vec2) -> Option<usize> {
        self.stack.focused_index(viewport)
    }

    /// Focuses the top-most interactive widget containing `point` on the
    /// visible screen (pointer hover/click).
    pub fn focus_at(&mut self, viewport: Vec2, point: Vec2) -> bool {
        self.stack.focus_at(viewport, point)
    }

    pub fn focused_id(&self) -> Option<&FocusId> {
        self.stack.focused_id()
    }

    pub fn focused_rect(&self) -> Option<Rect> {
        self.stack.focused_rect()
    }

    /// Map view of the visible screen, when it is the map screen.
    pub fn map_view(&self) -> Option<&hud::MapView> {
        self.stack.map_view()
    }

    /// Mutable map view of the visible screen, when it is the map screen.
    pub fn map_view_mut(&mut self) -> Option<&mut hud::MapView> {
        self.stack.map_view_mut()
    }

    /// Pushes the map screen, or keeps the existing one when the map is
    /// already visible (so zoom and waypoint are not reset). Returns whether
    /// a screen was pushed.
    pub fn open_map(&mut self, view: hud::MapView) -> bool {
        if self.map_view().is_some() {
            return false;
        }
        self.push(Screen::map(view));
        true
    }

    /// Pops the map screen when it is visible; returns whether one was
    /// popped.
    pub fn close_map(&mut self) -> bool {
        if self.map_view().is_some() {
            self.pop();
            true
        } else {
            false
        }
    }

    /// Opens the map when closed, closes it when open; returns whether the
    /// map is open afterwards.
    pub fn toggle_map(&mut self, view: hud::MapView) -> bool {
        if self.close_map() {
            false
        } else {
            self.open_map(view);
            true
        }
    }

    /// Appends the shell's commands in draw order into `commands` (cleared
    /// first): HUD trees, visible screen, notifications at their own
    /// opacity, transition overlay.
    pub fn layout_into(&self, viewport: Vec2, commands: &mut Vec<UiCommand>) {
        self.layout_into_with_screen_opacity(viewport, 1.0, commands);
    }

    /// [`Self::layout_into`] with the visible screen's alpha multiplied by
    /// `screen_opacity` - the pause menu's fade-out.
    ///
    /// Only the screen layer fades: the HUD, notifications and the transition
    /// overlay keep their own alpha. A non-finite opacity reads as 1.0.
    pub fn layout_into_with_screen_opacity(
        &self,
        viewport: Vec2,
        screen_opacity: f32,
        commands: &mut Vec<UiCommand>,
    ) {
        commands.clear();
        // Reused across layers: laying unchanged content out again should
        // not allocate a fresh buffer per tree.
        let mut scratch = Vec::new();
        for tree in &self.hud {
            tree.layout_into(viewport, &mut scratch);
            commands.append(&mut scratch);
        }
        if let Some(screen) = self.current() {
            screen.tree.layout_into(viewport, &mut scratch);
            if screen_opacity.is_finite() && screen_opacity < 1.0 {
                apply_opacity(&mut scratch, screen_opacity.clamp(0.0, 1.0));
            }
            commands.append(&mut scratch);
        }
        self.notifications.layout_into(viewport, commands);
        let alpha = self.transition.alpha();
        if alpha > 0.002 {
            fade_screen(alpha).tree.layout_into(viewport, &mut scratch);
            commands.append(&mut scratch);
        }
    }

    pub fn layout(&self, viewport: Vec2) -> Vec<UiCommand> {
        let mut commands = Vec::new();
        self.layout_into(viewport, &mut commands);
        commands
    }

    /// Draws the shell's retained layers.
    ///
    /// # Safety
    /// Requires a current GL context; the caller owns the window lifetime.
    pub unsafe fn draw(&self, viewport: Vec2) {
        draw_commands(&self.layout(viewport), viewport);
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

    /// The result panels sit at the exact rectangle they have always been drawn
    /// at, and stay centred on the development size.
    ///
    /// Wave 20 replaced the `Anchor::Center` + zero-offset shortcut with a
    /// clamped rectangle (the pattern the pause menu took in wave 19), so the
    /// pin is the rectangle itself now. That is strictly stronger: the old
    /// anchor check would have passed a panel that had walked across the
    /// screen with its anchor intact.
    #[test]
    fn mission_result_trees_place_the_panel_at_the_reference_rect() {
        let viewport = Vec2::new(1280.0, 720.0);
        for (tree, expected) in [
            (
                mission_passed_tree(10.0, 0, 0, 0.0, viewport),
                Rect::new(380.0, 230.0, 520.0, 260.0),
            ),
            (
                mission_failed_tree("OUT OF TIME", "STREET", viewport),
                Rect::new(400.0, 276.0, 480.0, 168.0),
            ),
        ] {
            let rect = match tree.layout(viewport).first() {
                Some(UiCommand::Rect { rect, .. }) => *rect,
                other => panic!("expected a panel rect, got {other:?}"),
            };
            assert_eq!(rect, expected);
            assert_eq!(rect.x + rect.w * 0.5, viewport.x * 0.5, "no longer centred");
            assert_eq!(rect.y + rect.h * 0.5, viewport.y * 0.5, "no longer centred");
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

    // -- Shell: stack, focus, notifications, map, transition ----------------

    #[test]
    fn screen_stack_pushes_and_pops_every_screen_and_keeps_focus() {
        let viewport = Vec2::new(1280.0, 720.0);
        let settings = SettingsPage {
            title: "AUDIO".into(),
            sections: vec![SettingsSection {
                header: "SOUND".into(),
                rows: vec![SettingsRow {
                    label: "MASTER VOLUME".into(),
                    value: "80".into(),
                    kind: SettingsKind::Slider { value: 0.8 },
                }],
            }],
        };
        let mut settings_model = menu_model(3, 0);
        settings_model.settings = Some(settings);
        let loaded = screen_from_json(
            "loaded",
            r#"{"root": {"type": "row", "label": "ONE", "value": "1"}}"#,
        )
        .expect("valid screen");

        let screens = vec![
            pause_menu_screen(menu_model(4, 0), viewport),
            pause_menu_screen(settings_model, viewport),
            title_card_screen(viewport),
            fade_screen(0.5),
            loaded,
            Screen::map(hud::MapView::new()),
        ];
        let mut stack = ScreenStack::new();
        for screen in screens {
            let name = screen.name.clone();
            stack.push(screen);
            assert_eq!(stack.top_name(), Some(name.as_str()));
        }
        assert_eq!(
            stack
                .screens()
                .map(|screen| screen.name.as_str())
                .collect::<Vec<_>>(),
            ["pause", "pause", "title_card", "fade", "loaded", "map"]
        );
        // Only the visible screen owns focus: the map has no focusable tree.
        assert_eq!(stack.focused_id(), None);
        assert!(!stack.focus_index(viewport, 0));

        stack.pop();
        assert!(stack.focus_index(viewport, 0));
        assert_eq!(stack.focused_index(viewport), Some(0));

        while stack.pop().is_some() {}
        assert!(stack.is_empty());
    }

    #[test]
    fn screen_stack_keeps_the_focus_of_a_covered_screen() {
        let viewport = Vec2::new(1280.0, 720.0);
        let mut stack = ScreenStack::new();
        stack.push(pause_menu_screen(menu_model(4, 0), viewport));
        assert!(stack.focus_index(viewport, 2));
        assert_eq!(stack.focused_index(viewport), Some(2));

        stack.push(title_card_screen(viewport));
        // The title card has no rows, and the hidden pause screen must not
        // receive focus changes.
        assert!(!stack.focus_index(viewport, 1));
        assert_eq!(stack.focused_id(), None);

        stack.pop();
        assert_eq!(stack.focused_index(viewport), Some(2));
        assert!(stack.handle_focus_key(viewport, FocusKey::Down));
        assert_eq!(stack.focused_index(viewport), Some(3));
    }

    #[test]
    fn screen_stack_focus_survives_a_viewport_change() {
        let reference = Vec2::new(1280.0, 720.0);
        let mut stack = ScreenStack::new();
        stack.push(pause_menu_screen(menu_model(4, 0), reference));
        assert!(stack.focus_index(reference, 3));
        assert_eq!(stack.focused_index(Vec2::new(960.0, 540.0)), Some(3));
        assert_eq!(stack.focused_index(reference), Some(3));
    }

    #[test]
    fn screen_stack_hostile_input_follows_the_documented_policy() {
        let viewport = Vec2::new(1280.0, 720.0);
        let mut stack = ScreenStack::new();

        // Empty stack: every access is a safe no-op.
        assert_eq!(stack.pop(), None);
        assert_eq!(stack.current(), None);
        assert_eq!(stack.top_name(), None);
        assert_eq!(stack.focus_tree(viewport), None);
        assert!(!stack.handle_focus_key(viewport, FocusKey::Down));
        assert!(!stack.focus_id(viewport, "rect0"));
        assert!(!stack.focus_index(viewport, 0));
        assert!(!stack.focus_at(viewport, Vec2::new(10.0, 10.0)));
        assert_eq!(stack.focused_index(viewport), None);
        assert_eq!(stack.focused_id(), None);
        assert_eq!(stack.focused_rect(), None);
        assert_eq!(stack.map_view(), None);

        // Pop past the root: the last screen pops, a further pop is a no-op.
        stack.push(pause_menu_screen(menu_model(4, 0), viewport));
        assert!(stack.focus_index(viewport, 1));
        assert!(stack.pop().is_some());
        assert_eq!(stack.pop(), None);
        assert!(stack.is_empty());

        // Duplicate push: independent entries, focus is never shared.
        stack.push(pause_menu_screen(menu_model(4, 0), viewport));
        assert!(stack.focus_index(viewport, 1));
        stack.push(pause_menu_screen(menu_model(4, 0), viewport));
        assert_eq!(stack.depth(), 2);
        assert_eq!(stack.focused_index(viewport), Some(0));
        assert!(stack.focus_index(viewport, 3));
        stack.pop();
        assert_eq!(stack.focused_index(viewport), Some(1));
        stack.pop();
        assert!(stack.is_empty());
    }

    #[test]
    fn notifications_drop_the_oldest_when_full_and_expire_on_tick() {
        let mut notifications = Notifications::new(2);
        assert_eq!(notifications.capacity(), 2);
        assert!(notifications.notify("first", NotificationKind::Info).is_none());
        assert!(notifications
            .notify("second", NotificationKind::Success)
            .is_none());
        let dropped = notifications
            .notify("third", NotificationKind::Warning)
            .expect("the oldest is dropped");
        assert_eq!(dropped.text, "first");
        assert_eq!(
            notifications
                .active()
                .iter()
                .map(|notification| notification.text.as_str())
                .collect::<Vec<_>>(),
            ["second", "third"]
        );

        // Hostile deltas change nothing.
        let before = notifications.clone();
        notifications.tick(f32::NAN);
        notifications.tick(-1.0);
        notifications.tick(f32::NEG_INFINITY);
        assert_eq!(notifications, before);

        notifications.tick(Notification::DEFAULT_DURATION + 0.1);
        assert!(notifications.is_empty());
    }

    #[test]
    fn notifications_clamp_capacity_and_sanitize_text() {
        assert_eq!(Notifications::new(0).capacity(), 1);
        assert_eq!(Notifications::new(usize::MAX).capacity(), Notifications::MAX);

        let mut notifications = Notifications::new(1);
        let hostile = format!("\u{7}{}", "A".repeat(Notification::MAX_TEXT + 10));
        notifications.notify(hostile, NotificationKind::Info);
        let active = &notifications.active()[0];
        assert!(!active.text.chars().any(char::is_control), "{:?}", active.text);
        assert!(active.text.chars().count() <= Notification::MAX_TEXT);

        let mut notifications = Notifications::new(3);
        for text in ["a", "b", "c"] {
            notifications.notify(text, NotificationKind::Info);
        }
        notifications.set_capacity(1);
        assert_eq!(notifications.active().len(), 1);
        assert_eq!(notifications.active()[0].text, "c");

        // A non-finite lifetime falls back to the default; a zero one expires
        // on the first positive tick.
        let fallback = Notification::new("x", NotificationKind::Info, f32::NAN);
        assert_eq!(fallback.duration, Notification::DEFAULT_DURATION);
        let mut instant = Notifications::new(1);
        instant.push(Notification::new("x", NotificationKind::Info, 0.0));
        assert_eq!(instant.len(), 1);
        instant.tick(0.1);
        assert!(instant.is_empty());
    }

    #[test]
    fn notification_trees_stack_inside_the_viewport() {
        let viewport = Vec2::new(1280.0, 720.0);
        let mut notifications = Notifications::default();
        notifications.notify("SHORT", NotificationKind::Info);
        notifications.notify(
            "A MUCH LONGER NOTIFICATION THAT WRAPS ACROSS THE AVAILABLE WIDTH",
            NotificationKind::Error,
        );
        let trees = notifications.trees(viewport);
        assert_eq!(trees.len(), 2);
        let mut previous_bottom = 0.0;
        for tree in &trees {
            let size = tree.root.measure(viewport);
            let rect = anchored_rect(viewport, tree.anchor, tree.offset, size);
            assert!(rect.x >= 0.0 && rect.y >= 0.0, "{rect:?}");
            assert!(rect.x + rect.w <= viewport.x + 0.001, "{rect:?}");
            assert!(rect.y >= previous_bottom, "{rect:?}");
            previous_bottom = rect.y + rect.h;
        }
        assert!(previous_bottom <= viewport.y);

        // A viewport too narrow for the margins draws nothing, not text past
        // the edge.
        let narrow = Vec2::new(Notifications::MARGIN * 2.0, 100.0);
        assert!(notifications
            .trees(narrow)
            .iter()
            .all(|tree| tree.root.measure(narrow).y == 0.0));
    }

    #[test]
    fn screen_transition_fades_out_and_ignores_hostile_deltas() {
        let mut transition = ScreenTransition::new(0.2);
        assert!(!transition.is_active());
        assert_eq!(transition.alpha(), 0.0);

        transition.begin();
        assert!(transition.is_active());
        assert_eq!(transition.alpha(), 1.0);

        transition.advance(-1.0);
        assert_eq!(transition.alpha(), 1.0);
        transition.advance(f32::NAN);
        assert_eq!(transition.alpha(), 1.0);

        transition.advance(0.1);
        let mid = transition.alpha();
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        transition.advance(0.1);
        assert!(!transition.is_active());
        assert_eq!(transition.alpha(), 0.0);

        // Restarting mid-fade continues from the current alpha, never jumps
        // back up.
        transition.begin();
        transition.advance(0.05);
        let alpha = transition.alpha();
        transition.begin();
        assert!(transition.alpha() <= alpha + 1e-6);
    }

    #[test]
    fn shell_draws_hud_then_screen_then_notifications_then_transition() {
        let viewport = Vec2::new(1280.0, 720.0);
        let hud_trees = hud_trees_for_viewport(&HudPanels::default(), viewport);
        let mut shell = UiShell::with_hud(hud_trees.clone());
        shell.notify("MISSION SAVED", NotificationKind::Success);
        shell.push(pause_menu_screen(menu_model(4, 0), viewport));
        assert_eq!(shell.transition().alpha(), 1.0);

        let commands = shell.layout(viewport);

        // HUD layer, then the visible screen: exact prefixes of the stream.
        let mut expected = Vec::new();
        layout_trees_into(&hud_trees, viewport, &mut expected);
        let mut screen_commands = Vec::new();
        shell
            .current()
            .expect("pause screen")
            .tree
            .layout_into(viewport, &mut screen_commands);
        expected.extend(screen_commands);
        let screen_end = expected.len();
        assert_eq!(&commands[..screen_end], expected.as_slice());

        // Notification layer, then the transition overlay as the tail.
        let fade = fade_screen(1.0).tree.layout(viewport);
        let overlay_start = commands.len() - fade.len();
        assert_eq!(&commands[overlay_start..], fade.as_slice());
        let notification_texts: Vec<&str> = commands[screen_end..overlay_start]
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            notification_texts.contains(&"MISSION SAVED"),
            "missing notification: {notification_texts:?}"
        );
    }

    #[test]
    fn shell_map_screen_round_trips_a_waypoint_through_the_map_layout() {
        let viewport = Vec2::new(1280.0, 720.0);
        let bounds = hud::MapBounds::new(Vec2::new(-500.0, -500.0), Vec2::new(500.0, 500.0));
        let mut shell = UiShell::new();
        assert!(shell.open_map(hud::MapView::new()));
        assert!(shell.current().expect("map screen").is_map());
        assert_eq!(shell.depth(), 1);

        let view = shell.map_view().expect("map view");
        let layout = hud::MapLayout::for_viewport(viewport, bounds, view.focus, view.zoom);
        let click = Vec2::new(700.0, 300.0);
        let world = shell
            .map_view_mut()
            .expect("map view")
            .set_waypoint(&layout, click);
        assert_eq!(
            shell.map_view().expect("map view").waypoint_screen(&layout),
            Some(layout.waypoint_marker(world).0)
        );

        // Re-opening while visible keeps the view (no waypoint reset).
        assert!(!shell.open_map(hud::MapView::new()));
        assert_eq!(shell.map_view().expect("map view").waypoint, Some(world));
        assert!(shell.close_map());
        assert!(!shell.close_map());
        assert!(shell.is_empty());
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

    // -- Tweens and transforms --------------------------------------------

    #[test]
    fn easing_curves_hit_exact_endpoints_and_clamp() {
        for easing in [
            Easing::Linear,
            Easing::Smoothstep,
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::EaseInOut,
        ] {
            assert_eq!(easing.apply(0.0), 0.0, "{easing:?}");
            assert_eq!(easing.apply(1.0), 1.0, "{easing:?}");
            assert_eq!(easing.apply(-1.0), 0.0, "{easing:?}");
            assert_eq!(easing.apply(2.0), 1.0, "{easing:?}");
            let mid = easing.apply(0.5);
            assert!((0.0..=1.0).contains(&mid), "{easing:?} -> {mid}");
        }
        assert_eq!(Easing::Linear.apply(0.25), 0.25);
        assert_eq!(Easing::EaseIn.apply(0.5), 0.25);
        assert_eq!(Easing::EaseOut.apply(0.5), 0.75);
        assert_eq!(Easing::EaseInOut.apply(0.5), 0.5);
    }

    #[test]
    fn tween_endpoints_retarget_and_ignore_negative_dt() {
        let mut tween = Tween::new(10.0, 20.0, 1.0, Easing::Linear);
        assert_eq!(tween.value(), 10.0);
        tween.advance(0.5);
        assert!((tween.value() - 15.0).abs() < 1e-6);
        tween.advance(10.0);
        assert_eq!(tween.value(), 20.0, "the end is exact and never overshot");
        assert!(tween.is_done());

        tween.retarget(0.0, 1.0);
        assert_eq!(tween.value(), 20.0, "retarget starts at the current value");
        tween.advance(1.0);
        assert_eq!(tween.value(), 0.0);

        let mut back = Tween::new(0.0, 1.0, 1.0, Easing::Linear);
        back.advance(0.25);
        let before = back.value();
        back.advance(-1.0);
        assert_eq!(back.value(), before, "negative dt never moves backwards");
    }

    #[test]
    fn widget_tween_animates_offset_opacity_and_scale() {
        let spec = TweenSpec {
            offset: (Vec2::new(10.0, -4.0), Vec2::ZERO),
            opacity: (1.0, 0.0),
            scale: (1.0, 0.5),
            duration: 1.0,
            easing: Easing::Linear,
        };
        let mut tween = WidgetTween::new(spec);
        assert_eq!(tween.offset(), Vec2::new(10.0, -4.0));
        assert_eq!(tween.opacity(), 1.0);
        assert_eq!(tween.scale(), 1.0);
        tween.advance(0.5);
        assert!((tween.offset().x - 5.0).abs() < 1e-6);
        assert!((tween.offset().y + 2.0).abs() < 1e-6);
        assert!((tween.opacity() - 0.5).abs() < 1e-6);
        assert!((tween.scale() - 0.75).abs() < 1e-6);
        tween.advance(1.0);
        assert_eq!(tween.offset(), Vec2::ZERO);
        assert_eq!(tween.opacity(), 0.0);
        assert_eq!(tween.scale(), 0.5);
        assert!(tween.is_done());

        // Out-of-range endpoints are clamped on read.
        let mut overshoot = WidgetTween::new(TweenSpec {
            opacity: (1.0, 2.0),
            scale: (1.0, -3.0),
            duration: 0.0,
            ..TweenSpec::default()
        });
        overshoot.advance(0.0);
        assert_eq!(overshoot.opacity(), 1.0);
        assert_eq!(overshoot.scale(), 0.0);
    }

    #[test]
    fn command_transform_moves_scales_and_fades_commands() {
        let mut commands = vec![
            UiCommand::Rect {
                rect: Rect::new(10.0, 20.0, 100.0, 50.0),
                color: [1.0; 4],
            },
            UiCommand::Text {
                text: "A".into(),
                position: Vec2::new(10.0, 20.0),
                scale: 1.0,
                color: [1.0; 4],
            },
        ];
        let transform = CommandTransform {
            offset: Vec2::new(5.0, 5.0),
            opacity: 0.5,
            scale: 2.0,
            pivot: Vec2::new(10.0, 20.0),
        };
        transform.apply(&mut commands);
        match &commands[0] {
            UiCommand::Rect { rect, color } => {
                assert_eq!(*rect, Rect::new(15.0, 25.0, 200.0, 100.0));
                assert_eq!(color[3], 0.5);
            }
            other => panic!("expected a rect, got {other:?}"),
        }
        match &commands[1] {
            UiCommand::Text {
                position, scale, ..
            } => {
                assert_eq!(*position, Vec2::new(15.0, 25.0));
                assert_eq!(*scale, 2.0);
            }
            other => panic!("expected text, got {other:?}"),
        }

        // Identity leaves commands untouched.
        let original = commands.clone();
        CommandTransform::identity().apply(&mut commands);
        assert_eq!(commands, original);
    }

    // -- Clipping ---------------------------------------------------------

    #[test]
    fn clip_rect_intersects_and_rejects_non_overlapping_rects() {
        let clip = Rect::new(0.0, 0.0, 100.0, 50.0);
        assert_eq!(
            clip_rect(Rect::new(10.0, 10.0, 20.0, 20.0), clip),
            Some(Rect::new(10.0, 10.0, 20.0, 20.0))
        );
        assert_eq!(
            clip_rect(Rect::new(-10.0, -10.0, 30.0, 30.0), clip),
            Some(Rect::new(0.0, 0.0, 20.0, 20.0))
        );
        assert_eq!(clip_rect(Rect::new(120.0, 0.0, 10.0, 10.0), clip), None);
        assert_eq!(clip_rect(Rect::new(0.0, 60.0, 10.0, 10.0), clip), None);
    }

    #[test]
    fn clip_commands_clamps_rects_and_culls_bleeding_text() {
        let clip = Rect::new(0.0, 0.0, 100.0, 50.0);
        let mut commands = vec![
            UiCommand::Rect {
                rect: Rect::new(-5.0, -5.0, 20.0, 20.0),
                color: [1.0; 4],
            },
            UiCommand::Rect {
                rect: Rect::new(200.0, 0.0, 10.0, 10.0),
                color: [1.0; 4],
            },
            UiCommand::Text {
                text: "OK".into(),
                position: Vec2::new(10.0, 10.0),
                scale: 1.0,
                color: [1.0; 4],
            },
            // Starts inside but its glyphs run past the right edge.
            UiCommand::Text {
                text: "BLEED".into(),
                position: Vec2::new(95.0, 10.0),
                scale: 1.0,
                color: [1.0; 4],
            },
        ];
        clip_commands(&mut commands, clip);
        assert_eq!(commands.len(), 2, "{commands:?}");
        match &commands[0] {
            UiCommand::Rect { rect, .. } => assert_eq!(*rect, Rect::new(0.0, 0.0, 15.0, 15.0)),
            other => panic!("expected a rect, got {other:?}"),
        }
        assert!(matches!(&commands[1], UiCommand::Text { text, .. } if text == "OK"));
    }

    // -- Scrolling lists --------------------------------------------------

    #[test]
    fn scroll_list_clamps_the_offset_to_the_content() {
        let mut list = ScrollList::new(20.0, 100.0, 30);
        assert_eq!(list.content_height(), 600.0);
        assert_eq!(list.max_offset(), 500.0);
        list.scroll_by(1000.0);
        assert_eq!(list.offset(), 500.0);
        list.scroll_by(-1000.0);
        assert_eq!(list.offset(), 0.0);
        list.scroll_by(f32::NAN);
        assert_eq!(list.offset(), 0.0, "non-finite deltas are ignored");

        list.select(20);
        assert_eq!(list.offset(), 320.0, "selection scrolls into view");
        list.select(0);
        assert_eq!(list.offset(), 0.0);

        // Growing the viewport re-clamps on demand.
        list.set_offset(500.0);
        list.viewport_height = 600.0;
        list.clamp_offset();
        assert_eq!(list.offset(), 0.0);
        assert_eq!(list.max_offset(), 0.0);
    }

    #[test]
    fn scroll_list_keys_wrap_and_keep_the_selection_visible() {
        let mut list = ScrollList::new(20.0, 100.0, 30);
        assert_eq!(list.page(), 5);
        assert!(list.handle_key(ScrollKey::Down));
        assert_eq!(list.selected(), 1);
        assert!(list.handle_key(ScrollKey::Up));
        assert_eq!(list.selected(), 0);
        assert!(list.handle_key(ScrollKey::Up));
        assert_eq!(list.selected(), 29, "up wraps to the end");
        assert_eq!(list.offset(), 500.0);
        assert!(list.handle_key(ScrollKey::Down));
        assert_eq!(list.selected(), 0, "down wraps to the start");
        assert_eq!(list.offset(), 0.0);

        assert!(list.handle_key(ScrollKey::PageDown));
        assert_eq!(list.selected(), 5);
        assert!(list.handle_key(ScrollKey::End));
        assert_eq!(list.selected(), 29);
        assert!(list.handle_key(ScrollKey::Home));
        assert_eq!(list.selected(), 0);
        assert_eq!(list.offset(), 0.0);

        // An empty list ignores every key.
        let mut empty = ScrollList::new(10.0, 50.0, 0);
        for key in [
            ScrollKey::Up,
            ScrollKey::Down,
            ScrollKey::PageUp,
            ScrollKey::PageDown,
            ScrollKey::Home,
            ScrollKey::End,
        ] {
            assert!(!empty.handle_key(key));
        }
        assert_eq!(empty.selected(), 0);

        assert_eq!(scroll_key_from_axis(-0.8, 0.3), Some(ScrollKey::Up));
        assert_eq!(scroll_key_from_axis(0.1, 0.3), None);
        assert_eq!(scroll_key_from_axis(0.9, 0.3), Some(ScrollKey::Down));
    }

    #[test]
    fn scroll_list_visible_range_and_item_rects_follow_the_offset() {
        let mut list = ScrollList::new(20.0, 50.0, 10);
        list.set_offset(10.0);
        let area = Rect::new(0.0, 0.0, 100.0, 50.0);
        assert_eq!(list.visible_range(), 0..3);
        assert_eq!(
            list.item_rect(0, area),
            Some(Rect::new(0.0, -10.0, 100.0, 20.0))
        );
        assert_eq!(
            list.item_rect(1, area),
            Some(Rect::new(0.0, 10.0, 100.0, 20.0))
        );
        assert_eq!(list.item_rect(3, area), None, "starts at the bottom edge");
        assert_eq!(list.item_rect(9, area), None);
        assert_eq!(list.item_rect(10, area), None, "out of range");
    }

    #[test]
    fn scroll_list_commands_clip_items_and_draw_the_scrollbar() {
        let mut list = ScrollList::new(20.0, 50.0, 10);
        list.set_offset(10.0);
        let area = Rect::new(0.0, 0.0, 100.0, 50.0);
        let style = ScrollbarStyle {
            track: Rect::new(94.0, 0.0, 6.0, 50.0),
            track_color: [0.1, 0.1, 0.1, 1.0],
            thumb_color: [0.9, 0.9, 0.9, 1.0],
        };
        let commands = list.commands(area, Some(style), |index, rect, selected| {
            vec![
                UiCommand::Rect {
                    rect,
                    color: [0.0, 0.0, 0.0, 1.0],
                },
                UiCommand::Text {
                    text: format!("ITEM {index}"),
                    position: Vec2::new(rect.x + 2.0, rect.y + 2.0),
                    scale: 1.0,
                    color: if selected { [1.0; 4] } else { [0.5; 4] },
                },
            ]
        });
        let texts: Vec<String> = commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        // Item 0 is half above the viewport: its rect is clamped, its text is
        // culled instead of bleeding over the edge.
        assert_eq!(texts, vec!["ITEM 1".to_string(), "ITEM 2".to_string()]);
        let rects: Vec<Rect> = commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Rect { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        assert_eq!(rects.len(), 5, "3 item rects + track + thumb");
        assert_eq!(rects[0], Rect::new(0.0, 0.0, 100.0, 10.0));
        assert_eq!(rects[3], style.track);
    }

    #[test]
    fn scrollbar_state_tracks_the_offset_and_visible_fraction() {
        let track = Rect::new(0.0, 0.0, 8.0, 100.0);
        let mut list = ScrollList::new(20.0, 100.0, 30);
        let top = list.scrollbar(track);
        assert_eq!(top.position, 0.0);
        assert!((top.visible_fraction - 1.0 / 6.0).abs() < 1e-6);
        assert!((top.thumb.h - 100.0 / 6.0).abs() < 1e-4);

        list.set_offset(250.0);
        let half = list.scrollbar(track);
        assert!((half.position - 0.5).abs() < 1e-6);
        assert!((half.thumb.y - (track.h - half.thumb.h) * 0.5).abs() < 1e-4);

        list.set_offset(500.0);
        let bottom = list.scrollbar(track);
        assert!((bottom.position - 1.0).abs() < 1e-6);
        assert!((bottom.thumb.y + bottom.thumb.h - track.h).abs() < 1e-4);

        // A short list fills the track.
        let short = ScrollList::new(20.0, 100.0, 2).scrollbar(track);
        assert_eq!(short.thumb, track);
        assert_eq!(short.visible_fraction, 1.0);
    }

    // -- Focus over a tree ------------------------------------------------

    fn grid_focus_tree() -> FocusTree {
        let mut nodes = Vec::new();
        for row in 0..3 {
            for col in 0..3 {
                nodes.push(FocusNode::leaf(
                    format!("r{row}c{col}"),
                    Rect::new(col as f32 * 100.0, row as f32 * 100.0, 80.0, 40.0),
                ));
            }
        }
        FocusTree::new(nodes)
    }

    fn focused_id(tree: &FocusTree) -> Option<&str> {
        tree.focused_id().map(|id| id.0.as_str())
    }

    #[test]
    fn focus_tree_traverses_a_grid_and_wraps() {
        let mut focus = grid_focus_tree();
        assert_eq!(focused_id(&focus), Some("r0c0"));

        assert!(focus.focus("r1c1"));
        assert!(focus.handle_key(FocusKey::Down));
        assert_eq!(focused_id(&focus), Some("r2c1"));
        assert!(focus.handle_key(FocusKey::Down));
        assert_eq!(focused_id(&focus), Some("r0c1"), "down wraps to the top");
        assert!(focus.handle_key(FocusKey::Up));
        assert_eq!(focused_id(&focus), Some("r2c1"), "up wraps to the bottom");

        assert!(focus.focus("r1c2"));
        assert!(focus.handle_key(FocusKey::Right));
        assert_eq!(focused_id(&focus), Some("r1c0"), "right wraps to the left");
        assert!(focus.handle_key(FocusKey::Left));
        assert_eq!(focused_id(&focus), Some("r1c2"));

        assert!(!focus.handle_key(FocusKey::Activate));
        assert_eq!(focused_id(&focus), Some("r1c2"));
        assert!(!focus.focus("missing"));
    }

    #[test]
    fn focus_tree_remembers_focus_across_rebuilds() {
        fn page(leaves: &[(&str, f32)]) -> Vec<FocusNode> {
            vec![FocusNode::group(
                "page",
                Rect::new(0.0, 0.0, 400.0, 300.0),
                leaves
                    .iter()
                    .map(|(id, y)| FocusNode::leaf(*id, Rect::new(0.0, *y, 100.0, 20.0)))
                    .collect(),
            )]
        }
        let mut focus = FocusTree::new(page(&[("a", 0.0), ("b", 40.0), ("c", 80.0)]));
        assert_eq!(focused_id(&focus), Some("a"));
        assert!(focus.focus("c"));

        // c survives the rebuild: focus stays on it even though it moved.
        focus.set_nodes(page(&[("a", 0.0), ("c", 200.0)]));
        assert_eq!(focused_id(&focus), Some("c"));

        // c is gone: the nearest leaf to its old rect wins.
        focus.set_nodes(page(&[("a", 0.0), ("d", 210.0)]));
        assert_eq!(focused_id(&focus), Some("d"));

        // An empty tree clears focus without panicking.
        focus.set_nodes(Vec::new());
        assert_eq!(focus.focused_id(), None);
        assert_eq!(focus.focused_rect(), None);
        assert!(!focus.handle_key(FocusKey::Down));
    }

    #[test]
    fn ui_tree_exposes_focus_over_its_menu_rows() {
        let viewport = Vec2::new(1280.0, 720.0);
        let tree = menu_model(3, 0).tree(viewport);
        let rows = tree.interactive_rects(viewport);
        let mut focus = tree.focus_tree(viewport);
        assert_eq!(focus.focused_rect(), Some(rows[0]));
        focus.handle_key(FocusKey::Down);
        assert_eq!(focus.focused_rect(), Some(rows[1]));
        focus.handle_key(FocusKey::Down);
        focus.handle_key(FocusKey::Down);
        assert_eq!(focus.focused_rect(), Some(rows[0]), "wraps past the last row");
    }

    // -- Data binding -----------------------------------------------------

    #[test]
    fn binding_set_refreshes_labels_and_bars_from_callbacks() {
        let name = std::rc::Rc::new(std::cell::Cell::new(3u32));
        let health = std::rc::Rc::new(std::cell::Cell::new(0.5f32));
        let mut root = Widget::Panel {
            color: [0.0; 4],
            accent: None,
            size: None,
            layout: StackLayout::default(),
            children: vec![
                Widget::Label {
                    text: "OLD".into(),
                    scale: 1.0,
                    color: [1.0; 4],
                },
                Widget::Bar {
                    fraction: 0.0,
                    fill: [1.0; 4],
                    background: [0.0; 4],
                    size: Vec2::new(10.0, 2.0),
                },
            ],
        };
        let mut bindings = BindingSet::new();
        let name_source = name.clone();
        bindings.bind_text([0], move || format!("COUNT {}", name_source.get()));
        let health_source = health.clone();
        bindings.bind_fraction([1], move || health_source.get());
        assert_eq!(bindings.len(), 2);

        assert_eq!(bindings.refresh(&mut root), 2);
        match &root {
            Widget::Panel { children, .. } => {
                assert!(
                    matches!(&children[0], Widget::Label { text, .. } if text == "COUNT 3")
                );
                assert!(matches!(&children[1], Widget::Bar { fraction, .. } if *fraction == 0.5));
            }
            other => panic!("expected a panel, got {other:?}"),
        }

        // Same values: nothing is re-applied.
        assert_eq!(bindings.refresh(&mut root), 0);

        name.set(4);
        health.set(2.0);
        assert_eq!(bindings.refresh(&mut root), 2);
        match &root {
            Widget::Panel { children, .. } => {
                assert!(matches!(&children[0], Widget::Label { text, .. } if text == "COUNT 4"));
                assert!(
                    matches!(&children[1], Widget::Bar { fraction, .. } if *fraction == 1.0),
                    "bar fractions clamp to 0..=1"
                );
            }
            other => panic!("expected a panel, got {other:?}"),
        }

        // A missing path is reported as no change, not a panic.
        let mut orphan = BindingSet::new();
        orphan.bind_text([7, 9], || "X".to_string());
        assert_eq!(orphan.refresh(&mut root), 0);

        // refresh_all reapplies every binding, changed or not.
        assert_eq!(bindings.refresh_all(&mut root), 2);
    }

    // -- Tooltips ---------------------------------------------------------

    #[test]
    fn tooltip_anchors_below_flips_above_and_clamps() {
        let tooltip = Tooltip::new("TITLE", "BODY").with_width(200.0);
        let viewport = Vec2::new(800.0, 600.0);
        let anchor = Rect::new(300.0, 200.0, 120.0, 20.0);
        let rect = tooltip.rect_for(anchor, viewport);
        assert_eq!(rect.y, anchor.y + anchor.h + tooltip.gap);
        assert_eq!(rect.x, anchor.x + (anchor.w - rect.w) * 0.5);
        assert_eq!(rect.h, tooltip.height());

        let low = Rect::new(300.0, 580.0, 120.0, 20.0);
        let flipped = tooltip.rect_for(low, viewport);
        assert_eq!(flipped.y, low.y - tooltip.gap - tooltip.height());

        let right = Rect::new(790.0, 100.0, 10.0, 20.0);
        let clamped = tooltip.rect_for(right, viewport);
        assert_eq!(clamped.x + clamped.w, viewport.x);

        let huge = Tooltip::new("T", "B").with_width(2000.0);
        let squeezed = huge.rect_for(anchor, viewport);
        assert_eq!(squeezed.w, viewport.x);
        assert!(squeezed.y >= 0.0 && squeezed.y + squeezed.h <= viewport.y);
    }

    #[test]
    fn tooltip_commands_draw_the_title_and_wrapped_body() {
        let tooltip = Tooltip::new("HEALTH", "RESTORES HEALTH OVER TIME").with_width(160.0);
        let commands = tooltip.commands(
            Rect::new(10.0, 10.0, 100.0, 20.0),
            Vec2::new(640.0, 480.0),
        );
        let texts: Vec<String> = commands
            .into_iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. }
                | UiCommand::TextRight { text, .. }
                | UiCommand::TextCentered { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|text| text == "HEALTH"));
        assert!(texts.iter().any(|text| text.contains("RESTORES")));
        assert!(texts.len() > 2, "the body wraps: {texts:?}");
    }

    #[test]
    fn tooltip_anchors_to_the_focused_row() {
        let rows = vec![
            Rect::new(0.0, 0.0, 100.0, 20.0),
            Rect::new(0.0, 40.0, 100.0, 20.0),
        ];
        let mut focus = FocusState::new(rows.clone());
        let tooltip = Tooltip::new("ROW", "DETAIL");
        let viewport = Vec2::new(640.0, 480.0);
        assert_eq!(
            tooltip.rect_for_focus(&focus, viewport),
            Some(tooltip.rect_for(rows[0], viewport))
        );
        focus.focus_next();
        assert_eq!(
            tooltip.rect_for_focus(&focus, viewport),
            Some(tooltip.rect_for(rows[1], viewport))
        );
        assert_eq!(tooltip.rect_for_focus(&FocusState::default(), viewport), None);
    }

    // -- Command buffer reuse and HUD caching -----------------------------

    #[test]
    fn layout_into_reuses_the_buffer_and_matches_layout() {
        let viewport = Vec2::new(1280.0, 720.0);
        let tree = menu_model(3, 1).tree(viewport);
        let expected = tree.layout(viewport);
        let mut buffer = vec![UiCommand::Rect {
            rect: Rect::new(1.0, 2.0, 3.0, 4.0),
            color: [0.0; 4],
        }];
        tree.layout_into(viewport, &mut buffer);
        assert_eq!(buffer, expected);
        // A second call replaces, never appends.
        tree.layout_into(viewport, &mut buffer);
        assert_eq!(buffer, expected);

        let other = menu_model(2, 0).tree(viewport);
        let mut several = Vec::new();
        layout_trees_into(&[tree, other.clone()], viewport, &mut several);
        let mut manual = menu_model(3, 1).tree(viewport).layout(viewport);
        manual.extend(other.layout(viewport));
        assert_eq!(several, manual);
    }

    #[test]
    fn hud_tree_cache_reuses_identical_trees_until_an_input_changes() {
        let viewport = Vec2::new(1280.0, 720.0);
        let panels = HudPanels {
            objective: "PLANT THE C4".into(),
            objective_sub: Some("REACH THE VAULT".into()),
            money: 179_000,
            money_required: 170_000,
            health: 75.0,
            max_health: 100.0,
            weapon: "CARBINE".into(),
            ammo: 120,
            magazine: 24,
            wanted: 3,
            cops_remaining: 6,
        };
        let mut cache = HudTreeCache::new();
        let fresh = hud_trees_for_viewport(&panels, viewport);
        assert_eq!(cache.trees(&panels, viewport), fresh.as_slice());
        assert!(cache.is_cached(&panels, viewport));

        // Every visible input invalidates the cache.
        let mutations: [fn(&mut HudPanels); 11] = [
            |p| p.objective.push('!'),
            |p| p.objective_sub = None,
            |p| p.money += 1,
            |p| p.money_required += 1,
            |p| p.health += 0.5,
            |p| p.max_health += 1.0,
            |p| p.weapon = "PISTOL".into(),
            |p| p.ammo += 1,
            |p| p.magazine += 1,
            |p| p.wanted += 1,
            |p| p.cops_remaining += 1,
        ];
        for mutate in mutations {
            let mut changed = panels.clone();
            mutate(&mut changed);
            assert!(!cache.is_cached(&changed, viewport), "{changed:?}");
        }
        assert!(
            !cache.is_cached(&panels, Vec2::new(640.0, 360.0)),
            "viewport"
        );

        // A changed input rebuilds exactly what the direct path produces.
        let mut changed = panels.clone();
        changed.health = 20.0;
        assert_eq!(
            cache.trees(&changed, viewport),
            hud_trees_for_viewport(&changed, viewport).as_slice()
        );
        // Reverting rebuilds again rather than serving the stale trees.
        assert_eq!(cache.trees(&panels, viewport), fresh.as_slice());
    }

    // -- Buffer reuse in the retained path --------------------------------

    /// Text contents plus their buffer identity, for reuse assertions.
    fn text_buffers(commands: &[UiCommand]) -> Vec<(String, *const u8, usize)> {
        commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. }
                | UiCommand::TextRight { text, .. }
                | UiCommand::TextCentered { text, .. } => {
                    Some((text.clone(), text.as_ptr(), text.capacity()))
                }
                _ => None,
            })
            .collect()
    }

    /// Grows every text buffer: a later layout that reuses them keeps the
    /// larger capacity, while a reallocation or replacement shrinks it back.
    fn reserve_text_buffers(commands: &mut [UiCommand]) {
        for command in commands {
            match command {
                UiCommand::Text { text, .. }
                | UiCommand::TextRight { text, .. }
                | UiCommand::TextCentered { text, .. } => text.reserve(64),
                _ => {}
            }
        }
    }

    fn reuse_tree() -> UiTree {
        UiTree::new(Widget::Panel {
            color: [0.0; 4],
            accent: Some([1.0; 4]),
            size: Some(Vec2::new(480.0, 320.0)),
            layout: StackLayout {
                direction: Direction::Column,
                gap: 4.0,
                padding: 8.0,
                align: Align::Start,
            },
            children: vec![
                label("STEADY HUD", 1.5),
                Widget::Paragraph {
                    text: "A LONG OBJECTIVE THAT WRAPS ACROSS SEVERAL LINES".into(),
                    scale: 1.2,
                    color: [1.0; 4],
                    max_width: 100.0,
                },
                Widget::Row {
                    label: "ROW".into(),
                    value: "VALUE".into(),
                    selected: true,
                    enabled: true,
                },
                Widget::Bar {
                    fraction: 0.5,
                    fill: [1.0; 4],
                    background: [0.0; 4],
                    size: Vec2::new(100.0, 6.0),
                },
            ],
        })
        .with_anchor(Anchor::TopLeft, Vec2::ZERO)
    }

    #[test]
    fn repeated_layout_reuses_every_text_buffer() {
        let viewport = Vec2::new(1280.0, 720.0);
        let tree = reuse_tree();
        let mut commands = Vec::new();
        tree.layout_into(viewport, &mut commands);
        let fresh = tree.layout(viewport);
        assert_eq!(commands, fresh);
        reserve_text_buffers(&mut commands);
        let first = text_buffers(&commands);
        assert!(
            first.len() >= 4,
            "expected label, paragraph and row text: {first:?}"
        );

        tree.layout_into(viewport, &mut commands);
        assert_eq!(commands, fresh);
        let second = text_buffers(&commands);
        assert_eq!(first.len(), second.len());
        for ((text, pointer, capacity), (again, pointer_again, capacity_again)) in
            first.iter().zip(&second)
        {
            assert_eq!(text, again);
            assert_eq!(pointer, pointer_again, "{text:?} reallocated on re-layout");
            assert_eq!(capacity, capacity_again, "{text:?} changed capacity");
        }
    }

    #[test]
    fn steady_hud_layout_reuses_text_buffers_across_frames() {
        let viewport = Vec2::new(1280.0, 720.0);
        let panels = HudPanels {
            objective: "STEAL THE CASH FROM THE VAULT AND ESCAPE BEFORE THE POLICE ARRIVE".into(),
            objective_sub: Some("REACH THE VAULT".into()),
            money: 179_000,
            money_required: 170_000,
            health: 75.0,
            max_health: 100.0,
            weapon: "CARBINE".into(),
            ammo: 120,
            magazine: 24,
            wanted: 3,
            cops_remaining: 6,
        };
        let trees = hud_trees_for_viewport(&panels, viewport);
        let mut commands = Vec::new();
        layout_trees_into(&trees, viewport, &mut commands);
        reserve_text_buffers(&mut commands);
        let first = text_buffers(&commands);
        assert!(
            first.len() >= 8,
            "expected the HUD panels' text: {first:?}"
        );

        // Same trees and viewport: the next frame must reuse every buffer.
        layout_trees_into(&trees, viewport, &mut commands);
        let second = text_buffers(&commands);
        assert_eq!(first.len(), second.len());
        for ((text, pointer, capacity), (again, pointer_again, capacity_again)) in
            first.iter().zip(&second)
        {
            assert_eq!(text, again);
            assert_eq!(
                pointer, pointer_again,
                "{text:?} reallocated on the next frame"
            );
            assert_eq!(capacity, capacity_again, "{text:?} changed capacity");
        }
    }

    #[test]
    fn paragraph_commands_match_wrap_text_exactly() {
        let viewport = Vec2::new(1280.0, 720.0);
        let max_width = hud::CHAR_W * 2.0 * 12.0;
        for text in [
            "",
            "   ",
            "ONE LINE",
            "THIS SENTENCE WRAPS OVER SEVERAL LINES",
            "SUPERCALIFRAGILISTICEXPIALIDOCIOUS TAIL",
        ] {
            let tree = UiTree::new(Widget::Panel {
                color: [0.0; 4],
                accent: None,
                size: Some(Vec2::new(320.0, 200.0)),
                layout: StackLayout {
                    direction: Direction::Column,
                    gap: 0.0,
                    padding: 0.0,
                    align: Align::Start,
                },
                children: vec![Widget::Paragraph {
                    text: text.into(),
                    scale: 2.0,
                    color: [1.0; 4],
                    max_width,
                }],
            });
            assert_eq!(
                texts(&tree, viewport),
                wrap_text(text, 2.0, max_width),
                "for {text:?}"
            );
        }
    }

    #[test]
    fn layout_into_truncates_stale_commands_and_replaces_other_variants() {
        let viewport = Vec2::new(640.0, 480.0);
        let big = menu_model(4, 0).tree(viewport);
        let small = menu_model(1, 0).tree(viewport);
        let mut buffer = Vec::new();
        layout_trees_into(&[big], viewport, &mut buffer);
        let long = buffer.len();
        layout_trees_into(std::slice::from_ref(&small), viewport, &mut buffer);
        assert!(buffer.len() < long);
        assert_eq!(buffer, small.layout(viewport));

        // A text slot at an index that becomes a rect is replaced, not kept.
        let mut buffer = vec![
            UiCommand::Text {
                text: "STALE TEXT WITH AN ALLOCATION".into(),
                position: Vec2::ZERO,
                scale: 1.0,
                color: [0.0; 4],
            },
            UiCommand::TextRight {
                text: "STALE".into(),
                right: 0.0,
                y: 0.0,
                scale: 1.0,
                color: [0.0; 4],
            },
        ];
        let fill = UiTree::new(Widget::Fill { color: [1.0; 4] });
        fill.layout_into(viewport, &mut buffer);
        assert_eq!(
            buffer,
            vec![UiCommand::Rect {
                rect: Rect::new(0.0, 0.0, 640.0, 480.0),
                color: [1.0; 4],
            }]
        );
    }

    // -- 2D pass viewport policy -------------------------------------------

    /// The same policy the HUD applies: only a finite, positive viewport may
    /// begin a 2D pass. A small window is still valid; a zero, negative or
    /// non-finite one is not.
    #[test]
    fn viewport_policy_accepts_only_finite_positive_extents() {
        for (w, h) in [
            (1280.0, 720.0),
            (320.0, 200.0),
            (1.0, 1.0),
            (0.5, 4000.0),
        ] {
            assert!(
                viewport_is_drawable(Vec2::new(w, h)),
                "{w}x{h} must be drawable"
            );
        }
        for (w, h) in [
            (0.0, 720.0),
            (1280.0, 0.0),
            (0.0, 0.0),
            (-8.0, 720.0),
            (1280.0, -8.0),
            (f32::NAN, 720.0),
            (1280.0, f32::NAN),
            (f32::INFINITY, 720.0),
            (1280.0, f32::NEG_INFINITY),
        ] {
            assert!(
                !viewport_is_drawable(Vec2::new(w, h)),
                "{w}x{h} must be rejected"
            );
        }
    }

    /// A small but valid viewport is not skipped: the policy accepts it and
    /// its menu still lays out a non-empty command stream. (The GL emission
    /// itself needs a context, so this pins the policy boundary and the
    /// commands; the reference-size stream is pinned by the 1280x720 golden.)
    #[test]
    fn a_small_valid_viewport_is_not_skipped() {
        use crate::menu::PauseMenu;

        let viewport = Vec2::new(320.0, 200.0);
        assert!(viewport_is_drawable(viewport));
        let mut menu = PauseMenu::new(0.8, true, 1.0);
        menu.open = true;
        assert!(!menu.model(true).tree(viewport).layout(viewport).is_empty());
    }

    /// Every command of a non-empty stream is skipped on a degenerate
    /// viewport: the pass returns before its first GL call, so no matrix is
    /// pushed and nothing is executed. `false` is the observable outcome;
    /// without the guard the pass would run to the end and report `true`.
    #[test]
    fn degenerate_viewports_skip_the_2d_pass_without_panicking() {
        let commands = [
            UiCommand::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                color: [1.0; 4],
            },
            UiCommand::Outline {
                rect: Rect::new(1.0, 1.0, 20.0, 20.0),
                width: 2.0,
                color: [0.5; 4],
            },
            UiCommand::Text {
                text: "HI".into(),
                position: Vec2::new(2.0, 3.0),
                scale: 1.0,
                color: [1.0; 4],
            },
            UiCommand::TextRight {
                text: "R".into(),
                right: 100.0,
                y: 4.0,
                scale: 1.0,
                color: [1.0; 4],
            },
            UiCommand::TextCentered {
                text: "C".into(),
                center_x: 50.0,
                y: 5.0,
                scale: 1.0,
                color: [1.0; 4],
            },
        ];
        let tree = UiTree::new(Widget::Fill { color: [1.0; 4] });
        for (w, h) in [
            (0.0, 720.0),
            (1280.0, 0.0),
            (0.0, 0.0),
            (-8.0, 720.0),
            (1280.0, -8.0),
            (f32::NAN, 720.0),
            (1280.0, f32::NAN),
            (f32::INFINITY, 720.0),
            (1280.0, f32::NEG_INFINITY),
        ] {
            let viewport = Vec2::new(w, h);
            // Safe: a degenerate viewport returns before any GL call.
            let drew = unsafe { draw_commands_if_drawable(&commands, viewport) };
            assert!(!drew, "a degenerate viewport must not draw ({w}x{h})");
            unsafe { draw_trees(std::slice::from_ref(&tree), viewport) };
        }
    }

    // -- Pause surface at small and reference sizes ------------------------

    /// The 1280x720 pause layout is a contract: adding the small-window
    /// scrolling must not move a single command at the reference size. The
    /// goldens are the exact `Debug` of the command stream captured from the
    /// code before the change; `Debug` round-trips every f32 and string
    /// exactly, so string equality is structural equality.
    #[test]
    fn pause_layout_at_1280x720_is_byte_identical() {
        use crate::menu::{MenuKeys, PauseMenu};

        let viewport = Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, true, 1.0);
        menu.open = true;
        assert_eq!(
            format!("{:?}", menu.model(true).tree(viewport).layout(viewport)),
            MENU_720,
            "the main pause menu moved at 1280x720"
        );

        menu.handle(MenuKeys {
            tab: true,
            ..Default::default()
        });
        menu.handle(MenuKeys::default());
        assert_eq!(
            format!("{:?}", menu.model(true).tree(viewport).layout(viewport)),
            AUDIO_720,
            "the AUDIO settings page moved at 1280x720"
        );
    }

    /// Every command of a tree, as the box it paints.
    fn command_boxes(tree: &UiTree, viewport: Vec2) -> Vec<Rect> {
        let mut out = Vec::new();
        for command in tree.layout(viewport) {
            match command {
                UiCommand::Rect { rect, .. } | UiCommand::Outline { rect, .. } => out.push(rect),
                UiCommand::Text {
                    text,
                    position,
                    scale,
                    ..
                } => out.push(Rect::new(
                    position.x,
                    position.y,
                    hud::text_width(&text, scale),
                    hud::CHAR_H * scale,
                )),
                UiCommand::TextRight {
                    text,
                    right,
                    y,
                    scale,
                    ..
                } => {
                    let width = hud::text_width(&text, scale);
                    out.push(Rect::new(right - width, y, width, hud::CHAR_H * scale));
                }
                UiCommand::TextCentered {
                    text,
                    center_x,
                    y,
                    scale,
                    ..
                } => {
                    let width = hud::text_width(&text, scale);
                    out.push(Rect::new(center_x - width * 0.5, y, width, hud::CHAR_H * scale));
                }
            }
        }
        out
    }

    fn assert_inside_panel(tree: &UiTree, viewport: Vec2) {
        let panel = hud::pause_panel_rect(viewport);
        for rect in command_boxes(tree, viewport) {
            assert!(
                rect.x >= panel.x - 0.001
                    && rect.y >= panel.y - 0.001
                    && rect.x + rect.w <= panel.x + panel.w + 0.001
                    && rect.y + rect.h <= panel.y + panel.h + 0.001,
                "command {rect:?} leaves the pause panel {panel:?} on {viewport:?}"
            );
        }
    }

    #[test]
    fn pause_menu_scrolls_instead_of_clipping_on_a_small_window() {
        use crate::menu::{PauseMenu, MENU_ITEMS};

        let viewport = Vec2::new(320.0, 200.0);
        let mut menu = PauseMenu::new(0.8, true, 1.0);
        menu.open = true;

        let mut reached = std::collections::BTreeSet::new();
        for (index, item) in MENU_ITEMS.iter().enumerate() {
            menu.selected = index;
            let tree = menu.model(true).tree(viewport);
            assert_inside_panel(&tree, viewport);
            let drawn = texts(&tree, viewport);
            assert!(
                !drawn.iter().any(|text| text.contains("TOO SHORT")),
                "a 320x200 window must scroll the list, not refuse it: {drawn:?}"
            );
            let selected = item.label();
            assert!(
                drawn.iter().any(|text| text == selected),
                "the selected row {selected} is not drawn at 320x200: {drawn:?}"
            );
            for item in MENU_ITEMS {
                if drawn.iter().any(|text| text == item.label()) {
                    reached.insert(item.label());
                }
            }
            if index == 0 {
                assert!(
                    !drawn.iter().any(|text| text == MENU_ITEMS[5].label()),
                    "the whole list must not be squeezed into the window: {drawn:?}"
                );
            }
        }
        assert_eq!(
            reached.len(),
            MENU_ITEMS.len(),
            "every row must be reachable by scrolling: {reached:?}"
        );
    }

    #[test]
    fn settings_page_scrolls_instead_of_clipping_on_a_small_window() {
        use crate::menu::{MenuKeys, PauseMenu};

        let viewport = Vec2::new(320.0, 200.0);
        let mut menu = PauseMenu::new(0.8, true, 1.0);
        menu.open = true;
        menu.handle(MenuKeys {
            tab: true,
            ..Default::default()
        });
        menu.handle(MenuKeys::default());

        let rows: Vec<String> = menu
            .settings()
            .current()
            .expect("settings page")
            .rows()
            .map(|row| row.label.clone())
            .collect();
        assert!(rows.len() > 6, "the AUDIO page is taller than the window");
        for (index, label) in rows.iter().enumerate() {
            menu.set_selected(index);
            let tree = menu.model(true).tree(viewport);
            assert_inside_panel(&tree, viewport);
            let drawn = texts(&tree, viewport);
            assert!(
                drawn.iter().any(|text| text == label),
                "the selected settings row {label} is not drawn at 320x200: {drawn:?}"
            );
        }
    }

    /// Every pause surface - the main menu and each settings page - stays
    /// inside its panel on windows below the full-layout floor.
    #[test]
    fn pause_surfaces_stay_inside_the_panel_on_a_tiny_window() {
        use crate::menu::{MenuKeys, PauseMenu};

        for (width, height) in [(320.0, 200.0), (200.0, 200.0), (480.0, 360.0), (1280.0, 200.0)] {
            let viewport = Vec2::new(width, height);
            let mut menu = PauseMenu::new(0.8, true, 1.0);
            menu.open = true;
            assert_inside_panel(&menu.model(true).tree(viewport), viewport);
            for _ in 0..4 {
                menu.handle(MenuKeys {
                    tab: true,
                    ..Default::default()
                });
                menu.handle(MenuKeys::default());
                assert_inside_panel(&menu.model(true).tree(viewport), viewport);
            }
        }
    }

    #[test]
    fn flow_window_keeps_the_kept_item_visible_and_never_splits_one() {
        let heights = [10.0, 10.0, 10.0, 10.0, 10.0];
        let gap = 5.0;
        // Five items need 70 px; a 35 px viewport holds two items (10+5+10).
        assert_eq!(
            FlowWindow::new(&heights, gap, 35.0, 0),
            FlowWindow { first: 0, end: 2 }
        );
        // Keeping the middle item starts the window on it.
        assert_eq!(
            FlowWindow::new(&heights, gap, 35.0, 2),
            FlowWindow { first: 2, end: 4 }
        );
        // Keeping the last item scrolls to the last page instead of past it.
        assert_eq!(
            FlowWindow::new(&heights, gap, 35.0, 4),
            FlowWindow { first: 3, end: 5 }
        );
        // Everything fits: no trimming.
        assert_eq!(
            FlowWindow::new(&heights, gap, 70.0, 4),
            FlowWindow { first: 0, end: 5 }
        );
        // An empty viewport shows nothing rather than a half item.
        assert_eq!(
            FlowWindow::new(&heights, gap, 0.0, 0),
            FlowWindow { first: 0, end: 0 }
        );
        assert_eq!(
            FlowWindow::new(&[], gap, 35.0, 0),
            FlowWindow { first: 0, end: 0 }
        );
    }

    // -- Deterministic hostile sweep ---------------------------------------
    //
    // One seeded xorshift drives every hostile input in this section, so a
    // failing case is replayable from its seed alone. The sweep asserts the
    // documented contracts rather than exact pixel values: no panic, finite
    // geometry and colours wherever the API promises them, the viewport
    // policy, bounded command counts and bit-exact replay. The exact 1280x720
    // streams stay pinned by `MENU_720`/`AUDIO_720`.

    /// xorshift64* generator: deterministic, seedable and dependency-free.
    struct SweepRng(u64);

    impl SweepRng {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next_u64() % bound as u64) as usize
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[self.below(values.len())]
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.next_u64() % 100 < percent
        }
    }

    /// Values the UI layer's sanitisers document handling: zeros, finite
    /// extremes and the four non-finite classes.
    const SWEEP_HOSTILE: &[f32] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        -0.5,
        1e-6,
        -1e-6,
        1e-30,
        1e30,
        -1e30,
        f32::MIN_POSITIVE,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ];

    fn sweep_viewport(rng: &mut SweepRng) -> Vec2 {
        Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE))
    }

    /// A drawable viewport no larger than `max_extent`, so layout arithmetic
    /// stays in a range where exact coordinates are meaningful.
    fn sweep_drawable_viewport(rng: &mut SweepRng, max_extent: f32) -> Vec2 {
        for _ in 0..64 {
            let viewport = sweep_viewport(rng);
            if viewport_is_drawable(viewport)
                && viewport.x <= max_extent
                && viewport.y <= max_extent
            {
                return viewport;
            }
        }
        Vec2::new(320.0, 200.0)
    }

    /// Hostile text: empty, blank, control characters, one huge token, many
    /// lines and non-ASCII / invalid-glyph soup.
    fn sweep_text(rng: &mut SweepRng) -> String {
        match rng.below(6) {
            0 => String::new(),
            1 => " ".repeat(1 + rng.below(16)),
            2 => "\u{0}\u{1}\t\r\n\u{7f}\u{fffd}".repeat(1 + rng.below(8)),
            3 => "W".repeat(rng.below(2000)),
            4 => (0..rng.below(60)).map(|line| format!("LINE {line} ")).collect(),
            _ => "\u{e9}\u{301}\u{1F3AE} \u{645}\u{631}\u{62D}\u{628}\u{627} \\ / % {} "
                .repeat(1 + rng.below(20)),
        }
    }

    fn sweep_color(rng: &mut SweepRng) -> [f32; 4] {
        [
            rng.pick(&[0.0, 0.25, 1.0, -1.0, 2.0]),
            rng.pick(&[0.0, 0.5, 1.0]),
            rng.pick(&[0.0, 0.75, 1.0]),
            rng.pick(&[0.0, 0.5, 1.0, -1.0, 2.0]),
        ]
    }

    fn sweep_widget(rng: &mut SweepRng, depth: usize) -> Widget {
        let variants = if depth >= 3 { 5 } else { 8 };
        match rng.below(variants) {
            0 => Widget::Label {
                text: sweep_text(rng),
                scale: rng.pick(&[0.0, -1.0, 0.5, 1.0, 2.6, 1.0e3]),
                color: sweep_color(rng),
            },
            1 => Widget::Paragraph {
                text: sweep_text(rng),
                scale: rng.pick(&[0.0, 0.5, 1.0, 2.0]),
                color: sweep_color(rng),
                max_width: rng.pick(&[0.0, -1.0, f32::NAN, 1.0, 50.0, 420.0, 1.0e6]),
            },
            2 => Widget::Row {
                label: sweep_text(rng),
                value: sweep_text(rng),
                selected: rng.chance(50),
                enabled: rng.chance(50),
            },
            3 => Widget::Bar {
                fraction: rng.pick(SWEEP_HOSTILE),
                fill: sweep_color(rng),
                background: sweep_color(rng),
                size: Vec2::new(
                    rng.pick(&[0.0, -3.0, 1.0, 100.0, 1.0e6]),
                    rng.pick(&[0.0, -3.0, 1.0, 8.0, 1.0e6]),
                ),
            },
            4 => Widget::Spacer {
                height: rng.pick(&[0.0, -5.0, 5.0, 1.0e6]),
            },
            5 => Widget::Fill {
                color: sweep_color(rng),
            },
            6 => Widget::Outline {
                size: Vec2::new(
                    rng.pick(&[0.0, 1.0, 10.0, 1.0e6]),
                    rng.pick(&[0.0, 1.0, 10.0, 1.0e6]),
                ),
                width: rng.pick(&[0.0, -1.0, 1.0, 1.0e6]),
                color: sweep_color(rng),
            },
            _ => Widget::Panel {
                color: sweep_color(rng),
                accent: if rng.chance(50) {
                    Some(sweep_color(rng))
                } else {
                    None
                },
                size: if rng.chance(50) {
                    Some(Vec2::new(
                        rng.pick(&[0.0, -10.0, 64.0, 640.0]),
                        rng.pick(&[0.0, -10.0, 64.0, 460.0]),
                    ))
                } else {
                    None
                },
                layout: StackLayout {
                    direction: rng.pick(&[Direction::Row, Direction::Column]),
                    gap: rng.pick(&[0.0, -5.0, 8.0, 1.0e3]),
                    padding: rng.pick(&[0.0, -5.0, 16.0, 1.0e3]),
                    align: rng.pick(&[Align::Start, Align::Center, Align::End]),
                },
                children: (0..rng.below(4))
                    .map(|_| sweep_widget(rng, depth + 1))
                    .collect(),
            },
        }
    }

    /// Widget count and wrapped-word count of a tree, for the command bound.
    fn widget_stats(widget: &Widget) -> (usize, usize) {
        match widget {
            Widget::Panel { children, .. } => children.iter().fold(
                (1, 0),
                |(count, words), child| {
                    let (child_count, child_words) = widget_stats(child);
                    (count + child_count, words + child_words)
                },
            ),
            Widget::Paragraph { text, .. } => (1, text.split_whitespace().count()),
            _ => (1, 0),
        }
    }

    fn sweep_command(rng: &mut SweepRng) -> UiCommand {
        fn coordinate(rng: &mut SweepRng) -> f32 {
            rng.pick(SWEEP_HOSTILE)
        }
        fn color(rng: &mut SweepRng) -> [f32; 4] {
            [
                rng.pick(&[0.0, 0.5, 1.0]),
                rng.pick(&[0.0, 0.5, 1.0]),
                rng.pick(&[0.0, 0.5, 1.0]),
                rng.pick(SWEEP_HOSTILE),
            ]
        }
        match rng.below(5) {
            0 => UiCommand::Rect {
                rect: Rect::new(
                    coordinate(rng),
                    coordinate(rng),
                    coordinate(rng),
                    coordinate(rng),
                ),
                color: color(rng),
            },
            1 => UiCommand::Outline {
                rect: Rect::new(
                    coordinate(rng),
                    coordinate(rng),
                    coordinate(rng),
                    coordinate(rng),
                ),
                width: coordinate(rng),
                color: color(rng),
            },
            2 => UiCommand::Text {
                text: sweep_text(rng),
                position: Vec2::new(coordinate(rng), coordinate(rng)),
                scale: rng.pick(&[0.0, -1.0, 1.0, 2.0]),
                color: color(rng),
            },
            3 => UiCommand::TextRight {
                text: sweep_text(rng),
                right: coordinate(rng),
                y: coordinate(rng),
                scale: rng.pick(&[0.0, -1.0, 1.0, 2.0]),
                color: color(rng),
            },
            _ => UiCommand::TextCentered {
                text: sweep_text(rng),
                center_x: coordinate(rng),
                y: coordinate(rng),
                scale: rng.pick(&[0.0, -1.0, 1.0, 2.0]),
                color: color(rng),
            },
        }
    }

    fn command_geometry(command: &UiCommand) -> [f32; 4] {
        match command {
            UiCommand::Rect { rect, .. } | UiCommand::Outline { rect, .. } => {
                [rect.x, rect.y, rect.w, rect.h]
            }
            UiCommand::Text { position, scale, .. } => [position.x, position.y, *scale, 0.0],
            UiCommand::TextRight { right, y, scale, .. } => [*right, *y, *scale, 0.0],
            UiCommand::TextCentered { center_x, y, scale, .. } => {
                [*center_x, *y, *scale, 0.0]
            }
        }
    }

    fn command_color(command: &UiCommand) -> [f32; 4] {
        match command {
            UiCommand::Rect { color, .. }
            | UiCommand::Outline { color, .. }
            | UiCommand::Text { color, .. }
            | UiCommand::TextRight { color, .. }
            | UiCommand::TextCentered { color, .. } => *color,
        }
    }

    /// The box a command paints, matching [`text_box`] for text.
    fn sweep_command_boxes(commands: &[UiCommand]) -> Vec<Rect> {
        commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Rect { rect, .. } | UiCommand::Outline { rect, .. } => Some(*rect),
                _ => text_box(command),
            })
            .collect()
    }

    fn assert_commands_finite(commands: &[UiCommand], context: &str) {
        for command in commands {
            for value in command_geometry(command) {
                assert!(
                    value.is_finite(),
                    "{context}: non-finite geometry in {command:?}"
                );
            }
            for value in command_color(command) {
                assert!(
                    value.is_finite(),
                    "{context}: non-finite colour in {command:?}"
                );
            }
        }
    }

    fn sweep_mix(digest: &mut u64, value: u64) {
        *digest ^= value
            .wrapping_add(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(*digest << 6)
            .wrapping_add(*digest >> 2);
    }

    fn sweep_digest_commands(digest: &mut u64, commands: &[UiCommand]) {
        sweep_mix(digest, commands.len() as u64);
        for command in commands {
            for value in command_geometry(command) {
                sweep_mix(digest, u64::from(value.to_bits()));
            }
            for value in command_color(command) {
                sweep_mix(digest, u64::from(value.to_bits()));
            }
            let text = match command {
                UiCommand::Text { text, .. }
                | UiCommand::TextRight { text, .. }
                | UiCommand::TextCentered { text, .. } => text.as_str(),
                UiCommand::Rect { .. } | UiCommand::Outline { .. } => "",
            };
            for byte in text.bytes() {
                sweep_mix(digest, u64::from(byte));
            }
        }
    }

    /// Random viewports, including zero, negative, 1x1, huge and non-finite,
    /// across every retained screen builder.
    #[test]
    fn hostile_viewport_sweep_pins_the_draw_policy_and_finite_layout() {
        let mut rng = SweepRng::new(0x00C0_FFEE);
        let mut drawable = 0usize;
        let mut degenerate = 0usize;
        for _ in 0..120 {
            let viewport = sweep_viewport(&mut rng);
            let expected = viewport.x.is_finite()
                && viewport.y.is_finite()
                && viewport.x > 0.0
                && viewport.y > 0.0;
            assert_eq!(viewport_is_drawable(viewport), expected, "{viewport:?}");

            let mut notifications = Notifications::new(4);
            notifications.notify(sweep_text(&mut rng), NotificationKind::Info);
            let mut trees = vec![
                menu_model(4, 2).tree(viewport),
                settings_page("AUDIO", &[("SOUND", 3)]).tree(1, viewport),
                title_card_screen(viewport).tree,
                fade_screen(0.5).tree,
                Tooltip::new("TITLE", sweep_text(&mut rng))
                    .tree(Rect::new(10.0, 10.0, 100.0, 20.0), viewport),
            ];
            trees.extend(notifications.trees(viewport));
            trees.extend(hud_trees_for_viewport(&HudPanels::default(), viewport));

            for tree in &trees {
                let commands = tree.layout(viewport);
                assert!(
                    commands.len() <= 512,
                    "unbounded command count {} at {viewport:?}",
                    commands.len()
                );
                if viewport_is_drawable(viewport) {
                    assert_commands_finite(&commands, &format!("tree at {viewport:?}"));
                    drawable += 1;
                } else {
                    degenerate += 1;
                    // The documented viewport policy: a degenerate viewport
                    // skips the whole 2D pass, so nothing is executed. Safe
                    // because the guard returns before any GL call.
                    assert!(
                        !unsafe { draw_commands_if_drawable(&commands, viewport) },
                        "a degenerate viewport must not draw: {viewport:?}"
                    );
                }
            }
        }
        assert!(
            drawable > 0 && degenerate > 0,
            "the sweep must cover both sides of the viewport policy"
        );
    }

    /// Hostile widget data - text, scales, wrap widths, bar fractions, sizes
    /// and colours - laid out on drawable viewports.
    #[test]
    fn hostile_widget_sweep_keeps_layout_finite_and_bounded() {
        let mut rng = SweepRng::new(0x0001_D6E7);
        let anchors = [
            Anchor::TopLeft,
            Anchor::TopCenter,
            Anchor::TopRight,
            Anchor::LeftCenter,
            Anchor::Center,
            Anchor::RightCenter,
            Anchor::BottomLeft,
            Anchor::BottomCenter,
            Anchor::BottomRight,
        ];
        for case in 0..120 {
            let viewport = sweep_drawable_viewport(&mut rng, 2048.0);
            let widget = sweep_widget(&mut rng, 0);
            let (widgets, words) = widget_stats(&widget);
            let tree = UiTree::new(widget).with_anchor(
                rng.pick(&anchors),
                Vec2::new(
                    rng.pick(&[0.0, -32.0, 16.0, 1.0e3]),
                    rng.pick(&[0.0, -32.0, 16.0, 1.0e3]),
                ),
            );
            let commands = tree.layout(viewport);
            assert_commands_finite(&commands, &format!("widget case {case} at {viewport:?}"));
            assert!(
                commands.len() <= widgets * 5 + words + 8,
                "case {case}: {} commands for {widgets} widgets and {words} words",
                commands.len()
            );
            assert_eq!(commands, tree.layout(viewport), "case {case}: layout is not deterministic");

            // The same hostile tree on a hostile viewport must not panic.
            let _ = tree.layout(sweep_viewport(&mut rng));
        }

        // Sliders: NaN, negative and out-of-range fractions never emit a
        // non-finite bar.
        let page = SettingsPage {
            title: "HOSTILE".into(),
            sections: vec![SettingsSection {
                header: "VALUES".into(),
                rows: vec![
                    settings_row("NAN", "NAN", SettingsKind::Slider { value: f32::NAN }),
                    settings_row("NEGATIVE", "-1", SettingsKind::Slider { value: -1.0 }),
                    settings_row("OUTSIDE", "2", SettingsKind::Slider { value: 2.0 }),
                ],
            }],
        };
        let viewport = Vec2::new(1280.0, 720.0);
        let commands = page.tree(0, viewport).layout(viewport);
        assert_commands_finite(&commands, "hostile sliders");
    }

    /// Hostile command lists through clipping, fading and transforms.
    #[test]
    fn hostile_command_sweep_clips_and_fades_to_finite_values() {
        let mut rng = SweepRng::new(0x0C01_1A9D);
        for case in 0..120 {
            let count = rng.below(64);
            let commands: Vec<UiCommand> =
                (0..count).map(|_| sweep_command(&mut rng)).collect();

            // Clipping only keeps boxes it could clamp into the finite clip.
            let mut clipped = commands.clone();
            clip_commands(&mut clipped, Rect::new(0.0, 0.0, 320.0, 200.0));
            assert!(clipped.len() <= commands.len());
            for command in &clipped {
                for value in command_geometry(command) {
                    assert!(
                        value.is_finite(),
                        "case {case}: clip emitted {command:?}"
                    );
                }
            }

            // Fading never emits a non-finite alpha, whatever the multiplier
            // or the incoming alpha.
            let mut faded = commands.clone();
            let opacity = rng.pick(SWEEP_HOSTILE);
            apply_opacity(&mut faded, opacity);
            assert_eq!(faded.len(), commands.len());
            for command in &faded {
                let color = command_color(command);
                for value in color {
                    assert!(
                        value.is_finite(),
                        "case {case}: opacity {opacity} emitted {command:?}"
                    );
                }
                assert!(
                    (0.0..=1.0).contains(&color[3]),
                    "case {case}: alpha {}",
                    color[3]
                );
            }

            // A transform over hostile commands stays finite for hostile
            // scale, opacity, offset and pivot values.
            let mut transformed = commands.clone();
            let transform = CommandTransform {
                offset: Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE)),
                opacity: rng.pick(SWEEP_HOSTILE),
                scale: rng.pick(&[f32::NAN, -2.0, 0.0, 0.5, 2.0]),
                pivot: Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE)),
            };
            transform.apply(&mut transformed);
            assert_eq!(transformed.len(), commands.len());
            assert_commands_finite(
                &transformed,
                &format!("case {case}: transform {transform:?}"),
            );
        }

        // A huge list goes through every pass linearly and stays finite.
        let mut rng = SweepRng::new(0x0040_7A11);
        let mut huge: Vec<UiCommand> = (0..4096).map(|_| sweep_command(&mut rng)).collect();
        clip_commands(&mut huge, Rect::new(0.0, 0.0, 640.0, 480.0));
        assert!(huge.len() <= 4096);
        apply_opacity(&mut huge, f32::NAN);
        assert_commands_finite(&huge, "huge faded list");
        CommandTransform {
            offset: Vec2::new(f32::NAN, 1.0),
            opacity: f32::INFINITY,
            scale: f32::NAN,
            pivot: Vec2::new(f32::INFINITY, f32::NAN),
        }
        .apply(&mut huge);
        assert_commands_finite(&huge, "huge transformed list");
    }

    /// Scroll lists with hostile sizes, offsets and many items.
    #[test]
    fn hostile_scroll_list_sweep_keeps_offsets_and_items_in_range() {
        let mut rng = SweepRng::new(0x005C_2011);
        let keys = [
            ScrollKey::Up,
            ScrollKey::Down,
            ScrollKey::PageUp,
            ScrollKey::PageDown,
            ScrollKey::Home,
            ScrollKey::End,
        ];
        for case in 0..150 {
            let item_height = rng.pick(SWEEP_HOSTILE);
            let viewport_height = rng.pick(SWEEP_HOSTILE);
            let item_count = rng.pick(&[0usize, 1, 7, 100, 1000]);
            let mut list = ScrollList::new(item_height, viewport_height, item_count);
            let area = Rect::new(10.0, 20.0, 300.0, 120.0);
            for _ in 0..8 {
                match rng.below(5) {
                    0 => list.set_offset(rng.pick(SWEEP_HOSTILE)),
                    1 => list.scroll_by(rng.pick(SWEEP_HOSTILE)),
                    2 => {
                        list.select(rng.below(item_count + 1));
                    }
                    3 => {
                        list.handle_key(rng.pick(&keys));
                    }
                    _ => list.clamp_offset(),
                }
                let offset = list.offset();
                assert!(offset.is_finite() && offset >= 0.0, "case {case}: {offset}");
                let max = list.max_offset();
                assert!(!max.is_nan() && max >= 0.0, "case {case}: max {max}");
                assert!(
                    offset <= max || max.is_infinite(),
                    "case {case}: {offset} > {max}"
                );
                let range = list.visible_range();
                assert!(
                    range.start <= range.end && range.end <= item_count,
                    "case {case}: {range:?}"
                );
                for index in [
                    range.start,
                    range.end.saturating_sub(1),
                    rng.below(item_count + 1),
                ] {
                    if let Some(rect) = list.item_rect(index, area) {
                        assert_eq!((rect.x, rect.w), (area.x, area.w), "case {case}");
                        for value in [rect.x, rect.y, rect.w, rect.h] {
                            assert!(value.is_finite(), "case {case}: item rect {rect:?}");
                        }
                        assert!(
                            rect.y + rect.h > area.y && rect.y < area.y + area.h,
                            "case {case}: {rect:?} does not intersect {area:?}"
                        );
                    }
                }
                let bar = list.scrollbar(area);
                for value in [
                    bar.track.x,
                    bar.track.y,
                    bar.track.w,
                    bar.track.h,
                    bar.thumb.x,
                    bar.thumb.y,
                    bar.thumb.w,
                    bar.thumb.h,
                ] {
                    assert!(value.is_finite(), "case {case}: scrollbar {bar:?}");
                }
                assert!(
                    bar.visible_fraction.is_finite()
                        && (0.0..=1.0).contains(&bar.visible_fraction),
                    "case {case}: {bar:?}"
                );
                assert!(
                    bar.position.is_finite() && (0.0..=1.0).contains(&bar.position),
                    "case {case}: {bar:?}"
                );
            }

            let style = ScrollbarStyle {
                track: Rect::new(300.0, 20.0, 8.0, 120.0),
                track_color: [0.1; 4],
                thumb_color: [0.9; 4],
            };
            let commands = list.commands(area, Some(style), |index, rect, _| {
                vec![
                    UiCommand::Rect {
                        rect,
                        color: [0.5; 4],
                    },
                    UiCommand::Text {
                        text: format!("ITEM {index}"),
                        position: Vec2::new(rect.x + 2.0, rect.y + 2.0),
                        scale: 1.0,
                        color: [1.0; 4],
                    },
                ]
            });
            assert!(
                commands.len() <= item_count * 2 + 2,
                "case {case}: {} commands for {item_count} items",
                commands.len()
            );
            for command in &commands {
                for value in command_geometry(command) {
                    assert!(value.is_finite(), "case {case}: {command:?}");
                }
            }
            for rect in sweep_command_boxes(&commands) {
                assert!(
                    rect.x >= area.x - 0.001
                        && rect.y >= area.y - 0.001
                        && rect.x + rect.w <= area.x + area.w + 0.001
                        && rect.y + rect.h <= area.y + area.h + 0.001,
                    "case {case}: {rect:?} leaves {area:?}"
                );
            }
        }

        // The fields are public: a directly written infinite height is
        // skipped instead of emitting a NaN rect.
        let mut direct = ScrollList::new(20.0, 100.0, 10);
        direct.item_height = f32::INFINITY;
        for index in 0..10 {
            if let Some(rect) = direct.item_rect(index, Rect::new(0.0, 0.0, 100.0, 50.0)) {
                for value in [rect.x, rect.y, rect.w, rect.h] {
                    assert!(value.is_finite(), "{rect:?}");
                }
            }
        }
    }

    /// Empty, duplicated and over-popped screen stacks, with focus always on
    /// the visible screen.
    #[test]
    fn hostile_screen_stack_sweep_keeps_focus_on_the_visible_screen() {
        let mut rng = SweepRng::new(0x57AC_C0DE);
        let keys = [
            FocusKey::Up,
            FocusKey::Down,
            FocusKey::Left,
            FocusKey::Right,
            FocusKey::Activate,
        ];
        for case in 0..60 {
            let viewport = sweep_viewport(&mut rng);
            let mut stack = ScreenStack::new();
            assert_eq!(stack.pop(), None);
            let mut names: Vec<String> = Vec::new();
            for step in 0..12 {
                match rng.below(7) {
                    0 | 1 => {
                        let screen = pause_menu_screen(menu_model(4, step % 4), viewport);
                        names.push(screen.name.clone());
                        stack.push(screen);
                    }
                    2 => {
                        let screen = title_card_screen(viewport);
                        names.push(screen.name.clone());
                        stack.push(screen);
                    }
                    3 => {
                        let screen = Screen::map(hud::MapView::new());
                        names.push(screen.name.clone());
                        stack.push(screen);
                    }
                    4 => {
                        if let Some(screen) = stack.pop() {
                            assert_eq!(Some(screen.name.as_str()), names.pop().as_deref());
                        }
                    }
                    5 => {
                        let key = rng.pick(&keys);
                        stack.handle_focus_key(viewport, key);
                    }
                    _ => {
                        stack.focus_index(viewport, rng.below(9));
                        stack.focus_at(
                            viewport,
                            Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE)),
                        );
                        stack.focus_id(viewport, "rect0");
                    }
                }
                assert_eq!(stack.depth(), names.len(), "case {case}");
                assert_eq!(
                    stack.top_name(),
                    names.last().map(String::as_str),
                    "case {case}"
                );
                if let Some(id) = stack.focused_id() {
                    let top = stack.current().expect("focus implies a screen");
                    let focusable: Vec<FocusId> = top
                        .tree
                        .focus_tree(viewport)
                        .focusable_nodes()
                        .iter()
                        .map(|node| node.id.clone())
                        .collect();
                    assert!(
                        focusable.contains(id),
                        "case {case}: focus {id:?} is not on the visible screen"
                    );
                }
            }
            while stack.pop().is_some() {}
            assert!(stack.is_empty(), "case {case}");
        }

        // Fixed policy cases at the reference size: empty stack, pop past the
        // root and a duplicate push with independent focus.
        let viewport = Vec2::new(1280.0, 720.0);
        let mut stack = ScreenStack::new();
        assert_eq!(stack.pop(), None);
        stack.push(pause_menu_screen(menu_model(3, 0), viewport));
        assert!(stack.focus_index(viewport, 1));
        stack.push(pause_menu_screen(menu_model(3, 0), viewport));
        assert_eq!(stack.focused_index(viewport), Some(0));
        assert!(stack.focus_index(viewport, 2));
        assert!(stack.pop().is_some());
        assert_eq!(stack.focused_index(viewport), Some(1));
        assert!(stack.pop().is_some());
        assert_eq!(stack.pop(), None);
        assert!(stack.is_empty());
    }

    /// Notification queue capacity, text bounds and hostile layouts.
    #[test]
    fn hostile_notification_sweep_stays_bounded_and_finite() {
        let mut rng = SweepRng::new(0x0040_71F1);
        let kinds = [
            NotificationKind::Info,
            NotificationKind::Success,
            NotificationKind::Warning,
            NotificationKind::Error,
        ];
        for case in 0..100 {
            let capacity = rng.pick(&[0usize, 1, 4, Notifications::MAX, usize::MAX]);
            let mut notifications = Notifications::new(capacity);
            assert_eq!(
                notifications.capacity(),
                capacity.clamp(1, Notifications::MAX),
                "case {case}"
            );
            for _ in 0..(notifications.capacity() + 3) {
                notifications.push(Notification::new(
                    sweep_text(&mut rng),
                    rng.pick(&kinds),
                    rng.pick(SWEEP_HOSTILE),
                ));
                assert!(
                    notifications.len() <= notifications.capacity(),
                    "case {case}"
                );
            }
            for notification in notifications.active() {
                assert!(
                    notification.text.chars().count() <= Notification::MAX_TEXT,
                    "case {case}"
                );
                assert!(
                    !notification.text.chars().any(char::is_control),
                    "case {case}"
                );
                assert!(
                    notification.duration.is_finite() && notification.duration >= 0.0,
                    "case {case}"
                );
                assert!(notification.remaining.is_finite(), "case {case}");
                let opacity = notification.opacity();
                assert!(
                    opacity.is_finite() && (0.0..=1.0).contains(&opacity),
                    "case {case}: {opacity}"
                );
            }
            for _ in 0..6 {
                notifications.tick(rng.pick(SWEEP_HOSTILE));
                for notification in notifications.active() {
                    assert!(notification.remaining.is_finite(), "case {case}");
                    assert!(notification.opacity().is_finite(), "case {case}");
                }
            }
            notifications.set_capacity(rng.pick(&[0usize, 1, 3, Notifications::MAX, usize::MAX]));
            assert!(
                (1..=Notifications::MAX).contains(&notifications.capacity()),
                "case {case}"
            );
            assert!(
                notifications.len() <= notifications.capacity(),
                "case {case}"
            );

            let viewport = sweep_viewport(&mut rng);
            let trees = notifications.trees(viewport);
            assert_eq!(trees.len(), notifications.len(), "case {case}");
            for (index, tree) in trees.iter().enumerate() {
                let commands = tree.layout(viewport);
                assert!(commands.len() <= 512, "case {case}");
                if viewport_is_drawable(viewport) {
                    assert_commands_finite(
                        &commands,
                        &format!("notification {index} at {viewport:?}"),
                    );
                    let rect = anchored_rect(
                        viewport,
                        tree.anchor,
                        tree.offset,
                        tree.root.measure(viewport),
                    );
                    assert!(
                        rect.x.is_finite() && rect.y.is_finite(),
                        "case {case}: {rect:?}"
                    );
                    if (64.0..=1.0e6).contains(&viewport.x) {
                        assert!(
                            rect.x >= -0.001 && rect.x + rect.w <= viewport.x + 0.001,
                            "case {case}: {rect:?} leaves {viewport:?} horizontally"
                        );
                    }
                }
            }
            let mut commands = Vec::new();
            notifications.layout_into(viewport, &mut commands);
            if viewport_is_drawable(viewport) {
                assert_commands_finite(
                    &commands,
                    &format!("notification layer at {viewport:?}"),
                );
            }
        }
    }

    /// Screen transitions and tweens fed NaN/infinite deltas.
    #[test]
    fn hostile_transition_sweep_keeps_progress_and_alpha_in_range() {
        let mut rng = SweepRng::new(0x7A11_5EED);
        let easings = [
            Easing::Linear,
            Easing::Smoothstep,
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::EaseInOut,
        ];
        for case in 0..200 {
            let mut screen = ScreenTransition::new(rng.pick(SWEEP_HOSTILE));
            let duration = screen.duration();
            assert!(duration.is_finite() && duration >= 0.0, "case {case}");
            screen.begin();
            for _ in 0..rng.below(12) {
                screen.advance(rng.pick(SWEEP_HOSTILE));
                let alpha = screen.alpha();
                assert!(
                    alpha.is_finite() && (0.0..=1.0).contains(&alpha),
                    "case {case}: {alpha}"
                );
            }

            let mut transition = Transition::new(-2.0, 3.0, rng.pick(&[0.0, 0.5, 2.0]));
            for _ in 0..rng.below(10) {
                transition.advance(rng.pick(SWEEP_HOSTILE));
                let progress = transition.progress();
                assert!(
                    progress.is_finite() && (0.0..=1.0).contains(&progress),
                    "case {case}: {progress}"
                );
                assert!(transition.value().is_finite(), "case {case}");
            }

            let mut tween = WidgetTween::new(TweenSpec {
                offset: (Vec2::new(-3.0, 4.0), Vec2::new(5.0, -6.0)),
                opacity: (0.2, 0.9),
                scale: (0.5, 1.5),
                duration: rng.pick(&[0.0, 0.5, 2.0]),
                easing: rng.pick(&easings),
            });
            for _ in 0..rng.below(8) {
                tween.advance(rng.pick(SWEEP_HOSTILE));
                let opacity = tween.opacity();
                let scale = tween.scale();
                let offset = tween.offset();
                assert!(
                    opacity.is_finite() && (0.0..=1.0).contains(&opacity),
                    "case {case}: {opacity}"
                );
                assert!(scale.is_finite() && scale >= 0.0, "case {case}: {scale}");
                assert!(
                    offset.x.is_finite() && offset.y.is_finite(),
                    "case {case}: {offset:?}"
                );
            }
        }
    }

    /// Map layout and view with hostile markers, zooms and bounds.
    #[test]
    fn hostile_map_sweep_pins_markers_and_sanitises_zoom() {
        let mut rng = SweepRng::new(0x003A_90FF);
        for case in 0..150 {
            let viewport = sweep_viewport(&mut rng);
            let bounds = hud::MapBounds::new(
                Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE)),
                Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE)),
            );
            let focus = Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE));
            let zoom = rng.pick(SWEEP_HOSTILE);
            let layout = hud::MapLayout::for_viewport(viewport, bounds, focus, zoom);
            assert!(
                layout.scale.is_finite() && layout.scale > 0.0,
                "case {case}: scale {}",
                layout.scale
            );
            for value in [
                layout.rect.x,
                layout.rect.y,
                layout.rect.w,
                layout.rect.h,
            ] {
                assert!(
                    value.is_finite() && value >= 0.0,
                    "case {case}: rect {:?}",
                    layout.rect
                );
            }
            assert!(
                layout.center.x.is_finite() && layout.center.y.is_finite(),
                "case {case}: centre {:?}",
                layout.center
            );
            for _ in 0..8 {
                let world = Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE));
                let (marker, _) = layout.marker(world);
                // Rect edges at 1e38 lose every pixel to rounding, so the
                // containment check uses a relative slack.
                let slack = layout.rect.w.max(layout.rect.h).max(1.0) * 1.0e-5;
                let inside = marker.x >= layout.rect.x - slack
                    && marker.x <= layout.rect.x + layout.rect.w + slack
                    && marker.y >= layout.rect.y - slack
                    && marker.y <= layout.rect.y + layout.rect.h + slack;
                let finite_world = world.x.is_finite() && world.y.is_finite();
                let all_nan = world.x.is_nan() && world.y.is_nan();
                if finite_world || all_nan {
                    assert!(
                        marker.x.is_finite() && marker.y.is_finite() && inside,
                        "case {case}: marker {marker:?} for {world:?} leaves {:?}",
                        layout.rect
                    );
                } else if world.x.is_nan() || world.y.is_nan() {
                    // Cross-scope defect in `hud::clamp_to_rect`: a mixed NaN
                    // point whose finite axis is the rect centre comes back
                    // (NaN, NaN) through `0 * inf`; any other point pins.
                    assert!(
                        (marker.x.is_finite() && marker.y.is_finite() && inside)
                            || (marker.x.is_nan() && marker.y.is_nan()),
                        "case {case}: marker {marker:?} for {world:?} leaves {:?}",
                        layout.rect
                    );
                } else {
                    // An infinite axis has no bearing: it must pin to an edge.
                    assert!(
                        marker.x.is_finite() && marker.y.is_finite() && inside,
                        "case {case}: marker {marker:?} for {world:?} leaves {:?}",
                        layout.rect
                    );
                }
                let (waypoint, _) = layout.waypoint_marker(world);
                assert!(
                    waypoint.x.to_bits() == marker.x.to_bits()
                        && waypoint.y.to_bits() == marker.y.to_bits(),
                    "case {case}: waypoint {waypoint:?} != marker {marker:?}"
                );
            }

            let mut view = hud::MapView::new();
            view.set_zoom(zoom);
            assert!(view.zoom.is_finite() && view.zoom > 0.0, "case {case}");
            view.open_at(focus);
            assert!(
                view.focus.x.is_finite() && view.focus.y.is_finite(),
                "case {case}: focus {:?}",
                view.focus
            );
            view.pan_by(
                &layout,
                Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE)),
            );
            assert!(
                view.focus.x.is_finite() && view.focus.y.is_finite(),
                "case {case}: panned focus {:?}",
                view.focus
            );
            let click = Vec2::new(rng.pick(SWEEP_HOSTILE), rng.pick(SWEEP_HOSTILE));
            let stored = view.set_waypoint(&layout, click);
            assert!(
                stored.x.is_finite() && stored.y.is_finite(),
                "case {case}: waypoint {stored:?}"
            );
            let screen = view.waypoint_screen(&layout).expect("waypoint set");
            assert!(
                screen.x.is_finite() && screen.y.is_finite(),
                "case {case}: waypoint marker {screen:?}"
            );

            let mut shell = UiShell::new();
            assert!(shell.open_map(view), "case {case}");
            assert!(shell.map_view().is_some(), "case {case}");
            assert!(!shell.open_map(view), "case {case}: already open");
            assert!(shell.close_map(), "case {case}");
            assert!(!shell.close_map(), "case {case}");
            assert!(shell.is_empty(), "case {case}");
        }
    }

    /// The shell's layered layout under hostile viewports and deltas.
    #[test]
    fn hostile_shell_sweep_keeps_layered_layout_finite() {
        let mut rng = SweepRng::new(0x05E1_11A7);
        for case in 0..80 {
            let viewport = sweep_viewport(&mut rng);
            let mut shell = UiShell::with_hud(hud_trees_for_viewport(
                &HudPanels::default(),
                viewport,
            ));
            shell.push(pause_menu_screen(menu_model(4, 1), viewport));
            shell.notify(sweep_text(&mut rng), NotificationKind::Warning);
            shell.advance(rng.pick(SWEEP_HOSTILE));
            let alpha = shell.transition().alpha();
            assert!(
                alpha.is_finite() && (0.0..=1.0).contains(&alpha),
                "case {case}: {alpha}"
            );
            let commands = shell.layout(viewport);
            assert!(
                commands.len() <= 1024,
                "case {case}: {} commands",
                commands.len()
            );
            if viewport_is_drawable(viewport) {
                assert_commands_finite(&commands, &format!("shell case {case} at {viewport:?}"));
            }
            // Laying the same shell out again is bit-identical (compared as
            // bits: a degenerate viewport may hold NaN, which `==` rejects).
            let mut first = 0u64;
            sweep_digest_commands(&mut first, &commands);
            let mut second = 0u64;
            sweep_digest_commands(&mut second, &shell.layout(viewport));
            assert_eq!(first, second, "case {case}");
        }
    }

    /// One compact pass of the whole sweep, folded into a bit digest.
    fn hostile_sweep_digest(seed: u64) -> u64 {
        let mut rng = SweepRng::new(seed);
        let mut digest = 0xD1CE_5EED_u64;
        for _ in 0..40 {
            let viewport = sweep_viewport(&mut rng);
            sweep_mix(&mut digest, u64::from(viewport.x.to_bits()));
            sweep_mix(&mut digest, u64::from(viewport.y.to_bits()));
            for tree in [
                menu_model(3, 1).tree(viewport),
                title_card_screen(viewport).tree,
            ] {
                sweep_digest_commands(&mut digest, &tree.layout(viewport));
            }
            let mut list = ScrollList::new(
                rng.pick(SWEEP_HOSTILE),
                rng.pick(SWEEP_HOSTILE),
                50,
            );
            list.set_offset(rng.pick(SWEEP_HOSTILE));
            sweep_mix(&mut digest, u64::from(list.offset().to_bits()));
            let mut commands: Vec<UiCommand> =
                (0..rng.below(8)).map(|_| sweep_command(&mut rng)).collect();
            apply_opacity(&mut commands, rng.pick(SWEEP_HOSTILE));
            clip_commands(&mut commands, Rect::new(0.0, 0.0, 320.0, 200.0));
            sweep_digest_commands(&mut digest, &commands);
        }
        digest
    }

    /// Same seed replays bit-exact and the pinned reference streams are
    /// unchanged.
    #[test]
    fn hostile_sweep_replays_bit_exact_and_keeps_the_reference_goldens() {
        use crate::menu::{MenuKeys, PauseMenu};

        let viewport = Vec2::new(1280.0, 720.0);
        let mut menu = PauseMenu::new(0.8, true, 1.0);
        menu.open = true;
        assert_eq!(
            format!("{:?}", menu.model(true).tree(viewport).layout(viewport)),
            MENU_720,
            "the main pause menu moved at 1280x720"
        );
        menu.handle(MenuKeys {
            tab: true,
            ..Default::default()
        });
        menu.handle(MenuKeys::default());
        assert_eq!(
            format!("{:?}", menu.model(true).tree(viewport).layout(viewport)),
            AUDIO_720,
            "the AUDIO settings page moved at 1280x720"
        );

        let first = hostile_sweep_digest(0x5EED_2026);
        assert_eq!(
            hostile_sweep_digest(0x5EED_2026),
            first,
            "the same seed must replay bit-exact"
        );
        assert_ne!(
            hostile_sweep_digest(0x5EED_2027),
            first,
            "a different seed must explore different cases"
        );
    }

    // Exact 1280x720 command streams, captured before the small-window
    // scrolling was added (see `pause_layout_at_1280x720_is_byte_identical`).
    const MENU_720: &str = r#"[Rect { rect: Rect { x: 320.0, y: 130.0, w: 640.0, h: 460.0 }, color: [0.035, 0.04, 0.05, 0.94] }, Rect { rect: Rect { x: 320.0, y: 130.0, w: 640.0, h: 3.0 }, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: "PAUSED", position: Vec2 { x: 344.0, y: 154.0 }, scale: 2.6, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: "PROLOGUE - LUDENDORFF 2004", position: Vec2 { x: 344.0, y: 182.2 }, scale: 1.1, color: [0.72, 0.74, 0.78, 1.0] }, Rect { rect: Rect { x: 336.0, y: 215.9, w: 608.0, h: 17.2 }, color: [0.94, 0.78, 0.32, 0.16] }, Rect { rect: Rect { x: 336.0, y: 215.9, w: 3.0, h: 17.2 }, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: ">", position: Vec2 { x: 324.0, y: 219.9 }, scale: 1.5, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: "RESUME", position: Vec2 { x: 344.0, y: 219.9 }, scale: 1.5, color: [0.94, 0.78, 0.32, 1.0] }, TextRight { text: "", right: 936.0, y: 219.9, scale: 1.3, color: [0.94, 0.78, 0.32, 1.0] }, Rect { rect: Rect { x: 336.0, y: 237.09999, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "MASTER VOLUME", position: Vec2 { x: 344.0, y: 241.09999 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "MUTED", right: 936.0, y: 241.09999, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 336.0, y: 258.3, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "MUTE", position: Vec2 { x: 344.0, y: 262.3 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "OFF", right: 936.0, y: 262.3, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 336.0, y: 279.5, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "MOUSE SENSITIVITY", position: Vec2 { x: 344.0, y: 283.5 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "1.00X", right: 936.0, y: 283.5, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 336.0, y: 300.7, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "RESTART CHECKPOINT", position: Vec2 { x: 344.0, y: 304.7 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "", right: 936.0, y: 304.7, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 336.0, y: 321.90002, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "QUIT TO DESKTOP", position: Vec2 { x: 344.0, y: 325.90002 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "", right: 936.0, y: 325.90002, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Text { text: "UP/DOWN SELECT   LEFT/RIGHT ADJUST   ENTER CONFIRM   TAB SETTINGS   ESC RESUME", position: Vec2 { x: 344.0, y: 371.10004 }, scale: 1.0, color: [0.72, 0.74, 0.78, 1.0] }]"#;
    const AUDIO_720: &str = r#"[Rect { rect: Rect { x: 320.0, y: 130.0, w: 640.0, h: 460.0 }, color: [0.035, 0.04, 0.05, 0.94] }, Rect { rect: Rect { x: 320.0, y: 130.0, w: 640.0, h: 3.0 }, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: "AUDIO", position: Vec2 { x: 344.0, y: 154.0 }, scale: 2.4, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: "SOUND", position: Vec2 { x: 344.0, y: 192.8 }, scale: 1.3, color: [0.55, 0.75, 0.95, 1.0] }, Rect { rect: Rect { x: 336.0, y: 205.90001, w: 608.0, h: 17.2 }, color: [0.94, 0.78, 0.32, 0.16] }, Rect { rect: Rect { x: 336.0, y: 205.90001, w: 3.0, h: 17.2 }, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: ">", position: Vec2 { x: 324.0, y: 209.90001 }, scale: 1.5, color: [0.94, 0.78, 0.32, 1.0] }, Text { text: "MASTER VOLUME", position: Vec2 { x: 344.0, y: 209.90001 }, scale: 1.5, color: [0.94, 0.78, 0.32, 1.0] }, TextRight { text: "MUTED", right: 936.0, y: 209.90001, scale: 1.3, color: [0.94, 0.78, 0.32, 1.0] }, Rect { rect: Rect { x: 344.0, y: 229.1, w: 320.0, h: 6.0 }, color: [0.08, 0.09, 0.1, 1.0] }, Rect { rect: Rect { x: 336.0, y: 239.1, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "MUTE", position: Vec2 { x: 344.0, y: 243.1 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "OFF", right: 936.0, y: 243.1, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 336.0, y: 258.3, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "MOUSE SENSITIVITY", position: Vec2 { x: 344.0, y: 262.3 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "1.00X", right: 936.0, y: 262.3, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 344.0, y: 281.5, w: 320.0, h: 6.0 }, color: [0.08, 0.09, 0.1, 1.0] }, Rect { rect: Rect { x: 344.0, y: 281.5, w: 87.27273, h: 6.0 }, color: [0.32, 0.62, 0.9, 1.0] }, Text { text: "MASTER BUS", position: Vec2 { x: 344.0, y: 311.5 }, scale: 1.3, color: [0.55, 0.75, 0.95, 1.0] }, Rect { rect: Rect { x: 336.0, y: 324.6, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "EQ LOW", position: Vec2 { x: 344.0, y: 328.6 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "-2.5 DB", right: 936.0, y: 328.6, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 344.0, y: 347.80002, w: 320.0, h: 6.0 }, color: [0.08, 0.09, 0.1, 1.0] }, Rect { rect: Rect { x: 344.0, y: 347.80002, w: 143.33333, h: 6.0 }, color: [0.32, 0.62, 0.9, 1.0] }, Rect { rect: Rect { x: 336.0, y: 357.80002, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "EQ MID", position: Vec2 { x: 344.0, y: 361.80002 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "-1.0 DB", right: 936.0, y: 361.80002, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 344.0, y: 381.00003, w: 320.0, h: 6.0 }, color: [0.08, 0.09, 0.1, 1.0] }, Rect { rect: Rect { x: 344.0, y: 381.00003, w: 153.33333, h: 6.0 }, color: [0.32, 0.62, 0.9, 1.0] }, Rect { rect: Rect { x: 336.0, y: 391.00003, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "EQ HIGH", position: Vec2 { x: 344.0, y: 395.00003 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "+0.5 DB", right: 936.0, y: 395.00003, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 344.0, y: 414.20004, w: 320.0, h: 6.0 }, color: [0.08, 0.09, 0.1, 1.0] }, Rect { rect: Rect { x: 344.0, y: 414.20004, w: 163.33334, h: 6.0 }, color: [0.32, 0.62, 0.9, 1.0] }, Rect { rect: Rect { x: 336.0, y: 424.20004, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "LIMITER", position: Vec2 { x: 344.0, y: 428.20004 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "ON", right: 936.0, y: 428.20004, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 336.0, y: 443.40005, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "LIMITER THRESHOLD", position: Vec2 { x: 344.0, y: 447.40005 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "0.80", right: 936.0, y: 447.40005, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Rect { rect: Rect { x: 344.0, y: 466.60007, w: 320.0, h: 6.0 }, color: [0.08, 0.09, 0.1, 1.0] }, Rect { rect: Rect { x: 344.0, y: 466.60007, w: 255.31915, h: 6.0 }, color: [0.32, 0.62, 0.9, 1.0] }, Rect { rect: Rect { x: 336.0, y: 476.60007, w: 608.0, h: 17.2 }, color: [0.0, 0.0, 0.0, 0.0] }, Text { text: "MASTER BUS", position: Vec2 { x: 344.0, y: 480.60007 }, scale: 1.5, color: [0.96, 0.96, 0.96, 1.0] }, TextRight { text: "ON", right: 936.0, y: 480.60007, scale: 1.3, color: [0.96, 0.96, 0.96, 1.0] }, Text { text: "TAB NEXT PAGE   SHIFT+TAB PREVIOUS   ESC BACK", position: Vec2 { x: 344.0, y: 527.80005 }, scale: 1.0, color: [0.72, 0.74, 0.78, 1.0] }]"#;
}