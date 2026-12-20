//! Bitmap 5x7 font and the mission HUD overlay.
//!
//! All drawing happens inside an orthographic 2D projection set up by
//! [`crate::render::begin_2d`]. The retained HUD panels reuse their widget
//! trees and command buffer between frames, and every text overlay — ammo,
//! money, hostiles, speed, status line, pause-menu row values — formats into a
//! per-thread scratch [`String`] instead of a fresh one, so a steady frame in
//! either the HUD or the pause menu does not allocate.
//!
//! Two invariants keep that true, and both have pins: the writers in this file
//! take `&mut String` and reuse its capacity (`reuse_string`,
//! `write_ammo_pair`, `write_money`, `write_hostiles`, `write_menu_value`,
//! `reuse_optional_string`), and the layout path in [`crate::ui`] writes
//! wrapped paragraphs straight into the reused command buffers
//! (`Widget::Paragraph` / `CommandWriter::append_text`) rather than building
//! `Vec<String>` lines. A `format!` or `to_string` in a draw function is
//! therefore a regression against this promise, not a convenience. See
//! `docs/reviews/qa-prologue-render.md` (M-01).

// These are thin wrappers over OpenGL entry points: every one requires a
// current GL context. That single contract is documented here instead of on
// each function.
#![allow(clippy::missing_safety_doc)]

use ow_math::{Mat4, Vec2};
use ow_platform::gl;

use crate::audio::SubtitleEvent;
use crate::render::{begin_2d, end_2d};
use crate::ui::Rect;

// ---------------------------------------------------------------------------
// Font
// ---------------------------------------------------------------------------

/// 5 columns x 7 rows, one bit per pixel, LSB = top row.
pub fn glyph(c: char) -> [u8; 5] {
    match c.to_ascii_uppercase() {
        '0' => [0x3E, 0x51, 0x49, 0x45, 0x3E],
        '1' => [0x00, 0x42, 0x7F, 0x40, 0x00],
        '2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        '3' => [0x21, 0x41, 0x45, 0x4B, 0x31],
        '4' => [0x18, 0x14, 0x12, 0x7F, 0x10],
        '5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        '6' => [0x3C, 0x4A, 0x49, 0x49, 0x30],
        '7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        '8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        '9' => [0x06, 0x49, 0x49, 0x29, 0x1E],
        'A' => [0x7E, 0x11, 0x11, 0x11, 0x7E],
        'B' => [0x7F, 0x49, 0x49, 0x49, 0x36],
        'C' => [0x3E, 0x41, 0x41, 0x41, 0x22],
        'D' => [0x7F, 0x41, 0x41, 0x22, 0x1C],
        'E' => [0x7F, 0x49, 0x49, 0x49, 0x41],
        'F' => [0x7F, 0x09, 0x09, 0x09, 0x01],
        'G' => [0x3E, 0x41, 0x49, 0x49, 0x7A],
        'H' => [0x7F, 0x08, 0x08, 0x08, 0x7F],
        'I' => [0x00, 0x41, 0x7F, 0x41, 0x00],
        'J' => [0x20, 0x40, 0x41, 0x3F, 0x01],
        'K' => [0x7F, 0x08, 0x14, 0x22, 0x41],
        'L' => [0x7F, 0x40, 0x40, 0x40, 0x40],
        'M' => [0x7F, 0x02, 0x0C, 0x02, 0x7F],
        'N' => [0x7F, 0x04, 0x08, 0x10, 0x7F],
        'O' => [0x3E, 0x41, 0x41, 0x41, 0x3E],
        'P' => [0x7F, 0x09, 0x09, 0x09, 0x06],
        'Q' => [0x3E, 0x41, 0x51, 0x21, 0x5E],
        'R' => [0x7F, 0x09, 0x19, 0x29, 0x46],
        'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        'T' => [0x01, 0x01, 0x7F, 0x01, 0x01],
        'U' => [0x3F, 0x40, 0x40, 0x40, 0x3F],
        'V' => [0x1F, 0x20, 0x40, 0x20, 0x1F],
        'W' => [0x7F, 0x20, 0x18, 0x20, 0x7F],
        'X' => [0x63, 0x14, 0x08, 0x14, 0x63],
        'Y' => [0x07, 0x08, 0x70, 0x08, 0x07],
        'Z' => [0x61, 0x51, 0x49, 0x45, 0x43],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00],
        '-' => [0x08, 0x08, 0x08, 0x08, 0x08],
        ':' => [0x00, 0x36, 0x36, 0x00, 0x00],
        '|' => [0x00, 0x00, 0x7F, 0x00, 0x00],
        '[' => [0x00, 0x7F, 0x41, 0x41, 0x00],
        ']' => [0x00, 0x41, 0x41, 0x7F, 0x00],
        '(' => [0x00, 0x1C, 0x22, 0x41, 0x00],
        ')' => [0x00, 0x41, 0x22, 0x1C, 0x00],
        '/' => [0x20, 0x10, 0x08, 0x04, 0x02],
        '.' => [0x00, 0x60, 0x60, 0x00, 0x00],
        ',' => [0x00, 0x50, 0x30, 0x00, 0x00],
        '!' => [0x00, 0x00, 0x5F, 0x00, 0x00],
        '?' => [0x02, 0x01, 0x51, 0x09, 0x06],
        '+' => [0x08, 0x08, 0x3E, 0x08, 0x08],
        '*' => [0x14, 0x08, 0x3E, 0x08, 0x14],
        '%' => [0x23, 0x13, 0x08, 0x64, 0x62],
        '#' => [0x14, 0x7F, 0x14, 0x7F, 0x14],
        '>' => [0x00, 0x41, 0x22, 0x14, 0x08],
        '<' => [0x00, 0x08, 0x14, 0x22, 0x41],
        _ => [0x7F, 0x41, 0x41, 0x41, 0x7F], // hollow box
    }
}

pub const CHAR_W: f32 = 6.0;
pub const CHAR_H: f32 = 7.0;

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

pub unsafe fn rect(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
    #[cfg(test)]
    note_primitive();
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_QUADS);
    gl::glVertex2f(x, y);
    gl::glVertex2f(x + w, y);
    gl::glVertex2f(x + w, y + h);
    gl::glVertex2f(x, y + h);
    gl::glEnd();
}

pub unsafe fn rect_outline(x: f32, y: f32, w: f32, h: f32, line_w: f32, color: [f32; 4]) {
    #[cfg(test)]
    note_primitive();
    gl::glLineWidth(line_w);
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_LINE_LOOP);
    gl::glVertex2f(x, y);
    gl::glVertex2f(x + w, y);
    gl::glVertex2f(x + w, y + h);
    gl::glVertex2f(x, y + h);
    gl::glEnd();
}

pub unsafe fn line(x0: f32, y0: f32, x1: f32, y1: f32, w: f32, color: [f32; 4]) {
    #[cfg(test)]
    note_primitive();
    gl::glLineWidth(w);
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_LINES);
    gl::glVertex2f(x0, y0);
    gl::glVertex2f(x1, y1);
    gl::glEnd();
}

pub unsafe fn circle(cx: f32, cy: f32, r: f32, segments: usize, color: [f32; 4]) {
    #[cfg(test)]
    note_primitive();
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_TRIANGLE_FAN);
    gl::glVertex2f(cx, cy);
    for i in 0..=segments {
        let a = (i as f32 / segments as f32) * std::f32::consts::TAU;
        gl::glVertex2f(cx + a.cos() * r, cy + a.sin() * r);
    }
    gl::glEnd();
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn ring(
    cx: f32,
    cy: f32,
    r_in: f32,
    r_out: f32,
    start_deg: f32,
    sweep_deg: f32,
    segments: usize,
    color: [f32; 4],
) {
    #[cfg(test)]
    note_primitive();
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_QUAD_STRIP);
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let a = (start_deg + t * sweep_deg).to_radians();
        let (c, s) = (a.cos(), a.sin());
        gl::glVertex2f(cx + c * r_in, cy + s * r_in);
        gl::glVertex2f(cx + c * r_out, cy + s * r_out);
    }
    gl::glEnd();
}

/// Draws a filled wedge (used for the minimap facing cone).
pub unsafe fn wedge(cx: f32, cy: f32, r: f32, start_deg: f32, sweep_deg: f32, segments: usize, color: [f32; 4]) {
    #[cfg(test)]
    note_primitive();
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_TRIANGLE_FAN);
    gl::glVertex2f(cx, cy);
    for i in 0..=segments {
        let a = (start_deg + (i as f32 / segments as f32) * sweep_deg).to_radians();
        gl::glVertex2f(cx + a.cos() * r, cy + a.sin() * r);
    }
    gl::glEnd();
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------
//
// A text run is one draw call: the glyph quads of the whole run are collected
// into a reused buffer and submitted inside a single `glBegin(GL_QUADS)` /
// `glEnd` pair. The quad order is the historical per-glyph order (character,
// then column, then row), so the batched stream is exactly the concatenation
// of the old one-`glBegin`-per-glyph draws.

/// One glyph quad in submission order: `[x0, y0, x1, y1]`.
type Quad = [f32; 4];

thread_local! {
    /// Reused vertex buffer for a text run, so batching allocates nothing.
    static TEXT_QUADS: std::cell::RefCell<Vec<Quad>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Appends one glyph's lit-pixel quads at origin `(x, y)` to `out`.
fn push_char_quads(c: char, x: f32, y: f32, scale: f32, out: &mut Vec<Quad>) {
    for (col, &bits) in glyph(c).iter().enumerate() {
        for row in 0..7i32 {
            if bits & (1 << row) != 0 {
                let px = x + col as f32 * scale;
                let py = y + row as f32 * scale;
                out.push([px, py, px + scale, py + scale]);
            }
        }
    }
}

/// Appends a whole text run's quads to `out`, in per-glyph draw order.
fn push_text_quads(s: &str, x: f32, y: f32, scale: f32, out: &mut Vec<Quad>) {
    let mut cx = x;
    for c in s.chars() {
        push_char_quads(c, cx, y, scale, out);
        cx += CHAR_W * scale;
    }
}

/// Submits `quads` as one `GL_QUADS` batch: the single draw call of a run.
///
/// An empty batch is skipped entirely (a run of spaces used to emit one empty
/// `glBegin`/`glEnd` per glyph). Every primitive in this module sets its own
/// colour before drawing, so not touching the colour state here is not
/// observable.
unsafe fn submit_quads(quads: &[Quad], color: [f32; 4]) {
    if quads.is_empty() {
        return;
    }
    #[cfg(test)]
    {
        QUAD_DRAWS.with(|draws| draws.set(draws.get() + 1));
        note_primitive();
    }
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_QUADS);
    for quad in quads {
        gl::glVertex2f(quad[0], quad[1]);
        gl::glVertex2f(quad[2], quad[1]);
        gl::glVertex2f(quad[2], quad[3]);
        gl::glVertex2f(quad[0], quad[3]);
    }
    gl::glEnd();
}

/// Draws one character as a single text run.
pub unsafe fn char_at(c: char, x: f32, y: f32, scale: f32, color: [f32; 4]) {
    let mut buf = [0u8; 4];
    text(c.encode_utf8(&mut buf), x, y, scale, color);
}

/// Draws a text run: every glyph quad goes into one reused buffer and the run
/// is submitted as one `GL_QUADS` draw.
pub unsafe fn text(s: &str, x: f32, y: f32, scale: f32, color: [f32; 4]) {
    #[cfg(test)]
    capture_text_run(s, x, y, scale, color);
    TEXT_QUADS.with(|buffer| {
        let mut quads = buffer.borrow_mut();
        quads.clear();
        push_text_quads(s, x, y, scale, &mut quads);
        submit_quads(&quads, color);
    });
}

#[cfg(test)]
thread_local! {
    /// Batch submissions made by [`submit_quads`] on this thread: the batching
    /// pin's draw-call counter.
    static QUAD_DRAWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Vertex-emitting primitives submitted on this thread. The degenerate
    /// viewport pins assert a skipped 2D site emits none.
    static PRIMITIVES_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Text runs captured from the real [`text`] path while armed by
    /// [`with_text_capture`].
    static TEXT_CAPTURE: std::cell::RefCell<Option<Vec<TextRun>>> =
        const { std::cell::RefCell::new(None) };
}

/// Counts one submitted primitive in test builds.
#[cfg(test)]
fn note_primitive() {
    PRIMITIVES_DRAWN.with(|draws| draws.set(draws.get() + 1));
}

/// Primitive draws submitted on this thread since the last reset, for tests.
#[cfg(test)]
pub(crate) fn primitives_drawn() -> usize {
    PRIMITIVES_DRAWN.with(|draws| draws.get())
}

/// Resets the primitive counter before a measured draw.
#[cfg(test)]
pub(crate) fn reset_primitives_drawn() {
    PRIMITIVES_DRAWN.with(|draws| draws.set(0));
}

/// One text run as [`text`] received it, for the bit-identical pins.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
struct TextRun {
    text: String,
    x: f32,
    y: f32,
    scale: f32,
    color: [f32; 4],
}

#[cfg(test)]
fn capture_text_run(s: &str, x: f32, y: f32, scale: f32, color: [f32; 4]) {
    TEXT_CAPTURE.with(|capture| {
        if let Some(runs) = capture.borrow_mut().as_mut() {
            runs.push(TextRun {
                text: s.to_string(),
                x,
                y,
                scale,
                color,
            });
        }
    });
}

/// Runs `f` while capturing every text run it draws, and returns them.
#[cfg(test)]
fn with_text_capture<T>(f: impl FnOnce() -> T) -> (T, Vec<TextRun>) {
    TEXT_CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
    let value = f();
    let runs = TEXT_CAPTURE
        .with(|capture| capture.borrow_mut().take())
        .unwrap_or_default();
    (value, runs)
}

pub unsafe fn text_shadow(s: &str, x: f32, y: f32, scale: f32, color: [f32; 4]) {
    text(s, x + scale, y + scale, scale, [0.0, 0.0, 0.0, color[3] * 0.85]);
    text(s, x, y, scale, color);
}

pub fn text_width(s: &str, scale: f32) -> f32 {
    s.chars().count() as f32 * CHAR_W * scale
}

/// Clear space kept between a viewport-fitted HUD element and the window
/// edge. Every element laid out from measured text goes through
/// [`centered_x`], [`right_aligned_x`] or [`centered_origin`] so a resize
/// cannot push it past this margin.
pub const SAFE_INSET: f32 = 4.0;

/// Right-hand margin of the status line, outside [`SAFE_INSET`].
pub const STATUS_MARGIN: f32 = 12.0;

/// Horizontal padding inside a subtitle or prompt panel.
pub const TEXT_PANEL_PAD: f32 = 14.0;

/// Width used by the placement helpers: a negative measurement reads as 0 and
/// a non-finite one as "as wide as the screen", so a broken measurement pins
/// the element to the safe inset instead of walking it off an edge.
fn placement_width(width: f32, win_w: f32) -> f32 {
    if width.is_finite() {
        width.max(0.0)
    } else {
        win_w
    }
}

/// Left edge of a `width`-wide run centred on a `win_w`-wide viewport.
///
/// The run is pushed inside [`SAFE_INSET`] when it fits, and pinned to the
/// inset when it is wider than the viewport: a long prompt loses its
/// right-hand end instead of hanging off both sides.
pub fn centered_x(win_w: f32, width: f32) -> f32 {
    let win_w = sanitize_extent(win_w);
    ((win_w - placement_width(width, win_w)) * 0.5).max(SAFE_INSET)
}

/// Left edge of a `width`-wide run right-aligned on a `win_w`-wide viewport,
/// kept inside [`SAFE_INSET`] like [`centered_x`].
///
/// The offset comes from the measured run, not from a fixed pixel budget, so a
/// four-digit frame rate or an eighty-minute clock cannot run off the edge.
pub fn right_aligned_x(win_w: f32, width: f32) -> f32 {
    let win_w = sanitize_extent(win_w);
    (win_w - placement_width(width, win_w) - STATUS_MARGIN).max(SAFE_INSET)
}

/// Distance from the right edge at which the status line has always started.
///
/// The pre-wave-18 readout was drawn at a fixed `win_w - 168.0`, which is where
/// it still belongs on a roomy window — moving it to the measured
/// [`right_aligned_x`] would have shifted it 72 px right at 1280×720, and a
/// repositioned readout is a visible change that no status-line defect requires.
pub const STATUS_ANCHOR: f32 = 168.0;

/// Left edge of the status line: the historical [`STATUS_ANCHOR`] whenever the
/// text fits, otherwise the measured [`right_aligned_x`] so a four-digit frame
/// rate and an eighty-minute clock cannot run off the right edge.
pub fn status_x(win_w: f32, width: f32) -> f32 {
    let win_w = sanitize_extent(win_w);
    (win_w - STATUS_ANCHOR)
        .min(right_aligned_x(win_w, width))
        .max(SAFE_INSET)
}

/// Top-left origin that centres `panel` inside `viewport`.
///
/// A panel larger than the viewport pins to the origin instead of hanging off
/// the top-left corner, so its title and first rows stay readable.
pub fn centered_origin(viewport: Vec2, panel: Vec2) -> Vec2 {
    let (vw, vh) = (sanitize_extent(viewport.x), sanitize_extent(viewport.y));
    Vec2::new(
        ((vw - placement_width(panel.x, vw)) * 0.5).max(0.0),
        ((vh - placement_width(panel.y, vh)) * 0.5).max(0.0),
    )
}

pub unsafe fn text_centered(s: &str, cx: f32, y: f32, scale: f32, color: [f32; 4]) {
    text_shadow(s, cx - text_width(s, scale) * 0.5, y, scale, color);
}

// ---------------------------------------------------------------------------
// Pause-menu geometry
// ---------------------------------------------------------------------------

/// Width of the pause panel at and above the reference window size.
pub const PAUSE_PANEL_W: f32 = 640.0;

/// Height of the pause panel at and above the reference window size.
///
/// The panel is deliberately taller than the menu it holds (the tallest page,
/// AUDIO, needs [`PAUSE_CONTENT_H`]), because shrinking it on a roomy window
/// would move a menu that has no defect there.
pub const PAUSE_PANEL_H: f32 = 460.0;

/// Gap the panel keeps to the window edge when the window is smaller than it.
pub const PAUSE_PANEL_MARGIN: f32 = 8.0;

/// Tallest content the pause surface has to show, measured from the shipped
/// widget trees at 1280x720.
///
/// AUDIO is the tallest page (two sliders and three section headers); the main
/// menu needs 248.1 px and the other pages less. The value is derived, not
/// chosen: `pause_panel_rect_covers_the_tallest_page` re-measures every page
/// and fails when a row is added, so the constant cannot quietly become a lie.
pub const PAUSE_CONTENT_H: f32 = 404.8;

/// Smallest window height the full pause panel is laid out for, including the
/// panel's edge margin.
///
/// Below it the pause surface is not refused: it switches to the scrolling
/// compact layout in [`crate::ui`], which keeps the selected row visible in a
/// whole-item window instead of clipping the menu.
pub const PAUSE_MIN_VIEWPORT_H: f32 = PAUSE_CONTENT_H + 2.0 * PAUSE_PANEL_MARGIN;

/// Whether the full pause panel fits `viewport`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseFit {
    /// The menu fits: every row and the footer are inside the full panel.
    Fits,
    /// The window is shorter than [`PAUSE_MIN_VIEWPORT_H`], so the pause
    /// surface is drawn as the scrolling compact layout in [`crate::ui`]
    /// instead of a clipped full panel.
    TooSmall,
}

/// See [`PauseFit`].
///
/// The check is on height only: the panel clamps its own width and the compact
/// layout fits its rows and text to that width, so a narrow window is still
/// readable.
pub fn pause_menu_fit(viewport: Vec2) -> PauseFit {
    if sanitize_extent(viewport.y) >= PAUSE_MIN_VIEWPORT_H {
        PauseFit::Fits
    } else {
        PauseFit::TooSmall
    }
}

/// Panel rectangle for the pause surface: [`PAUSE_PANEL_W`] x
/// [`PAUSE_PANEL_H`] centred in `viewport`, shrunk to fit and kept inside the
/// window when the window is smaller.
///
/// Centring alone is not enough: at 360 px of height a 460 px panel centred by
/// [`centered_origin`] starts 50 px above the top edge and its title is drawn
/// off-screen. Clamping the height first and the position second keeps the
/// whole panel - title, rows and footer - inside the window it is drawn into,
/// and reproduces the reference rectangle exactly at 1280x720.
pub fn pause_panel_rect(viewport: Vec2) -> Rect {
    let (vw, vh) = (sanitize_extent(viewport.x), sanitize_extent(viewport.y));
    let w = PAUSE_PANEL_W.min((vw - 32.0).max(0.0));
    let h = PAUSE_PANEL_H.min((vh - 2.0 * PAUSE_PANEL_MARGIN).max(0.0));
    Rect::new(
        ((vw - w) * 0.5).max(0.0),
        ((vh - h) * 0.5).max(0.0),
        w,
        h,
    )
}

// ---------------------------------------------------------------------------
// Mission result panels
// ---------------------------------------------------------------------------

/// Height of the "mission passed" panel at and above the reference window size.
pub const MISSION_PASSED_PANEL_H: f32 = 260.0;

/// Height of the "mission failed" panel at and above the reference window size.
pub const MISSION_FAILED_PANEL_H: f32 = 168.0;

/// Gap a mission result panel keeps to the top and bottom window edge it is
/// clamped against.
///
/// The reference window has room to spare, so the gap only appears on a window
/// that is smaller than the panel's design size.
pub const MISSION_PANEL_MARGIN: f32 = 8.0;

/// Gap a mission result panel keeps to the left and right window edge.
///
/// Wider than [`MISSION_PANEL_MARGIN`] because that is the margin the pre-wave-20
/// `result_panel_width` already used (`viewport.x - 32.0`), and the horizontal
/// clamping it described was right - it was only ever a *width* clamp, with no
/// height to go with it.
pub const MISSION_PANEL_MARGIN_X: f32 = 16.0;

/// Whether a mission result panel fits the viewport at the size its content
/// needs.
///
/// Unlike the pause menu there is no single floor constant: the "failed" panel
/// carries a `reason` string whose length is not known at compile time, so the
/// caller measures its own panel and asks. Both axes are checked, because a
/// panel that is too narrow for its title clips exactly as badly as one that is
/// too short for its rows:
///
/// - height floor: `content_h + 2 * MISSION_PANEL_MARGIN`
/// - width floor: `min_w + 2 * MISSION_PANEL_MARGIN_X`
///
/// `min_w` is the widest line the panel cannot wrap or shrink (its title plus
/// its padding); `content_h` is its full measured height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissionFit {
    /// The measured content fits, so the panel is drawn (compressed if needed).
    Fits,
    /// The measured content does not fit, so the panel is refused entirely.
    TooSmall,
}

/// See [`MissionFit`].
pub fn mission_end_fit(viewport: Vec2, min_w: f32, content_h: f32) -> MissionFit {
    let needed_h = sanitize_extent(content_h) + 2.0 * MISSION_PANEL_MARGIN;
    let needed_w = sanitize_extent(min_w) + 2.0 * MISSION_PANEL_MARGIN_X;
    if sanitize_extent(viewport.y) >= needed_h && sanitize_extent(viewport.x) >= needed_w {
        MissionFit::Fits
    } else {
        MissionFit::TooSmall
    }
}

/// Width of a mission result panel: the design width, clamped to the window.
pub fn mission_panel_width(viewport: Vec2, preferred: f32) -> f32 {
    preferred.min((sanitize_extent(viewport.x) - 2.0 * MISSION_PANEL_MARGIN_X).max(0.0))
}

/// Top-left rectangle of a mission result panel.
///
/// Centred like it always was, then clamped so it never leaves the window: the
/// panel is never taller than `desired_h` and never taller than the window
/// allows. `content_h` is the panel's own measured height, so the panel can
/// shrink onto its content when the window is short but the content still fits
/// - it is never drawn shorter than what it has to show.
pub fn mission_panel_rect(
    viewport: Vec2,
    preferred_w: f32,
    desired_h: f32,
    content_h: f32,
) -> Rect {
    let vw = sanitize_extent(viewport.x);
    let vh = sanitize_extent(viewport.y);
    let w = mission_panel_width(viewport, preferred_w);
    let content = sanitize_extent(content_h);
    let want = desired_h.max(content);
    let room = (vh - 2.0 * MISSION_PANEL_MARGIN).max(0.0);
    // Compress onto the room the window gives, but never below the content: a
    // panel drawn shorter than its content would clip, which is the defect this
    // whole block exists to prevent. When even the content cannot fit, the
    // caller has already chosen the refusal card (see `mission_end_fit`), so a
    // panel compressed all the way to the room only ever exists for a caller
    // that asked for one anyway.
    let h = want.min(room).max(content.min(room));
    Rect::new(((vw - w) * 0.5).max(0.0), ((vh - h) * 0.5).max(0.0), w, h)
}

/// The card drawn instead of a mission result panel when the window is too
/// short for its content.
///
/// It keeps the two things the player cannot do without - which way the mission
/// went and the key that moves them on - and drops the detail (the run's
/// statistics on a pass, the reason and checkpoint on a failure), which is the
/// part a window this short cannot show. Nothing here is a link in a chain: the
/// key it names is handled by the app independently of the tree.
pub fn mission_too_small_tree(viewport: Vec2, passed: bool) -> crate::ui::UiTree {
    use crate::ui::{Align, Direction, StackLayout, Widget};

    let (title, body, gold) = if passed {
        (
            "MISSION PASSED",
            "THIS WINDOW IS TOO SHORT TO SHOW THE FULL SUMMARY. PRESS ENTER TO CONTINUE.",
            GOLD,
        )
    } else {
        (
            "MISSION FAILED",
            "THIS WINDOW IS TOO SHORT TO SHOW THE FULL REPORT. PRESS R TO RETRY.",
            [0.88, 0.24, 0.20, 1.0],
        )
    };
    let width = mission_panel_width(viewport, if passed { 520.0 } else { 480.0 });
    let children = vec![
        Widget::Label {
            text: title.to_string(),
            scale: 1.6,
            color: gold,
        },
        Widget::Spacer { height: 8.0 },
        Widget::Paragraph {
            text: body.to_string(),
            scale: 1.0,
            color: DIM,
            max_width: (width - 48.0).max(1.0),
        },
    ];
    let mut root = Widget::Panel {
        color: [0.035, 0.04, 0.05, 0.94],
        accent: Some(gold),
        size: None,
        layout: StackLayout {
            direction: Direction::Column,
            gap: 8.0,
            padding: 24.0,
            align: Align::Start,
        },
        children,
    };
    let content = crate::ui::widget_size(&root, width);
    let preferred: f32 = if passed { 520.0 } else { 480.0 };
    let panel = mission_panel_rect(viewport, preferred.max(content.x), 0.0, content.y);
    if let Widget::Panel { size, .. } = &mut root {
        *size = Some(Vec2::new(panel.w, panel.h));
    }
    crate::ui::UiTree::new(root).with_anchor(crate::ui::Anchor::TopLeft, Vec2::new(panel.x, panel.y))
}

/// Formats `n` with thousands separators: `1,234,567`, digits only.
///
/// The currency sign is the caller's: the HUD templates in [`crate::ui`] write
/// their own `$`, and [`write_haul`] does the same for the overlay readout.
pub fn format_money(n: u32) -> String {
    let mut out = String::with_capacity(12);
    write_money(&mut out, n);
    out
}

/// Appends `$1,234,567` to `out` (the caller owns clearing the buffer).
fn write_haul(out: &mut String, n: u32) {
    out.push('$');
    write_money(out, n);
}

/// Appends `1,234,567` to `out`, digits and separators only.
///
/// The digits go through a stack buffer: `u32::to_string()` would allocate,
/// which is exactly what this writer exists to avoid.
fn write_money(out: &mut String, n: u32) {
    let mut digits = [0u8; 10]; // u32::MAX has ten digits
    let mut len = 0;
    let mut value = n;
    loop {
        digits[len] = b'0' + (value % 10) as u8;
        value /= 10;
        len += 1;
        if value == 0 {
            break;
        }
    }
    for i in (0..len).rev() {
        out.push(digits[i] as char);
        // `i` is also the number of digits still unwritten after this one.
        if i > 0 && i.is_multiple_of(3) {
            out.push(',');
        }
    }
}

/// Appends `secs` as `MM:SS` to `out` (the caller owns clearing the buffer).
fn write_time(out: &mut String, secs: f32) {
    use std::fmt::Write;
    let total = secs.max(0.0) as u32;
    let _ = write!(out, "{:02}:{:02}", total / 60, total % 60);
}

pub fn format_time(secs: f32) -> String {
    let mut out = String::new();
    write_time(&mut out, secs);
    out
}

/// Appends `12 / 96` to `out` (the caller owns clearing the buffer).
fn write_ammo_pair(out: &mut String, magazine: u32, reserve: u32) {
    use std::fmt::Write;
    let _ = write!(out, "{magazine} / {reserve}");
}

/// Appends `HOSTILES: 7` to `out` (the caller owns clearing the buffer).
fn write_hostiles(out: &mut String, cops: u32) {
    use std::fmt::Write;
    let _ = write!(out, "HOSTILES: {cops}");
}

/// Writes the pause-menu row's value into `out` and reports whether it has one.
///
/// Clearing and writing in place is what lets the menu draw a steady frame
/// without allocating a `String` per row.
fn write_menu_value(
    out: &mut String,
    item: crate::menu::MenuItem,
    view: &PauseMenuView<'_>,
) -> bool {
    use std::fmt::Write;
    out.clear();
    match item {
        crate::menu::MenuItem::MasterVolume => {
            if view.muted {
                out.push_str("MUTED");
            } else {
                let _ = write!(out, "{:.0}%", view.volume * 100.0);
            }
        }
        crate::menu::MenuItem::Mute => out.push_str(if view.muted { "OFF" } else { "ON" }),
        crate::menu::MenuItem::Sensitivity => {
            let _ = write!(out, "{:.2}X", view.sensitivity);
        }
        crate::menu::MenuItem::Restart => {
            if view.restart_enabled {
                out.clear();
            } else {
                out.push_str("UNAVAILABLE");
            }
        }
        _ => out.clear(),
    }
    !out.is_empty()
}

/// Wanted stars the HUD should show: the live scripted level while the
/// mission is running (clamped to the five star slots), none on end screens.
pub fn wanted_stars(playing: bool, wanted: u32) -> u32 {
    if playing {
        wanted.min(5)
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// HUD widget state
// ---------------------------------------------------------------------------
//
// Every widget is a plain value with pure layout/state functions, so timing,
// clamping and geometry are testable without a GL context. The `draw_*`
// functions further down only rasterise what these describe.

/// Unit-range sanitiser shared by the HUD widgets.
///
/// One policy for non-finite magnitudes: NaN reads as empty (`0`), `+infinity`
/// clamps to full (`1`) and `-infinity` to `0`. Stateful animators follow the
/// companion policy documented on their `observe`/`update` methods: a NaN
/// *level* is ignored (state preserved) and a non-finite *delta* freezes.
fn sanitize_unit(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Edge-glow intensity for the damage vignette.
///
/// A hit kicks the intensity toward 1 and it fades linearly over
/// [`Self::FADE_SECONDS`]; rendering uses a quadratic falloff so the flash
/// snaps in and leaves softly.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DamageVignette {
    intensity: f32,
}

impl DamageVignette {
    /// Time a full-intensity flash takes to fade out completely.
    pub const FADE_SECONDS: f32 = 0.42;
    /// Intensity lost per second.
    pub const FADE_RATE: f32 = 1.0 / Self::FADE_SECONDS;
    /// Width of the edge band as a share of the shorter viewport side.
    pub const BAND_SHARE: f32 = 0.18;
    /// Peak alpha of the red edge.
    pub const PEAK_ALPHA: f32 = 0.45;

    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `amount` to the current intensity, clamped to 0..=1. NaN is
    /// ignored; infinite magnitudes clamp to full. Returns the new intensity.
    pub fn kick(&mut self, amount: f32) -> f32 {
        if !amount.is_nan() {
            self.intensity = (self.intensity + amount.max(0.0)).clamp(0.0, 1.0);
        }
        self.intensity
    }

    /// Raises the intensity to at least `amount` (a live damage value can
    /// drive the vignette without re-kicking it every frame). NaN is ignored;
    /// infinite magnitudes clamp to full.
    pub fn raise_to(&mut self, amount: f32) -> f32 {
        if !amount.is_nan() {
            self.intensity = self.intensity.max(amount.clamp(0.0, 1.0));
        }
        self.intensity
    }

    /// Fades by `dt` seconds (negative and non-finite deltas are ignored)
    /// and returns the new intensity.
    pub fn update(&mut self, dt: f32) -> f32 {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.intensity = (self.intensity - dt * Self::FADE_RATE).max(0.0);
        self.intensity
    }

    pub fn intensity(&self) -> f32 {
        self.intensity
    }

    pub fn is_active(&self) -> bool {
        self.intensity > 1e-3
    }

    /// Rendered opacity: quadratic falloff from the linear intensity.
    pub fn alpha(&self) -> f32 {
        (self.intensity * self.intensity).clamp(0.0, 1.0)
    }

    /// Colour of the vignette edge at the current intensity.
    pub fn color(&self) -> [f32; 4] {
        [0.55, 0.02, 0.02, (self.alpha() * Self::PEAK_ALPHA).clamp(0.0, 1.0)]
    }

    /// Edge band width in pixels for `viewport`.
    ///
    /// The width follows the linear intensity while the colour alpha follows
    /// [`Self::alpha`], so the perceived edge strength falls off quadratically.
    pub fn band_width(&self, viewport: Vec2) -> f32 {
        let short = sanitize_extent(viewport.x).min(sanitize_extent(viewport.y));
        (short * Self::BAND_SHARE * self.intensity).clamp(0.0, short)
    }

    /// Four edge bands (top, bottom, left, right) at the full band width.
    ///
    /// The side bands are inset by the band width so the corners are drawn
    /// exactly once.
    pub fn bands(&self, viewport: Vec2) -> [Rect; 4] {
        self.bands_at(viewport, 1.0)
    }

    /// Edge bands scaled by `scale` (used for the soft inner falloff).
    /// The scaled width is clamped to the viewport.
    pub fn bands_at(&self, viewport: Vec2, scale: f32) -> [Rect; 4] {
        let vw = sanitize_extent(viewport.x);
        let vh = sanitize_extent(viewport.y);
        // A non-finite scale freezes like every other non-finite step.
        let scale = if scale.is_finite() { scale.max(0.0) } else { 0.0 };
        let w = (self.band_width(viewport) * scale).min(vw).min(vh);
        let side_h = (vh - 2.0 * w).max(0.0);
        [
            Rect::new(0.0, 0.0, vw, w),
            Rect::new(0.0, vh - w, vw, w),
            Rect::new(0.0, w, w, side_h),
            Rect::new(vw - w, w, w, side_h),
        ]
    }
}

/// Feeds health changes into a [`DamageVignette`].
///
/// Health drops accumulate into a kick proportional to the damage taken;
/// healing and respawns never kick.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DamageWatcher {
    last_health: Option<f32>,
    /// Health lost since the last kick; small losses accumulate here instead
    /// of kicking the vignette on every frame.
    pending_loss: f32,
    pub vignette: DamageVignette,
}

impl DamageWatcher {
    /// Health lost for a full-intensity flash.
    pub const FULL_FLASH_DAMAGE: f32 = 20.0;
    /// Smallest kick for any nonzero damage.
    pub const MIN_KICK: f32 = 0.2;
    /// Health loss that must accumulate before the vignette kicks. Sub-frame
    /// damage (damage-over-time, regeneration jitter) stays below this and
    /// never saturates the flash.
    pub const MIN_ACCUMULATED_DAMAGE: f32 = 0.5;

    pub fn new() -> Self {
        Self::default()
    }

    /// Observes `health`, advances the fade by `dt` and returns the vignette
    /// intensity after the update.
    ///
    /// The fade is applied before the kick, so a hit observed on a long frame
    /// (a lag spike) is not kicked and faded away within the same call. Losses
    /// accumulate until [`Self::MIN_ACCUMULATED_DAMAGE`] before kicking; healing
    /// discards the accumulated remainder.
    pub fn observe(&mut self, health: f32, dt: f32) -> f32 {
        if !health.is_finite() {
            return self.vignette.update(dt);
        }
        self.vignette.update(dt);
        if let Some(previous) = self.last_health {
            let lost = previous - health;
            if lost > 0.0 {
                self.pending_loss += lost;
                if self.pending_loss >= Self::MIN_ACCUMULATED_DAMAGE {
                    self.vignette.kick(
                        (self.pending_loss / Self::FULL_FLASH_DAMAGE)
                            .clamp(Self::MIN_KICK, 1.0),
                    );
                    self.pending_loss = 0.0;
                }
            } else if lost < 0.0 {
                self.pending_loss = 0.0;
            }
        }
        self.last_health = Some(health);
        self.vignette.intensity()
    }

    /// Forgets the last health sample (checkpoint restarts, new mission).
    pub fn reset(&mut self) {
        self.last_health = None;
        self.pending_loss = 0.0;
        self.vignette = DamageVignette::default();
    }
}

/// One short-lived crosshair tick burst.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitMarker {
    /// Seconds since the hit landed.
    pub age: f32,
    pub headshot: bool,
}

impl HitMarker {
    /// Seconds a marker stays visible.
    pub const LIFETIME: f32 = 0.28;

    /// Fade-out alpha; a non-finite age reads as fully expired.
    pub fn alpha(&self) -> f32 {
        if !self.age.is_finite() {
            return 0.0;
        }
        (1.0 - self.age.max(0.0) / Self::LIFETIME).clamp(0.0, 1.0)
    }

    pub fn is_alive(&self) -> bool {
        self.age.is_finite() && self.age < Self::LIFETIME
    }

    /// Diagonal tick length; headshots get a longer, wider mark.
    pub fn tick_len(&self) -> f32 {
        if self.headshot {
            10.0
        } else {
            7.0
        }
    }

    /// Line width of the ticks, kept next to the length and colour so the
    /// headshot variant has one definition.
    pub fn tick_width(&self) -> f32 {
        if self.headshot {
            2.4
        } else {
            1.8
        }
    }

    pub fn color(&self) -> [f32; 4] {
        if self.headshot {
            [0.95, 0.32, 0.26, self.alpha()]
        } else {
            [1.0, 1.0, 1.0, self.alpha()]
        }
    }
}

/// Slots in the hit-marker ring.
pub const HIT_MARKER_SLOTS: usize = 4;

/// Fixed-capacity ring of recent hit markers; [`Self::hit`] never allocates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitMarkers {
    slots: [Option<HitMarker>; HIT_MARKER_SLOTS],
    next: usize,
}

impl HitMarkers {
    pub const CAPACITY: usize = HIT_MARKER_SLOTS;

    pub fn new() -> Self {
        Self::default()
    }

    /// Records a hit, replacing the oldest slot when full.
    pub fn hit(&mut self, headshot: bool) {
        self.slots[self.next] = Some(HitMarker { age: 0.0, headshot });
        self.next = (self.next + 1) % Self::CAPACITY;
    }

    /// Ages every marker by `dt` and drops the expired ones. Negative and
    /// non-finite deltas are ignored.
    pub fn update(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        for slot in &mut self.slots {
            if let Some(marker) = slot {
                marker.age += dt;
                if !marker.is_alive() {
                    *slot = None;
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// Marks in insertion order (oldest first), so drawing in this order puts
    /// the newest tick on top.
    pub fn iter(&self) -> impl Iterator<Item = &HitMarker> {
        (0..Self::CAPACITY)
            .filter_map(move |i| self.slots[(self.next + i) % Self::CAPACITY].as_ref())
    }

    pub fn clear(&mut self) {
        self.slots = [None; HIT_MARKER_SLOTS];
        self.next = 0;
    }
}

impl Default for HitMarkers {
    fn default() -> Self {
        Self {
            slots: [None; HIT_MARKER_SLOTS],
            next: 0,
        }
    }
}

/// One straight tick of a hit marker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Four diagonal ticks around `(cx, cy)`, starting `gap` away from the centre.
///
/// `f32::max` only sanitises NaN: `gap.max(0.0)` still lets `+∞` through, and
/// an infinite gap drives every tick endpoint to `±∞` (and `∞ - ∞` to NaN), so
/// one hostile extent replaces the whole marker with unrenderable geometry.
/// Extents go through [`sanitize_extent`], which treats every non-finite value
/// as zero, and a non-finite centre collapses to the origin rather than
/// producing NaN endpoints.
pub fn hit_marker_segments(cx: f32, cy: f32, gap: f32, len: f32) -> [Segment; 4] {
    let gap = sanitize_extent(gap);
    let len = sanitize_extent(len);
    let cx = if cx.is_finite() { cx } else { 0.0 };
    let cy = if cy.is_finite() { cy } else { 0.0 };
    [
        Segment {
            x0: cx - gap - len,
            y0: cy - gap - len,
            x1: cx - gap,
            y1: cy - gap,
        },
        Segment {
            x0: cx + gap,
            y0: cy - gap - len,
            x1: cx + gap + len,
            y1: cy - gap,
        },
        Segment {
            x0: cx - gap - len,
            y0: cy + gap + len,
            x1: cx - gap,
            y1: cy + gap,
        },
        Segment {
            x0: cx + gap,
            y0: cy + gap,
            x1: cx + gap + len,
            y1: cy + gap,
        },
    ]
}

/// One star of the wanted row, in screen space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StarSlot {
    pub center: Vec2,
    /// 0 = empty, 0.5 = half, 1 = full.
    pub fill: f32,
    pub scale: f32,
}

/// Wanted-star display state: pulses when the level changes and maps a
/// fractional level onto full/half/empty stars.
///
/// The pulse is anchored to the level it was last triggered at, so sub-pixel
/// jitter cannot pin it at full scale while a slow drift still eventually
/// retriggers it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WantedStars {
    /// Level at the last pulse (or the first sample), for hysteresis.
    anchor: Option<f32>,
    pulse: f32,
}

impl WantedStars {
    pub const COUNT: u32 = 5;
    pub const STAR_SPACING: f32 = 20.0;
    pub const BASE_SCALE: f32 = 1.4;
    /// Seconds for a level-change pulse to decay.
    pub const PULSE_SECONDS: f32 = 0.6;
    /// Extra scale at the peak of the pulse.
    pub const PULSE_SCALE: f32 = 0.35;
    /// Level change needed to restart the pulse, measured from the anchor.
    pub const PULSE_RETRIGGER: f32 = 0.25;
    /// Fraction of a level needed before the next star shows as half full.
    pub const HALF_FILL_THRESHOLD: f32 = 0.5;

    pub fn new() -> Self {
        Self::default()
    }

    /// Largest on-screen star radius, including the pulse peak.
    pub fn max_radius() -> f32 {
        Self::BASE_SCALE * 7.0 * (1.0 + Self::PULSE_SCALE)
    }

    /// Fill of star `index` for a fractional `level`.
    ///
    /// `level` clamps to 0..=5; NaN reads as 0 and +infinity as 5.
    pub fn star_fill(level: f32, index: u32) -> f32 {
        let level = sanitize_wanted(level);
        let whole = level.floor();
        let fraction = level - whole;
        let index = index as f32;
        if index < whole {
            1.0
        } else if index == whole && fraction >= Self::HALF_FILL_THRESHOLD {
            0.5
        } else {
            0.0
        }
    }

    /// Feeds the current level: a change past [`Self::PULSE_RETRIGGER`]
    /// restarts the pulse, then the pulse decays by `dt`. NaN levels are
    /// ignored (state is preserved); infinite levels clamp to 0..=5 exactly
    /// like [`Self::star_fill`]. Returns the pulse 0..=1.
    pub fn observe(&mut self, level: f32, dt: f32) -> f32 {
        if !level.is_nan() {
            let level = level.clamp(0.0, Self::COUNT as f32);
            match self.anchor {
                Some(anchor) => {
                    if (anchor - level).abs() > Self::PULSE_RETRIGGER {
                        self.anchor = Some(level);
                        self.pulse = 1.0;
                    }
                }
                None => {
                    self.anchor = Some(level);
                    if level > 0.0 {
                        self.pulse = 1.0;
                    }
                }
            }
        }
        self.update(dt)
    }

    /// Decays the pulse and returns it.
    pub fn update(&mut self, dt: f32) -> f32 {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.pulse = (self.pulse - dt / Self::PULSE_SECONDS).max(0.0);
        self.pulse
    }

    pub fn pulse(&self) -> f32 {
        self.pulse
    }

    /// Level the pulse is anchored to, for tests and diagnostics.
    pub fn anchor(&self) -> Option<f32> {
        self.anchor
    }

    /// Scale multiplier for a star: filled stars pulse, empty ones do not.
    pub fn star_scale(&self, fill: f32) -> f32 {
        if fill > 0.0 {
            1.0 + self.pulse * Self::PULSE_SCALE
        } else {
            1.0
        }
    }

    /// Top-right row origin for `viewport`, fitted onto the screen.
    pub fn origin_for_viewport(viewport: Vec2) -> Vec2 {
        WantedRowLayout::for_viewport(viewport).origin
    }

    /// Lays the five stars out from `origin` at the natural spacing.
    pub fn layout(&self, origin: Vec2, level: f32) -> [StarSlot; Self::COUNT as usize] {
        self.layout_in(
            &WantedRowLayout {
                origin,
                spacing: Self::STAR_SPACING,
                fit: 1.0,
            },
            level,
        )
    }

    /// Lays the five stars out in a fitted row.
    pub fn layout_in(
        &self,
        row: &WantedRowLayout,
        level: f32,
    ) -> [StarSlot; Self::COUNT as usize] {
        std::array::from_fn(|index| {
            let index = index as u32;
            let fill = Self::star_fill(level, index);
            StarSlot {
                center: Vec2::new(
                    row.origin.x + 8.0 * row.fit + index as f32 * row.spacing,
                    row.origin.y + 12.0,
                ),
                fill,
                scale: Self::BASE_SCALE * row.fit * self.star_scale(fill),
            }
        })
    }
}

fn sanitize_wanted(level: f32) -> f32 {
    if level.is_nan() {
        0.0
    } else {
        level.clamp(0.0, WantedStars::COUNT as f32)
    }
}

/// Fitted placement of the wanted star row, kept on screen at any viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WantedRowLayout {
    pub origin: Vec2,
    /// Horizontal distance between star centres.
    pub spacing: f32,
    /// Uniform fit factor applied to the spacing and the star scale, 0..=1.
    pub fit: f32,
}

impl WantedRowLayout {
    pub const MARGIN: f32 = 8.0;
    /// Vertical centre of the row at natural scale.
    pub const DEFAULT_CENTER_Y: f32 = 108.0;

    /// Fits the five-star row into `viewport`.
    ///
    /// The row keeps its natural size when it fits and shrinks uniformly
    /// (spacing and star scale together) when it does not, so no star can
    /// leave the viewport. At a degenerate viewport the fit is zero.
    pub fn for_viewport(viewport: Vec2) -> Self {
        let vw = sanitize_extent(viewport.x);
        let vh = sanitize_extent(viewport.y);
        let max_radius = WantedStars::max_radius();
        let natural = 4.0 * WantedStars::STAR_SPACING + 2.0 * max_radius;
        let fit = if natural > 0.0 {
            ((vw - 2.0 * Self::MARGIN).max(0.0) / natural).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let spacing = WantedStars::STAR_SPACING * fit;
        let radius = max_radius * fit;
        let origin_x = (vw - Self::MARGIN - radius - 4.0 * spacing - 8.0 * fit)
            .max(Self::MARGIN + radius - 8.0 * fit);
        let center_y = Self::DEFAULT_CENTER_Y.clamp(
            Self::MARGIN + radius,
            (vh - Self::MARGIN - radius).max(Self::MARGIN + radius),
        );
        Self {
            origin: Vec2::new(origin_x, center_y - 12.0),
            spacing,
            fit,
        }
    }
}

fn sanitize_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Screen-space frame of the circular minimap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapLayout {
    pub center: Vec2,
    pub radius: f32,
}

impl MinimapLayout {
    pub const MARGIN: f32 = 26.0;
    pub const RADIUS: f32 = 78.0;
    /// Inset of the north marker and blips from the rim.
    pub const RIM_INSET: f32 = 8.0;
    /// Blip kind bytes carried by [`HudState::blips`]; any other byte reads
    /// neutral. See [`Self::blip_color`].
    pub const BLIP_OBJECTIVE: u8 = 0;
    pub const BLIP_POLICE: u8 = 1;
    pub const BLIP_ALLY: u8 = 2;
    pub const BLIP_ENEMY: u8 = 3;

    /// Bottom-left placement for `viewport`, shrunk and clamped so the disc
    /// always stays on screen.
    pub fn for_viewport(viewport: Vec2) -> Self {
        let vw = sanitize_extent(viewport.x);
        let vh = sanitize_extent(viewport.y);
        let radius = Self::RADIUS
            .min(((vw.min(vh) - 2.0 * Self::MARGIN) * 0.5).max(0.0));
        let center = Vec2::new(
            (Self::MARGIN + radius).clamp(0.0, (vw - radius).max(0.0)),
            (vh - Self::MARGIN - radius).clamp(0.0, (vh - radius).max(0.0)),
        );
        Self { center, radius }
    }

    /// Rotates a world-space offset into the player-up screen frame.
    ///
    /// The game's forward vector is `(sin yaw, cos yaw)` in (x, z)
    /// (`crate::actors::forward`), and a player-up map must plot it straight
    /// up: `x' = dx·cos − dz·sin`, `y' = −(dx·sin + dz·cos)`. The player's
    /// right `(cos yaw, −sin yaw)` maps to +X. Non-finite inputs yield zero.
    pub fn project_offset(&self, world: Vec2, player: Vec2, yaw: f32, scale: f32) -> Vec2 {
        if !(world.x.is_finite()
            && world.y.is_finite()
            && player.x.is_finite()
            && player.y.is_finite()
            && yaw.is_finite()
            && scale.is_finite())
        {
            return Vec2::ZERO;
        }
        // Widen the difference and the rotation to f64. Two finite f32
        // positions can differ by more than f32::MAX, and in f32 the huge
        // products then subtract to NaN (`inf - inf`), losing the bearing.
        // Every f32 is exact in f64, so the direction survives and only the
        // final cast can saturate to infinity, which `clamp_to_disc` pins by
        // sign.
        let dx = world.x as f64 - player.x as f64;
        let dz = world.y as f64 - player.y as f64;
        let (sin, cos) = yaw.sin_cos();
        let (sin, cos) = (sin as f64, cos as f64);
        let scale = scale as f64;
        Vec2::new(
            ((dx * cos - dz * sin) * scale) as f32,
            (-(dx * sin + dz * cos) * scale) as f32,
        )
    }

    /// Clamps a screen offset onto the map disc, keeping its bearing.
    ///
    /// The length is computed overflow-safely, so huge finite offsets still
    /// pin to the rim instead of collapsing to the centre. Non-finite
    /// offsets pin to the rim using their signs (an infinite axis wins).
    /// Returns the absolute point and whether it was clamped.
    pub fn clamp_to_disc(&self, offset: Vec2, inset: f32) -> (Vec2, bool) {
        let limit = (self.radius - inset.max(0.0)).max(0.0);
        if !offset.x.is_finite() || !offset.y.is_finite() {
            // signum(0.0) is 1.0, so zero components are pinned explicitly.
            let axis = |value: f32| {
                if value.is_nan() || (value.is_finite() && value == 0.0) {
                    0.0
                } else {
                    value.signum()
                }
            };
            let mut dir = Vec2::new(axis(offset.x), axis(offset.y));
            if dir.length() <= f32::EPSILON {
                dir = Vec2::new(0.0, -1.0);
            }
            return (self.center + dir.normalize() * limit, true);
        }
        // Measure the offset after scaling by its largest component: the true
        // length of a diagonal offset near f32::MAX overflows to infinity and
        // would otherwise collapse the point onto the centre. The scaled
        // length is in 1..=sqrt(2), so the comparison and the ratio are safe.
        let largest = offset.x.abs().max(offset.y.abs());
        if largest <= f32::MIN_POSITIVE {
            return (self.center, false);
        }
        let scaled = offset / largest;
        let length = scaled.length();
        if largest <= limit / length {
            (self.center + offset, false)
        } else {
            (self.center + scaled * (limit / length), true)
        }
    }

    /// Marker for an absolute world position: on the disc when in range,
    /// pinned to the rim (same bearing) when out of it.
    pub fn blip(&self, world: Vec2, player: Vec2, yaw: f32, scale: f32) -> (Vec2, bool) {
        let offset = self.project_offset(world, player, yaw, scale);
        self.clamp_to_disc(offset, Self::RIM_INSET)
    }

    /// Marker for an already player-relative offset, matching the blips in
    /// [`HudState::blips`] (do not subtract the player twice).
    pub fn blip_relative(&self, offset: Vec2, yaw: f32, scale: f32) -> (Vec2, bool) {
        let rotated = self.project_offset(offset, Vec2::ZERO, yaw, scale);
        self.clamp_to_disc(rotated, Self::RIM_INSET)
    }

    /// Colour of a blip kind: [`Self::BLIP_OBJECTIVE`] gold,
    /// [`Self::BLIP_POLICE`] blue, [`Self::BLIP_ALLY`] green,
    /// [`Self::BLIP_ENEMY`] red, anything else neutral grey.
    pub fn blip_color(kind: u8) -> [f32; 4] {
        match kind {
            Self::BLIP_OBJECTIVE => [0.95, 0.82, 0.30, 1.0],
            Self::BLIP_POLICE => [0.35, 0.62, 0.96, 1.0],
            Self::BLIP_ALLY => [0.45, 0.85, 0.45, 1.0],
            Self::BLIP_ENEMY => [0.90, 0.30, 0.28, 1.0],
            _ => [0.72, 0.72, 0.76, 1.0],
        }
    }

    /// Blip kind for a mission marker, by the marker's role.
    ///
    /// The gold objective ring is drawn for [`Self::BLIP_OBJECTIVE`], so an
    /// objective marker keeps that kind; a checkpoint uses the ally marker and
    /// a vehicle the objective wants the player to reach uses the police one.
    /// The app maps a content run's marker through this; the heist's
    /// hand-written stage mapping keeps its gold objective blip unchanged.
    pub fn marker_blip(kind: crate::missions::MarkerKind) -> u8 {
        use crate::missions::MarkerKind;
        match kind {
            MarkerKind::Objective => Self::BLIP_OBJECTIVE,
            MarkerKind::Checkpoint => Self::BLIP_ALLY,
            MarkerKind::Vehicle => Self::BLIP_POLICE,
        }
    }

    /// North (world -Z) marker on the rim, rotated with the player.
    pub fn north(&self, yaw: f32) -> Vec2 {
        // A viewport smaller than twice the rim inset has no rim: keep the
        // marker on the (zero-radius) disc instead of pushing it outside.
        let limit = (self.radius - Self::RIM_INSET).max(0.0);
        let offset = self.project_offset(Vec2::new(0.0, -1.0), Vec2::ZERO, yaw, 1.0) * limit;
        self.center + offset
    }

    /// Player arrow: an upward triangle centred on the map.
    pub fn player_arrow(&self) -> [Vec2; 3] {
        let c = self.center;
        [
            Vec2::new(c.x, c.y - 9.0),
            Vec2::new(c.x - 6.0, c.y + 6.0),
            Vec2::new(c.x + 6.0, c.y + 6.0),
        ]
    }
}

/// Facing cone of the player-up minimap. The map rotates under the player, so
/// the cone is fixed at the top: centre `start + sweep / 2 == -90` (up).
pub const FACING_CONE_START_DEG: f32 = -118.0;
pub const FACING_CONE_SWEEP_DEG: f32 = 56.0;

/// Arc geometry for a radial gauge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingArc {
    pub cx: f32,
    pub cy: f32,
    pub r_in: f32,
    pub r_out: f32,
    pub start_deg: f32,
    pub sweep_deg: f32,
}

impl RingArc {
    /// Arc of `fraction` starting at the top and sweeping clockwise.
    ///
    /// Screen space is y-down, so the top is -90 degrees and increasing
    /// angles turn clockwise (top -> right -> bottom). NaN reads as empty;
    /// infinite magnitudes clamp to a full turn.
    pub fn from_top(cx: f32, cy: f32, r_in: f32, r_out: f32, fraction: f32) -> Self {
        let fraction = sanitize_unit(fraction);
        Self {
            cx,
            cy,
            r_in: r_in.max(0.0),
            r_out: r_out.max(0.0),
            start_deg: -90.0,
            sweep_deg: 360.0 * fraction,
        }
    }

    /// Angle in degrees at `t` (0..=1) along the arc. Sanitised like
    /// [`sanitize_unit`]: NaN reads as the start, infinity as the end.
    pub fn angle_at(&self, t: f32) -> f32 {
        self.start_deg + sanitize_unit(t) * self.sweep_deg
    }

    /// Fraction of a full turn the arc covers.
    pub fn fraction(&self) -> f32 {
        (self.sweep_deg.abs() / 360.0).clamp(0.0, 1.0)
    }
}

/// Ammo readout: magazine fill, reserve count and optional reload progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmmoGauge {
    pub magazine: u32,
    pub capacity: u32,
    pub reserve: u32,
    /// Reload progress while reloading, `None` otherwise. Read it through
    /// [`Self::reload_progress`], which sanitises it once for the bar and the
    /// ring alike.
    reload: Option<f32>,
}

impl AmmoGauge {
    pub fn new(magazine: u32, capacity: u32, reserve: u32) -> Self {
        Self {
            magazine,
            capacity,
            reserve,
            reload: None,
        }
    }

    /// Attaches a sanitised reload progress (see [`sanitize_unit`]).
    pub fn reloading(mut self, progress: f32) -> Self {
        self.reload = Some(sanitize_unit(progress));
        self
    }

    pub fn is_reloading(&self) -> bool {
        self.reload.is_some()
    }

    /// Sanitised reload progress: NaN reads as 0, ±infinity clamps to 0/1.
    pub fn reload_progress(&self) -> Option<f32> {
        self.reload.map(sanitize_unit)
    }

    pub fn magazine_fraction(&self) -> f32 {
        if self.capacity == 0 {
            0.0
        } else {
            (self.magazine as f32 / self.capacity as f32).clamp(0.0, 1.0)
        }
    }

    /// Formats the readout into `out`, reusing its capacity.
    pub fn write_text(&self, out: &mut String) {
        use std::fmt::Write;
        out.clear();
        let _ = write!(out, "{} / {}", self.magazine, self.reserve);
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        self.write_text(&mut out);
        out
    }

    /// Magazine ring, always available.
    pub fn magazine_arc(&self, cx: f32, cy: f32, r_in: f32, r_out: f32) -> RingArc {
        RingArc::from_top(cx, cy, r_in, r_out, self.magazine_fraction())
    }

    /// Reload ring, only while a reload is in progress.
    pub fn reload_arc(&self, cx: f32, cy: f32, r_in: f32, r_out: f32) -> Option<RingArc> {
        self.reload_progress()
            .map(|progress| RingArc::from_top(cx, cy, r_in, r_out, progress))
    }

    /// Background and fill rectangles for the horizontal ammo bar.
    pub fn bar(&self, x: f32, y: f32, w: f32, h: f32) -> [Rect; 2] {
        let w = w.max(0.0);
        let h = h.max(0.0);
        [
            Rect::new(x, y, w, h),
            Rect::new(x, y, w * self.magazine_fraction(), h),
        ]
    }
}

/// Corner placement of the ammo gauge (above the retained weapon panel).
///
/// The bar, text and ring are laid out with mutual constraints: the bar ends
/// before the ring, the text sits above the bar and the ring stays fully on
/// screen. On narrow windows the bar shrinks instead of running under the
/// ring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmmoLayout {
    pub text: Vec2,
    pub bar: Rect,
    pub ring_center: Vec2,
    pub ring_in: f32,
    pub ring_out: f32,
    /// Position of the "RELOADING" label when it fits on screen.
    pub reload_label: Option<Vec2>,
}

impl AmmoLayout {
    pub const MARGIN: f32 = 18.0;
    pub const RELOAD_LABEL: &'static str = "RELOADING";

    pub fn for_viewport(viewport: Vec2) -> Self {
        let vw = sanitize_extent(viewport.x);
        let vh = sanitize_extent(viewport.y);
        let ring_out = 14.0;
        let ring_in = 10.0;
        let edge = 8.0;
        let margin = Self::MARGIN.min(vw * 0.25);

        // Ring on the right, fully inside the viewport.
        let ring_x = (vw - margin - ring_out)
            .clamp(ring_out + edge, (vw - ring_out).max(ring_out + edge));
        let bar_y = (vh - 94.0).max(22.0).min((vh - 6.0).max(0.0));
        let ring_center = Vec2::new(ring_x, bar_y + 3.0);

        // Bar ends 8 px before the ring; text sits above the bar.
        let bar_room = (ring_x - ring_out - 8.0 - edge).max(0.0);
        let bar_w = 180.0_f32.min(bar_room);
        let bar_x = (ring_x - ring_out - 8.0 - bar_w).max(edge);
        let text = Vec2::new(bar_x, (bar_y - 11.0).max(0.0));

        let label_width = text_width(Self::RELOAD_LABEL, 1.0);
        let label_x = text.x + 72.0;
        let reload_label = if label_x + label_width <= vw - 4.0 {
            Some(Vec2::new(label_x, text.y))
        } else {
            None
        };

        Self {
            text,
            bar: Rect::new(bar_x, bar_y, bar_w, 6.0),
            ring_center,
            ring_in,
            ring_out,
            reload_label,
        }
    }
}

/// Optional HUD inputs the retained app state does not carry.
///
/// This is the complete per-frame animation state: damage watch, wanted pulse,
/// hit markers, ammo gauge and the frame step. [`draw`] keeps one in a
/// thread-local for the simple path; an app that wants hit markers, the ammo
/// gauge or fractional wanted levels should own one, feed it as events happen
/// and pass it to [`draw_with_extras`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudExtras {
    /// Recent damage 0..=1 (raises the health-drop vignette).
    pub damage: f32,
    /// Fractional wanted level for half stars; `None` uses [`HudState::wanted`].
    /// Ignored while `HudState::wanted` is 0, which keeps the end-screen rule.
    pub wanted_exact: Option<f32>,
    /// Ammo/reload readout; `None` draws nothing extra.
    pub ammo: Option<AmmoGauge>,
    /// Recent hits, aged by `dt` on every draw.
    pub hits: HitMarkers,
    /// Frame step in seconds. Non-finite and negative values freeze the
    /// animations (they read as 0).
    pub dt: f32,
    /// Health-drop driven damage vignette.
    pub damage_watch: DamageWatcher,
    /// Wanted-star pulse state.
    pub wanted_stars: WantedStars,
}

impl Default for HudExtras {
    fn default() -> Self {
        Self {
            damage: 0.0,
            wanted_exact: None,
            ammo: None,
            hits: HitMarkers::default(),
            dt: crate::FIXED_DT,
            damage_watch: DamageWatcher::default(),
            wanted_stars: WantedStars::default(),
        }
    }
}

impl HudExtras {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sanitised frame step: finite values clamp to >= 0, everything else
    /// freezes at 0 (matching the pure `update` helpers).
    pub fn dt(&self) -> f32 {
        if self.dt.is_finite() {
            self.dt.max(0.0)
        } else {
            0.0
        }
    }

    /// Clears every animation: call on mission start, checkpoint restart or
    /// a wanted-level reset so a new mission cannot inherit the old state.
    pub fn reset_animations(&mut self) {
        self.damage = 0.0;
        self.hits.clear();
        self.damage_watch = DamageWatcher::default();
        self.wanted_stars = WantedStars::default();
    }
}

thread_local! {
    /// Extras kept for the simple [`draw`] entry point, so its fades and
    /// pulses survive between frames. Reset through [`reset_hud_animations`].
    static HUD_EXTRAS: std::cell::RefCell<HudExtras> =
        std::cell::RefCell::new(HudExtras::default());
}

/// Resets the animation state behind [`draw`] (mission start, restart, or a
/// wanted-level reset). Caller-owned [`HudExtras`] reset themselves through
/// [`HudExtras::reset_animations`].
pub fn reset_hud_animations() {
    HUD_EXTRAS.with(|cell| *cell.borrow_mut() = HudExtras::default());
}

// ---------------------------------------------------------------------------
// HUD
// ---------------------------------------------------------------------------

pub struct HudState<'a> {
    pub win_w: f32,
    pub win_h: f32,
    pub objective: &'a str,
    pub objective_sub: Option<&'a str>,
    pub subtitle: Option<&'a str>,
    pub money: u32,
    pub money_required: u32,
    pub health: f32,
    pub max_health: f32,
    pub ammo: u32,
    pub magazine: u32,
    pub weapon: &'a str,
    pub cops_remaining: u32,
    pub wanted: u32,
    pub speed_kmh: f32,
    pub in_vehicle: bool,
    pub fps: f32,
    pub elapsed: f32,
    pub crosshair_spread: f32,
    pub show_crosshair: bool,
    pub interact_prompt: Option<&'a str>,
    /// Compass heading in degrees as supplied by the app (`-yaw`). The
    /// minimap derives its north marker from `player_yaw` instead.
    pub heading_deg: f32,
    /// Player yaw in radians; forward is `(sin yaw, cos yaw)` in (x, z).
    pub player_yaw: f32,
    /// Player-relative blips as `(x, z, kind)`; kinds are
    /// [`MinimapLayout::BLIP_OBJECTIVE`], [`MinimapLayout::BLIP_POLICE`],
    /// [`MinimapLayout::BLIP_ALLY`] and [`MinimapLayout::BLIP_ENEMY`], anything
    /// else neutral. Consumed by [`MinimapLayout::blip_relative`], never by the
    /// world-space [`MinimapLayout::blip`].
    pub blips: &'a [(f32, f32, u8)],
}

/// Dialogue subtitle shown by the HUD, fed by the audio director's events.
///
/// The director owns the line's lifetime: it advances with the mixed audio
/// (the output thread keeps pulling even while the world is paused), so this
/// type only mirrors its `Show`/`Hide` stream. Hides are matched by line id:
/// starting a new line emits the old line's Hide after the new Show, and that
/// stale hide must not clear the replacement.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Subtitle {
    /// Id of the line on screen; `None` when nothing is shown.
    line: Option<u64>,
    /// Rendered text, speaker prefix included.
    text: String,
}

impl Subtitle {
    /// Applies one director event.
    pub fn apply(&mut self, event: SubtitleEvent) {
        match event {
            SubtitleEvent::Show {
                line,
                speaker,
                text,
            } => {
                self.line = Some(line);
                self.text.clear();
                if let Some(speaker) = speaker {
                    self.text.push_str(&speaker);
                    self.text.push_str(": ");
                }
                self.text.push_str(&text);
            }
            SubtitleEvent::Hide { line } => {
                if self.line == Some(line) {
                    self.line = None;
                    self.text.clear();
                }
            }
        }
    }

    /// Text on screen, if a line is showing.
    pub fn text(&self) -> Option<&str> {
        (self.line.is_some() && !self.text.is_empty()).then_some(self.text.as_str())
    }
}

const PANEL: [f32; 4] = [0.02, 0.02, 0.03, 0.55];
const GOLD: [f32; 4] = [0.94, 0.78, 0.32, 1.0];
const WHITE: [f32; 4] = [0.96, 0.96, 0.96, 1.0];
const DIM: [f32; 4] = [0.72, 0.74, 0.78, 1.0];
const RED: [f32; 4] = [0.88, 0.24, 0.20, 1.0];
const BLUE: [f32; 4] = [0.35, 0.62, 0.96, 1.0];

thread_local! {
    /// Retained HUD trees and their command buffer, reused across frames.
    static RETAINED_HUD: std::cell::RefCell<(
        crate::ui::HudTreeCache,
        Vec<crate::ui::UiCommand>,
    )> = std::cell::RefCell::new((crate::ui::HudTreeCache::new(), Vec::new()));
    /// Reused buffer for the ammo readout, so it allocates only when it grows.
    static AMMO_TEXT: std::cell::RefCell<String> =
        const { std::cell::RefCell::new(String::new()) };
    /// Reused panel data for the retained HUD path. Its `String`s keep their
    /// capacity between frames, so a steady HUD does not allocate.
    static HUD_PANELS: std::cell::RefCell<crate::ui::HudPanels> =
        std::cell::RefCell::new(crate::ui::HudPanels::default());
    /// Reused buffer for the status line and the speed readout.
    static SCRATCH_TEXT: std::cell::RefCell<String> =
        const { std::cell::RefCell::new(String::new()) };
    /// Reused buffer for the one-shot readouts (weapon pair, haul, hostiles,
    /// pause-menu row values). Shared on purpose: each site formats and draws
    /// inside one borrow, so they never observe each other's text.
    static READOUT_TEXT: std::cell::RefCell<String> =
        const { std::cell::RefCell::new(String::new()) };
    /// Parked buffer for an optional panel line that is currently absent, so
    /// toggling it off and on again reuses the allocation.
    static SPARE_OPTIONAL_TEXT: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Takes the parked optional buffer, or a fresh empty one.
fn take_spare_optional() -> String {
    SPARE_OPTIONAL_TEXT
        .with(|spare| spare.borrow_mut().take())
        .unwrap_or_default()
}

/// Capacity of the parked optional buffer; `0` when nothing is parked.
#[cfg(test)]
fn spare_optional_capacity() -> usize {
    SPARE_OPTIONAL_TEXT.with(|spare| spare.borrow().as_ref().map_or(0, String::capacity))
}

/// Overwrites `buffer` with `value`, keeping its allocation.
fn reuse_string(buffer: &mut String, value: &str) {
    if buffer != value {
        buffer.clear();
        buffer.push_str(value);
    }
}

/// Overwrites `slot` with `value`, keeping the allocation when both are set.
///
/// Clearing the line parks the buffer in [`SPARE_OPTIONAL_TEXT`] rather than
/// dropping it. Assigning `None` frees the `String`, so a line that toggles
/// off and on — the objective sub-line does, once per mission stage — would
/// allocate again on every toggle and the reuse this function exists for is
/// lost. The slot still reads `None` while cleared, so callers that skip an
/// absent line keep skipping it; an empty `Some("")` would draw a blank line
/// instead, which is a visible change, not a fix.
fn reuse_optional_string(slot: &mut Option<String>, value: Option<&str>) {
    match value {
        Some(value) => {
            let buffer = slot.get_or_insert_with(take_spare_optional);
            reuse_string(buffer, value);
        }
        None => {
            if let Some(buffer) = slot.take() {
                SPARE_OPTIONAL_TEXT.with(|spare| *spare.borrow_mut() = Some(buffer));
            }
        }
    }
}

/// Refreshes `panels` from `h` in place: no allocation once the buffers fit.
fn fill_panels(panels: &mut crate::ui::HudPanels, h: &HudState) {
    reuse_string(&mut panels.objective, h.objective);
    reuse_optional_string(&mut panels.objective_sub, h.objective_sub);
    panels.money = h.money;
    panels.money_required = h.money_required;
    panels.health = h.health;
    panels.max_health = h.max_health;
    reuse_string(&mut panels.weapon, h.weapon);
    panels.ammo = h.ammo;
    panels.magazine = h.magazine;
    // The star row is the single wanted display; the retained panel hides it.
    panels.wanted = 0;
    panels.cops_remaining = h.cops_remaining;
}

/// Draws the HUD with the per-thread extras advanced by one fixed 60 Hz step.
///
/// This is the simple path: hit markers and the ammo gauge stay empty because
/// nothing feeds them here, and the wanted row only ever sees the integer
/// [`HudState::wanted`]. Use [`draw_with_dt`] for a real frame step and
/// [`draw_with_extras`] when the app owns the extras state.
///
/// Returns whether the frame was drawn (see [`draw_with_dt`]).
pub unsafe fn draw(h: &HudState) -> bool {
    draw_with_dt(h, crate::FIXED_DT)
}

/// [`draw`], advancing the fades and pulses by `dt` seconds instead of a fixed
/// step. Call it once per frame with the real frame time.
///
/// Returns whether the frame was drawn: `false` on a degenerate viewport, where
/// the thread-local step is left unconsumed for the next real frame.
pub unsafe fn draw_with_dt(h: &HudState, dt: f32) -> bool {
    HUD_EXTRAS.with(|cell| {
        let mut extras = cell.borrow_mut();
        extras.dt = dt;
        draw_with_extras(h, &mut extras)
    })
}

/// One viewport policy for every immediate-mode 2D pass in this module.
///
/// A viewport is drawable only when both extents are finite and positive. A
/// zero, negative or non-finite extent makes the ortho projection singular
/// (divide by zero) and every emitted vertex garbage, so each 2D site skips
/// its whole draw instead: no GL matrix is pushed, no geometry is emitted and
/// no animation state is consumed. The HUD, the pause menu, the letterbox and
/// the tree surfaces all go through this, so a minimized window behaves the
/// same on every path.
fn viewport_is_drawable(width: f32, height: f32) -> bool {
    width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0
}

/// Draws the HUD, feeding the optional widgets from `extras`.
///
/// The retained panels and their cache are unchanged; every new widget is
/// immediate-mode and laid out from the pure helpers above. `extras` is
/// mutable so hit markers age and the caller can keep the state across frames.
///
/// Returns whether this call consumed `extras.dt` (aged the widgets). A
/// degenerate viewport skips the whole draw and returns `false`, leaving the
/// animation state — including the accumulated step — untouched, so a
/// minimized or zero-sized frame cannot silently eat the hit markers, the
/// damage vignette or the wanted pulse. Callers that zero `extras.dt` after a
/// draw must only do it when this returns `true`.
pub unsafe fn draw_with_extras(h: &HudState, extras: &mut HudExtras) -> bool {
    // A zero or non-finite viewport would divide by zero in the ortho setup.
    if !viewport_is_drawable(h.win_w, h.win_h) {
        return false;
    }
    // Retained-mode panels: objective, money/police, health and weapon. The
    // wanted text is suppressed because the star row below is the single
    // wanted display (it can show half stars).
    let viewport = ow_math::Vec2::new(h.win_w, h.win_h);
    // Rebuild the widget trees only when the data or viewport changed, and
    // lay them out into the same command buffer every frame. The panel data
    // is refreshed in place, so its `String`s keep their allocations.
    HUD_PANELS.with(|panels| {
        let mut panels = panels.borrow_mut();
        fill_panels(&mut panels, h);
        RETAINED_HUD.with(|cell| {
            let mut cell = cell.borrow_mut();
            let (cache, commands) = &mut *cell;
            let trees = cache.trees(&panels, viewport);
            crate::ui::layout_trees_into(trees, viewport, commands);
            crate::ui::draw_commands(commands, viewport);
        });
    });

    // Specialised immediate-mode overlays that are not panels.
    begin_2d(h.win_w, h.win_h);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);

    let dt = extras.dt();
    extras.hits.update(dt);
    extras.damage_watch.vignette.raise_to(extras.damage);
    extras.damage_watch.observe(h.health, dt);
    let wanted_level = wanted_display_level(h, extras);
    extras.wanted_stars.observe(wanted_level, dt);
    let vignette = extras.damage_watch.vignette;
    let stars = extras.wanted_stars;

    draw_damage_vignette(h, &vignette);
    draw_crosshair(h);
    if h.show_crosshair {
        draw_hit_markers(
            &extras.hits,
            h.win_w * 0.5,
            h.win_h * 0.5,
            crosshair_gap(h.crosshair_spread),
        );
    }
    draw_wanted_stars(h, &stars, wanted_level);
    if h.in_vehicle {
        draw_speedo(h);
    }
    draw_minimap(h);
    draw_subtitle(h);
    draw_prompt(h);
    draw_status(h);
    if let Some(gauge) = &extras.ammo {
        draw_ammo_gauge(h, gauge);
    }

    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    end_2d();
    true
}

/// Wanted level shown this frame: fractional when supplied and wanted is
/// live, zero on end screens (mirrors [`wanted_stars`]).
///
/// A NaN exact level falls back to the integer level; the result is clamped to
/// the five star slots exactly like [`WantedStars::star_fill`], so an
/// overflowing integer level and `+infinity` read the same.
fn wanted_display_level(h: &HudState, extras: &HudExtras) -> f32 {
    if h.wanted == 0 {
        return 0.0;
    }
    let level = extras
        .wanted_exact
        .filter(|level| !level.is_nan())
        .unwrap_or(h.wanted as f32);
    level.clamp(0.0, WantedStars::COUNT as f32)
}

/// Gap in pixels between the crosshair centre and its arms.
pub fn crosshair_gap(spread: f32) -> f32 {
    let spread = if spread.is_finite() {
        spread.max(0.0)
    } else {
        0.0
    };
    5.0 + spread * 16.0
}

/// Mission banner: gold title plus a white objective line, top-left.
unsafe fn draw_objective(h: &HudState) {
    let x = 34.0;
    let mut y = 40.0;
    rect(x - 12.0, y - 12.0, 470.0, 78.0, PANEL);
    rect(x - 12.0, y - 12.0, 4.0, 78.0, GOLD);
    text_shadow("PROLOGUE - LUDENDORFF 2004", x, y, 1.6, GOLD);
    y += 26.0;
    text_shadow(h.objective, x, y, 1.5, WHITE);
    if let Some(sub) = h.objective_sub {
        y += 22.0;
        text_shadow(sub, x, y, 1.1, DIM);
    }
}

unsafe fn draw_crosshair(h: &HudState) {
    if !h.show_crosshair {
        return;
    }
    let cx = h.win_w * 0.5;
    let cy = h.win_h * 0.5;
    let gap = crosshair_gap(h.crosshair_spread);
    let len = 8.0;
    let col = [1.0, 1.0, 1.0, 0.85];
    line(cx - gap - len, cy, cx - gap, cy, 1.6, col);
    line(cx + gap, cy, cx + gap + len, cy, 1.6, col);
    line(cx, cy - gap - len, cx, cy - gap, 1.6, col);
    line(cx, cy + gap, cx, cy + gap + len, 1.6, col);
    rect(cx - 1.0, cy - 1.0, 2.0, 2.0, [1.0, 0.85, 0.4, 0.9]);
}

/// Red edge glow fed by recent damage; two nested bands fake a soft falloff.
unsafe fn draw_damage_vignette(h: &HudState, vignette: &DamageVignette) {
    if !vignette.is_active() {
        return;
    }
    let viewport = Vec2::new(h.win_w, h.win_h);
    let color = vignette.color();
    for band in vignette.bands(viewport) {
        rect(band.x, band.y, band.w, band.h, color);
    }
    let inner = [color[0], color[1], color[2], color[3] * 0.45];
    for band in vignette.bands_at(viewport, 0.5) {
        rect(band.x, band.y, band.w, band.h, inner);
    }
}

/// Crosshair tick burst for each recent hit.
///
/// Markers are drawn oldest first, so the newest tick lands on top, and the
/// ticks start where the crosshair arms end.
unsafe fn draw_hit_markers(markers: &HitMarkers, cx: f32, cy: f32, gap: f32) {
    for marker in markers.iter() {
        for tick in hit_marker_segments(cx, cy, gap, marker.tick_len()) {
            line(
                tick.x0,
                tick.y0,
                tick.x1,
                tick.y1,
                marker.tick_width(),
                marker.color(),
            );
        }
    }
}

/// Wanted-star row, drawn whenever a level is live. The level-change pulse
/// scales the filled stars instead of hiding the row.
unsafe fn draw_wanted_stars(h: &HudState, stars: &WantedStars, level: f32) {
    if level <= 0.0 {
        return;
    }
    let row = WantedRowLayout::for_viewport(Vec2::new(h.win_w, h.win_h));
    if row.fit <= 0.0 {
        return;
    }
    for slot in stars.layout_in(&row, level) {
        draw_star_shape(
            slot.center.x,
            slot.center.y,
            slot.scale,
            1.0,
            [0.24, 0.24, 0.26, 0.9],
        );
        if slot.fill > 0.0 {
            draw_star_shape(slot.center.x, slot.center.y, slot.scale, slot.fill, GOLD);
        }
    }
}

/// Clips a triangle against the half-plane `x <= split`.
///
/// Returns the convex result (at most four vertices) and its vertex count; a
/// triangle entirely right of the split yields zero vertices. This is exact
/// for every fill, unlike clamping each vertex to the split line, which
/// distorts any fan triangle straddling it.
fn clip_triangle_left(triangle: [Vec2; 3], split: f32) -> ([Vec2; 4], usize) {
    let mut out = [Vec2::ZERO; 4];
    let mut count = 0;
    for (i, &current) in triangle.iter().enumerate() {
        let next = triangle[(i + 1) % 3];
        let current_in = current.x <= split;
        let next_in = next.x <= split;
        if current_in {
            out[count] = current;
            count += 1;
        }
        if current_in != next_in {
            // The edge crosses the split; its endpoints cannot be equal here.
            let t = (split - current.x) / (next.x - current.x);
            out[count] = Vec2::new(split, current.y + (next.y - current.y) * t);
            count += 1;
        }
    }
    debug_assert!(count <= 4, "half-plane clip of a triangle has at most 4 vertices");
    (out, count)
}

/// Five-point star filled from the left.
///
/// Every fan triangle is clipped exactly against the horizontal split, so any
/// fill in 0..=1 renders the true fractional silhouette (0.5 is the half star).
unsafe fn draw_star_shape(cx: f32, cy: f32, s: f32, fill: f32, color: [f32; 4]) {
    if s <= 0.0 || !s.is_finite() {
        return;
    }
    let fill = sanitize_unit(fill);
    if fill <= 0.0 {
        return;
    }
    // Horizontal split: 0 -> left edge, 0.5 -> centre, 1 -> right edge.
    let split = cx + (fill * 2.0 - 1.0) * s * 7.0;
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_TRIANGLES);
    for i in 0..5 {
        let outer_a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / 5.0;
        let inner = outer_a + std::f32::consts::TAU / 10.0;
        let outer_b = outer_a + std::f32::consts::TAU / 5.0;
        let centre = Vec2::new(cx, cy);
        let point = |angle: f32, radius: f32| {
            Vec2::new(cx + angle.cos() * s * radius, cy + angle.sin() * s * radius)
        };
        let triangles = [
            [centre, point(outer_a, 7.0), point(inner, 3.0)],
            [centre, point(inner, 3.0), point(outer_b, 7.0)],
        ];
        for triangle in triangles {
            let (polygon, count) = clip_triangle_left(triangle, split);
            // Fan-triangulate the clipped convex polygon.
            for k in 1..count.saturating_sub(1) {
                gl::glVertex2f(polygon[0].x, polygon[0].y);
                gl::glVertex2f(polygon[k].x, polygon[k].y);
                gl::glVertex2f(polygon[k + 1].x, polygon[k + 1].y);
            }
        }
    }
    gl::glEnd();
}

/// Ammo text, magazine bar and reload ring in the bottom-right corner.
unsafe fn draw_ammo_gauge(h: &HudState, gauge: &AmmoGauge) {
    // Below this the bar and ring cannot be separated; skip rather than
    // paint a degenerate cluster.
    if h.win_w < 40.0 || h.win_h < 40.0 {
        return;
    }
    let layout = AmmoLayout::for_viewport(Vec2::new(h.win_w, h.win_h));
    let color = if gauge.magazine == 0 { RED } else { GOLD };
    AMMO_TEXT.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        gauge.write_text(&mut buffer);
        text_shadow(buffer.as_str(), layout.text.x, layout.text.y, 1.3, color);
    });
    if gauge.is_reloading() {
        if let Some(label) = layout.reload_label {
            text_shadow(AmmoLayout::RELOAD_LABEL, label.x, label.y, 1.0, BLUE);
        }
    }

    let [track, fill] = gauge.bar(layout.bar.x, layout.bar.y, layout.bar.w, layout.bar.h);
    rect(track.x, track.y, track.w, track.h, [0.10, 0.10, 0.12, 0.9]);
    rect(fill.x, fill.y, fill.w, fill.h, color);
    if let Some(reload) = gauge.reload_progress() {
        rect(
            track.x,
            track.y,
            track.w * reload,
            track.h,
            [0.35, 0.62, 0.96, 0.6],
        );
    }
    rect_outline(track.x, track.y, track.w, track.h, 1.0, [0.0, 0.0, 0.0, 0.6]);

    let (cx, cy) = (layout.ring_center.x, layout.ring_center.y);
    ring(cx, cy, layout.ring_in, layout.ring_out, 0.0, 360.0, 24, [0.20, 0.20, 0.22, 0.9]);
    let magazine = gauge.magazine_arc(cx, cy, layout.ring_in, layout.ring_out);
    ring(
        magazine.cx,
        magazine.cy,
        magazine.r_in,
        magazine.r_out,
        magazine.start_deg,
        magazine.sweep_deg,
        24,
        color,
    );
    if let Some(reload) = gauge.reload_arc(cx, cy, layout.ring_in, layout.ring_out) {
        ring(
            reload.cx,
            reload.cy,
            reload.r_in,
            reload.r_out,
            reload.start_deg,
            reload.sweep_deg,
            24,
            BLUE,
        );
    }
}

unsafe fn draw_health_armour(h: &HudState) {
    let x = 34.0;
    let y = h.win_h - 74.0;
    let w = 190.0;
    let frac = (h.health / h.max_health.max(1.0)).clamp(0.0, 1.0);
    rect(x - 6.0, y - 6.0, w + 12.0, 26.0, PANEL);
    rect(x, y, w, 14.0, [0.12, 0.12, 0.14, 0.85]);
    let col = if frac > 0.5 {
        [0.30, 0.72, 0.36, 1.0]
    } else if frac > 0.25 {
        [0.86, 0.68, 0.24, 1.0]
    } else {
        RED
    };
    rect(x, y, w * frac, 14.0, col);
    rect_outline(x, y, w, 14.0, 1.0, [0.0, 0.0, 0.0, 0.6]);
    text_shadow("HEALTH", x, y - 16.0, 1.0, DIM);
}

unsafe fn draw_weapon(h: &HudState) {
    let x = h.win_w - 240.0;
    let y = h.win_h - 74.0;
    rect(x - 10.0, y - 6.0, 210.0, 52.0, PANEL);
    text_shadow(h.weapon, x, y, 1.4, WHITE);
    let color = if h.magazine == 0 { RED } else { GOLD };
    READOUT_TEXT.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        write_ammo_pair(&mut buffer, h.magazine, h.ammo);
        text_shadow(buffer.as_str(), x, y + 22.0, 1.6, color);
    });
}

unsafe fn draw_money(h: &HudState) {
    let x = h.win_w - 240.0;
    let y = 46.0;
    rect(x - 10.0, y - 10.0, 210.0, 44.0, PANEL);
    text_shadow("HAUL", x, y, 1.0, DIM);
    let col = if h.money >= h.money_required { GOLD } else { WHITE };
    READOUT_TEXT.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        write_haul(&mut buffer, h.money);
        text_shadow(buffer.as_str(), x, y + 15.0, 1.7, col);
    });
}

unsafe fn draw_police(h: &HudState) {
    if h.wanted == 0 {
        return;
    }
    let x = h.win_w - 240.0;
    let y = 108.0;
    rect(x - 10.0, y - 8.0, 210.0, 34.0, PANEL);
    // Wanted stars
    for i in 0..5u32 {
        let lit = i < h.wanted;
        let cx = x + 8.0 + i as f32 * 20.0;
        draw_star(cx, y + 12.0, 1.4, if lit { GOLD } else { [0.24, 0.24, 0.26, 1.0] });
    }
    if h.cops_remaining > 0 {
        READOUT_TEXT.with(|buffer| {
            let mut buffer = buffer.borrow_mut();
            buffer.clear();
            write_hostiles(&mut buffer, h.cops_remaining);
            text_shadow(buffer.as_str(), x, y + 28.0, 1.1, RED);
        });
    }
}

unsafe fn draw_star(cx: f32, cy: f32, s: f32, color: [f32; 4]) {
    draw_star_shape(cx, cy, s, 1.0, color);
}

/// Panel rect of the speedometer, anchored bottom-right.
///
/// The panel keeps its natural size when the window has room for it and shrinks
/// to the viewport otherwise, so the gauge never starts outside the screen on a
/// short window.
pub fn speedo_panel(viewport: Vec2) -> Rect {
    let vw = sanitize_extent(viewport.x);
    let vh = sanitize_extent(viewport.y);
    let w = 192.0_f32.min(vw);
    let h = 124.0_f32.min(vh);
    // Bottom-right by 226/222 px, pulled back inside the safe area, and flush
    // to the edge when the panel is as large as the viewport allows.
    Rect::new(
        anchored_origin(vw, w, 226.0),
        anchored_origin(vh, h, 222.0),
        w,
        h,
    )
}

/// `offset` from the far end of `extent`, kept inside [`SAFE_INSET`] and never
/// negative for an element of `size`.
fn anchored_origin(extent: f32, size: f32, offset: f32) -> f32 {
    let lo = SAFE_INSET.min((extent - size).max(0.0));
    let hi = (extent - size - SAFE_INSET).max(lo);
    (extent - offset).clamp(lo, hi)
}

unsafe fn draw_speedo(h: &HudState) {
    let panel = speedo_panel(Vec2::new(h.win_w, h.win_h));
    let cx = panel.x + 96.0;
    let cy = panel.y + 62.0;
    rect(panel.x, panel.y, panel.w, panel.h, PANEL);
    // Arc gauge, 0..240 km/h mapped to 140..400 degrees
    let lo = 140.0f32;
    let sweep = 260.0f32;
    ring(cx, cy + 14.0, 48.0, 52.0, lo, sweep, 40, [0.20, 0.20, 0.22, 0.9]);
    let frac = (h.speed_kmh / 240.0).clamp(0.0, 1.0);
    ring(cx, cy + 14.0, 48.0, 52.0, lo, sweep * frac, 40, GOLD);
    let needle = (lo + sweep * frac).to_radians();
    line(
        cx,
        cy + 14.0,
        cx + needle.cos() * 44.0,
        cy + 14.0 + needle.sin() * 44.0,
        2.5,
        [1.0, 0.35, 0.20, 1.0],
    );
    circle(cx, cy + 14.0, 5.0, 12, [0.85, 0.85, 0.88, 1.0]);
    SCRATCH_TEXT.with(|buffer| {
        use std::fmt::Write;
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        let _ = write!(buffer, "{}", h.speed_kmh.round() as u32);
        text_centered(buffer.as_str(), cx, cy - 12.0, 2.2, WHITE);
    });
    text_centered("KM/H", cx, cy - 28.0, 1.0, DIM);
}

/// Road corridor drawn on the minimap, in metres: half width and length.
const MINIMAP_ROAD_HALF_WIDTH: f32 = 12.0;
const MINIMAP_ROAD_LENGTH: f32 = 240.0;

/// Road strip on the minimap: a corridor along world -Z starting at the
/// player, rotated into the player-up frame and kept inside the disc.
///
/// Corners are returned in draw order (near-left, far-left, far-right,
/// near-right) using the same pixels-per-metre scale as the blips.
fn minimap_road_quad(map: &MinimapLayout, yaw: f32, scale: f32) -> [Vec2; 4] {
    let scale = if scale.is_finite() { scale.max(0.0) } else { 0.0 };
    let limit = (map.radius - MinimapLayout::RIM_INSET).max(0.0);
    let half_width = (MINIMAP_ROAD_HALF_WIDTH * scale).min(limit);
    let max_len = (limit * limit - half_width * half_width).max(0.0).sqrt();
    let len = (MINIMAP_ROAD_LENGTH * scale).min(max_len);
    // World -Z in the player-up frame; a non-finite yaw projects to zero.
    let dir = map
        .project_offset(Vec2::new(0.0, -1.0), Vec2::ZERO, yaw, 1.0)
        .normalize();
    let dir = if dir == Vec2::ZERO {
        Vec2::new(0.0, 1.0)
    } else {
        dir
    };
    let side = Vec2::new(-dir.y, dir.x);
    let near = map.center;
    let far = map.center + dir * len;
    [
        near + side * half_width,
        far + side * half_width,
        far - side * half_width,
        near - side * half_width,
    ]
}

unsafe fn draw_minimap(h: &HudState) {
    let map = MinimapLayout::for_viewport(Vec2::new(h.win_w, h.win_h));
    let (cx, cy) = (map.center.x, map.center.y);
    let r = map.radius;
    circle(cx, cy, r + 4.0, 40, [0.03, 0.03, 0.04, 0.72]);
    circle(cx, cy, r, 40, [0.10, 0.13, 0.12, 0.80]);
    ring(cx, cy, r - 2.0, r + 2.0, 0.0, 360.0, 48, [0.62, 0.62, 0.66, 0.85]);

    let scale = 0.85f32; // pixels per metre
    let yaw = h.player_yaw;

    // The road corridor runs along -Z, projected like the blips and clipped
    // to the disc instead of painting over its rim.
    gl::glColor4f(0.20, 0.20, 0.22, 0.85);
    gl::glBegin(gl::GL_QUADS);
    for corner in minimap_road_quad(&map, yaw, scale) {
        gl::glVertex2f(corner.x, corner.y);
    }
    gl::glEnd();

    // Facing cone: fixed at the top because the map rotates under the player.
    wedge(
        cx,
        cy,
        26.0,
        FACING_CONE_START_DEG,
        FACING_CONE_SWEEP_DEG,
        12,
        [0.95, 0.95, 0.98, 0.16],
    );

    // Blips are already player-relative offsets (HudState::blips), rotated
    // into the map frame and pinned to the rim when out of range.
    for (bx, bz, kind) in h.blips {
        let (position, clamped) = map.blip_relative(Vec2::new(*bx, *bz), yaw, scale);
        let col = MinimapLayout::blip_color(*kind);
        if clamped {
            circle(position.x, position.y, 3.0, 8, col);
        } else {
            circle(position.x, position.y, 4.0, 10, col);
            circle(position.x, position.y, 2.0, 8, [0.05, 0.05, 0.06, 0.9]);
        }
        if *kind == 0 {
            // Mission marker: a gold ring around the objective dot.
            ring(position.x, position.y, 5.0, 6.5, 0.0, 360.0, 12, [0.95, 0.82, 0.30, 0.7]);
        }
    }

    // Player arrow.
    let arrow = map.player_arrow();
    gl::glColor4f(1.0, 1.0, 1.0, 0.95);
    gl::glBegin(gl::GL_TRIANGLES);
    for point in arrow {
        gl::glVertex2f(point.x, point.y);
    }
    gl::glEnd();

    // North marker on the rim, rotating with the player.
    let north = map.north(yaw);
    circle(north.x, north.y, 6.0, 12, [0.05, 0.05, 0.07, 0.85]);
    text_centered("N", north.x, north.y - 3.0, 1.0, WHITE);
}

// ---------------------------------------------------------------------------
// Full map screen
// ---------------------------------------------------------------------------
//
// Hostile-input policy of the full map (one rule, pinned by the tests):
//
//  * Every layout input is sanitised, never trusted. A non-finite viewport
//    or rect extent reads as 0, district corners are ordered and an axis
//    with no span widens to `MapBounds::MIN_SPAN`. `MapLayout::scale` is
//    therefore always finite and strictly positive: a zoom is clamped into
//    `[MIN_ZOOM, MAX_ZOOM]` (so zero and negative zoom still give an
//    invertible scale) and a non-finite zoom reads as `DEFAULT_ZOOM`.
//  * `project` and `unproject` are exact inverses on finite values; a
//    non-finite world position projects to a non-finite point.
//  * `marker` pins every projected point inside the map rect: huge finite
//    offsets keep their bearing, an infinite axis pins to its edge, a NaN
//    axis has no bearing and reads as that axis' centre, and an all-NaN
//    point takes the stable top-edge fallback the minimap disc uses too.
//  * Waypoints are clamped to the district when set, so a waypoint outside
//    the bounds round-trips as its clamped world position.

/// World-space rectangle shown on the full map, in (x, z) metres.
///
/// [`Self::new`] is the sanitising constructor every map entry point goes
/// through: non-finite corners read as zero, swapped corners are ordered and
/// an axis with no span is widened around its centre. The fields stay public
/// for inspection; a value built by hand is sanitised again on use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapBounds {
    pub min: Vec2,
    pub max: Vec2,
}

impl MapBounds {
    /// Span an empty (single-point, zero or non-finite) axis widens to.
    pub const MIN_SPAN: f32 = 1.0;

    /// Sanitised bounds: finite, ordered, and non-empty on both axes.
    pub fn new(min: Vec2, max: Vec2) -> Self {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let mut lo = Vec2::new(finite(min.x), finite(min.y));
        let mut hi = Vec2::new(finite(max.x), finite(max.y));
        if hi.x < lo.x {
            std::mem::swap(&mut lo.x, &mut hi.x);
        }
        if hi.y < lo.y {
            std::mem::swap(&mut lo.y, &mut hi.y);
        }
        Self::widen_axis(&mut lo.x, &mut hi.x);
        Self::widen_axis(&mut lo.y, &mut hi.y);
        Self { min: lo, max: hi }
    }

    /// Gives an axis at least [`Self::MIN_SPAN`] around its centre, in f64 so
    /// an empty axis at the f32 limit widens inward instead of overflowing.
    fn widen_axis(lo: &mut f32, hi: &mut f32) {
        let span = *hi as f64 - *lo as f64;
        if span < f64::from(Self::MIN_SPAN) {
            let centre = (*lo as f64 + *hi as f64) * 0.5;
            let half = (f64::from(Self::MIN_SPAN) * 0.5).max(centre.abs() * 1e-6);
            let floor = f64::from(f32::MIN);
            let ceiling = f64::from(f32::MAX);
            *lo = (centre - half).clamp(floor, ceiling) as f32;
            *hi = (centre + half).clamp(floor, ceiling) as f32;
        }
    }

    fn sanitized(&self) -> Self {
        Self::new(self.min, self.max)
    }

    /// Axis spans in f64: two f32 corners can be more than f32::MAX apart.
    fn span_f64(&self) -> (f64, f64) {
        (
            self.max.x as f64 - self.min.x as f64,
            self.max.y as f64 - self.min.y as f64,
        )
    }

    /// Centre of the (sanitised) bounds.
    pub fn center(&self) -> Vec2 {
        let b = self.sanitized();
        let mid = |lo: f32, hi: f32| ((lo as f64 + hi as f64) * 0.5) as f32;
        Vec2::new(mid(b.min.x, b.max.x), mid(b.min.y, b.max.y))
    }

    /// Whether `world` lies inside the bounds. Non-finite points never match.
    pub fn contains(&self, world: Vec2) -> bool {
        let b = self.sanitized();
        world.x >= b.min.x && world.x <= b.max.x && world.y >= b.min.y && world.y <= b.max.y
    }

    /// Clamps `world` into the bounds. An infinity pins to the matching edge
    /// and a NaN axis has no bearing, so it reads as the bounds centre.
    pub fn clamp(&self, world: Vec2) -> Vec2 {
        let b = self.sanitized();
        let axis = |v: f32, lo: f32, hi: f32| {
            if v.is_nan() {
                ((lo as f64 + hi as f64) * 0.5) as f32
            } else {
                v.clamp(lo, hi)
            }
        };
        Vec2::new(
            axis(world.x, b.min.x, b.max.x),
            axis(world.y, b.min.y, b.max.y),
        )
    }
}

/// North-up full-map projection between world (x, z) metres and screen pixels.
///
/// Screen +X is world +X and screen +Y is world +Z, so north (world -Z, the
/// minimap's convention) is up. The map is centred on [`Self::center`] and
/// scaled by [`Self::scale`] pixels per metre. The scale is always finite and
/// strictly positive, so [`Self::project`] and [`Self::unproject`] are exact
/// inverses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapLayout {
    pub rect: Rect,
    pub bounds: MapBounds,
    pub center: Vec2,
    pub scale: f32,
}

impl MapLayout {
    pub const MIN_ZOOM: f32 = 0.25;
    pub const MAX_ZOOM: f32 = 8.0;
    pub const DEFAULT_ZOOM: f32 = 1.0;
    /// Floor and ceiling of the pixels-per-metre scale. They only matter for
    /// a degenerate rect or a district billions of times larger than it; a
    /// normal layout never reaches them.
    pub const MIN_SCALE: f32 = 1e-6;
    pub const MAX_SCALE: f32 = 1e6;
    /// Margin between the window edge and the map rect.
    pub const SCREEN_MARGIN: f32 = 24.0;

    /// Zoom policy: finite values clamp into `[MIN_ZOOM, MAX_ZOOM]`, so a
    /// zero or negative zoom still yields a positive scale; a non-finite
    /// zoom reads as [`Self::DEFAULT_ZOOM`].
    pub fn sanitize_zoom(zoom: f32) -> f32 {
        if zoom.is_finite() {
            zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            Self::DEFAULT_ZOOM
        }
    }

    /// The map rect inside `viewport`: the window inset by
    /// [`Self::SCREEN_MARGIN`], or by a quarter of the shorter side when the
    /// window is smaller than that.
    pub fn screen_rect(viewport: Vec2) -> Rect {
        let w = sanitize_extent(viewport.x);
        let h = sanitize_extent(viewport.y);
        let margin = Self::SCREEN_MARGIN.min(w * 0.25).min(h * 0.25).max(0.0);
        Rect::new(margin, margin, w - 2.0 * margin, h - 2.0 * margin)
    }

    /// Layout for a window, fitting `bounds` into the map rect at `zoom`
    /// around `focus` (clamped into the district).
    pub fn for_viewport(viewport: Vec2, bounds: MapBounds, focus: Vec2, zoom: f32) -> Self {
        Self::new(Self::screen_rect(viewport), bounds, focus, zoom)
    }

    /// Fits `bounds` into `rect` at `zoom` around `focus`.
    ///
    /// Every input is sanitised: the rect keeps finite extents, the bounds are
    /// rebuilt through [`MapBounds::new`], and a non-finite focus reads as the
    /// bounds centre. The scale is clamped into
    /// `[MIN_SCALE, MAX_SCALE]`, so it is always finite and positive.
    pub fn new(rect: Rect, bounds: MapBounds, focus: Vec2, zoom: f32) -> Self {
        let rect = Self::sanitize_rect(rect);
        let bounds = bounds.sanitized();
        let zoom = Self::sanitize_zoom(zoom);
        let center = if focus.x.is_finite() && focus.y.is_finite() {
            bounds.clamp(focus)
        } else {
            bounds.center()
        };
        let (span_x, span_y) = bounds.span_f64();
        let fit = (f64::from(rect.w) / span_x).min(f64::from(rect.h) / span_y);
        let fit = if fit.is_finite() { fit.max(0.0) } else { 0.0 };
        // The zoom clamp and this one keep the scale invertible even for a
        // zero-sized rect (fit 0) or an absurdly large district.
        let scale = (fit * f64::from(zoom))
            .clamp(f64::from(Self::MIN_SCALE), f64::from(Self::MAX_SCALE))
            as f32;
        Self {
            rect,
            bounds,
            center,
            scale,
        }
    }

    fn sanitize_rect(rect: Rect) -> Rect {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        Rect::new(
            finite(rect.x),
            finite(rect.y),
            sanitize_extent(rect.w),
            sanitize_extent(rect.h),
        )
    }

    fn rect_center(&self) -> Vec2 {
        Vec2::new(
            (self.rect.x as f64 + self.rect.w as f64 * 0.5) as f32,
            (self.rect.y as f64 + self.rect.h as f64 * 0.5) as f32,
        )
    }

    /// World position to screen pixels. Screen +Y is world +Z, so north
    /// (world -Z, as on the minimap) is up. The difference is widened to f64
    /// (two finite f32 positions can differ by more than f32::MAX) and the
    /// result saturates to infinity, which [`Self::marker`] pins by sign.
    pub fn project(&self, world: Vec2) -> Vec2 {
        let c = self.rect_center();
        let scale = self.scale as f64;
        Vec2::new(
            (c.x as f64 + (world.x as f64 - self.center.x as f64) * scale) as f32,
            (c.y as f64 + (world.y as f64 - self.center.y as f64) * scale) as f32,
        )
    }

    /// Screen pixels back to world. The inverse of [`Self::project`] on
    /// finite values.
    pub fn unproject(&self, screen: Vec2) -> Vec2 {
        let c = self.rect_center();
        let inv = 1.0 / self.scale as f64;
        Vec2::new(
            (self.center.x as f64 + (screen.x as f64 - c.x as f64) * inv) as f32,
            (self.center.y as f64 + (screen.y as f64 - c.y as f64) * inv) as f32,
        )
    }

    /// A world position placed on the map: the projected point pinned inside
    /// [`Self::rect`], plus whether it had to be pinned.
    pub fn marker(&self, world: Vec2) -> (Vec2, bool) {
        self.clamp_to_map(self.project(world))
    }

    /// Pins `point` inside the map rect (see the policy at the top of this
    /// section).
    pub fn clamp_to_map(&self, point: Vec2) -> (Vec2, bool) {
        self.clamp_to_map_inset(point, 0.0)
    }

    /// [`Self::clamp_to_map`] against the rect shrunk by `inset`, so a marker
    /// with a body (the player arrow) stays fully inside.
    pub fn clamp_to_map_inset(&self, point: Vec2, inset: f32) -> (Vec2, bool) {
        let inset = sanitize_extent(inset);
        let rect = Rect::new(
            self.rect.x + inset,
            self.rect.y + inset,
            (self.rect.w - 2.0 * inset).max(0.0),
            (self.rect.h - 2.0 * inset).max(0.0),
        );
        clamp_to_rect(rect, point)
    }

    /// Player arrow on the north-up map: a triangle at the player's marker,
    /// pointing along the world forward vector `(sin yaw, cos yaw)` in
    /// (x, z), which is the same vector on screen (+Y is +Z). A non-finite
    /// yaw reads as 0.
    pub fn player_arrow(&self, player: Vec2, yaw: f32) -> [Vec2; 3] {
        let (base, _) = self.clamp_to_map_inset(self.project(player), 10.0);
        let yaw = if yaw.is_finite() { yaw } else { 0.0 };
        let (sin, cos) = yaw.sin_cos();
        let dir = Vec2::new(sin, cos);
        let side = Vec2::new(-dir.y, dir.x);
        [
            base + dir * 9.0,
            base - dir * 5.0 + side * 5.0,
            base - dir * 5.0 - side * 5.0,
        ]
    }

    /// World waypoint for a screen point: unprojected, then clamped to the
    /// district, so a click outside the map still yields a valid waypoint.
    pub fn waypoint_at(&self, screen: Vec2) -> Vec2 {
        self.bounds.clamp(self.unproject(screen))
    }

    /// Screen marker for a waypoint, pinned inside the map rect.
    pub fn waypoint_marker(&self, waypoint: Vec2) -> (Vec2, bool) {
        self.marker(waypoint)
    }
}

/// Pins `point` into `rect` (see the policy at the top of this section).
///
/// The ray from the rect centre keeps its bearing for huge finite offsets
/// (computed in f64, since their f32 length can overflow), an infinite axis
/// pins to its edge, a NaN axis reads as the centre on that axis while the
/// other axis still clamps exactly to the rectangle, and an all-NaN point
/// falls back to the top edge.
fn clamp_to_rect(rect: Rect, point: Vec2) -> (Vec2, bool) {
    let right = rect.x + rect.w;
    let bottom = rect.y + rect.h;
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    if point.x >= rect.x && point.x <= right && point.y >= rect.y && point.y <= bottom {
        return (point, false);
    }
    if point.x.is_nan() && point.y.is_nan() {
        return (Vec2::new(cx, rect.y), true);
    }
    // A NaN axis has no bearing: it reads as the centre on that axis while
    // the other axis keeps its ordinary clamp (an infinity pins to its edge).
    // This is decided per axis, not through the ray below: when the finite
    // axis sits exactly on the centre the ray scale is `0 * inf = NaN`, which
    // used to poison both axes.
    if point.x.is_nan() || point.y.is_nan() {
        let axis = |v: f32, lo: f32, hi: f32, centre: f32| {
            if v.is_nan() {
                centre
            } else {
                v.clamp(lo, hi)
            }
        };
        return (
            Vec2::new(
                axis(point.x, rect.x, right, cx),
                axis(point.y, rect.y, bottom, cy),
            ),
            true,
        );
    }
    // The ray from the rect centre keeps the bearing of every non-NaN point.
    let ox = point.x as f64 - cx as f64;
    let oy = point.y as f64 - cy as f64;
    let (hx, hy) = (f64::from(rect.w) * 0.5, f64::from(rect.h) * 0.5);
    if ox.is_finite() && oy.is_finite() {
        let (ax, ay) = (ox.abs(), oy.abs());
        let tx = if ax > 0.0 { hx / ax } else { f64::INFINITY };
        let ty = if ay > 0.0 { hy / ay } else { f64::INFINITY };
        let t = tx.min(ty);
        let x = (cx as f64 + ox * t) as f32;
        let y = (cy as f64 + oy * t) as f32;
        (
            Vec2::new(x.clamp(rect.x, right), y.clamp(rect.y, bottom)),
            true,
        )
    } else {
        let sign = |v: f64| if v == 0.0 { 0.0 } else { v.signum() };
        let mut dir = Vec2::new(sign(ox) as f32, sign(oy) as f32);
        if dir == Vec2::ZERO {
            dir = Vec2::new(0.0, -1.0);
        }
        let tx = if dir.x != 0.0 { hx } else { f64::INFINITY };
        let ty = if dir.y != 0.0 { hy } else { f64::INFINITY };
        let t = tx.min(ty);
        let placed = Vec2::new(
            (cx as f64 + f64::from(dir.x) * t) as f32,
            (cy as f64 + f64::from(dir.y) * t) as f32,
        );
        (placed, true)
    }
}

/// One static marker on the full map, reusing the minimap kind bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapMarker {
    pub world: Vec2,
    pub kind: u8,
}

impl MapMarker {
    pub fn new(world: Vec2, kind: u8) -> Self {
        Self { world, kind }
    }
}

/// One road segment on the full map, in world (x, z) metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapRoad {
    pub from: Vec2,
    pub to: Vec2,
}

impl MapRoad {
    pub fn new(from: Vec2, to: Vec2) -> Self {
        Self { from, to }
    }
}

/// Interactive state of the full map screen: open flag, zoom, focus and the
/// player-set waypoint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapView {
    pub open: bool,
    pub zoom: f32,
    pub focus: Vec2,
    pub waypoint: Option<Vec2>,
}

impl MapView {
    /// Multiplier applied by [`Self::zoom_in`] / [`Self::zoom_out`].
    pub const ZOOM_STEP: f32 = 1.25;

    pub fn new() -> Self {
        Self {
            open: false,
            zoom: MapLayout::DEFAULT_ZOOM,
            focus: Vec2::ZERO,
            waypoint: None,
        }
    }

    /// Opens the map centred on `player` and keeps the waypoint.
    pub fn open_at(&mut self, player: Vec2) {
        self.open = true;
        if player.x.is_finite() && player.y.is_finite() {
            self.focus = player;
        }
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle(&mut self, player: Vec2) {
        if self.open {
            self.close();
        } else {
            self.open_at(player);
        }
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = MapLayout::sanitize_zoom(zoom);
    }

    pub fn zoom_in(&mut self) {
        self.set_zoom(self.zoom * Self::ZOOM_STEP);
    }

    pub fn zoom_out(&mut self) {
        self.set_zoom(self.zoom / Self::ZOOM_STEP);
    }

    /// Pans the focus by a screen-space drag (pixels), clamped to `layout`'s
    /// district. Non-finite components are ignored.
    pub fn pan_by(&mut self, layout: &MapLayout, screen_delta: Vec2) {
        let dx = if screen_delta.x.is_finite() {
            screen_delta.x
        } else {
            0.0
        };
        let dy = if screen_delta.y.is_finite() {
            screen_delta.y
        } else {
            0.0
        };
        let delta = Vec2::new(dx / layout.scale, -dy / layout.scale);
        self.focus = layout.bounds.clamp(self.focus + delta);
    }

    /// Sets the waypoint for a map click and returns the stored world point
    /// (clamped to the district).
    pub fn set_waypoint(&mut self, layout: &MapLayout, screen: Vec2) -> Vec2 {
        let world = layout.waypoint_at(screen);
        self.waypoint = Some(world);
        world
    }

    pub fn clear_waypoint(&mut self) {
        self.waypoint = None;
    }

    /// Screen position of the current waypoint, pinned inside the map rect.
    pub fn waypoint_screen(&self, layout: &MapLayout) -> Option<Vec2> {
        self.waypoint.map(|world| layout.waypoint_marker(world).0)
    }
}

impl Default for MapView {
    fn default() -> Self {
        Self::new()
    }
}

/// One frame of the full map screen.
pub struct MapScreen<'a> {
    pub bounds: MapBounds,
    /// District name in the header; empty draws only "MAP".
    pub district: &'a str,
    pub roads: &'a [MapRoad],
    /// Static world-space markers.
    pub markers: &'a [MapMarker],
    /// Dynamic player-relative `(x, z, kind)` blips, the same slice shape as
    /// [`HudState::blips`]; the map adds [`Self::anchor`] once to place them.
    pub blips: &'a [(f32, f32, u8)],
    /// World position the blips are relative to (the minimap anchor).
    pub anchor: Vec2,
    /// Player world position (the arrow).
    pub player: Vec2,
    pub player_yaw: f32,
    pub view: MapView,
}

impl MapScreen<'_> {
    /// Layout this screen draws with. A click must be hit-tested through the
    /// same layout as the frame, so the app asks the screen instead of
    /// recomputing it.
    pub fn layout(&self, viewport: Vec2) -> MapLayout {
        MapLayout::for_viewport(viewport, self.bounds, self.view.focus, self.view.zoom)
    }
}

/// Controls line in the map footer.
const MAP_CONTROLS: &str = "CLICK SET WAYPOINT   BACKSPACE CLEAR   +/- ZOOM   M CLOSE";

/// Draws one marker dot (and the objective ring) at its pinned map position.
unsafe fn draw_map_pin(layout: &MapLayout, world: Vec2, kind: u8) {
    let (position, clamped) = layout.marker(world);
    let color = MinimapLayout::blip_color(kind);
    if clamped {
        circle(position.x, position.y, 3.5, 8, color);
    } else {
        circle(position.x, position.y, 5.0, 10, color);
        circle(position.x, position.y, 2.5, 8, [0.05, 0.05, 0.06, 0.9]);
    }
    if kind == MinimapLayout::BLIP_OBJECTIVE {
        ring(
            position.x,
            position.y,
            6.0,
            7.5,
            0.0,
            360.0,
            14,
            [0.95, 0.82, 0.30, 0.7],
        );
    }
}

/// Draws the full map screen: district body, roads, markers, blips, the
/// waypoint and the player arrow over a dimmed backdrop, with a header and a
/// controls footer.
///
/// Skipped entirely for a viewport that is not drawable, the same policy as
/// every other 2D site in this module.
pub unsafe fn draw_map_screen(win_w: f32, win_h: f32, screen: &MapScreen) {
    // A zero or non-finite viewport would divide by zero in the ortho setup:
    // the same policy as every other 2D site in this module, and it returns
    // before `begin_2d` so no GL state is touched either.
    if !viewport_is_drawable(win_w, win_h) {
        return;
    }
    let layout = screen.layout(Vec2::new(win_w, win_h));
    let area = layout.rect;

    begin_2d(win_w, win_h);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);

    rect(0.0, 0.0, win_w, win_h, [0.015, 0.02, 0.025, 0.94]);

    // District body.
    rect(area.x, area.y, area.w, area.h, [0.08, 0.11, 0.09, 0.96]);
    rect_outline(area.x, area.y, area.w, area.h, 1.5, [0.55, 0.60, 0.58, 0.9]);

    // Roads: both ends pinned, so a segment never paints outside the map.
    for road in screen.roads {
        let a = layout.clamp_to_map(layout.project(road.from)).0;
        let b = layout.clamp_to_map(layout.project(road.to)).0;
        line(a.x, a.y, b.x, b.y, 2.0, [0.30, 0.32, 0.35, 0.95]);
    }

    // Static markers, then the dynamic blips the minimap already consumes.
    for marker in screen.markers {
        draw_map_pin(&layout, marker.world, marker.kind);
    }
    for (bx, bz, kind) in screen.blips {
        draw_map_pin(&layout, screen.anchor + Vec2::new(*bx, *bz), *kind);
    }

    // Waypoint: a gold diamond in a ring.
    if let Some(waypoint) = screen.view.waypoint {
        let position = layout.waypoint_marker(waypoint).0;
        ring(
            position.x,
            position.y,
            7.0,
            9.0,
            0.0,
            360.0,
            16,
            [0.95, 0.82, 0.30, 0.85],
        );
        gl::glColor4f(0.95, 0.82, 0.30, 0.95);
        gl::glBegin(gl::GL_TRIANGLE_FAN);
        gl::glVertex2f(position.x, position.y);
        for corner in 0..5 {
            let angle = std::f32::consts::FRAC_PI_4 + corner as f32 * std::f32::consts::FRAC_PI_2;
            gl::glVertex2f(
                position.x + angle.cos() * 5.0,
                position.y + angle.sin() * 5.0,
            );
        }
        gl::glEnd();
    }

    // Player arrow, rotated by yaw on the north-up map.
    let arrow = layout.player_arrow(screen.player, screen.player_yaw);
    gl::glColor4f(1.0, 1.0, 1.0, 0.95);
    gl::glBegin(gl::GL_TRIANGLES);
    for point in arrow {
        gl::glVertex2f(point.x, point.y);
    }
    gl::glEnd();

    // Header: title, district name and zoom, only when the map is big enough
    // to hold them instead of spilling over the whole window.
    if area.w >= 160.0 && area.h >= 40.0 {
        text_shadow("MAP", area.x + 14.0, area.y + 12.0, 2.0, GOLD);
        if !screen.district.is_empty() {
            text_shadow(
                screen.district,
                area.x + 14.0 + text_width("MAP", 2.0) + 12.0,
                area.y + 16.0,
                1.2,
                WHITE,
            );
        }
        READOUT_TEXT.with(|buffer| {
            use std::fmt::Write;
            let mut buffer = buffer.borrow_mut();
            buffer.clear();
            let _ = write!(buffer, "ZOOM {:.2}X", layout_zoom(screen.view.zoom));
            let width = text_width(buffer.as_str(), 1.1);
            text(
                buffer.as_str(),
                area.x + area.w - 14.0 - width,
                area.y + 16.0,
                1.1,
                DIM,
            );
        });
    }

    // Footer: the controls the map screen listens to.
    if area.w >= text_width(MAP_CONTROLS, 1.0) + 28.0 && area.h >= 48.0 {
        text(
            MAP_CONTROLS,
            area.x + 14.0,
            area.y + area.h - 18.0,
            1.0,
            DIM,
        );
    }

    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    end_2d();
}

/// Zoom as displayed: the same policy the layout applies, so the readout
/// cannot show a zoom the map is not using.
fn layout_zoom(zoom: f32) -> f32 {
    MapLayout::sanitize_zoom(zoom)
}

unsafe fn draw_subtitle(h: &HudState) {
    let Some(sub) = h.subtitle else { return };
    if sub.is_empty() {
        return;
    }
    let scale = 1.6;
    let w = text_width(sub, scale);
    let panel_w = w + 2.0 * TEXT_PANEL_PAD;
    let panel_x = centered_x(h.win_w, panel_w);
    let y = h.win_h - 132.0;
    rect(panel_x, y - 8.0, panel_w, 26.0, [0.0, 0.0, 0.0, 0.55]);
    text_shadow(sub, panel_x + TEXT_PANEL_PAD, y, scale, WHITE);
}

unsafe fn draw_prompt(h: &HudState) {
    let Some(p) = h.interact_prompt else { return };
    let scale = 1.5;
    let w = text_width(p, scale);
    let panel_w = w + 2.0 * TEXT_PANEL_PAD;
    let panel_x = centered_x(h.win_w, panel_w);
    let y = h.win_h * 0.5 + 62.0;
    rect(panel_x, y - 8.0, panel_w, 26.0, [0.0, 0.0, 0.0, 0.62]);
    rect_outline(panel_x, y - 8.0, panel_w, 26.0, 1.2, GOLD);
    text_shadow(p, panel_x + TEXT_PANEL_PAD, y, scale, GOLD);
}

unsafe fn draw_status(h: &HudState) {
    SCRATCH_TEXT.with(|buffer| {
        use std::fmt::Write;
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        let _ = write!(buffer, "{:.0} FPS   ", h.fps);
        write_time(&mut buffer, h.elapsed);
        let scale = 1.0;
        let x = status_x(h.win_w, text_width(buffer.as_str(), scale));
        text_shadow(buffer.as_str(), x, 16.0, scale, [0.60, 0.62, 0.66, 0.9]);
    });
}

// ---------------------------------------------------------------------------
// Full-screen states
// ---------------------------------------------------------------------------

pub unsafe fn draw_mission_passed(win_w: f32, win_h: f32, elapsed: f32, cash: u32, kills: u32, accuracy: f32) {
    if !viewport_is_drawable(win_w, win_h) {
        return;
    }
    let viewport = ow_math::Vec2::new(win_w, win_h);
    let tree = crate::ui::mission_passed_tree(elapsed, cash, kills, accuracy, viewport);
    crate::ui::draw_trees(&[tree], viewport);
}

pub unsafe fn draw_mission_failed(win_w: f32, win_h: f32, reason: &str, checkpoint_name: &str) {
    if !viewport_is_drawable(win_w, win_h) {
        return;
    }
    let viewport = ow_math::Vec2::new(win_w, win_h);
    let tree = crate::ui::mission_failed_tree(reason, checkpoint_name, viewport);
    crate::ui::draw_trees(&[tree], viewport);
}

/// The two letterbox bands for a `frac` of the window height.
///
/// `None` means the pass must be skipped: a fraction at or below `0.001`
/// draws nothing, and a viewport that is not [`viewport_is_drawable`] would
/// turn the bands into NaN, negative or infinite quads instead of usable
/// geometry.
fn letterbox_bands(win_w: f32, win_h: f32, frac: f32) -> Option<[Rect; 2]> {
    if frac <= 0.001 || !viewport_is_drawable(win_w, win_h) {
        return None;
    }
    let h = win_h * frac * 0.5;
    Some([
        Rect::new(0.0, 0.0, win_w, h),
        Rect::new(0.0, win_h - h, win_w, h),
    ])
}

pub unsafe fn draw_letterbox(win_w: f32, win_h: f32, frac: f32, color: [f32; 4]) {
    let Some(bands) = letterbox_bands(win_w, win_h, frac) else {
        return;
    };
    begin_2d(win_w, win_h);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
    for band in bands {
        rect(band.x, band.y, band.w, band.h, color);
    }
    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    end_2d();
}

pub unsafe fn draw_fade(win_w: f32, win_h: f32, alpha: f32) {
    if alpha <= 0.002 || !viewport_is_drawable(win_w, win_h) {
        return;
    }
    let viewport = ow_math::Vec2::new(win_w, win_h);
    let screen = crate::ui::fade_screen(alpha);
    crate::ui::draw_trees(&[screen.tree], viewport);
}

// ---------------------------------------------------------------------------
// Pause menu
// ---------------------------------------------------------------------------

pub struct PauseMenuView<'a> {
    pub selected: usize,
    pub volume: f32,
    pub muted: bool,
    pub sensitivity: f32,
    pub restart_enabled: bool,
    pub footer: &'a str,
}

/// Panel the immediate-mode pause overlay draws into, or `None` when the
/// viewport is degenerate and the whole pass must be skipped.
///
/// Same geometry as the shipped retained tree (`ui::MenuModel::tree`), so
/// reviving this immediate-mode path cannot reintroduce the clip that
/// [`pause_panel_rect`] exists to prevent, and the same viewport policy as
/// every other 2D site in this module.
fn pause_menu_panel(win_w: f32, win_h: f32) -> Option<Rect> {
    viewport_is_drawable(win_w, win_h).then(|| pause_panel_rect(Vec2::new(win_w, win_h)))
}

pub unsafe fn draw_pause_menu(win_w: f32, win_h: f32, view: &PauseMenuView) {
    use crate::menu::MENU_ITEMS;

    let Some(panel) = pause_menu_panel(win_w, win_h) else {
        return;
    };

    begin_2d(win_w, win_h);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);

    rect(0.0, 0.0, win_w, win_h, [0.0, 0.0, 0.0, 0.52]);

    let (x, y) = (panel.x, panel.y);
    let (panel_w, panel_h) = (panel.w, panel.h);
    rect(x, y, panel_w, panel_h, [0.035, 0.04, 0.05, 0.94]);
    rect(x, y, panel_w, 4.0, GOLD);
    rect(x, y + 64.0, panel_w, 1.0, [0.22, 0.24, 0.28, 1.0]);

    text_shadow("PAUSED", x + 28.0, y + 22.0, 2.6, GOLD);
    text("PROLOGUE - LUDENDORFF 2004", x + 30.0, y + 72.0, 1.1, DIM);

    let row_x = x + 36.0;
    let mut row_y = y + 106.0;
    for (i, item) in MENU_ITEMS.iter().enumerate() {
        let selected = i == view.selected;
        if selected {
            rect(
                x + 18.0,
                row_y - 8.0,
                panel_w - 36.0,
                32.0,
                [0.94, 0.78, 0.32, 0.14],
            );
            rect(x + 18.0, row_y - 8.0, 3.0, 32.0, GOLD);
            text(">", row_x - 14.0, row_y, 1.5, GOLD);
        }
        text(item.label(), row_x, row_y, 1.5, if selected { GOLD } else { WHITE });

        READOUT_TEXT.with(|buffer| {
            let mut buffer = buffer.borrow_mut();
            if write_menu_value(&mut buffer, *item, view) {
                let vw = text_width(buffer.as_str(), 1.3);
                text(
                    buffer.as_str(),
                    x + panel_w - 36.0 - vw,
                    row_y + 2.0,
                    1.3,
                    if selected { GOLD } else { DIM },
                );
            }
        });
        row_y += 44.0;
    }

    text(view.footer, x + 30.0, y + panel_h - 30.0, 1.0, DIM);

    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    end_2d();
}

/// Draws the engine logo / title card used by `--splash`.
pub unsafe fn draw_title_card(win_w: f32, win_h: f32) {
    if !viewport_is_drawable(win_w, win_h) {
        return;
    }
    let viewport = ow_math::Vec2::new(win_w, win_h);
    let screen = crate::ui::title_card_screen(viewport);
    crate::ui::draw_trees(&[screen.tree], viewport);
}

/// Helper for screenshots: reads the framebuffer into a top-down BGRA buffer.
pub unsafe fn read_framebuffer_rgba(width: i32, height: i32) -> Vec<u8> {
    let mut buf = vec![0u8; (width * height * 4) as usize];
    gl::glPixelStorei(gl::GL_PACK_ALIGNMENT, 1);
    gl::glReadPixels(
        0,
        0,
        width,
        height,
        gl::GL_RGBA,
        gl::GL_UNSIGNED_BYTE,
        buf.as_mut_ptr() as *mut std::ffi::c_void,
    );
    // GL returns bottom-up; flip to top-down.
    let stride = (width * 4) as usize;
    let mut flipped = vec![0u8; buf.len()];
    for y in 0..height as usize {
        let src = (height as usize - 1 - y) * stride;
        let dst = y * stride;
        flipped[dst..dst + stride].copy_from_slice(&buf[src..src + stride]);
    }
    flipped
}

pub fn save_rgba_bmp(path: &std::path::Path, width: i32, height: i32, rgba: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let row_raw = width as usize * 4;
    let row_pad = (4 - (width as usize * 3) % 4) % 4;
    let row_out = width as usize * 3 + row_pad;
    let image_size = row_out * height as usize;
    let file_size = 54 + image_size;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);

    let mut header = [0u8; 54];
    header[0] = b'B';
    header[1] = b'M';
    header[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
    header[10..14].copy_from_slice(&54u32.to_le_bytes());
    header[14..18].copy_from_slice(&40u32.to_le_bytes());
    header[18..22].copy_from_slice(&width.to_le_bytes());
    header[22..26].copy_from_slice(&height.to_le_bytes());
    header[26..28].copy_from_slice(&1u16.to_le_bytes());
    header[28..30].copy_from_slice(&24u16.to_le_bytes());
    header[34..38].copy_from_slice(&(image_size as u32).to_le_bytes());
    header[38..42].copy_from_slice(&2835i32.to_le_bytes());
    header[42..46].copy_from_slice(&2835i32.to_le_bytes());
    f.write_all(&header)?;

    // BMP row order is bottom-up; our buffer is already top-down, so emit reversed.
    let mut row = vec![0u8; row_out];
    for y in (0..height as usize).rev() {
        let base = y * row_raw;
        for x in 0..width as usize {
            let i = base + x * 4;
            row[x * 3] = rgba[i + 2];
            row[x * 3 + 1] = rgba[i + 1];
            row[x * 3 + 2] = rgba[i];
        }
        for b in row.iter_mut().skip(width as usize * 3) {
            *b = 0;
        }
        f.write_all(&row)?;
    }
    f.flush()?;
    Ok(())
}

/// Mat4-based helper kept for symmetry with the 3D code.
pub fn ortho2d(width: f32, height: f32) -> Mat4 {
    Mat4::orthographic(0.0, width, height, 0.0, -1.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_width_counts_characters_and_scales() {
        assert_eq!(text_width("", 1.0), 0.0);
        assert_eq!(text_width("ABC", 1.0), CHAR_W * 3.0);
        assert_eq!(text_width("ABC", 2.0), CHAR_W * 6.0);
    }

    #[test]
    fn money_and_time_formatting() {
        assert_eq!(format_money(0), "0");
        assert_eq!(format_money(999), "999");
        assert_eq!(format_money(1000), "1,000");
        assert_eq!(format_money(179_000), "179,000");
        assert_eq!(format_money(1_234_567), "1,234,567");

        assert_eq!(format_time(0.0), "00:00");
        assert_eq!(format_time(95.0), "01:35");
        assert_eq!(format_time(-5.0), "00:00");
    }

    #[test]
    fn wanted_stars_follow_the_live_level_and_hide_on_end_screens() {
        assert_eq!(wanted_stars(true, 0), 0);
        assert_eq!(wanted_stars(true, 3), 3);
        assert_eq!(wanted_stars(true, 4), 4);
        assert_eq!(wanted_stars(true, 9), 5);
        assert_eq!(wanted_stars(false, 4), 0);
    }

    #[test]
    fn glyphs_are_case_insensitive_and_unknown_chars_draw_a_box() {
        assert_eq!(glyph('a'), glyph('A'));
        assert_eq!(glyph('?'), [0x02, 0x01, 0x51, 0x09, 0x06]);
        assert_eq!(glyph('\u{2603}'), [0x7F, 0x41, 0x41, 0x41, 0x7F]);
    }

    // -- Text batching -----------------------------------------------------
    //
    // A text run used to be one `glBegin(GL_QUADS)`/`glEnd` per glyph. It is
    // now one batch per run. These pins prove both halves: the vertex stream is
    // bit-identical to the per-glyph stream, and the draw-call count dropped.

    /// The pre-batching vertex stream, re-implemented literally: one
    /// `glBegin(GL_QUADS)` per character, the same four vertices per lit pixel
    /// in the same order. Batching must not move a single vertex relative to
    /// this.
    fn legacy_text_vertices(s: &str, x: f32, y: f32, scale: f32) -> Vec<[f32; 2]> {
        let mut out = Vec::new();
        let mut cx = x;
        for c in s.chars() {
            for (col, &bits) in glyph(c).iter().enumerate() {
                for row in 0..7i32 {
                    if bits & (1 << row) != 0 {
                        let px = cx + col as f32 * scale;
                        let py = y + row as f32 * scale;
                        out.push([px, py]);
                        out.push([px + scale, py]);
                        out.push([px + scale, py + scale]);
                        out.push([px, py + scale]);
                    }
                }
            }
            cx += CHAR_W * scale;
        }
        out
    }

    /// The batched run's vertices, unrolled from its quads in submission order.
    fn batched_text_vertices(s: &str, x: f32, y: f32, scale: f32) -> Vec<[f32; 2]> {
        let mut quads = Vec::new();
        push_text_quads(s, x, y, scale, &mut quads);
        quads
            .iter()
            .flat_map(|q| [[q[0], q[1]], [q[2], q[1]], [q[2], q[3]], [q[0], q[3]]])
            .collect()
    }

    /// Bit-identical means bit-identical: compare the raw f32 patterns, so a
    /// `-0.0`/`0.0` flip or a last-ulp change fails too.
    fn assert_run_is_bit_identical(run: &TextRun) {
        let before = legacy_text_vertices(&run.text, run.x, run.y, run.scale);
        let after = batched_text_vertices(&run.text, run.x, run.y, run.scale);
        assert_eq!(
            before.len(),
            after.len(),
            "{:?} changed its vertex count",
            run.text
        );
        for (index, (a, b)) in before.iter().zip(&after).enumerate() {
            assert_eq!(
                (a[0].to_bits(), a[1].to_bits()),
                (b[0].to_bits(), b[1].to_bits()),
                "vertex {index} of {:?} moved",
                run.text
            );
        }
    }

    fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
        const PRIME: u64 = 0x0000_0100_0000_01b3;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
        hash
    }

    /// FNV-1a over every run descriptor (text, position, scale, colour) and
    /// every vertex bit pattern: the full command/vertex digest.
    fn digest_runs(runs: &[TextRun]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325;
        for run in runs {
            hash = fnv1a(hash, run.text.as_bytes());
            hash = fnv1a(hash, &[0xff]); // run separator
            for value in [run.x, run.y, run.scale] {
                hash = fnv1a(hash, &value.to_bits().to_le_bytes());
            }
            for value in run.color {
                hash = fnv1a(hash, &value.to_bits().to_le_bytes());
            }
            let mut quads = Vec::new();
            push_text_quads(&run.text, run.x, run.y, run.scale, &mut quads);
            for quad in quads {
                for value in quad {
                    hash = fnv1a(hash, &value.to_bits().to_le_bytes());
                }
            }
        }
        hash
    }

    /// Pinned full digest of the 1280x720 reference frame's text runs.
    const REFERENCE_FRAME_DIGEST: u64 = 0x05ac_3654_7b3d_3df8;
    /// Pinned full digest of the wrapped paragraph's lines.
    const WRAPPED_STRING_DIGEST: u64 = 0xed2a_3ec3_49fe_d00c;

    /// A 1280x720 HUD frame with every overlay live: retained panels, wanted
    /// stars, hit markers, damage vignette, speedo, minimap, subtitle, prompt,
    /// status line and ammo gauge.
    fn reference_frame() -> (HudState<'static>, HudExtras) {
        const BLIPS: &[(f32, f32, u8)] = &[
            (12.0, -40.0, crate::hud::MinimapLayout::BLIP_OBJECTIVE),
            (-80.0, 15.0, crate::hud::MinimapLayout::BLIP_POLICE),
            (250.0, 250.0, crate::hud::MinimapLayout::BLIP_ENEMY),
        ];
        let state = HudState {
            win_w: 1280.0,
            win_h: 720.0,
            objective: "GET THE CAR",
            objective_sub: Some("FOLLOW THE ROAD"),
            subtitle: Some("BRAD: Get in the car."),
            money: 1_234_567,
            money_required: 2_000_000,
            health: 42.0,
            max_health: 100.0,
            ammo: 96,
            magazine: 12,
            weapon: "PISTOL",
            cops_remaining: 7,
            wanted: 3,
            speed_kmh: 128.0,
            in_vehicle: true,
            fps: 60.0,
            elapsed: 754.0,
            crosshair_spread: 0.5,
            show_crosshair: true,
            interact_prompt: Some("PRESS E TO OPEN"),
            heading_deg: 90.0,
            player_yaw: 1.25,
            blips: BLIPS,
        };
        let mut extras = HudExtras {
            damage: 0.9,
            wanted_exact: Some(3.5),
            ammo: Some(AmmoGauge::new(12, 30, 96).reloading(0.4)),
            ..HudExtras::default()
        };
        extras.hits.hit(false);
        extras.hits.hit(true);
        (state, extras)
    }

    /// 1280x720 is the reference frame contract. Every text run of a full
    /// frame is checked vertex-for-vertex against the pre-batching stream, and
    /// the whole frame's text is pinned by digest.
    #[test]
    fn the_1280x720_reference_frame_is_bit_identical_after_batching() {
        let (state, mut extras) = reference_frame();
        let (drew, runs) = with_text_capture(|| unsafe { draw_with_extras(&state, &mut extras) });
        assert!(drew);
        assert!(runs.len() >= 20, "only {} text runs captured", runs.len());
        // The frame really exercises the overlays, not just the panels.
        assert!(runs.iter().any(|run| run.text.contains("FPS")));
        assert!(runs.iter().any(|run| run.text == "BRAD: Get in the car."));
        assert!(runs.iter().any(|run| run.text == "12 / 96"));
        assert!(runs.iter().any(|run| run.text == "PRESS E TO OPEN"));
        let per_glyph: usize = runs.iter().map(|run| run.text.chars().count()).sum();
        assert!(
            per_glyph >= runs.len() * 4,
            "{per_glyph} per-glyph draws -> {} batched runs",
            runs.len()
        );
        for run in &runs {
            assert_run_is_bit_identical(run);
        }
        assert_eq!(
            digest_runs(&runs),
            REFERENCE_FRAME_DIGEST,
            "the 1280x720 reference frame text moved"
        );
    }

    /// A long string wrapped by the real paragraph layout at 1280x720: each
    /// wrapped line is a separate run, checked and digested like the frame.
    #[test]
    fn a_long_wrapped_string_is_bit_identical_after_batching() {
        use crate::ui::{UiCommand, UiTree, Widget};
        let viewport = Vec2::new(1280.0, 720.0);
        let long = "THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG WHILE THE \
                    SLOW GREEN TURTLE CROSSES THE WIDE RIVER AND THE WIND \
                    CARRIES THE LAST LEAVES OF AUTUMN ACROSS THE EMPTY \
                    ROAD TOWARD THE DISTANT HILLS WHERE THE OLD MILL \
                    STILL TURNS IN THE COLD MORNING AIR";
        let tree = UiTree::new(Widget::Paragraph {
            text: long.to_string(),
            scale: 1.2,
            color: [0.9, 0.9, 0.9, 1.0],
            max_width: 420.0,
        });
        let lines: Vec<(String, Vec2, f32, [f32; 4])> = tree
            .layout(viewport)
            .into_iter()
            .filter_map(|command| match command {
                UiCommand::Text {
                    text,
                    position,
                    scale,
                    color,
                } => Some((text, position, scale, color)),
                _ => None,
            })
            .collect();
        assert!(
            lines.len() >= 4,
            "the paragraph must wrap: {} line(s)",
            lines.len()
        );
        let ((), runs) = with_text_capture(|| {
            for (line, position, scale, color) in &lines {
                // Safe: GL entry points are no-ops without a context in tests.
                unsafe { text(line, position.x, position.y, *scale, *color) };
            }
        });
        assert_eq!(runs.len(), lines.len());
        for run in &runs {
            assert_run_is_bit_identical(run);
        }
        assert_eq!(
            digest_runs(&runs),
            WRAPPED_STRING_DIGEST,
            "the wrapped string's text moved"
        );
    }

    /// Before: one `glBegin/glEnd` per character (`char_at` per glyph). After:
    /// one per run. The counter comes from the real submission path.
    #[test]
    fn batching_turns_one_draw_per_glyph_into_one_per_run() {
        for run in [
            "PROLOGUE - LUDENDORFF 2004",
            "HOSTILES: 12   $1,234,567   60 FPS   00:12",
            "THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG 0123456789",
        ] {
            let per_glyph = run.chars().count();
            QUAD_DRAWS.with(|draws| draws.set(0));
            // Safe: GL entry points are no-ops without a context in tests.
            unsafe { text(run, 10.0, 20.0, 1.0, [1.0, 1.0, 1.0, 1.0]) };
            let batched = QUAD_DRAWS.with(|draws| draws.get());
            assert_eq!(batched, 1, "{run:?} must be one draw call");
            assert!(
                per_glyph > batched,
                "{run:?}: {per_glyph} per-glyph draws did not drop below {batched}"
            );
        }
        // An empty run (or one with no lit pixels) submits nothing at all.
        for run in ["", "   "] {
            QUAD_DRAWS.with(|draws| draws.set(0));
            unsafe { text(run, 0.0, 0.0, 1.0, [1.0; 4]) };
            assert_eq!(QUAD_DRAWS.with(|draws| draws.get()), 0, "{run:?}");
        }
        // `char_at` keeps its contract: one glyph, one batch.
        QUAD_DRAWS.with(|draws| draws.set(0));
        unsafe { char_at('A', 0.0, 0.0, 2.0, [1.0; 4]) };
        assert_eq!(QUAD_DRAWS.with(|draws| draws.get()), 1);
    }

    /// Hostile run inputs keep the exact old vertex stream, including the NaN
    /// payloads the arithmetic produces.
    #[test]
    fn batching_is_bit_identical_for_hostile_run_inputs() {
        for (text, x, y, scale) in [
            ("", f32::NAN, 0.0, 1.0),
            ("A", f32::INFINITY, f32::NEG_INFINITY, 1.0),
            ("HELLO", -0.0, 0.0, 0.0),
            ("HELLO", 0.0, 0.0, -2.0),
            ("HELLO", 1e30, -1e30, 1e30),
            ("\u{2603}\u{1F600}", 3.0, 4.0, f32::NAN),
        ] {
            let run = TextRun {
                text: text.to_string(),
                x,
                y,
                scale,
                color: [1.0; 4],
            };
            assert_run_is_bit_identical(&run);
        }
    }

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    fn approx_rect(actual: Rect, expected: Rect) {
        approx(actual.x, expected.x);
        approx(actual.y, expected.y);
        approx(actual.w, expected.w);
        approx(actual.h, expected.h);
    }

    // -- Damage vignette ---------------------------------------------------

    #[test]
    fn damage_vignette_kicks_clamps_and_fades_on_a_fixed_clock() {
        let mut vignette = DamageVignette::new();
        assert_eq!(vignette.alpha(), 0.0);
        assert!(!vignette.is_active());

        approx(vignette.kick(0.5), 0.5);
        approx(vignette.alpha(), 0.25); // quadratic falloff

        assert_eq!(vignette.kick(1.0), 1.0); // clamped to full
        assert_eq!(vignette.kick(f32::NAN), 1.0); // ignored
        assert_eq!(vignette.kick(f32::INFINITY), 1.0); // magnitude clamps to full

        vignette.update(DamageVignette::FADE_SECONDS * 0.5);
        approx(vignette.intensity(), 0.5);

        // Negative and non-finite deltas never rewind the fade.
        vignette.update(-1.0);
        vignette.update(f32::NAN);
        approx(vignette.intensity(), 0.5);

        vignette.update(DamageVignette::FADE_SECONDS);
        assert_eq!(vignette.intensity(), 0.0); // never negative
    }

    #[test]
    fn damage_vignette_bands_track_the_viewport_and_clamp() {
        let mut vignette = DamageVignette::new();
        vignette.kick(1.0);

        let viewport = Vec2::new(800.0, 600.0);
        approx(vignette.band_width(viewport), 108.0); // 600 * 0.18
        let bands = vignette.bands(viewport);
        approx_rect(bands[0], Rect::new(0.0, 0.0, 800.0, 108.0));
        approx_rect(bands[1], Rect::new(0.0, 492.0, 800.0, 108.0));
        // Side bands are inset so the corners are drawn exactly once.
        approx_rect(bands[2], Rect::new(0.0, 108.0, 108.0, 384.0));
        approx_rect(bands[3], Rect::new(692.0, 108.0, 108.0, 384.0));
        approx(vignette.bands_at(viewport, 0.5)[0].h, 54.0);
        // A huge falloff scale is clamped to the viewport.
        approx(vignette.bands_at(viewport, 3.0)[0].h, 324.0);

        // The band is proportional to the shorter side and never vanishes.
        approx(vignette.band_width(Vec2::new(100.0, 40.0)), 7.2);
        assert_eq!(vignette.band_width(Vec2::ZERO), 0.0);
        assert_eq!(vignette.bands(Vec2::ZERO)[0], Rect::new(0.0, 0.0, 0.0, 0.0));

        // The band follows the linear intensity, not its square.
        vignette.update(DamageVignette::FADE_SECONDS * 0.5);
        approx(vignette.band_width(viewport), 54.0);

        // An inactive vignette has no bands at all.
        vignette.update(10.0);
        assert_eq!(vignette.bands(viewport)[0].h, 0.0);
    }

    #[test]
    fn damage_watcher_kicks_on_health_drop_only() {
        let mut watcher = DamageWatcher::new();
        assert_eq!(watcher.observe(100.0, 0.016), 0.0); // first sample primes
        assert_eq!(watcher.observe(100.0, 0.016), 0.0); // steady health

        // A small hit kicks proportionally but never below the minimum.
        approx(watcher.observe(95.0, 0.0), 0.25);
        // A big hit fills the bar.
        approx(watcher.observe(75.0, 0.0), 1.0);

        // Healing never kicks.
        let mut healed = DamageWatcher::new();
        healed.observe(40.0, 0.0);
        assert_eq!(healed.observe(100.0, 0.0), 0.0);

        // Non-finite health is skipped entirely.
        assert_eq!(healed.observe(f32::NAN, 0.0), 0.0);
        healed.reset();
        assert_eq!(healed.vignette.intensity(), 0.0);
    }

    #[test]
    fn damage_watcher_accumulates_small_losses_and_survives_lag_spikes() {
        // Sub-threshold jitter never kicks.
        let mut jitter = DamageWatcher::new();
        jitter.observe(100.0, 0.0);
        for _ in 0..30 {
            jitter.observe(99.999, 0.0);
            jitter.observe(100.0, 0.0);
        }
        assert_eq!(jitter.vignette.intensity(), 0.0);

        // 1 hp/s damage-over-time stays a faint flash instead of pinning the
        // vignette at full intensity.
        let mut dot = DamageWatcher::new();
        dot.observe(100.0, 0.0);
        let mut peak = 0.0f32;
        for _ in 0..180 {
            peak = peak.max(dot.observe(100.0 - 1.0 / 60.0, 1.0 / 60.0));
        }
        assert!(peak <= 0.25, "damage-over-time saturated the vignette: {peak}");

        // A hit observed on a lag-spike frame is kicked after the fade, so it
        // still renders instead of being faded away in the same call.
        let mut spike = DamageWatcher::new();
        spike.observe(100.0, 0.0);
        assert!(spike.observe(80.0, 0.5) > 0.0);

        // Healing drops the unspent remainder so a later scratch cannot kick
        // with stale damage.
        let mut healed = DamageWatcher::new();
        healed.observe(100.0, 0.0);
        healed.observe(99.8, 0.0); // 0.2 pending, no kick yet
        healed.observe(100.0, 0.0); // full heal clears it
        healed.observe(99.8, 0.0);
        assert_eq!(healed.vignette.intensity(), 0.0);
    }

    // -- Hit markers -------------------------------------------------------

    #[test]
    fn hit_markers_are_bounded_and_expire() {
        let mut markers = HitMarkers::new();
        assert!(markers.is_empty());
        for _ in 0..10 {
            markers.hit(false);
        }
        assert_eq!(markers.len(), HitMarkers::CAPACITY);
        assert!(!markers.is_empty());

        markers.update(HitMarker::LIFETIME * 0.99);
        assert_eq!(markers.len(), HitMarkers::CAPACITY);

        // Exactly at the lifetime every marker is dead and cleared.
        markers.update(HitMarker::LIFETIME);
        assert!(markers.is_empty());

        // Negative and non-finite deltas do not age anything.
        markers.hit(true);
        markers.update(-1.0);
        markers.update(f32::NAN);
        assert_eq!(markers.iter().next().unwrap().age, 0.0);

        // The ring keeps the newest hit, replacing the oldest slot.
        let mut ring = HitMarkers::new();
        for _ in 0..HitMarkers::CAPACITY {
            ring.hit(false);
        }
        ring.hit(true);
        assert_eq!(ring.len(), HitMarkers::CAPACITY);
        assert_eq!(ring.iter().filter(|m| m.headshot).count(), 1);

        markers.clear();
        assert!(markers.is_empty());
    }

    #[test]
    fn hit_marker_fades_linearly_over_its_lifetime() {
        let mut markers = HitMarkers::new();
        markers.hit(true);
        let marker = *markers.iter().next().unwrap();
        assert_eq!(marker.alpha(), 1.0);
        assert_eq!(marker.color()[3], 1.0);

        markers.update(HitMarker::LIFETIME * 0.5);
        let faded = *markers.iter().next().unwrap();
        approx(faded.alpha(), 0.5);
        approx(faded.color()[3], 0.5);

        // Headshot ticks are longer than body ticks.
        assert!(faded.tick_len() > HitMarker { age: 0.0, headshot: false }.tick_len());
    }

    #[test]
    fn hit_marker_ticks_are_symmetric_around_the_crosshair() {
        let ticks = hit_marker_segments(100.0, 50.0, 6.0, 4.0);
        assert_eq!(
            ticks[0],
            Segment {
                x0: 90.0,
                y0: 40.0,
                x1: 94.0,
                y1: 44.0
            }
        );
        assert_eq!(
            ticks[1],
            Segment {
                x0: 106.0,
                y0: 40.0,
                x1: 110.0,
                y1: 44.0
            }
        );
        // Mirror symmetry across both axes.
        approx(ticks[0].x0, 200.0 - ticks[3].x1);
        approx(ticks[0].y0, 100.0 - ticks[2].y0);

        // Negative extents clamp to a point at the crosshair offset.
        let degenerate = hit_marker_segments(0.0, 0.0, -5.0, -3.0);
        assert_eq!(degenerate[0].x0, 0.0);
        assert_eq!(degenerate[0].y1, 0.0);
    }

    /// `f32::max` passes `+∞` through, and an infinite gap or length sends
    /// every tick endpoint to `±∞` (and `∞ - ∞` to NaN), so the whole marker
    /// became unrenderable geometry from one hostile extent.
    #[test]
    fn hit_marker_segments_reject_non_finite_extents() {
        for ticks in [
            hit_marker_segments(0.0, 0.0, f32::INFINITY, 4.0),
            hit_marker_segments(0.0, 0.0, 6.0, f32::INFINITY),
            hit_marker_segments(0.0, 0.0, f32::NAN, f32::NAN),
            hit_marker_segments(f32::NAN, f32::INFINITY, 6.0, 4.0),
        ] {
            for tick in ticks {
                for value in [tick.x0, tick.y0, tick.x1, tick.y1] {
                    assert!(value.is_finite(), "tick endpoint = {value}");
                }
            }
        }

        // A poisoned extent degrades to the bare tick, with the gap collapsed.
        let poisoned = hit_marker_segments(0.0, 0.0, f32::INFINITY, 4.0);
        assert_eq!(poisoned[0].x0, -4.0);
        assert_eq!(poisoned[0].y0, -4.0);
        assert_eq!(poisoned[0].x1, 0.0);
        assert_eq!(poisoned[0].y1, 0.0);
        // Finite input is untouched.
        assert_eq!(
            hit_marker_segments(100.0, 50.0, 6.0, 4.0)[0],
            Segment {
                x0: 90.0,
                y0: 40.0,
                x1: 94.0,
                y1: 44.0
            }
        );
    }

    // -- Allocation discipline --------------------------------------------

    /// The readouts must format into a buffer they are handed, so a steady
    /// frame does not allocate one `String` per label.
    #[test]
    fn readout_writers_reuse_their_buffers() {
        let mut buffer = String::with_capacity(64);
        buffer.push_str("stale text that must be gone");

        buffer.clear();
        write_ammo_pair(&mut buffer, 12, 96);
        assert_eq!(buffer, "12 / 96");

        let capacity = buffer.capacity();
        buffer.clear();
        write_hostiles(&mut buffer, 7);
        assert_eq!(buffer, "HOSTILES: 7");

        buffer.clear();
        write_haul(&mut buffer, 1_234_567);
        assert_eq!(buffer, "$1,234,567");
        buffer.clear();
        write_haul(&mut buffer, 0);
        assert_eq!(buffer, "$0");
        buffer.clear();
        write_haul(&mut buffer, u32::MAX);
        assert_eq!(buffer, "$4,294,967,295");
        assert_eq!(buffer.capacity(), capacity, "the buffer keeps its capacity");

        // The allocating wrapper keeps its digits-only contract, which the
        // HUD templates in `ui.rs` rely on when they write their own `$`.
        assert_eq!(format_money(1_234_567), "1,234,567");
        assert_eq!(format_money(0), "0");
        assert_eq!(format_money(999), "999");
        assert_eq!(format_money(1_000), "1,000");
        assert_eq!(format_money(u32::MAX), "4,294,967,295");
    }

    /// Pause-menu rows format in place; an empty result means "draw no value".
    #[test]
    fn menu_values_format_into_a_reused_buffer() {
        use crate::menu::MenuItem;
        let mut view = PauseMenuView {
            selected: 0,
            volume: 0.8,
            muted: false,
            sensitivity: 1.25,
            restart_enabled: false,
            footer: "",
        };
        let mut buffer = String::with_capacity(32);

        assert!(write_menu_value(&mut buffer, MenuItem::MasterVolume, &view));
        assert_eq!(buffer, "80%");
        view.muted = true;
        assert!(write_menu_value(&mut buffer, MenuItem::MasterVolume, &view));
        assert_eq!(buffer, "MUTED");
        assert!(write_menu_value(&mut buffer, MenuItem::Mute, &view));
        assert_eq!(buffer, "OFF");
        assert!(write_menu_value(&mut buffer, MenuItem::Sensitivity, &view));
        assert_eq!(buffer, "1.25X");
        assert!(write_menu_value(&mut buffer, MenuItem::Restart, &view));
        assert_eq!(buffer, "UNAVAILABLE");
        view.restart_enabled = true;
        assert!(
            !write_menu_value(&mut buffer, MenuItem::Restart, &view),
            "an enabled restart row has no value to draw"
        );
        assert!(buffer.is_empty());
        assert!(!write_menu_value(&mut buffer, MenuItem::Resume, &view));
        assert!(buffer.is_empty(), "a stale value must not survive its row");
    }

    /// An optional panel line parks its buffer when it clears, so the next
    /// frame that has text reuses the allocation instead of taking a new one.
    #[test]
    fn optional_line_reuses_its_buffer_across_a_toggle() {
        SPARE_OPTIONAL_TEXT.with(|spare| *spare.borrow_mut() = None);
        let mut slot: Option<String> = None;
        let text = "Bring the shipment to the docks before dawn.";

        reuse_optional_string(&mut slot, Some(text));
        let capacity = slot.as_ref().expect("the line is set").capacity();
        assert!(capacity >= text.len());

        reuse_optional_string(&mut slot, None);
        assert!(slot.is_none(), "a cleared line draws nothing");
        assert_eq!(
            spare_optional_capacity(),
            capacity,
            "the cleared buffer must be parked, not freed"
        );

        reuse_optional_string(&mut slot, Some(text));
        assert_eq!(slot.as_deref(), Some(text));
        assert_eq!(slot.as_ref().expect("set").capacity(), capacity);
        assert_eq!(spare_optional_capacity(), 0, "the spare was taken back");
    }

    // -- Wanted stars ------------------------------------------------------

    #[test]
    fn wanted_star_fill_maps_levels_to_full_half_and_empty() {
        assert_eq!(WantedStars::star_fill(0.0, 0), 0.0);
        assert_eq!(WantedStars::star_fill(1.0, 0), 1.0);
        assert_eq!(WantedStars::star_fill(1.0, 1), 0.0);

        // Fractional levels half-fill the next star past the threshold.
        assert_eq!(WantedStars::star_fill(2.5, 2), 0.5);
        assert_eq!(WantedStars::star_fill(2.99, 2), 0.5);
        assert_eq!(WantedStars::star_fill(2.49, 2), 0.0);

        // Levels are clamped to five stars and sanitised.
        assert_eq!(WantedStars::star_fill(5.0, 4), 1.0);
        assert_eq!(WantedStars::star_fill(9.0, 4), 1.0);
        assert_eq!(WantedStars::star_fill(-1.0, 0), 0.0);
        assert_eq!(WantedStars::star_fill(f32::NAN, 0), 0.0);
    }

    #[test]
    fn wanted_pulse_restarts_on_level_change_and_decays() {
        let mut stars = WantedStars::new();
        assert_eq!(stars.observe(0.0, 0.0), 0.0); // quiet at zero
        assert_eq!(stars.observe(2.0, 0.0), 1.0); // first escalation pulses

        stars.update(WantedStars::PULSE_SECONDS * 0.5);
        approx(stars.pulse(), 0.5);

        // Repeating the same level does not restart the pulse.
        approx(stars.observe(2.0, 0.0), 0.5);

        // Any change (including fractional) restarts it.
        assert_eq!(stars.observe(2.75, 0.0), 1.0);

        // A long frame clears the pulse; negative dt is ignored.
        stars.update(-1.0);
        assert_eq!(stars.pulse(), 1.0);
        stars.update(10.0);
        assert_eq!(stars.pulse(), 0.0);
    }

    #[test]
    fn wanted_star_layout_is_spaced_and_pulses_only_filled_stars() {
        let mut stars = WantedStars::new();
        let origin = Vec2::new(10.0, 20.0);
        let slots = stars.layout(origin, 2.0);
        assert_eq!(slots[0].center, Vec2::new(18.0, 32.0));
        approx(
            slots[1].center.x - slots[0].center.x,
            WantedStars::STAR_SPACING,
        );
        assert_eq!(
            slots.iter().map(|s| s.fill).collect::<Vec<_>>(),
            vec![1.0, 1.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(slots[0].scale, WantedStars::BASE_SCALE);

        stars.observe(3.0, 0.0); // pulse at full strength
        let pulsed = stars.layout(origin, 3.0);
        approx(
            pulsed[0].scale,
            WantedStars::BASE_SCALE * (1.0 + WantedStars::PULSE_SCALE),
        );
        // Empty stars never pulse.
        assert_eq!(pulsed[4].scale, WantedStars::BASE_SCALE);
    }

    #[test]
    fn wanted_row_fits_every_viewport() {
        for viewport in [
            Vec2::new(50.0, 40.0),
            Vec2::new(100.0, 100.0),
            Vec2::new(200.0, 120.0),
            Vec2::new(1280.0, 720.0),
        ] {
            let row = WantedRowLayout::for_viewport(viewport);
            assert!(row.fit > 0.0, "fit at {viewport:?}");
            let stars = WantedStars::new();
            for slot in stars.layout_in(&row, 5.0) {
                let radius = slot.scale * 7.0;
                assert!(slot.center.x - radius >= -0.01, "left at {viewport:?}");
                assert!(slot.center.x + radius <= viewport.x + 0.01, "right at {viewport:?}");
                assert!(slot.center.y - radius >= -0.01, "top at {viewport:?}");
                assert!(slot.center.y + radius <= viewport.y + 0.01, "bottom at {viewport:?}");
            }
        }

        // Natural size on a normal viewport: right-aligned, 8 px margin.
        let row = WantedRowLayout::for_viewport(Vec2::new(1280.0, 720.0));
        assert_eq!(row.fit, 1.0);
        approx(row.origin.y, 96.0);
        approx(
            row.origin.x + 8.0 + 4.0 * row.spacing + WantedStars::max_radius(),
            1272.0,
        );

        // Degenerate viewports never produce a negative or NaN fit.
        let row = WantedRowLayout::for_viewport(Vec2::new(0.0, f32::NAN));
        assert_eq!(row.fit, 0.0);
        assert!(row.origin.x.is_finite() && row.origin.y.is_finite());
    }

    #[test]
    fn wanted_pulse_ignores_nan_and_jitter_but_follows_drift() {
        let mut stars = WantedStars::new();
        stars.observe(2.0, 0.0);
        stars.update(10.0); // pulse spent

        // NaN preserves the anchor instead of retriggering.
        assert_eq!(stars.observe(f32::NAN, 0.0), 0.0);
        assert_eq!(stars.anchor(), Some(2.0));

        // Sub-threshold jitter does not pin the pulse.
        assert_eq!(stars.observe(2.0002, 0.0), 0.0);
        assert_eq!(stars.observe(1.9998, 0.0), 0.0);
        assert_eq!(stars.observe(2.0002, 0.0), 0.0);
        stars.update(10.0);

        // A slow drift eventually crosses the anchored threshold.
        assert_eq!(stars.observe(2.2, 0.0), 0.0);
        assert_eq!(stars.observe(2.3, 0.0), 1.0);
        assert_eq!(stars.anchor(), Some(2.3));
    }

    // -- Minimap -----------------------------------------------------------

    #[test]
    fn minimap_anchors_bottom_left_and_projects_offsets() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        assert_eq!(map.center, Vec2::new(104.0, 616.0));
        assert_eq!(map.radius, MinimapLayout::RADIUS);

        let identity = map.project_offset(Vec2::new(10.0, 0.0), Vec2::ZERO, 0.0, 1.0);
        assert_eq!(identity, Vec2::new(10.0, 0.0));

        // Facing east (+X at yaw 90) puts the east offset on the right.
        let quarter =
            map.project_offset(Vec2::new(10.0, 0.0), Vec2::ZERO, std::f32::consts::FRAC_PI_2, 1.0);
        approx(quarter.x, 0.0);
        approx(quarter.y, -10.0);

        // Player position is subtracted before rotating, and scale applies.
        let relative = map.project_offset(Vec2::new(15.0, 5.0), Vec2::new(5.0, 5.0), 0.0, 2.0);
        assert_eq!(relative, Vec2::new(20.0, 0.0));

        // Non-finite inputs collapse to zero instead of producing NaN.
        assert_eq!(
            map.project_offset(Vec2::new(f32::NAN, 0.0), Vec2::ZERO, 0.0, 1.0),
            Vec2::ZERO
        );
        assert_eq!(
            map.project_offset(Vec2::new(1.0, 0.0), Vec2::ZERO, f32::INFINITY, 1.0),
            Vec2::ZERO
        );
    }

    #[test]
    fn minimap_forward_is_up_and_north_is_consistent() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        for yaw in [0.0, 0.7, std::f32::consts::FRAC_PI_2, 2.4, -1.1] {
            // The game's own forward vector: (sin yaw, cos yaw) in (x, z).
            let forward = Vec2::new(yaw.sin(), yaw.cos());
            let plotted = map.project_offset(forward, Vec2::ZERO, yaw, 1.0);
            approx(plotted.x, 0.0);
            approx(plotted.y, -1.0);

            // The player's right (cos, -sin) plots to the right.
            let right = Vec2::new(yaw.cos(), -yaw.sin());
            let plotted = map.project_offset(right, Vec2::ZERO, yaw, 1.0);
            approx(plotted.x, 1.0);
            approx(plotted.y, 0.0);

            // North marker shares the projection of world north (-Z).
            let expected = map.center
                + map.project_offset(Vec2::new(0.0, -1.0), Vec2::ZERO, yaw, 1.0)
                    * (map.radius - MinimapLayout::RIM_INSET);
            let north = map.north(yaw);
            approx(north.x, expected.x);
            approx(north.y, expected.y);
        }

        // The cone is fixed at the top of the player-up map, like the arrow.
        approx(
            FACING_CONE_START_DEG + FACING_CONE_SWEEP_DEG * 0.5,
            -90.0,
        );
        let arrow = map.player_arrow();
        assert!(arrow[0].y < arrow[1].y);
    }

    #[test]
    fn minimap_blips_clamp_to_the_rim_and_keep_their_bearing() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));

        // Yaw 0 faces +Z, so a nearby +Z target is above the player.
        let (near, clamped) = map.blip(Vec2::new(3.0, 4.0), Vec2::ZERO, 0.0, 1.0);
        assert!(!clamped);
        assert_eq!(near, map.center + Vec2::new(3.0, -4.0));

        let (ahead, clamped) = map.blip(Vec2::new(0.0, 1000.0), Vec2::ZERO, 0.0, 1.0);
        assert!(clamped);
        let offset = ahead - map.center;
        approx(offset.length(), map.radius - MinimapLayout::RIM_INSET);
        approx(offset.x, 0.0);
        assert!(offset.y < 0.0);

        // World north (-Z) is behind at yaw 0 and still clamps to the rim.
        let (behind, clamped) = map.blip(Vec2::new(0.0, -1000.0), Vec2::ZERO, 0.0, 1.0);
        assert!(clamped);
        assert!((behind - map.center).y > 0.0);

        // The relative helper matches HudState::blips and does not subtract a
        // player twice.
        let (relative, _) = map.blip_relative(Vec2::new(0.0, 100.0), 0.0, 1.0);
        let (absolute, _) = map.blip(Vec2::new(0.0, 100.0), Vec2::ZERO, 0.0, 1.0);
        assert_eq!(relative, absolute);

        // A zero offset never divides by zero.
        let (centre, clamped) = map.clamp_to_disc(Vec2::ZERO, 8.0);
        assert!(!clamped);
        assert_eq!(centre, map.center);
    }

    #[test]
    fn minimap_clamp_survives_huge_and_infinite_offsets() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        let limit = map.radius - MinimapLayout::RIM_INSET;

        // Huge finite offsets keep their bearing instead of collapsing.
        let (point, clamped) = map.clamp_to_disc(Vec2::new(1e20, 0.0), 8.0);
        assert!(clamped);
        approx((point - map.center).x, limit);
        approx((point - map.center).y, 0.0);

        let (point, clamped) = map.clamp_to_disc(Vec2::new(0.0, -3e38), 8.0);
        assert!(clamped);
        approx((point - map.center).x, 0.0);
        approx((point - map.center).y, -limit);

        // Infinite components pin the rim along their sign.
        let (point, clamped) = map.clamp_to_disc(Vec2::new(f32::INFINITY, 0.0), 8.0);
        assert!(clamped);
        approx((point - map.center).x, limit);
        approx((point - map.center).y, 0.0);

        // NaN has no bearing, so it falls back to a stable direction.
        let (point, clamped) = map.clamp_to_disc(Vec2::new(f32::NAN, f32::NAN), 8.0);
        assert!(clamped);
        assert!(point.x.is_finite() && point.y.is_finite());
        approx((point - map.center).length(), limit);
    }

    #[test]
    fn minimap_clamp_keeps_the_bearing_of_diagonal_offsets_near_f32_max() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        let limit = map.radius - MinimapLayout::RIM_INSET;

        // A diagonal offset near f32::MAX has a true length above f32::MAX.
        // Measuring it naively reads as infinity and used to multiply the
        // offset by zero, teleporting the blip onto the centre.
        for offset in [
            Vec2::new(f32::MAX, f32::MAX),
            Vec2::new(-f32::MAX, f32::MAX),
            Vec2::new(2.5e38, -2.5e38),
        ] {
            let (point, clamped) = map.clamp_to_disc(offset, 8.0);
            assert!(clamped, "offset {offset:?}");
            let placed = point - map.center;
            approx(placed.length(), limit);
            let bearing = offset.normalize();
            approx(placed.x, bearing.x * limit);
            approx(placed.y, bearing.y * limit);
        }
    }

    #[test]
    fn minimap_clamp_sweep_keeps_every_offset_on_the_disc() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        let limit = map.radius - MinimapLayout::RIM_INSET;
        let limit64 = f64::from(limit);
        let radius64 = f64::from(map.radius);

        // Every decade from 1e-6 to 1e38, along the axes and in all four
        // quadrants. A finite-but-huge offset must keep its bearing: the old
        // clamp measured the length naively, overflowed to infinity and
        // returned `offset * (limit / inf) = (0, 0)` or `inf * 0 = NaN`.
        for exponent in -6..=38 {
            let magnitude = 10f32.powi(exponent);
            for (sx, sy) in [
                (1.0f32, 1.0f32),
                (-1.0, 1.0),
                (-1.0, -1.0),
                (1.0, -1.0),
                (1.0, 0.0),
                (-1.0, 0.0),
                (0.0, 1.0),
                (0.0, -1.0),
            ] {
                let offset = Vec2::new(sx * magnitude, sy * magnitude);
                let (point, clamped) = map.clamp_to_disc(offset, MinimapLayout::RIM_INSET);
                let placed = point - map.center;
                let context = format!("offset {offset:?} placed {placed:?}");
                assert!(placed.x.is_finite() && placed.y.is_finite(), "{context}");
                let distance = f64::from(placed.x).hypot(f64::from(placed.y));
                assert!(distance <= limit64 + 1e-3, "{context}");
                assert!(distance <= radius64, "{context}");

                // Expected: the offset shortened to the rim, same bearing.
                let raw = f64::from(magnitude) * f64::from(sx * sx + sy * sy).sqrt();
                assert_eq!(clamped, raw > limit64, "{context}");
                let expected = raw.min(limit64);
                assert!((distance - expected).abs() <= 1e-3, "{context}");
                let dir = Vec2::new(sx, sy).normalize();
                assert!(
                    (f64::from(placed.x) - f64::from(dir.x) * expected).abs() <= 1e-3,
                    "{context}"
                );
                assert!(
                    (f64::from(placed.y) - f64::from(dir.y) * expected).abs() <= 1e-3,
                    "{context}"
                );

                // The full blip path (projection then clamp) also stays on
                // the disc for every rotation and the live 0.85 px/m scale.
                for yaw in [0.0, 0.7, -2.5] {
                    let (blip, _) = map.blip_relative(offset, yaw, 0.85);
                    let placed = blip - map.center;
                    let context = format!("offset {offset:?} yaw {yaw} placed {placed:?}");
                    assert!(placed.x.is_finite() && placed.y.is_finite(), "{context}");
                    assert!(placed.length() <= map.radius, "{context}");
                }
            }
        }

        // Zero has no bearing and stays at the centre, unclamped.
        let (centre, clamped) = map.clamp_to_disc(Vec2::ZERO, MinimapLayout::RIM_INSET);
        assert!(!clamped);
        assert_eq!(centre, map.center);

        // One documented policy for non-finite offsets: never the centre,
        // never NaN. They pin the rim along their signs; a NaN axis
        // contributes nothing and an all-NaN offset takes a stable fallback.
        let cases = [
            (Vec2::new(f32::INFINITY, 0.0), Vec2::new(1.0, 0.0)),
            (Vec2::new(f32::NEG_INFINITY, 0.0), Vec2::new(-1.0, 0.0)),
            (Vec2::new(0.0, f32::INFINITY), Vec2::new(0.0, 1.0)),
            (Vec2::new(0.0, f32::NEG_INFINITY), Vec2::new(0.0, -1.0)),
            (
                Vec2::new(f32::INFINITY, f32::INFINITY),
                Vec2::new(1.0, 1.0).normalize(),
            ),
            (
                Vec2::new(f32::NEG_INFINITY, f32::INFINITY),
                Vec2::new(-1.0, 1.0).normalize(),
            ),
            (Vec2::new(f32::NAN, f32::INFINITY), Vec2::new(0.0, 1.0)),
            (Vec2::new(f32::NEG_INFINITY, f32::NAN), Vec2::new(-1.0, 0.0)),
            (Vec2::new(f32::NAN, f32::NAN), Vec2::new(0.0, -1.0)),
        ];
        for (offset, dir) in cases {
            let (point, clamped) = map.clamp_to_disc(offset, MinimapLayout::RIM_INSET);
            let context = format!("offset {offset:?} point {point:?}");
            assert!(clamped, "{context}");
            assert!(point.x.is_finite() && point.y.is_finite(), "{context}");
            let placed = point - map.center;
            assert!((placed.length() - limit).abs() < 1e-4, "{context}");
            assert!((placed - dir * limit).length() < 1e-4, "{context}");
        }
    }

    #[test]
    fn minimap_projection_survives_positions_whose_difference_overflows_f32() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        let limit = map.radius - MinimapLayout::RIM_INSET;

        // world - player exceeds f32::MAX, but the difference is exact in f64.
        let world = Vec2::new(3.0e38, 3.0e38);
        let player = Vec2::new(-3.0e38, -3.0e38);
        let projected = map.project_offset(world, player, 0.0, 1.0);
        assert_eq!(projected.x, f32::INFINITY);
        assert_eq!(projected.y, f32::NEG_INFINITY);

        // At yaw 0 the target is north-east: right and up on the map, pinned
        // to the rim with its diagonal bearing intact (not NaN, not centre).
        let (point, clamped) = map.blip(world, player, 0.0, 1.0);
        assert!(clamped);
        let placed = point - map.center;
        approx(placed.length(), limit);
        assert!(placed.x > 0.0);
        assert!(placed.y < 0.0);
        approx(placed.x.abs(), placed.y.abs());
    }

    #[test]
    fn minimap_north_marker_stays_inside_a_tiny_disc() {
        for viewport in [
            Vec2::new(50.0, 40.0),
            Vec2::new(10.0, 10.0),
            Vec2::ZERO,
        ] {
            let map = MinimapLayout::for_viewport(viewport);
            for yaw in [0.0, 1.3, std::f32::consts::PI] {
                let north = map.north(yaw);
                assert!(
                    (north - map.center).length() <= map.radius + 1e-3,
                    "north marker escaped the disc at {viewport:?}, yaw {yaw}"
                );
            }
        }
    }

    #[test]
    fn minimap_shrinks_into_small_viewports() {
        let full = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        assert_eq!(full.radius, MinimapLayout::RADIUS);

        let short = MinimapLayout::for_viewport(Vec2::new(1280.0, 100.0));
        assert!(short.radius < MinimapLayout::RADIUS);
        assert!(short.center.y + short.radius <= 100.0);
        assert!(short.center.y - short.radius >= 0.0);

        let tiny = MinimapLayout::for_viewport(Vec2::new(50.0, 40.0));
        assert_eq!(tiny.radius, 0.0);
        assert!((0.0..=50.0).contains(&tiny.center.x));
        assert!((0.0..=40.0).contains(&tiny.center.y));

        let zero = MinimapLayout::for_viewport(Vec2::ZERO);
        assert_eq!(zero.radius, 0.0);
        assert_eq!(zero.center, Vec2::ZERO);
        let nan = MinimapLayout::for_viewport(Vec2::new(f32::NAN, f32::INFINITY));
        assert_eq!(nan.radius, 0.0);
        assert!(nan.center.x.is_finite() && nan.center.y.is_finite());
    }

    #[test]
    fn minimap_north_marker_rotates_with_the_player() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));

        // At yaw 0 the player faces +Z, so north (-Z) is behind: below centre.
        let north = map.north(0.0);
        approx(north.x, map.center.x);
        assert!(north.y > map.center.y);
        approx(
            (north - map.center).length(),
            map.radius - MinimapLayout::RIM_INSET,
        );

        // The marker follows the same rotation as the blips.
        let turned = map.north(std::f32::consts::FRAC_PI_2);
        approx(turned.y, map.center.y);
        assert!(turned.x > map.center.x);

        // Facing north (yaw pi), the marker is straight up.
        let facing_north = map.north(std::f32::consts::PI);
        approx(facing_north.x, map.center.x);
        assert!(facing_north.y < map.center.y);
    }

    #[test]
    fn minimap_player_arrow_points_up_from_the_center() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        let arrow = map.player_arrow();
        approx(arrow[0].x, map.center.x);
        assert!(arrow[0].y < map.center.y);
        assert_eq!(arrow[1].y, arrow[2].y);
        assert!(arrow[1].x < map.center.x);
        assert!(arrow[2].x > map.center.x);
    }

    // -- Full map screen ---------------------------------------------------

    fn approx_rel(actual: f32, expected: f32) {
        // One f32 ulp near the coordinate plus the scale round trip; the
        // bit-exact cases above are asserted with `==` instead.
        let tolerance = 1e-5 * expected.abs() + 1e-4;
        assert!(
            (actual - expected).abs() <= tolerance,
            "expected {expected}, got {actual}"
        );
    }

    fn map_bounds() -> MapBounds {
        MapBounds::new(Vec2::new(-200.0, -150.0), Vec2::new(200.0, 150.0))
    }

    fn map_layout() -> MapLayout {
        MapLayout::for_viewport(Vec2::new(1280.0, 720.0), map_bounds(), Vec2::ZERO, 1.0)
    }

    #[test]
    fn map_screen_rect_and_layout_are_pinned_at_the_development_size() {
        assert_eq!(
            MapLayout::screen_rect(Vec2::new(1280.0, 720.0)),
            Rect::new(24.0, 24.0, 1232.0, 672.0)
        );

        let layout = map_layout();
        assert_eq!(layout.rect, Rect::new(24.0, 24.0, 1232.0, 672.0));
        assert_eq!(layout.center, Vec2::ZERO);
        // 400 x 300 m district in a 1232 x 672 rect: height is the tight axis.
        approx(layout.scale, 2.24);

        // A window smaller than the margin still gets a valid rect.
        assert_eq!(
            MapLayout::screen_rect(Vec2::new(50.0, 40.0)),
            Rect::new(10.0, 10.0, 30.0, 20.0)
        );
        assert_eq!(
            MapLayout::screen_rect(Vec2::ZERO),
            Rect::new(0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn map_projection_and_inverse_are_exact_inverses() {
        // An exactly representable layout: integer geometry and scale 1 make
        // the round trip bit-exact, so the inverse is asserted with `==`.
        let exact = MapLayout {
            rect: Rect::new(0.0, 0.0, 200.0, 100.0),
            bounds: MapBounds::new(Vec2::new(-50.0, -50.0), Vec2::new(50.0, 50.0)),
            center: Vec2::ZERO,
            scale: 1.0,
        };
        for world in [
            Vec2::new(10.0, -7.0),
            Vec2::new(-30.0, 12.0),
            Vec2::new(0.0, 0.0),
            Vec2::new(49.0, -49.0),
        ] {
            let screen = exact.project(world);
            assert_eq!(exact.unproject(screen), world, "world {world:?}");
        }
        for screen in [
            Vec2::new(100.0, 50.0),
            Vec2::new(130.0, 20.0),
            Vec2::new(0.0, 0.0),
            Vec2::new(200.0, 100.0),
        ] {
            let world = exact.unproject(screen);
            assert_eq!(exact.project(world), screen, "screen {screen:?}");
        }

        // The shipped layout: exact up to f32 rounding, in both directions.
        let layout = map_layout();
        let mut gx = -200.0;
        while gx <= 200.0 {
            let mut gz = -150.0;
            while gz <= 150.0 {
                let world = Vec2::new(gx, gz);
                let back = layout.unproject(layout.project(world));
                approx_rel(back.x, world.x);
                approx_rel(back.y, world.y);
                gz += 25.0;
            }
            gx += 25.0;
        }
        for sx in [0.0, 24.0, 100.0, 640.0, 1255.0] {
            for sy in [0.0, 24.0, 360.0, 695.0] {
                let screen = Vec2::new(sx, sy);
                let back = layout.project(layout.unproject(screen));
                approx_rel(back.x, screen.x);
                approx_rel(back.y, screen.y);
            }
        }
    }

    #[test]
    fn map_markers_always_land_inside_the_map_rect() {
        let layout = map_layout();
        let hostile = [
            Vec2::new(0.0, 0.0),
            Vec2::new(200.0, 150.0), // district corner
            Vec2::new(-199.0, -149.0),
            Vec2::new(480.0, -20.0), // outside the district
            Vec2::new(f32::NAN, 10.0),
            Vec2::new(10.0, f32::NAN),
            Vec2::new(f32::INFINITY, f32::NEG_INFINITY),
            Vec2::new(f32::MAX, f32::MAX),
            Vec2::new(-f32::MAX, 2.0),
            Vec2::new(f32::NAN, f32::NAN),
        ];
        for world in hostile {
            let (point, _) = layout.marker(world);
            assert!(
                point.x.is_finite() && point.y.is_finite(),
                "{world:?} -> {point:?}"
            );
            assert!(layout.rect.contains(point), "{world:?} -> {point:?}");
        }

        // A marker inside the district is not pinned and is exactly the
        // projection.
        let (point, clamped) = layout.marker(Vec2::new(10.0, -20.0));
        assert!(!clamped);
        assert_eq!(point, layout.project(Vec2::new(10.0, -20.0)));

        // Every zoom, including the hostile ones, keeps markers on the map.
        for zoom in [
            0.0,
            -3.0,
            f32::NAN,
            f32::INFINITY,
            MapLayout::MIN_ZOOM,
            MapLayout::MAX_ZOOM,
        ] {
            let layout = MapLayout::for_viewport(
                Vec2::new(1280.0, 720.0),
                map_bounds(),
                Vec2::new(150.0, 120.0),
                zoom,
            );
            for world in hostile {
                let (point, _) = layout.marker(world);
                assert!(point.x.is_finite() && point.y.is_finite());
                assert!(layout.rect.contains(point), "zoom {zoom}: {world:?}");
            }
        }

        // The screen's own layout is the one the frame draws with: every
        // marker and blip lands inside it, whatever the data looks like.
        let markers: Vec<MapMarker> = hostile
            .iter()
            .enumerate()
            .map(|(i, world)| MapMarker::new(*world, i as u8))
            .collect();
        let blips: Vec<(f32, f32, u8)> = hostile
            .iter()
            .map(|world| (world.x, world.y, MinimapLayout::BLIP_POLICE))
            .collect();
        let screen = MapScreen {
            bounds: map_bounds(),
            district: "LUDENDORFF",
            roads: &[MapRoad::new(Vec2::new(-500.0, 0.0), Vec2::new(500.0, 0.0))],
            markers: &markers,
            blips: &blips,
            anchor: Vec2::ZERO,
            player: Vec2::new(f32::NAN, f32::INFINITY),
            player_yaw: f32::NAN,
            view: MapView::new(),
        };
        let layout = screen.layout(Vec2::new(1280.0, 720.0));
        for marker in screen.markers {
            let (point, _) = layout.marker(marker.world);
            assert!(layout.rect.contains(point));
        }
        for (bx, bz, _) in screen.blips {
            let (point, _) = layout.marker(screen.anchor + Vec2::new(*bx, *bz));
            assert!(layout.rect.contains(point));
        }
    }

    #[test]
    fn map_clamp_keeps_a_mixed_nan_point_finite_and_clamps_the_other_axis() {
        let layout = map_layout();
        let rect = layout.rect;
        let right = rect.x + rect.w;
        let bottom = rect.y + rect.h;
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;

        // One documented policy: a NaN axis has no bearing and reads as the
        // rect centre on that axis, while the other axis keeps its exact
        // clamp. A finite axis exactly on the centre used to make the ray
        // scale `0 * infinity`, poisoning both axes to NaN.
        let cases = [
            (Vec2::new(f32::NAN, cy), Vec2::new(cx, cy)),
            (Vec2::new(cx, f32::NAN), Vec2::new(cx, cy)),
            (Vec2::new(f32::NAN, rect.y - 50.0), Vec2::new(cx, rect.y)),
            (Vec2::new(rect.x - 50.0, f32::NAN), Vec2::new(rect.x, cy)),
            (Vec2::new(f32::NAN, bottom + 50.0), Vec2::new(cx, bottom)),
            (Vec2::new(right + 50.0, f32::NAN), Vec2::new(right, cy)),
            (Vec2::new(f32::NAN, f32::INFINITY), Vec2::new(cx, bottom)),
            (Vec2::new(f32::NEG_INFINITY, f32::NAN), Vec2::new(rect.x, cy)),
            (Vec2::new(f32::NAN, f32::NEG_INFINITY), Vec2::new(cx, rect.y)),
            (Vec2::new(f32::INFINITY, f32::NAN), Vec2::new(right, cy)),
            // All-NaN keeps the documented top-edge fallback.
            (Vec2::new(f32::NAN, f32::NAN), Vec2::new(cx, rect.y)),
        ];
        for (point, expected) in cases {
            let (placed, clamped) = layout.clamp_to_map(point);
            assert!(clamped, "{point:?}");
            assert_eq!(placed, expected, "{point:?}");
        }

        // Finite points keep the old behaviour: inside is untouched, outside
        // keeps its bearing and lands on the edge.
        let inside = Vec2::new(500.0, 300.0);
        assert_eq!(layout.clamp_to_map(inside), (inside, false));
        let (outside, clamped) = layout.clamp_to_map(Vec2::new(-1e6, cy));
        assert!(clamped);
        approx(outside.x, rect.x);
        approx(outside.y, cy);
        let (huge, clamped) = layout.clamp_to_map(Vec2::new(f32::MAX, cy));
        assert!(clamped);
        assert!((huge.x - right).abs() <= 1e-2, "{huge:?}");
        approx(huge.y, cy);

        // The reported world-space path stays finite too.
        let (marker, _) = layout.marker(Vec2::new(f32::NAN, 1.0));
        assert!(
            marker.x.is_finite() && marker.y.is_finite(),
            "{marker:?}"
        );
        approx(marker.x, cx);
    }

    #[test]
    fn map_waypoint_round_trips_to_world_space() {
        let layout = map_layout();
        let mut view = MapView::new();
        assert_eq!(view.waypoint_screen(&layout), None);

        let centre = Vec2::new(
            layout.rect.x + layout.rect.w * 0.5,
            layout.rect.y + layout.rect.h * 0.5,
        );
        let world = view.set_waypoint(&layout, centre);
        assert!(layout.bounds.contains(world));
        approx_rel(world.x, layout.center.x);
        approx_rel(world.y, layout.center.y);
        let back = view.waypoint_screen(&layout).expect("waypoint set");
        approx_rel(back.x, centre.x);
        approx_rel(back.y, centre.y);

        // Every screen point round-trips when its world point is in bounds.
        for (sx, sy) in [
            (500.0, 300.0),
            (640.0, 360.0),
            (800.0, 500.0),
            (100.0, 100.0),
            (1200.0, 650.0),
            (24.0, 24.0),
        ] {
            let screen = Vec2::new(sx, sy);
            view.set_waypoint(&layout, screen);
            if layout.bounds.contains(layout.unproject(screen)) {
                let back = view.waypoint_screen(&layout).unwrap();
                approx_rel(back.x, screen.x);
                approx_rel(back.y, screen.y);
            }
        }

        // A click far outside the district still stores a valid in-bounds
        // point, and its marker stays on the map.
        let world = view.set_waypoint(&layout, Vec2::new(-1e7, 1e7));
        assert!(layout.bounds.contains(world));
        let back = view.waypoint_screen(&layout).unwrap();
        assert!(layout.rect.contains(back));

        // Hostile clicks (non-finite) fall back to a finite in-bounds point.
        let world = view.set_waypoint(&layout, Vec2::new(f32::NAN, f32::INFINITY));
        assert!(layout.bounds.contains(world));

        view.clear_waypoint();
        assert_eq!(view.waypoint_screen(&layout), None);
    }

    #[test]
    fn map_zoom_policy_is_one_rule() {
        let rect = MapLayout::screen_rect(Vec2::new(1280.0, 720.0));
        let bounds = map_bounds();
        let at = |zoom: f32| MapLayout::new(rect, bounds, Vec2::ZERO, zoom).scale;

        // Zero and negative zoom read as the minimum, not as a degenerate
        // scale; a non-finite zoom reads as the default.
        assert_eq!(at(0.0), at(MapLayout::MIN_ZOOM));
        assert_eq!(at(-5.0), at(MapLayout::MIN_ZOOM));
        for zoom in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(at(zoom), at(MapLayout::DEFAULT_ZOOM));
        }
        // Finite zoom clamps, and multiplies the fit scale between clamps.
        assert_eq!(at(1e30), at(MapLayout::MAX_ZOOM));
        approx(at(2.0), at(1.0) * 2.0);

        // The view clamps its own steps.
        let mut view = MapView::new();
        view.set_zoom(f32::MAX);
        assert_eq!(view.zoom, MapLayout::MAX_ZOOM);
        view.zoom_out();
        approx(view.zoom, MapLayout::MAX_ZOOM / MapView::ZOOM_STEP);
        view.set_zoom(f32::NAN);
        assert_eq!(view.zoom, MapLayout::DEFAULT_ZOOM);
    }

    #[test]
    fn map_empty_or_hostile_district_still_projects() {
        let point = Vec2::new(5.0, -3.0);
        let bounds = MapBounds::new(point, point);
        assert!(bounds.contains(point));
        assert!(bounds.min.x < bounds.max.x && bounds.min.y < bounds.max.y);
        let layout = MapLayout::for_viewport(Vec2::new(1280.0, 720.0), bounds, point, 1.0);
        assert!(layout.scale.is_finite() && layout.scale > 0.0);
        assert_eq!(layout.center, point);
        let (marker, _) = layout.marker(point);
        approx(marker.x, layout.rect.x + layout.rect.w * 0.5);
        approx(marker.y, layout.rect.y + layout.rect.h * 0.5);

        // Non-finite corners read as zero and stay ordered; a non-finite
        // focus reads as the bounds centre.
        let hostile = MapBounds::new(
            Vec2::new(f32::NAN, f32::INFINITY),
            Vec2::new(f32::NEG_INFINITY, 3.0),
        );
        assert!(hostile.min.x.is_finite() && hostile.min.y.is_finite());
        assert!(hostile.max.x.is_finite() && hostile.max.y.is_finite());
        assert!(hostile.min.x <= hostile.max.x && hostile.min.y <= hostile.max.y);
        let layout = MapLayout::for_viewport(
            Vec2::new(1280.0, 720.0),
            hostile,
            Vec2::new(f32::NAN, 4.0),
            f32::NAN,
        );
        assert!(layout.scale.is_finite() && layout.scale > 0.0);
        assert!(layout.center.x.is_finite() && layout.center.y.is_finite());
        assert!(layout.bounds.contains(layout.center));

        // Swapped corners are ordered.
        let swapped = MapBounds::new(Vec2::new(10.0, 20.0), Vec2::new(-10.0, -20.0));
        assert_eq!(swapped.min, Vec2::new(-10.0, -20.0));
        assert_eq!(swapped.max, Vec2::new(10.0, 20.0));
    }

    #[test]
    fn map_player_arrow_rotates_with_yaw_and_stays_on_the_map() {
        let layout = map_layout();
        let c = Vec2::new(
            layout.rect.x + layout.rect.w * 0.5,
            layout.rect.y + layout.rect.h * 0.5,
        );

        // North (world -Z, as on the minimap) is up on the full map.
        assert!(layout.project(Vec2::new(0.0, -100.0)).y < layout.project(Vec2::ZERO).y);

        // Yaw 0 faces +Z (south), so the arrow points down the screen.
        let south = layout.player_arrow(Vec2::ZERO, 0.0);
        approx(south[0].x, c.x);
        assert!(south[0].y > c.y);
        assert_eq!(south[1].y, south[2].y);

        let right = layout.player_arrow(Vec2::ZERO, std::f32::consts::FRAC_PI_2);
        assert!(right[0].x > c.x);
        approx(right[0].y, c.y);

        // Facing north (yaw pi) points up on the north-up map.
        let north = layout.player_arrow(Vec2::ZERO, std::f32::consts::PI);
        approx(north[0].x, c.x);
        assert!(north[0].y < c.y);

        // Hostile player/yaw still yields finite vertices inside the map.
        for point in layout.player_arrow(Vec2::new(f32::NAN, f32::INFINITY), f32::NAN) {
            assert!(point.x.is_finite() && point.y.is_finite());
            assert!(layout.rect.contains(point));
        }
        for point in layout.player_arrow(Vec2::new(1e30, -1e30), f32::INFINITY) {
            assert!(layout.rect.contains(point));
        }
    }

    #[test]
    fn map_view_opens_pans_and_clamps() {
        let layout = map_layout();
        let mut view = MapView::new();
        assert!(!view.open);
        view.open_at(Vec2::new(10.0, 20.0));
        assert!(view.open);
        assert_eq!(view.focus, Vec2::new(10.0, 20.0));

        // Panning by a screen delta moves the focus in world space.
        view.pan_by(&layout, Vec2::ZERO);
        assert_eq!(view.focus, Vec2::new(10.0, 20.0));
        view.pan_by(&layout, Vec2::new(layout.scale, 0.0));
        approx(view.focus.x, 11.0);
        // Screen +y is down, world -z: dragging up moves the focus north.
        view.pan_by(&layout, Vec2::new(0.0, -layout.scale));
        approx(view.focus.y, 21.0);
        view.pan_by(&layout, Vec2::new(1e9, 1e9));
        assert!(layout.bounds.contains(view.focus));

        // Non-finite drags are ignored.
        let before = view.focus;
        view.pan_by(&layout, Vec2::new(f32::NAN, f32::INFINITY));
        assert_eq!(view.focus, before);

        view.toggle(Vec2::new(1.0, 2.0));
        assert!(!view.open);
        view.toggle(Vec2::new(1.0, 2.0));
        assert!(view.open);
        assert_eq!(view.focus, Vec2::new(1.0, 2.0));
    }

    // -- Ammo gauge --------------------------------------------------------

    #[test]
    fn ammo_gauge_fractions_and_reload_clamp() {
        let gauge = AmmoGauge::new(15, 30, 90);
        approx(gauge.magazine_fraction(), 0.5);
        assert_eq!(gauge.text(), "15 / 90");
        assert!(!gauge.is_reloading());

        approx(AmmoGauge::new(99, 30, 0).magazine_fraction(), 1.0);
        assert_eq!(AmmoGauge::new(3, 0, 0).magazine_fraction(), 0.0);

        assert_eq!(gauge.reloading(0.25).reload_progress(), Some(0.25));
        assert_eq!(gauge.reloading(2.0).reload_progress(), Some(1.0));
        assert_eq!(gauge.reloading(-1.0).reload_progress(), Some(0.0));
        assert_eq!(gauge.reloading(f32::NAN).reload_progress(), Some(0.0));
        assert_eq!(
            gauge.reloading(f32::INFINITY).reload_progress(),
            Some(1.0)
        );
        assert!(gauge.reloading(0.25).is_reloading());
    }

    #[test]
    fn ammo_bar_ring_and_fraction_agree_at_the_extremes() {
        for gauge in [
            AmmoGauge::new(0, 30, 0),
            AmmoGauge::new(15, 30, 90),
            AmmoGauge::new(30, 30, 0),
            AmmoGauge::new(99, 30, 5),
            AmmoGauge::new(3, 0, 1),
        ] {
            let fraction = gauge.magazine_fraction();
            assert!((0.0..=1.0).contains(&fraction));
            approx(gauge.bar(0.0, 0.0, 100.0, 4.0)[1].w, 100.0 * fraction);
            approx(gauge.magazine_arc(0.0, 0.0, 8.0, 12.0).fraction(), fraction);
            let reload = gauge.reloading(0.75).reload_arc(0.0, 0.0, 8.0, 12.0).unwrap();
            approx(reload.fraction(), 0.75);
        }
    }

    #[test]
    fn reload_text_reuses_the_output_buffer() {
        let gauge = AmmoGauge::new(7, 12, 30);
        let mut buffer = String::from("stale contents");
        gauge.write_text(&mut buffer);
        assert_eq!(buffer, "7 / 30");
        // The same allocation is reused on the next write.
        let capacity = buffer.capacity();
        gauge.write_text(&mut buffer);
        assert_eq!(buffer, "7 / 30");
        assert_eq!(buffer.capacity(), capacity);
        assert_eq!(gauge.text(), buffer);
    }

    #[test]
    fn ammo_bar_and_ring_layout_follow_the_magazine() {
        let gauge = AmmoGauge::new(15, 30, 90);
        let [track, fill] = gauge.bar(10.0, 20.0, 200.0, 8.0);
        assert_eq!(track, Rect::new(10.0, 20.0, 200.0, 8.0));
        assert_eq!(fill, Rect::new(10.0, 20.0, 100.0, 8.0));

        // Negative extents clamp to zero instead of inverting.
        let [track, fill] = gauge.bar(5.0, 6.0, -10.0, -4.0);
        assert_eq!(track, Rect::new(5.0, 6.0, 0.0, 0.0));
        assert_eq!(fill, Rect::new(5.0, 6.0, 0.0, 0.0));

        let arc = gauge.magazine_arc(100.0, 100.0, 10.0, 14.0);
        assert_eq!(arc.start_deg, -90.0); // top in y-down screen space
        approx(arc.sweep_deg, 180.0); // clockwise
        approx(arc.fraction(), 0.5);
        approx(arc.angle_at(0.0), -90.0);
        approx(arc.angle_at(1.0), 90.0); // half turn ends at the bottom
        assert!(gauge.reload_arc(100.0, 100.0, 10.0, 14.0).is_none());

        // A quarter turn runs top -> right (north-east), not bottom -> right.
        let quarter = RingArc::from_top(100.0, 100.0, 10.0, 14.0, 0.25);
        approx(quarter.angle_at(0.0), -90.0);
        approx(quarter.angle_at(1.0), 0.0);

        let reload = gauge
            .reloading(0.25)
            .reload_arc(100.0, 100.0, 10.0, 14.0)
            .unwrap();
        approx(reload.sweep_deg, 90.0);
        // Non-finite fractions sanitise like the rest of the HUD.
        approx(RingArc::from_top(0.0, 0.0, 1.0, 2.0, f32::NAN).fraction(), 0.0);
        approx(
            RingArc::from_top(0.0, 0.0, 1.0, 2.0, f32::INFINITY).fraction(),
            1.0,
        );
    }

    #[test]
    fn ammo_layout_keeps_text_bar_and_ring_apart() {
        let layout = AmmoLayout::for_viewport(Vec2::new(1280.0, 720.0));
        assert_eq!(layout.text, Vec2::new(1046.0, 615.0));
        assert_eq!(layout.bar, Rect::new(1046.0, 626.0, 180.0, 6.0));
        assert_eq!(layout.ring_center, Vec2::new(1248.0, 629.0));
        assert_eq!(layout.reload_label, Some(Vec2::new(1118.0, 615.0)));

        for viewport in [Vec2::new(200.0, 100.0), Vec2::new(120.0, 80.0)] {
            let layout = AmmoLayout::for_viewport(viewport);
            // Bar ends before the ring.
            assert!(
                layout.bar.x + layout.bar.w <= layout.ring_center.x - layout.ring_out + 1e-3,
                "bar overlaps ring at {viewport:?}"
            );
            // Text sits above the bar.
            assert!(
                layout.text.y + CHAR_H * 1.3 <= layout.bar.y + 1e-3,
                "text overlaps bar at {viewport:?}"
            );
            // Ring and bar stay on screen.
            assert!(layout.ring_center.x - layout.ring_out >= 0.0);
            assert!(layout.ring_center.x + layout.ring_out <= viewport.x);
            assert!(layout.ring_center.y - layout.ring_out >= 0.0);
            assert!(layout.ring_center.y + layout.ring_out <= viewport.y);
            assert!(layout.bar.x >= 0.0);
            assert!(layout.bar.x + layout.bar.w <= viewport.x);
            if let Some(label) = layout.reload_label {
                assert!(label.x + text_width(AmmoLayout::RELOAD_LABEL, 1.0) <= viewport.x);
            }
        }

        // The reload label is dropped when it cannot fit.
        assert_eq!(AmmoLayout::for_viewport(Vec2::new(120.0, 80.0)).reload_label, None);
    }

    #[test]
    fn hud_extras_dt_sanitizes_and_animations_reset() {
        let extras = HudExtras::default();
        approx(extras.dt(), crate::FIXED_DT);
        approx(extras.dt(), 1.0 / 60.0);

        let mut broken = HudExtras {
            dt: f32::NAN,
            ..HudExtras::default()
        };
        // Non-finite and negative steps freeze instead of advancing.
        approx(broken.dt(), 0.0);
        broken.dt = f32::INFINITY;
        approx(broken.dt(), 0.0);
        broken.dt = -1.0;
        approx(broken.dt(), 0.0);
        broken.dt = 0.0;
        approx(broken.dt(), 0.0);
        broken.dt = 0.02;
        approx(broken.dt(), 0.02);

        // Reset clears the carried animation state.
        let mut extras = HudExtras {
            damage: 0.8,
            ..HudExtras::default()
        };
        extras.hits.hit(true);
        extras.damage_watch.observe(100.0, 0.0);
        extras.damage_watch.observe(50.0, 0.0);
        extras.wanted_stars.observe(4.0, 0.0);
        assert!(extras.damage_watch.vignette.is_active());
        extras.reset_animations();
        assert_eq!(extras.damage, 0.0);
        assert!(extras.hits.is_empty());
        assert_eq!(extras.damage_watch.vignette.intensity(), 0.0);
        assert_eq!(extras.wanted_stars.pulse(), 0.0);
        assert_eq!(extras.wanted_stars.anchor(), None);
    }

    #[test]
    fn thread_local_extras_are_reset_by_the_public_hook() {
        HUD_EXTRAS.with(|cell| {
            let mut extras = cell.borrow_mut();
            extras.dt = 0.5;
            extras.hits.hit(true);
            extras.damage_watch.observe(100.0, 0.0);
            extras.damage_watch.observe(10.0, 0.0);
            extras.wanted_stars.observe(4.0, 0.0);
            assert!(!extras.hits.is_empty());
            assert!(extras.damage_watch.vignette.is_active());
        });
        reset_hud_animations();
        HUD_EXTRAS.with(|cell| {
            let extras = cell.borrow();
            assert!(extras.hits.is_empty());
            assert_eq!(extras.damage_watch.vignette.intensity(), 0.0);
            assert_eq!(extras.wanted_stars.anchor(), None);
            assert_eq!(extras.wanted_stars.pulse(), 0.0);
            approx(extras.dt(), crate::FIXED_DT);
        });
    }

    #[test]
    fn hit_markers_draw_oldest_first() {
        let mut markers = HitMarkers::new();
        markers.hit(false);
        markers.hit(true);
        let order: Vec<bool> = markers.iter().map(|m| m.headshot).collect();
        assert_eq!(order, vec![false, true]);
    }

    #[test]
    fn hit_marker_iteration_stays_oldest_first_after_the_ring_wraps() {
        let mut markers = HitMarkers::new();
        // Fill every slot with body hits, then overwrite the oldest one.
        for _ in 0..HitMarkers::CAPACITY {
            markers.hit(false);
        }
        markers.hit(true);
        let order: Vec<bool> = markers.iter().map(|m| m.headshot).collect();
        assert_eq!(order.len(), HitMarkers::CAPACITY);
        // The newest marker is yielded last so it is drawn on top.
        assert_eq!(order.last(), Some(&true));
        assert_eq!(order.iter().filter(|&&headshot| headshot).count(), 1);
    }

    #[test]
    fn crosshair_gap_clamps_and_matches_the_arms() {
        assert_eq!(crosshair_gap(0.0), 5.0);
        assert_eq!(crosshair_gap(0.5), 13.0);
        assert_eq!(crosshair_gap(-1.0), 5.0);
        assert_eq!(crosshair_gap(f32::NAN), 5.0);
    }

    // -- Non-finite policy -------------------------------------------------

    fn hud_state() -> HudState<'static> {
        HudState {
            win_w: 1280.0,
            win_h: 720.0,
            objective: "GET THE CAR",
            objective_sub: Some("FOLLOW THE ROAD"),
            subtitle: None,
            money: 100,
            money_required: 500,
            health: 80.0,
            max_health: 100.0,
            ammo: 60,
            magazine: 12,
            weapon: "PISTOL",
            cops_remaining: 0,
            wanted: 3,
            speed_kmh: 0.0,
            in_vehicle: false,
            fps: 60.0,
            elapsed: 12.0,
            crosshair_spread: 0.0,
            show_crosshair: true,
            interact_prompt: None,
            heading_deg: 0.0,
            player_yaw: 0.0,
            blips: &[],
        }
    }

    /// wave2 F8 (second half): a skipped draw must not consume the step.
    ///
    /// `draw_with_extras` reports whether it actually aged the widgets, so the
    /// app can keep the accumulated step for the next real frame instead of
    /// silently dropping it on a minimized/zero-size frame.
    #[test]
    fn a_skipped_draw_reports_it_and_keeps_the_animation_step() {
        let mut extras = HudExtras {
            dt: 0.1,
            ..HudExtras::default()
        };
        extras.wanted_stars.observe(3.0, 0.0);
        extras.hits.hit(false);

        for (win_w, win_h) in [
            (0.0, 720.0),
            (1280.0, 0.0),
            (-8.0, 720.0),
            (f32::NAN, 720.0),
            (1280.0, f32::INFINITY),
        ] {
            let mut state = hud_state();
            state.win_w = win_w;
            state.win_h = win_h;
            // Safe: every degenerate viewport returns before any GL call.
            let drew = unsafe { draw_with_extras(&state, &mut extras) };
            assert!(!drew, "a degenerate viewport must not draw ({win_w}x{win_h})");
            // Nothing was aged and the step is still available.
            assert_eq!(extras.dt, 0.1, "the step must survive a skipped draw");
            assert_eq!(extras.hits.len(), 1);
            let marker = extras.hits.iter().next().copied().expect("marker kept");
            assert_eq!(marker.age, 0.0, "a skipped draw must not age the marker");
            assert_eq!(
                extras.wanted_stars.pulse(),
                1.0,
                "a skipped draw must not decay the wanted pulse"
            );
        }
    }

    // -- 2D pass viewport policy -------------------------------------------

    /// One policy for the HUD, the pause overlay, the letterbox and the tree
    /// surfaces: only a finite, positive viewport may begin a 2D pass.
    #[test]
    fn viewport_policy_accepts_only_finite_positive_extents() {
        for (w, h) in [(1280.0, 720.0), (1.0, 1.0), (0.5, 4000.0)] {
            assert!(viewport_is_drawable(w, h), "{w}x{h} must be drawable");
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
            assert!(!viewport_is_drawable(w, h), "{w}x{h} must be rejected");
        }
    }

    /// The letterbox keeps its exact shipped geometry at 1280x720 and never
    /// hands a degenerate viewport to `begin_2d`/`rect`.
    #[test]
    fn letterbox_bands_are_exact_at_the_development_size_and_skip_degenerate_viewports() {
        let bands = letterbox_bands(1280.0, 720.0, 0.16).expect("a normal viewport draws");
        approx_rect(bands[0], Rect::new(0.0, 0.0, 1280.0, 57.6));
        approx_rect(bands[1], Rect::new(0.0, 662.4, 1280.0, 57.6));
        for band in bands {
            assert!(
                band.x.is_finite()
                    && band.y.is_finite()
                    && band.w.is_finite()
                    && band.h.is_finite()
                    && band.x >= 0.0
                    && band.y >= 0.0
                    && band.w >= 0.0
                    && band.h >= 0.0,
                "garbage letterbox band {band:?}"
            );
            assert!(
                band.x + band.w <= 1280.0 + 0.001 && band.y + band.h <= 720.0 + 0.001,
                "letterbox band {band:?} escapes the viewport"
            );
        }

        // A fraction at or below the floor still draws nothing.
        assert_eq!(letterbox_bands(1280.0, 720.0, 0.0), None);
        assert_eq!(letterbox_bands(1280.0, 720.0, -0.5), None);

        // Degenerate viewports never produce bands, so no NaN, negative or
        // infinite quad can reach the GL path.
        for (w, h) in [
            (0.0, 720.0),
            (1280.0, 0.0),
            (-8.0, 720.0),
            (1280.0, -8.0),
            (f32::NAN, 720.0),
            (1280.0, f32::INFINITY),
        ] {
            assert_eq!(letterbox_bands(w, h, 0.16), None, "{w}x{h}");
        }
    }

    /// The pause overlay keeps its exact shipped panel at 1280x720 and is
    /// skipped entirely on a degenerate viewport.
    #[test]
    fn pause_menu_panel_is_exact_at_the_development_size_and_skipped_when_degenerate() {
        assert_eq!(
            pause_menu_panel(1280.0, 720.0),
            Some(Rect::new(320.0, 130.0, 640.0, 460.0))
        );
        for (w, h) in [
            (0.0, 720.0),
            (1280.0, 0.0),
            (-8.0, 720.0),
            (1280.0, -8.0),
            (f32::NAN, 720.0),
            (1280.0, f32::INFINITY),
        ] {
            assert_eq!(pause_menu_panel(w, h), None, "{w}x{h}");
        }
    }

    /// Every 2D draw in this module rejects a degenerate viewport before its
    /// first GL call, so a minimized window cannot panic or emit garbage.
    #[test]
    fn degenerate_viewports_skip_every_2d_draw_without_panicking() {
        let view = PauseMenuView {
            selected: 1,
            volume: 0.8,
            muted: false,
            sensitivity: 1.0,
            restart_enabled: true,
            footer: "footer",
        };
        for (win_w, win_h) in [
            (0.0, 720.0),
            (1280.0, 0.0),
            (-8.0, 720.0),
            (1280.0, -8.0),
            (f32::NAN, 720.0),
            (1280.0, f32::INFINITY),
        ] {
            // Safe: a degenerate viewport returns before any GL call.
            unsafe {
                draw_letterbox(win_w, win_h, 0.16, [0.0, 0.0, 0.0, 1.0]);
                draw_pause_menu(win_w, win_h, &view);
                draw_mission_passed(win_w, win_h, 12.0, 500, 3, 0.5);
                draw_mission_failed(win_w, win_h, "reason", "checkpoint");
                draw_fade(win_w, win_h, 1.0);
                draw_title_card(win_w, win_h);
            }
        }
    }

    #[test]
    fn status_text_reuses_the_scratch_buffer() {
        SCRATCH_TEXT.with(|buffer| {
            use std::fmt::Write;
            let mut buffer = buffer.borrow_mut();
            buffer.clear();
            let _ = write!(buffer, "{:.0} FPS   ", 60.0);
            write_time(&mut buffer, 95.0);
            assert_eq!(buffer.as_str(), "60 FPS   01:35");
            let capacity = buffer.capacity();

            // The next user writes into the same allocation.
            buffer.clear();
            let _ = write!(buffer, "{}", 123u32);
            write_time(&mut buffer, 5.0);
            assert_eq!(buffer.as_str(), "12300:05");
            assert_eq!(buffer.capacity(), capacity);

            // The reusing writer matches the allocating API.
            buffer.clear();
            write_time(&mut buffer, 3599.0);
            assert_eq!(buffer.as_str(), format_time(3599.0));
        });
    }

    #[test]
    fn unit_sanitiser_has_one_policy() {
        assert_eq!(sanitize_unit(f32::NAN), 0.0);
        assert_eq!(sanitize_unit(f32::INFINITY), 1.0);
        assert_eq!(sanitize_unit(f32::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_unit(-2.0), 0.0);
        assert_eq!(sanitize_unit(2.0), 1.0);
        assert_eq!(sanitize_unit(0.25), 0.25);
    }

    #[test]
    fn damage_bands_sanitize_non_finite_viewports_and_scale() {
        let mut vignette = DamageVignette::new();
        vignette.kick(1.0);

        // Non-finite extents read as zero instead of leaking NaN/infinity into GL.
        assert_eq!(vignette.band_width(Vec2::new(f32::INFINITY, f32::NAN)), 0.0);
        assert_eq!(
            vignette.bands_at(Vec2::new(f32::INFINITY, f32::NAN), 1.0),
            [Rect::new(0.0, 0.0, 0.0, 0.0); 4]
        );

        // A non-finite falloff scale freezes instead of growing the band.
        let viewport = Vec2::new(800.0, 600.0);
        assert_eq!(vignette.bands_at(viewport, f32::INFINITY)[0].h, 0.0);
        assert_eq!(vignette.bands_at(viewport, f32::NAN)[0].h, 0.0);
        approx(vignette.bands_at(viewport, 2.0)[0].h, 216.0);
    }

    #[test]
    fn damage_bands_stay_inside_the_viewport_at_every_scale() {
        let mut vignette = DamageVignette::new();
        vignette.kick(1.0);
        for viewport in [Vec2::new(800.0, 600.0), Vec2::new(100.0, 40.0), Vec2::new(50.0, 400.0)] {
            for scale in [0.0, 0.25, 0.5, 1.0, 3.0, 1e9] {
                for band in vignette.bands_at(viewport, scale) {
                    assert!(band.w >= 0.0 && band.h >= 0.0, "{band:?}");
                    assert!(band.x >= 0.0 && band.y >= 0.0, "{band:?}");
                    assert!(band.x + band.w <= viewport.x + 1e-3, "{band:?}");
                    assert!(band.y + band.h <= viewport.y + 1e-3, "{band:?}");
                }
            }
            // The natural band never overlaps at the corners: the side bands
            // are inset by exactly the top band's height.
            let bands = vignette.bands(viewport);
            approx(bands[2].y, bands[0].h);
            approx(bands[2].h + 2.0 * bands[0].h, viewport.y);
        }
    }

    #[test]
    fn hit_marker_non_finite_age_is_expired() {
        for age in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let marker = HitMarker { age, headshot: false };
            assert_eq!(marker.alpha(), 0.0, "age {age}");
            assert_eq!(marker.color()[3], 0.0, "age {age}");
            assert!(!marker.is_alive(), "age {age}");
        }
        let fresh = HitMarker { age: 0.0, headshot: true };
        assert_eq!(fresh.alpha(), 1.0);
        assert!(fresh.is_alive());
    }

    #[test]
    fn wanted_pulse_clamps_infinite_levels_like_the_star_fill() {
        let mut stars = WantedStars::new();
        assert_eq!(stars.observe(f32::INFINITY, 0.0), 1.0);
        assert_eq!(stars.anchor(), Some(WantedStars::COUNT as f32));
        assert_eq!(WantedStars::star_fill(f32::INFINITY, 4), 1.0);

        stars.update(10.0);
        assert_eq!(stars.observe(f32::NEG_INFINITY, 0.0), 1.0);
        assert_eq!(stars.anchor(), Some(0.0));
    }

    #[test]
    fn wanted_pulse_stays_calm_at_a_repeated_infinite_level() {
        let mut stars = WantedStars::new();
        assert_eq!(stars.observe(f32::INFINITY, 0.0), 1.0);
        stars.update(WantedStars::PULSE_SECONDS);
        assert_eq!(stars.pulse(), 0.0);

        // The anchor is the clamped level, so repeating infinity (or anything
        // within the retrigger band of the clamp) does not pulse again.
        assert_eq!(stars.anchor(), Some(WantedStars::COUNT as f32));
        assert_eq!(stars.observe(f32::INFINITY, 0.0), 0.0);
        assert_eq!(stars.observe(5.0, 0.0), 0.0);
        assert_eq!(stars.observe(4.7, 0.0), 1.0);
    }

    #[test]
    fn ring_arc_angles_sanitize_t() {
        let arc = RingArc::from_top(0.0, 0.0, 1.0, 2.0, 0.5);
        approx(arc.angle_at(f32::NAN), arc.start_deg);
        approx(arc.angle_at(f32::INFINITY), arc.start_deg + arc.sweep_deg);
        approx(arc.angle_at(f32::NEG_INFINITY), arc.start_deg);
        approx(arc.angle_at(0.25), -45.0);
    }

    #[test]
    fn ammo_reload_field_is_sanitised_for_bar_and_ring() {
        let mut gauge = AmmoGauge::new(1, 2, 3);
        gauge.reload = Some(f32::NAN);
        assert_eq!(gauge.reload_progress(), Some(0.0));
        approx(gauge.reload_arc(0.0, 0.0, 1.0, 2.0).unwrap().fraction(), 0.0);

        gauge.reload = Some(f32::INFINITY);
        assert_eq!(gauge.reload_progress(), Some(1.0));
        approx(gauge.reload_arc(0.0, 0.0, 1.0, 2.0).unwrap().fraction(), 1.0);

        gauge.reload = Some(-3.0);
        assert_eq!(gauge.reload_progress(), Some(0.0));
    }

    // -- Minimap -----------------------------------------------------------

    #[test]
    fn minimap_blip_kinds_are_named_and_unknown_kinds_are_neutral() {
        let kinds = [
            MinimapLayout::BLIP_OBJECTIVE,
            MinimapLayout::BLIP_POLICE,
            MinimapLayout::BLIP_ALLY,
            MinimapLayout::BLIP_ENEMY,
        ];
        assert_eq!(kinds, [0, 1, 2, 3]);
        let colors: Vec<[f32; 4]> = kinds.iter().map(|kind| MinimapLayout::blip_color(*kind)).collect();
        for i in 0..colors.len() {
            for j in (i + 1)..colors.len() {
                assert_ne!(colors[i], colors[j], "kinds {i} and {j} share a colour");
            }
        }
        let neutral = MinimapLayout::blip_color(4);
        assert_eq!(neutral, MinimapLayout::blip_color(u8::MAX));
        assert_ne!(neutral, MinimapLayout::blip_color(MinimapLayout::BLIP_ENEMY));

        // The absolute and relative helpers agree when the player is
        // subtracted exactly once.
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        let player = Vec2::new(12.0, -4.0);
        let world = Vec2::new(30.0, 25.0);
        assert_eq!(
            map.blip(world, player, 0.7, 1.0),
            map.blip_relative(world - player, 0.7, 1.0)
        );
    }

    #[test]
    fn mission_marker_kinds_map_to_their_minimap_blips() {
        use crate::missions::MarkerKind;
        assert_eq!(
            MinimapLayout::marker_blip(MarkerKind::Objective),
            MinimapLayout::BLIP_OBJECTIVE,
            "the objective keeps the gold ring kind"
        );
        assert_eq!(
            MinimapLayout::marker_blip(MarkerKind::Checkpoint),
            MinimapLayout::BLIP_ALLY
        );
        assert_eq!(
            MinimapLayout::marker_blip(MarkerKind::Vehicle),
            MinimapLayout::BLIP_POLICE
        );
    }

    #[test]
    fn minimap_road_follows_the_corridor_and_stays_inside_the_disc() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));

        // Small scale so the whole 240 m corridor fits: no extra 0.5 factor.
        let scale = 0.1;
        let quad = minimap_road_quad(&map, 0.0, scale);
        let near = (quad[0] + quad[3]) * 0.5;
        let far = (quad[1] + quad[2]) * 0.5;
        approx(near.x, map.center.x);
        approx(near.y, map.center.y);
        approx((far - near).length(), MINIMAP_ROAD_LENGTH * scale);
        approx((quad[0] - quad[3]).length(), 2.0 * MINIMAP_ROAD_HALF_WIDTH * scale);

        // The long axis is the projected world -Z corridor, not perpendicular.
        let corridor = map
            .project_offset(Vec2::new(0.0, -1.0), Vec2::ZERO, 0.0, 1.0)
            .normalize();
        let along = (far - near).normalize();
        approx(along.x, corridor.x);
        approx(along.y, corridor.y);
        assert!(far.y > near.y); // -Z is behind at yaw 0, i.e. below centre

        // Quarter turn: the same corridor is horizontal.
        let quad = minimap_road_quad(&map, std::f32::consts::FRAC_PI_2, scale);
        approx(quad[0].x, quad[3].x);
        assert!(quad[1].x > quad[0].x);
        approx(quad[0].y - map.center.y, MINIMAP_ROAD_HALF_WIDTH * scale);
        approx(quad[3].y - map.center.y, -MINIMAP_ROAD_HALF_WIDTH * scale);

        // At blip scale the far end is shortened to stay inside the disc.
        for viewport in [Vec2::new(1280.0, 720.0), Vec2::new(200.0, 120.0), Vec2::new(50.0, 40.0)] {
            let map = MinimapLayout::for_viewport(viewport);
            for corner in minimap_road_quad(&map, 0.7, 0.85) {
                assert!(corner.x.is_finite() && corner.y.is_finite());
                assert!(
                    (corner - map.center).length() <= map.radius + 1e-3,
                    "road corner off the disc at {viewport:?}"
                );
            }
        }

        // Non-finite inputs stay finite.
        for corner in minimap_road_quad(&map, f32::NAN, f32::INFINITY) {
            assert!(corner.x.is_finite() && corner.y.is_finite());
        }
    }

    // -- Retained panels / wanted gating -----------------------------------

    #[test]
    fn panel_strings_keep_their_allocations_between_frames() {
        let mut panels = crate::ui::HudPanels::default();
        let state = hud_state();
        fill_panels(&mut panels, &state);
        assert_eq!(panels.objective, state.objective);
        assert_eq!(panels.weapon, state.weapon);
        assert_eq!(panels.objective_sub.as_deref(), state.objective_sub);
        assert_eq!(panels.wanted, 0); // star row is the single wanted display

        let objective_capacity = panels.objective.capacity();
        let weapon_capacity = panels.weapon.capacity();
        let objective_ptr = panels.objective.as_ptr();
        let weapon_ptr = panels.weapon.as_ptr();

        // Same data on the next frame: no reallocation.
        fill_panels(&mut panels, &state);
        assert_eq!(panels.objective.as_ptr(), objective_ptr);
        assert_eq!(panels.weapon.as_ptr(), weapon_ptr);
        assert_eq!(panels.objective.capacity(), objective_capacity);

        // Shorter text reuses the same allocation too.
        let mut shorter = hud_state();
        shorter.objective = "GO";
        shorter.weapon = "FIST";
        fill_panels(&mut panels, &shorter);
        assert_eq!(panels.objective, "GO");
        assert_eq!(panels.weapon, "FIST");
        assert_eq!(panels.objective.as_ptr(), objective_ptr);
        assert_eq!(panels.weapon.as_ptr(), weapon_ptr);
        assert_eq!(panels.objective.capacity(), objective_capacity);
        assert_eq!(panels.weapon.capacity(), weapon_capacity);

        // Dropping the optional line removes it instead of drawing an empty one.
        let mut no_sub = hud_state();
        no_sub.objective_sub = None;
        fill_panels(&mut panels, &no_sub);
        assert_eq!(panels.objective_sub, None);
    }

    #[test]
    fn wanted_exact_never_resurrects_the_end_screen_rule() {
        let extras = HudExtras {
            wanted_exact: Some(4.0),
            ..HudExtras::default()
        };
        let mut state = hud_state();
        state.wanted = 0;
        assert_eq!(wanted_display_level(&state, &extras), 0.0);
        state.wanted = 2;
        assert_eq!(wanted_display_level(&state, &extras), 4.0);

        // Infinities clamp like the star fill; NaN falls back to the integer.
        let inf = HudExtras {
            wanted_exact: Some(f32::INFINITY),
            ..HudExtras::default()
        };
        assert_eq!(wanted_display_level(&state, &inf), WantedStars::COUNT as f32);
        let nan = HudExtras {
            wanted_exact: Some(f32::NAN),
            ..HudExtras::default()
        };
        assert_eq!(wanted_display_level(&state, &nan), 2.0);

        // An overflowing integer level clamps like +infinity, matching
        // `wanted_stars`, instead of leaking an out-of-range level.
        state.wanted = 9;
        assert_eq!(wanted_display_level(&state, &HudExtras::default()), 5.0);
    }

    // -- Star clipping -----------------------------------------------------

    fn polygon_area(points: &[Vec2]) -> f32 {
        let mut twice = 0.0;
        for i in 0..points.len() {
            let a = points[i];
            let b = points[(i + 1) % points.len()];
            twice += a.x * b.y - b.x * a.y;
        }
        (twice * 0.5).abs()
    }

    #[test]
    fn star_clipping_keeps_the_half_plane_exactly() {
        let split = 1.0;

        // A triangle entirely left of the split is unchanged.
        let inside = [
            Vec2::new(0.0, 0.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(0.0, 2.0),
        ];
        let (polygon, count) = clip_triangle_left(inside, split);
        assert_eq!(count, 3);
        assert_eq!(&polygon[..count], &inside);

        // A triangle entirely right of it is dropped.
        let outside = [
            Vec2::new(2.0, 0.0),
            Vec2::new(3.0, 0.0),
            Vec2::new(2.0, 2.0),
        ];
        assert_eq!(clip_triangle_left(outside, split).1, 0);

        // Straddling: the exact clipped area is the full trapezoid, while
        // per-vertex clamping would have painted only the inner triangle.
        let straddling = [
            Vec2::new(0.0, 0.0),
            Vec2::new(2.0, 0.0),
            Vec2::new(0.0, 2.0),
        ];
        let (polygon, count) = clip_triangle_left(straddling, split);
        assert_eq!(count, 4);
        for point in &polygon[..count] {
            assert!(point.x <= split + 1e-6);
        }
        approx(polygon_area(&polygon[..count]), 1.5);
        let clamped: Vec<Vec2> = straddling
            .iter()
            .map(|point| Vec2::new(point.x.min(split), point.y))
            .collect();
        approx(polygon_area(&clamped), 1.0);
        assert!((polygon_area(&polygon[..count]) - polygon_area(&clamped)).abs() > 0.4);

        // Vertices exactly on the split never divide by zero; the result may
        // carry duplicate vertices but stays finite and inside the half-plane.
        let touching = [
            Vec2::new(1.0, 0.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(3.0, 0.5),
        ];
        let (polygon, count) = clip_triangle_left(touching, split);
        assert!(count <= 4);
        assert!(polygon[..count].iter().all(|point| {
            point.x.is_finite() && point.y.is_finite() && point.x <= split + 1e-6
        }));
    }

    // -- Safe-area placement -----------------------------------------------

    /// Status readout at a four-digit frame rate and an 87-minute clock,
    /// i.e. the widest string `draw_status` can produce.
    const WIDEST_STATUS: &str = "1000 FPS   87:59";

    #[test]
    fn status_line_stays_inside_the_safe_area_at_any_width() {
        for text in ["60 FPS   01:35", WIDEST_STATUS] {
            let width = text_width(text, 1.0);
            for win_w in [1280.0, 640.0, 320.0, 200.0, 160.0, 96.0] {
                let x = status_x(win_w, width);
                assert!(
                    x >= SAFE_INSET,
                    "{text:?} starts off-screen on a {win_w}-wide window (x={x})"
                );
                if width + 2.0 * SAFE_INSET <= win_w {
                    assert!(
                        x + width <= win_w - SAFE_INSET,
                        "{text:?} runs past the right edge on a {win_w}-wide window (right={})",
                        x + width
                    );
                }
            }
        }
        // On a roomy window the readout keeps its historical placement exactly:
        // this is the assertion that stops a "safety" refactor from quietly
        // moving the readout, which is what `right_aligned_x` alone did.
        let width = text_width("60 FPS   01:35", 1.0);
        approx(status_x(1280.0, width), 1112.0);
        approx(status_x(1280.0, text_width(WIDEST_STATUS, 1.0)), 1112.0);
        assert!(status_x(1280.0, width) <= right_aligned_x(1280.0, width));
        // A long enough string still gives way to the measured margin.
        approx(status_x(1280.0, 600.0), right_aligned_x(1280.0, 600.0));
        // A broken measurement cannot walk the line off the left edge.
        assert_eq!(right_aligned_x(160.0, f32::NAN), SAFE_INSET);
        assert_eq!(status_x(160.0, f32::NAN), SAFE_INSET);
        approx(right_aligned_x(1280.0, width), 1280.0 - width - STATUS_MARGIN);
        assert_eq!(right_aligned_x(160.0, 10_000.0), SAFE_INSET);
        assert_eq!(right_aligned_x(-8.0, 10.0), SAFE_INSET);
    }

    #[test]
    fn long_prompts_and_subtitles_stay_inside_the_viewport() {
        // 50 glyphs at the prompt scale: 450 px of text plus the panel padding.
        let long_prompt = "PRESS AND HOLD [E] TO BOARD THE ARMOURED TRUCK NOW";
        let panel_w = text_width(long_prompt, 1.5) + 2.0 * TEXT_PANEL_PAD;
        for win_w in [1280.0, 640.0, 320.0, 200.0] {
            let panel_x = centered_x(win_w, panel_w);
            assert!(
                panel_x >= SAFE_INSET,
                "a {panel_w}-wide prompt panel starts off-screen on a {win_w}-wide window (x={panel_x})"
            );
            if panel_w + 2.0 * SAFE_INSET <= win_w {
                assert!(
                    panel_x + panel_w <= win_w - SAFE_INSET,
                    "a {panel_w}-wide prompt panel runs past the right edge on a {win_w}-wide window"
                );
            }
        }
        // A fitting subtitle is still exactly centred.
        let short_panel = text_width("FOLLOW THE ROAD", 1.6) + 2.0 * TEXT_PANEL_PAD;
        approx(centered_x(1280.0, short_panel), (1280.0 - short_panel) * 0.5);
        // Wider than the window, or an unusable measurement: pinned to the
        // left inset, never negative.
        assert_eq!(centered_x(320.0, panel_w), SAFE_INSET);
        assert_eq!(centered_x(320.0, f32::NAN), SAFE_INSET);
        assert_eq!(centered_x(320.0, f32::INFINITY), SAFE_INSET);
    }

    #[test]
    fn speedo_panel_stays_inside_the_viewport() {
        for (win_w, win_h) in [
            (1280.0, 720.0),
            (640.0, 480.0),
            (320.0, 240.0),
            (320.0, 200.0),
            (200.0, 120.0),
        ] {
            let panel = speedo_panel(Vec2::new(win_w, win_h));
            assert!(
                panel.x >= 0.0 && panel.y >= 0.0,
                "the speedometer panel hangs off the top-left corner on {win_w}x{win_h} ({panel:?})"
            );
            assert!(
                panel.x + panel.w <= win_w + 0.001 && panel.y + panel.h <= win_h + 0.001,
                "the speedometer panel runs off the bottom-right on {win_w}x{win_h} ({panel:?})"
            );
            if panel.w + 2.0 * SAFE_INSET <= win_w {
                assert!(panel.x >= SAFE_INSET && panel.x + panel.w <= win_w - SAFE_INSET + 0.001);
            }
            if panel.h + 2.0 * SAFE_INSET <= win_h {
                assert!(panel.y >= SAFE_INSET && panel.y + panel.h <= win_h - SAFE_INSET + 0.001);
            }
        }
        // The reference window keeps the historical placement exactly.
        assert_eq!(
            speedo_panel(Vec2::new(1280.0, 720.0)),
            Rect::new(1054.0, 498.0, 192.0, 124.0)
        );
        // Degenerate viewports collapse instead of going negative.
        assert_eq!(speedo_panel(Vec2::ZERO), Rect::new(0.0, 0.0, 0.0, 0.0));
        assert_eq!(
            speedo_panel(Vec2::new(f32::NAN, f32::INFINITY)),
            Rect::new(0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn pause_panel_origin_never_leaves_the_screen() {
        let panel = Vec2::new(640.0, 460.0);
        for (win_w, win_h) in [
            (1280.0, 720.0),
            (900.0, 600.0),
            (640.0, 460.0),
            (500.0, 400.0),
            (320.0, 200.0),
        ] {
            let origin = centered_origin(Vec2::new(win_w, win_h), panel);
            assert!(
                origin.x >= 0.0 && origin.y >= 0.0,
                "the pause panel hangs off the top-left corner on {win_w}x{win_h} (origin {origin:?})"
            );
            assert!(origin.x <= (win_w - panel.x).max(0.0) + 0.001);
            assert!(origin.y <= (win_h - panel.y).max(0.0) + 0.001);
        }
        // The reference window keeps the historical placement exactly.
        assert_eq!(
            centered_origin(Vec2::new(1280.0, 720.0), panel),
            Vec2::new(320.0, 130.0)
        );
        // Degenerate and non-finite viewports pin to the origin.
        assert_eq!(centered_origin(Vec2::ZERO, panel), Vec2::ZERO);
        assert_eq!(
            centered_origin(Vec2::new(f32::NAN, f32::INFINITY), panel),
            Vec2::ZERO
        );
        assert_eq!(centered_origin(Vec2::new(-40.0, -40.0), panel), Vec2::ZERO);
    }
    /// Every rectangle a pause-surface tree draws, so a pin can assert that the
    /// whole surface - panel, title, rows and footer - is on screen and not just
    /// the selectable rows.
    fn command_bounds(tree: &crate::ui::UiTree, viewport: Vec2) -> Vec<Rect> {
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
                } => out.push(Rect::new(
                    position.x,
                    position.y,
                    text_width(&text, scale),
                    CHAR_H * scale,
                )),
                UiCommand::TextRight {
                    text,
                    right,
                    y,
                    scale,
                    ..
                } => out.push(Rect::new(
                    right - text_width(&text, scale),
                    y,
                    text_width(&text, scale),
                    CHAR_H * scale,
                )),
                UiCommand::TextCentered {
                    text,
                    center_x,
                    y,
                    scale,
                    ..
                } => out.push(Rect::new(
                    center_x - text_width(&text, scale) * 0.5,
                    y,
                    text_width(&text, scale),
                    CHAR_H * scale,
                )),
            }
        }
        out
    }

    /// The pause menu as it is actually built, followed by each settings page,
    /// named for assertion messages.
    fn pause_surfaces(viewport: Vec2) -> Vec<(&'static str, crate::ui::UiTree)> {
        let mut menu = crate::menu::PauseMenu::new(0.8, true, 1.0);
        menu.open = true;
        let tab = crate::menu::MenuKeys {
            tab: true,
            ..Default::default()
        };
        let mut out = vec![("MENU", menu.model(true).tree(viewport))];
        for page in ["AUDIO", "VIDEO", "INPUT", "GAME"] {
            menu.handle(tab);
            menu.handle(crate::menu::MenuKeys::default());
            out.push((page, menu.model(true).tree(viewport)));
        }
        out
    }

    /// One pause surface on a window below the full-layout floor.
    ///
    /// The compact layout scrolls a whole-item window instead of refusing the
    /// menu, so every row it emits must be inside the window and the panel, the
    /// selected row must be visible, and nothing may overhang the panel edge -
    /// a row cut by the scroll window would paint past its bottom.
    fn assert_scrolled_pause_surface(
        name: &str,
        tree: &crate::ui::UiTree,
        viewport: Vec2,
        panel: Rect,
    ) {
        use crate::ui::UiCommand;
        // The selected row's background: the only highlight a pause tree paints.
        const SELECTED_ROW: [f32; 4] = [0.94, 0.78, 0.32, 0.16];

        let commands = tree.layout(viewport);
        let interactive = tree.interactive_rects(viewport);
        assert!(
            !interactive.is_empty(),
            "{name} shows no selectable row at all on {viewport:?}"
        );
        for rect in &interactive {
            assert!(
                rect.x >= -0.001
                    && rect.y >= -0.001
                    && rect.x + rect.w <= viewport.x + 0.001
                    && rect.y + rect.h <= viewport.y + 0.001,
                "{name} puts a row at {rect:?} outside a {viewport:?} window"
            );
            assert!(
                rect.x >= panel.x - 0.001
                    && rect.y >= panel.y - 0.001
                    && rect.x + rect.w <= panel.x + panel.w + 0.001
                    && rect.y + rect.h <= panel.y + panel.h + 0.001,
                "{name} puts a row at {rect:?} outside its panel {panel:?} on {viewport:?}"
            );
            // The row is emitted whole: its padded background exists and the
            // padding is still inside the panel. A window that cut an item
            // would leave one of these hanging over the panel edge.
            let padded = Rect::new(rect.x - 8.0, rect.y - 4.0, rect.w + 16.0, rect.h + 6.0);
            assert!(
                commands.iter().any(|command| matches!(
                    command,
                    UiCommand::Rect { rect, .. } if *rect == padded
                )),
                "{name} drew row {rect:?} without its whole background on {viewport:?}"
            );
            assert!(
                padded.y >= panel.y - 0.001 && padded.y + padded.h <= panel.y + panel.h + 0.001,
                "{name} split a row at the panel edge ({padded:?} vs {panel:?}) on {viewport:?}"
            );
        }

        let selected: Vec<Rect> = commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Rect { rect, color } if *color == SELECTED_ROW => Some(*rect),
                _ => None,
            })
            .collect();
        assert_eq!(
            selected.len(),
            1,
            "{name} must highlight exactly the selected row on {viewport:?}"
        );
        assert!(
            interactive.iter().any(|rect| Rect::new(
                rect.x - 8.0,
                rect.y - 4.0,
                rect.w + 16.0,
                rect.h + 6.0
            ) == selected[0]),
            "{name} scrolled the selected row out of the window on {viewport:?}"
        );
    }

    /// The longest failure reason the shipped mission can produce today, with
    /// room to spare: `mission.rs` fails with "The getaway truck was destroyed"
    /// (31 characters), so this is 72 characters of the same shape - the text
    /// the wrap has to hold when a writer lengthens a reason later.
    const LONG_REASON: &str =
        "YOU WERE WASTED BY THE LUDENDORFF STREET SAINTS WHILE CARRYING THE FULL HAUL TO THE DOCKS";

    /// One reason-shaped token sixty characters wide: `wrap_text` keeps an
    /// overlong word whole, so this is the case that needs the hard split.
    const TOKEN_REASON: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    /// The inner padding a mission result panel keeps (`ui::RESULT_PANEL_PADDING`).
    const RESULT_PADDING: f32 = 24.0;

    /// Both mission result screens as they are actually built, including the
    /// two reason shapes that cannot fit a line, named for assertion messages.
    fn mission_surfaces(viewport: Vec2) -> Vec<(&'static str, crate::ui::UiTree)> {
        vec![
            (
                "PASSED",
                crate::ui::mission_passed_tree(95.5, 179_000, 12, 0.42, viewport),
            ),
            (
                "FAILED",
                crate::ui::mission_failed_tree(
                    "The getaway truck was destroyed",
                    "TELLER COUNTER",
                    viewport,
                ),
            ),
            (
                "FAILED-LONG",
                crate::ui::mission_failed_tree(LONG_REASON, "TELLER COUNTER", viewport),
            ),
            (
                "FAILED-TOKEN",
                crate::ui::mission_failed_tree(TOKEN_REASON, "VAULT", viewport),
            ),
        ]
    }

    /// The other axis of the same contract: a window too narrow for a line that
    /// cannot wrap is refused exactly like one too short for its rows.
    ///
    /// The floors are measured from the shipped titles, not chosen: "MISSION
    /// PASSED" at scale 3.0 is 252 px and "MISSION FAILED" at 2.8 is 235.2 px,
    /// plus 48 px of panel padding and 2 x 16 px of window margin - 332 and
    /// 315.2. The pair below is one pixel apart on each side of that line.
    #[test]
    fn the_mission_panels_refuse_at_the_measured_width_floor() {
        for (win_w, passed, drawn) in [
            (332.0, true, "ACCURACY:  42%"),
            (331.0, true, "ACCURACY:  42%"),
            (316.0, false, "getaway truck was destroyed"),
            (315.0, false, "getaway truck was destroyed"),
        ] {
            let viewport = Vec2::new(win_w, 720.0);
            let tree = if passed {
                crate::ui::mission_passed_tree(95.5, 179_000, 12, 0.42, viewport)
            } else {
                crate::ui::mission_failed_tree(
                    "The getaway truck was destroyed",
                    "VAULT",
                    viewport,
                )
            };
            let texts = mission_texts(&tree, viewport);
            let is_refusal = texts.iter().any(|text| text.contains("SHORT"));
            let wanted = if passed { 332.0 } else { 316.0 };
            assert_eq!(
                is_refusal,
                win_w < wanted,
                "at {win_w}x720 the {} screen should {} be the refusal card, got {texts:?}",
                if passed { "PASSED" } else { "FAILED" },
                if win_w < wanted { "" } else { "not" }
            );
            // Whatever is drawn, it is drawn inside the window it was told about.
            let (panel, content) = mission_panel_and_content(&tree, viewport);
            assert!(
                panel.x >= -0.001 && panel.x + panel.w <= win_w + 0.001,
                "panel {panel:?} leaves a {win_w} px wide window"
            );
            for rect in content {
                assert!(
                    rect.x >= -0.001 && rect.x + rect.w <= win_w + 0.001,
                    "{rect:?} leaves a {win_w} px wide window"
                );
            }
            if !is_refusal {
                // The reason wraps at this width, so the phrase is read across
                // the lines the panel actually draws.
                let joined = texts.join(" ");
                assert!(
                    joined.contains(drawn),
                    "at {win_w}x720 the panel should show {drawn:?}, got {texts:?}"
                );
            }
        }
    }

    /// Every string a mission tree draws, in draw order.
    fn mission_texts(tree: &crate::ui::UiTree, viewport: Vec2) -> Vec<String> {
        use crate::ui::UiCommand;
        tree.layout(viewport)
            .into_iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. }
                | UiCommand::TextRight { text, .. }
                | UiCommand::TextCentered { text, .. } => Some(text),
                UiCommand::Rect { .. } | UiCommand::Outline { .. } => None,
            })
            .collect()
    }

    /// The panel background a mission tree draws, plus everything inside it.
    ///
    /// The background is the first `Rect` the tree emits, which is also the only
    /// way to see the panel's real rectangle: the layout clamps and compresses
    /// it, so no constant here can stand in for it.
    fn mission_panel_and_content(
        tree: &crate::ui::UiTree,
        viewport: Vec2,
    ) -> (Rect, Vec<Rect>) {
        use crate::ui::UiCommand;
        let panel = match tree.layout(viewport).first() {
            Some(UiCommand::Rect { rect, .. }) => *rect,
            other => panic!("a mission tree must start with its panel background, got {other:?}"),
        };
        let content = command_bounds(tree, viewport)
            .into_iter()
            .filter(|rect| *rect != panel)
            .collect();
        (panel, content)
    }

    /// Height the content of a mission panel needs, including its padding.
    fn mission_content_h(tree: &crate::ui::UiTree, viewport: Vec2) -> f32 {
        let (panel, content) = mission_panel_and_content(tree, viewport);
        let bottom = content
            .iter()
            .map(|rect| rect.y + rect.h)
            .fold(panel.y, f32::max);
        bottom - panel.y + RESULT_PADDING
    }

    /// The two reference rectangles, pinned as literals because they are what the
    /// player sees today and no defect requires them to move.
    #[test]
    fn mission_panels_keep_the_reference_geometry_at_the_reference_size() {
        let hd = Vec2::new(1280.0, 720.0);
        for (name, tree) in mission_surfaces(hd) {
            let (panel, _) = mission_panel_and_content(&tree, hd);
            let expected = if name == "PASSED" {
                Rect::new(380.0, 230.0, 520.0, 260.0)
            } else {
                Rect::new(400.0, 276.0, 480.0, 168.0)
            };
            assert_eq!(panel, expected, "{name} moved at the development size");
        }
    }

    /// The measured content floor each result screen has to show, and the exact
    /// height at which it stops being drawn.
    ///
    /// These are measurements, not choices: `mission_content_h` re-measures the
    /// shipped trees on every run, so changing a row in `ui::mission_*_tree`
    /// fails this pin instead of silently invalidating the two literals - the
    /// same contract `PAUSE_CONTENT_H` carries for the pause menu.
    #[test]
    fn the_mission_panels_refuse_at_the_measured_content_floor() {
        let tall = Vec2::new(1280.0, 720.0);
        let surfaces = mission_surfaces(tall);
        let passed_h = mission_content_h(&surfaces[0].1, tall);
        let failed_h = mission_content_h(&surfaces[1].1, tall);
        assert!(
            (passed_h - 216.0).abs() < 0.5,
            "PASSED content measured {passed_h}, the flip pin below says 216"
        );
        assert!(
            (failed_h - 137.0).abs() < 0.5,
            "FAILED content measured {failed_h}, the flip pin below says 137"
        );

        // Both sides of each boundary, one pixel apart: 216 + 2*8 = 232 and
        // 137 + 2*8 = 153 are the last heights that still draw the full panel.
        for (win_h, outcome, shown, refused) in [
            (232.0, "PASSED", "ACCURACY:  42%", false),
            (231.0, "PASSED", "ACCURACY:  42%", true),
            (153.0, "FAILED", "The getaway truck was destroyed", false),
            (152.0, "FAILED", "The getaway truck was destroyed", true),
        ] {
            let viewport = Vec2::new(1280.0, win_h);
            let tree = if outcome == "PASSED" {
                crate::ui::mission_passed_tree(95.5, 179_000, 12, 0.42, viewport)
            } else {
                crate::ui::mission_failed_tree(
                    "The getaway truck was destroyed",
                    "TELLER COUNTER",
                    viewport,
                )
            };
            let texts = mission_texts(&tree, viewport);
            let shows_detail = texts.iter().any(|text| text == shown);
            let is_refusal = texts.iter().any(|text| text.contains("SHORT"));
            assert_eq!(
                shows_detail, !refused,
                "at 1280x{win_h} the {outcome} screen should {} show {shown:?}, got {texts:?}",
                if refused { "not" } else { "still" }
            );
            assert_eq!(
                is_refusal, refused,
                "at 1280x{win_h} the {outcome} screen refusal state is wrong: {texts:?}"
            );
        }
    }

    /// The refusal card keeps the outcome and the key that moves the player on,
    /// and drops the detail - that is the whole point of the fallback.
    #[test]
    fn the_mission_refusal_keeps_the_outcome_and_the_continue_key() {
        let tiny = Vec2::new(640.0, 120.0);
        for (name, tree) in mission_surfaces(tiny) {
            let (panel, content) = mission_panel_and_content(&tree, tiny);
            let texts = mission_texts(&tree, tiny);
            // The card wraps its body, so the sentence is read across lines.
            let joined = texts.join(" ");
            let (title, key) = if name == "PASSED" {
                ("MISSION PASSED", "PRESS ENTER")
            } else {
                ("MISSION FAILED", "PRESS R TO RETRY")
            };
            assert!(
                texts.iter().any(|text| text == title),
                "{name} at 120 px must still show {title:?}, got {texts:?}"
            );
            assert!(
                joined.contains(key),
                "{name} at 120 px must still name {key:?}, got {texts:?}"
            );
            assert!(
                joined.contains("SHORT"),
                "{name} at 120 px must be the refusal card, got {texts:?}"
            );
            assert!(
                !joined.contains("ACCURACY")
                    && !joined.contains("CHECKPOINT")
                    && !joined.contains("HAUL"),
                "{name} at 120 px must not try to show the detail, got {texts:?}"
            );
            // Even the refusal card stays inside the window it refuses.
            for rect in content {
                assert!(
                    rect.y >= -0.001 && rect.y + rect.h <= 120.0 + 0.001,
                    "{name} refusal drew {rect:?} outside a 120 px window"
                );
            }
            assert!(
                panel.y >= -0.001 && panel.y + panel.h <= 120.0 + 0.001,
                "{name} refusal panel {panel:?} leaves a 120 px window"
            );
        }
    }

    /// Nothing a mission screen draws leaves the window, at any supported shape,
    /// and nothing leaves the panel either: no silent clip, no overflow.
    #[test]
    fn every_mission_screen_stays_inside_the_window_and_its_panel() {
        for (win_w, win_h) in [
            (1280.0, 720.0),
            (1280.0, 600.0),
            (1280.0, 300.0),
            (1280.0, 232.0),
            (1280.0, 160.0),
            (1280.0, 120.0),
            (1024.0, 768.0),
            (800.0, 600.0),
            (640.0, 480.0),
            (560.0, 420.0),
            (480.0, 480.0),
            (400.0, 400.0),
            (300.0, 300.0),
            (200.0, 200.0),
        ] {
            let viewport = Vec2::new(win_w, win_h);
            for (name, tree) in mission_surfaces(viewport) {
                let (panel, content) = mission_panel_and_content(&tree, viewport);
                assert!(
                    panel.x >= -0.001
                        && panel.y >= -0.001
                        && panel.x + panel.w <= win_w + 0.001
                        && panel.y + panel.h <= win_h + 0.001,
                    "{name}: panel {panel:?} leaves the {win_w}x{win_h} window"
                );
                for rect in content {
                    assert!(
                        rect.x >= -0.001
                            && rect.y >= -0.001
                            && rect.x + rect.w <= win_w + 0.001
                            && rect.y + rect.h <= win_h + 0.001,
                        "{name}: {rect:?} leaves the {win_w}x{win_h} window"
                    );
                    assert!(
                        rect.x + rect.w <= panel.x + panel.w + 0.001
                            && rect.y + rect.h <= panel.y + panel.h + 0.001,
                        "{name}: {rect:?} leaves its panel {panel:?} at {win_w}x{win_h}"
                    );
                }
            }
        }
    }

    /// The failure reason wraps on words, hard-splits a token that cannot fit,
    /// and keeps every character while it does.
    #[test]
    fn the_mission_reason_wraps_and_hard_splits_inside_the_panel() {
        use crate::ui::UiCommand;
        for win_w in [1280.0, 1024.0, 800.0, 640.0, 480.0, 400.0] {
            for reason in [LONG_REASON, TOKEN_REASON] {
                let viewport = Vec2::new(win_w, 720.0);
                let tree = crate::ui::mission_failed_tree(reason, "TELLER COUNTER", viewport);
                let (panel, content) = mission_panel_and_content(&tree, viewport);
                let mut lines = Vec::new();
                for command in tree.layout(viewport) {
                    if let UiCommand::Text {
                        text,
                        position,
                        scale,
                        color,
                    } = command
                    {
                        assert!(
                            position.x + text_width(&text, scale) <= panel.x + panel.w + 0.001,
                            "{win_w} px wide: {text:?} runs past the panel edge {:?}",
                            panel.x + panel.w
                        );
                        // The reason is the only paragraph-coloured run in the tree.
                        if color == [0.90, 0.80, 0.80, 1.0] {
                            lines.push(text);
                        }
                    }
                }
                assert!(
                    lines.len() > 1,
                    "{win_w} px wide: the reason should have wrapped, got {lines:?}"
                );
                let joined: String = lines.iter().flat_map(|line| line.chars()).collect();
                let kept: String = joined.chars().filter(|ch| *ch != ' ').collect();
                let wanted: String = reason.chars().filter(|ch| *ch != ' ').collect();
                assert_eq!(kept, wanted, "{win_w} px wide: the wrap lost characters");
                // Nothing inside the panel may be clipped vertically either.
                for rect in content {
                    assert!(
                        rect.y + rect.h <= panel.y + panel.h + 0.001,
                        "{win_w} px wide: {rect:?} is clipped by the panel bottom {:?}",
                        panel.y + panel.h
                    );
                }
            }
        }
    }

    /// A reason that wraps needs more room, and the panel grows to give it: the
    /// reference height is a design size, not a clip.
    #[test]
    fn a_long_mission_reason_grows_the_panel_instead_of_overflowing() {
        let reference = Vec2::new(1280.0, 720.0);
        let shipped =
            crate::ui::mission_failed_tree("The getaway truck was destroyed", "VAULT", reference);
        let (shipped_panel, _) = mission_panel_and_content(&shipped, reference);
        assert_eq!(
            shipped_panel.h, 168.0,
            "the shipped reason must not move the panel"
        );

        // Four copies of the long reason is what a writer produces by accident;
        // the panel has to grow rather than paint below its own background.
        let essay = [LONG_REASON; 4].join(" ");
        let long = crate::ui::mission_failed_tree(&essay, "VAULT", reference);
        let (long_panel, long_content) = mission_panel_and_content(&long, reference);
        assert!(
            long_panel.h > shipped_panel.h,
            "a wrapped reason needs more height: {:?} vs {:?}",
            long_panel,
            shipped_panel
        );
        let bottom = long_content
            .iter()
            .map(|rect| rect.y + rect.h)
            .fold(long_panel.y, f32::max);
        assert!(
            bottom <= long_panel.y + long_panel.h + 0.001,
            "the grown panel {long_panel:?} still clips its content at {bottom}"
        );
        // It grows downwards from a centred origin, so it still does not leave
        // the window it grew inside.
        assert!(
            long_panel.y >= 0.0 && long_panel.y + long_panel.h <= reference.y,
            "the grown panel {long_panel:?} leaves the window"
        );
    }

    /// The panel keeps the reference rectangle at the development size and
    /// otherwise shrinks into the window instead of hanging off an edge.
    #[test]
    fn pause_panel_rect_keeps_the_reference_geometry_and_never_leaves_the_window() {
        // Exact equality: 1280x720 is where the menu has always been drawn, and
        // moving it there would be the same regression class as the status
        // line's anchor.
        assert_eq!(
            pause_panel_rect(Vec2::new(1280.0, 720.0)),
            Rect::new(320.0, 130.0, 640.0, 460.0)
        );

        for (win_w, win_h) in [
            (1280.0, 720.0),
            (1280.0, 600.0),
            (1280.0, 520.0),
            (1280.0, 480.0),
            (1280.0, 360.0),
            (1280.0, 200.0),
            (640.0, 480.0),
        ] {
            let panel = pause_panel_rect(Vec2::new(win_w, win_h));
            assert!(
                panel.x >= 0.0 && panel.y >= 0.0,
                "the pause panel starts outside the window on {win_w}x{win_h} ({panel:?})"
            );
            assert!(
                panel.x + panel.w <= win_w + 0.001 && panel.y + panel.h <= win_h + 0.001,
                "the pause panel runs off the window on {win_w}x{win_h} ({panel:?})"
            );
            assert!(
                panel.w <= PAUSE_PANEL_W + 0.001 && panel.h <= PAUSE_PANEL_H + 0.001,
                "the pause panel was inflated past its reference size on {win_w}x{win_h} ({panel:?})"
            );
        }
        // Degenerate and non-finite viewports collapse instead of going negative.
        assert_eq!(pause_panel_rect(Vec2::ZERO), Rect::new(0.0, 0.0, 0.0, 0.0));
        assert_eq!(
            pause_panel_rect(Vec2::new(f32::NAN, f32::INFINITY)),
            Rect::new(0.0, 0.0, 0.0, 0.0)
        );
    }

    /// The reference layout is a contract, not a by-product of the centring
    /// arithmetic: every row and both framed labels must stay exactly where the
    /// player has always seen them.
    #[test]
    fn the_pause_menu_does_not_move_at_the_development_size() {
        use crate::ui::UiCommand;
        let viewport = Vec2::new(1280.0, 720.0);
        let mut menu = crate::menu::PauseMenu::new(0.8, true, 1.0);
        menu.open = true;
        let tree = menu.model(true).tree(viewport);

        assert_eq!(
            tree.interactive_rects(viewport),
            vec![
                Rect::new(344.0, 219.9, 592.0, 11.2),
                Rect::new(344.0, 241.099_99, 592.0, 11.2),
                Rect::new(344.0, 262.3, 592.0, 11.2),
                Rect::new(344.0, 283.5, 592.0, 11.2),
                Rect::new(344.0, 304.7, 592.0, 11.2),
                Rect::new(344.0, 325.900_02, 592.0, 11.2),
            ],
            "the six pause rows moved at the development size"
        );

        let framed: Vec<(String, Vec2)> = tree
            .layout(viewport)
            .into_iter()
            .filter_map(|command| match command {
                UiCommand::Text {
                    text, position, ..
                } if text == "PAUSED" || text.starts_with("UP/DOWN SELECT") => {
                    Some((text, position))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            framed,
            vec![
                ("PAUSED".to_string(), Vec2::new(344.0, 154.0)),
                (
                    "UP/DOWN SELECT   LEFT/RIGHT ADJUST   ENTER CONFIRM   TAB SETTINGS   ESC RESUME"
                        .to_string(),
                    Vec2::new(344.0, 371.100_04)
                ),
            ],
            "the pause title or footer moved at the development size"
        );
    }

    /// Every supported window height shows the whole pause surface, and every
    /// height below the contract scrolls a whole-item window - never a clipped
    /// menu. Every row the window emits stays inside the window and the panel,
    /// the selected row stays visible, and no item is cut in half.
    ///
    /// Widths are swept as well: the panel clamps its own width and the key-hint
    /// line shrinks to fit, so a narrow window must not push text out of the
    /// panel either.
    #[test]
    fn every_pause_screen_stays_inside_the_window_at_every_tested_height() {
        // Heights the lead's brief names, plus the minimum the contract admits.
        for win_h in [720.0, 600.0, 520.0, 480.0, 440.0, PAUSE_MIN_VIEWPORT_H] {
            for win_w in [1280.0, 1024.0, 800.0, 640.0, 560.0, 480.0, 400.0] {
                let viewport = Vec2::new(win_w, win_h);
                assert_eq!(pause_menu_fit(viewport), PauseFit::Fits);
                let panel = pause_panel_rect(viewport);
                for (name, tree) in pause_surfaces(viewport) {
                    for rect in command_bounds(&tree, viewport) {
                        assert!(
                            rect.x >= -0.001
                                && rect.y >= -0.001
                                && rect.x + rect.w <= viewport.x + 0.001
                                && rect.y + rect.h <= viewport.y + 0.001,
                            "{name} draws {rect:?} outside a {win_w}x{win_h} window"
                        );
                        assert!(
                            rect.x + rect.w <= panel.x + panel.w + 0.001,
                            "{name} draws {rect:?} past the right edge of its panel \
                             ({panel:?}) on a {win_w}x{win_h} window"
                        );
                    }
                    for rect in tree.interactive_rects(viewport) {
                        assert!(
                            rect.y >= -0.001 && rect.y + rect.h <= viewport.y + 0.001,
                            "{name} puts a row at {rect:?} outside a {win_w}x{win_h} window"
                        );
                    }
                }
            }
        }

        for (win_w, win_h) in [
            (1280.0, 420.0),
            (1280.0, 360.0),
            (1280.0, 200.0),
            (500.0, 400.0),
            (480.0, 360.0),
            (320.0, 200.0),
            (200.0, 200.0),
        ] {
            let viewport = Vec2::new(win_w, win_h);
            assert_eq!(
                pause_menu_fit(viewport),
                PauseFit::TooSmall,
                "{win_w}x{win_h} is below the {PAUSE_MIN_VIEWPORT_H} px contract"
            );
            let panel = pause_panel_rect(viewport);
            for (name, tree) in pause_surfaces(viewport) {
                for rect in command_bounds(&tree, viewport) {
                    assert!(
                        rect.x >= -0.001
                            && rect.y >= -0.001
                            && rect.x + rect.w <= viewport.x + 0.001
                            && rect.y + rect.h <= viewport.y + 0.001,
                        "{name} draws {rect:?}, outside a {win_w}x{win_h} window"
                    );
                    // The whole surface is inside the panel as well: the panel
                    // is inset from the window, so this catches an item that is
                    // only half emitted at the scroll window's bottom edge.
                    assert!(
                        rect.x >= panel.x - 0.001
                            && rect.y >= panel.y - 0.001
                            && rect.x + rect.w <= panel.x + panel.w + 0.001
                            && rect.y + rect.h <= panel.y + panel.h + 0.001,
                        "{name} draws {rect:?} outside its panel {panel:?} on a {win_w}x{win_h} window"
                    );
                }
                assert_scrolled_pause_surface(name, &tree, viewport, panel);
            }

            // The window exists to keep the selection reachable: select every
            // row of every surface in turn and require it to stay visible.
            let mut menu = crate::menu::PauseMenu::new(0.8, true, 1.0);
            menu.open = true;
            for selected in 0..crate::menu::MENU_ITEMS.len() {
                menu.selected = selected;
                let tree = menu.model(true).tree(viewport);
                assert_scrolled_pause_surface("MENU", &tree, viewport, panel);
            }
            for page in ["AUDIO", "VIDEO", "INPUT", "GAME"] {
                menu.handle(crate::menu::MenuKeys {
                    tab: true,
                    ..Default::default()
                });
                menu.handle(crate::menu::MenuKeys::default());
                let rows = menu.settings().row_count();
                assert!(rows > 0, "{page} has no rows to keep visible");
                for selected in 0..rows {
                    menu.set_selected(selected);
                    let tree = menu.model(true).tree(viewport);
                    assert_scrolled_pause_surface(page, &tree, viewport, panel);
                }
            }
        }
    }

    /// [`PAUSE_CONTENT_H`] is measured, not guessed: this pin re-measures the
    /// shipped trees and fails when a page grows, so the minimum window height
    /// cannot quietly become too small.
    #[test]
    fn the_pause_content_contract_covers_the_tallest_page() {
        let viewport = Vec2::new(1280.0, 720.0);
        let panel = pause_panel_rect(viewport);
        let mut tallest = 0.0f32;
        let mut which = "";
        for (name, tree) in pause_surfaces(viewport) {
            // The panel itself is a command; the content is what it holds.
            let bottom = command_bounds(&tree, viewport)
                .iter()
                .filter(|rect| **rect != panel)
                .fold(0.0f32, |acc, rect| acc.max(rect.y + rect.h));
            let content = bottom - panel.y;
            if content > tallest {
                tallest = content;
                which = name;
            }
        }
        assert_eq!(
            which, "AUDIO",
            "the AUDIO page is the tallest pause surface (tallest {tallest})"
        );
        assert!(
            (tallest - PAUSE_CONTENT_H).abs() <= 1.0,
            "{which} now needs {tallest} px of panel: update PAUSE_CONTENT_H and PAUSE_MIN_VIEWPORT_H"
        );
        // And the contract really does admit that page at the smallest height.
        assert!(
            tallest + 2.0 * PAUSE_PANEL_MARGIN <= PAUSE_MIN_VIEWPORT_H + 0.001,
            "{which} needs {tallest} px of panel, which does not fit a {PAUSE_MIN_VIEWPORT_H} px window"
        );
    }

    /// A subtitle follows its line: a Show paints it (speaker prefixed) and
    /// only its own Hide clears it. Starting a new line emits the old Hide
    /// after the new Show, so a stale hide must be ignored.
    #[test]
    fn a_subtitle_shows_its_line_and_ignores_a_stale_hide() {
        let mut subtitle = Subtitle::default();
        assert_eq!(subtitle.text(), None);

        subtitle.apply(SubtitleEvent::Show {
            line: 7,
            speaker: Some("BRAD".to_string()),
            text: "Get in the car.".to_string(),
        });
        assert_eq!(subtitle.text(), Some("BRAD: Get in the car."));

        // A hide for a preempted line must not clear the replacement.
        subtitle.apply(SubtitleEvent::Hide { line: 6 });
        assert_eq!(subtitle.text(), Some("BRAD: Get in the car."));

        // The line's own hide clears it, and a repeated hide stays empty.
        subtitle.apply(SubtitleEvent::Hide { line: 7 });
        assert_eq!(subtitle.text(), None);
        subtitle.apply(SubtitleEvent::Hide { line: 7 });
        assert_eq!(subtitle.text(), None);
    }
}
