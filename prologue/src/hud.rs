//! Bitmap 5x7 font and the mission HUD overlay.
//!
//! All drawing happens inside an orthographic 2D projection set up by
//! [`crate::render::begin_2d`]. Nothing here allocates per frame except the
//! formatted `String`s, which are reused.

// These are thin wrappers over OpenGL entry points: every one requires a
// current GL context. That single contract is documented here instead of on
// each function.
#![allow(clippy::missing_safety_doc)]

use ow_math::Mat4;
use ow_platform::gl;

use crate::render::{begin_2d, end_2d};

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
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_QUADS);
    gl::glVertex2f(x, y);
    gl::glVertex2f(x + w, y);
    gl::glVertex2f(x + w, y + h);
    gl::glVertex2f(x, y + h);
    gl::glEnd();
}

pub unsafe fn rect_outline(x: f32, y: f32, w: f32, h: f32, line_w: f32, color: [f32; 4]) {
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
    gl::glLineWidth(w);
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_LINES);
    gl::glVertex2f(x0, y0);
    gl::glVertex2f(x1, y1);
    gl::glEnd();
}

pub unsafe fn circle(cx: f32, cy: f32, r: f32, segments: usize, color: [f32; 4]) {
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

pub unsafe fn char_at(c: char, x: f32, y: f32, scale: f32, color: [f32; 4]) {
    let g = glyph(c);
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_QUADS);
    for (col, &bits) in g.iter().enumerate() {
        for row in 0..7i32 {
            if bits & (1 << row) != 0 {
                let px = x + col as f32 * scale;
                let py = y + row as f32 * scale;
                gl::glVertex2f(px, py);
                gl::glVertex2f(px + scale, py);
                gl::glVertex2f(px + scale, py + scale);
                gl::glVertex2f(px, py + scale);
            }
        }
    }
    gl::glEnd();
}

pub unsafe fn text(s: &str, x: f32, y: f32, scale: f32, color: [f32; 4]) {
    let mut cx = x;
    for c in s.chars() {
        char_at(c, cx, y, scale, color);
        cx += CHAR_W * scale;
    }
}

pub unsafe fn text_shadow(s: &str, x: f32, y: f32, scale: f32, color: [f32; 4]) {
    text(s, x + scale, y + scale, scale, [0.0, 0.0, 0.0, color[3] * 0.85]);
    text(s, x, y, scale, color);
}

pub fn text_width(s: &str, scale: f32) -> f32 {
    s.chars().count() as f32 * CHAR_W * scale
}

pub unsafe fn text_centered(s: &str, cx: f32, y: f32, scale: f32, color: [f32; 4]) {
    text_shadow(s, cx - text_width(s, scale) * 0.5, y, scale, color);
}

pub fn format_money(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + 4);
    let len = s.len();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn format_time(secs: f32) -> String {
    let total = secs.max(0.0) as u32;
    format!("{:02}:{:02}", total / 60, total % 60)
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
    /// Compass heading in degrees (0 = north / -Z).
    pub heading_deg: f32,
    /// Blips as (x, z) world positions relative to the player, plus player yaw.
    pub player_yaw: f32,
    pub blips: &'a [(f32, f32, u8)],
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
}

pub unsafe fn draw(h: &HudState) {
    // Retained-mode panels: objective, money/police, health and weapon.
    let panels = crate::ui::HudPanels {
        objective: h.objective.to_string(),
        objective_sub: h.objective_sub.map(str::to_string),
        money: h.money,
        money_required: h.money_required,
        health: h.health,
        max_health: h.max_health,
        weapon: h.weapon.to_string(),
        ammo: h.ammo,
        magazine: h.magazine,
        wanted: h.wanted,
        cops_remaining: h.cops_remaining,
    };
    let viewport = ow_math::Vec2::new(h.win_w, h.win_h);
    // Rebuild the widget trees only when the data or viewport changed, and
    // lay them out into the same command buffer every frame.
    RETAINED_HUD.with(|cell| {
        let mut cell = cell.borrow_mut();
        let (cache, commands) = &mut *cell;
        let trees = cache.trees(&panels, viewport);
        crate::ui::layout_trees_into(trees, viewport, commands);
        crate::ui::draw_commands(commands, viewport);
    });

    // Specialised immediate-mode overlays that are not panels.
    begin_2d(h.win_w, h.win_h);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);

    draw_crosshair(h);
    if h.in_vehicle {
        draw_speedo(h);
    }
    draw_minimap(h);
    draw_subtitle(h);
    draw_prompt(h);
    draw_status(h);

    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    end_2d();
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
    let gap = 5.0 + h.crosshair_spread * 16.0;
    let len = 8.0;
    let col = [1.0, 1.0, 1.0, 0.85];
    line(cx - gap - len, cy, cx - gap, cy, 1.6, col);
    line(cx + gap, cy, cx + gap + len, cy, 1.6, col);
    line(cx, cy - gap - len, cx, cy - gap, 1.6, col);
    line(cx, cy + gap, cx, cy + gap + len, 1.6, col);
    rect(cx - 1.0, cy - 1.0, 2.0, 2.0, [1.0, 0.85, 0.4, 0.9]);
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
    let ammo = format!("{} / {}", h.magazine, h.ammo);
    text_shadow(&ammo, x, y + 22.0, 1.6, if h.magazine == 0 { RED } else { GOLD });
}

unsafe fn draw_money(h: &HudState) {
    let x = h.win_w - 240.0;
    let y = 46.0;
    rect(x - 10.0, y - 10.0, 210.0, 44.0, PANEL);
    text_shadow("HAUL", x, y, 1.0, DIM);
    let m = format!("${}", format_money(h.money));
    let col = if h.money >= h.money_required { GOLD } else { WHITE };
    text_shadow(&m, x, y + 15.0, 1.7, col);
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
        let s = format!("HOSTILES: {}", h.cops_remaining);
        text_shadow(&s, x, y + 28.0, 1.1, RED);
    }
}

unsafe fn draw_star(cx: f32, cy: f32, s: f32, color: [f32; 4]) {
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_QUADS);
    for i in 0..=5 {
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / 5.0;
        let (x0, y0) = (cx + a.cos() * s * 7.0, cy + a.sin() * s * 7.0);
        let b = a + std::f32::consts::TAU / 10.0;
        let (x1, y1) = (cx + b.cos() * s * 3.0, cy + b.sin() * s * 3.0);
        gl::glVertex2f(cx, cy);
        gl::glVertex2f(x0, y0);
        gl::glVertex2f(x1, y1);
        gl::glVertex2f(x1, y1);
    }
    gl::glEnd();
}

unsafe fn draw_speedo(h: &HudState) {
    let cx = h.win_w - 130.0;
    let cy = h.win_h - 160.0;
    rect(cx - 96.0, cy - 62.0, 192.0, 124.0, PANEL);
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
    let speed = format!("{}", h.speed_kmh.round() as u32);
    text_centered(&speed, cx, cy - 12.0, 2.2, WHITE);
    text_centered("KM/H", cx, cy - 28.0, 1.0, DIM);
}

unsafe fn draw_minimap(h: &HudState) {
    let cx = 104.0;
    let cy = h.win_h - 104.0;
    let r = 78.0;
    circle(cx, cy, r + 4.0, 40, [0.03, 0.03, 0.04, 0.72]);
    circle(cx, cy, r, 40, [0.10, 0.13, 0.12, 0.80]);
    ring(cx, cy, r - 2.0, r + 2.0, 0.0, 360.0, 48, [0.62, 0.62, 0.66, 0.85]);

    let scale = 0.85f32; // pixels per metre
    let yaw = h.player_yaw;
    let (sy, cyv) = (yaw.sin(), yaw.cos());

    // The road corridor runs along -Z: draw it as a rotated strip.
    let road_w = 12.0 * scale;
    let road_len = 240.0 * scale;
    gl::glColor4f(0.20, 0.20, 0.22, 0.85);
    gl::glBegin(gl::GL_QUADS);
    for corner in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let lx = corner.0 * road_w;
        let lz = corner.1 * road_len * 0.5 + road_len * 0.5;
        // rotate world -> screen relative to player facing
        let wx = -lz;
        let wz = lx;
        let rx = wx * cyv - wz * sy;
        let rz = wx * sy + wz * cyv;
        gl::glVertex2f(cx + rx * 0.5, cy + rz * 0.5);
    }
    gl::glEnd();

    // Facing cone
    wedge(cx, cy, 26.0, -yaw.to_degrees() - 118.0, 56.0, 12, [0.95, 0.95, 0.98, 0.16]);

    // Blips
    for (bx, bz, kind) in h.blips {
        let rx = bx - h.win_w * 0.0 - 0.0;
        let _ = rx;
        // world offset relative to the player, rotated into screen space
        let dx = bx * cyv - bz * sy;
        let dz = bx * sy + bz * cyv;
        let px = cx + dx * scale;
        let py = cy + dz * scale;
        if (px - cx).hypot(py - cy) > r - 6.0 {
            continue;
        }
        let col = match kind {
            0 => [0.95, 0.82, 0.30, 1.0],  // objective
            1 => [0.35, 0.62, 0.96, 1.0],  // police
            2 => [0.45, 0.85, 0.45, 1.0],  // ally
            _ => [0.90, 0.30, 0.28, 1.0],  // enemy
        };
        circle(px, py, 4.0, 10, col);
        circle(px, py, 2.0, 8, [0.05, 0.05, 0.06, 0.9]);
    }

    // Player arrow
    wedge(cx, cy, 9.0, -yaw.to_degrees() - 118.0, 56.0, 10, [1.0, 1.0, 1.0, 0.95]);

    // Compass letter
    let dir = match h.heading_deg {
        d if !(45.0..315.0).contains(&d) => "N",
        d if d < 135.0 => "E",
        d if d < 225.0 => "S",
        _ => "W",
    };
    text_centered(dir, cx, cy - r - 16.0, 1.2, WHITE);
}

unsafe fn draw_subtitle(h: &HudState) {
    let Some(sub) = h.subtitle else { return };
    if sub.is_empty() {
        return;
    }
    let scale = 1.6;
    let w = text_width(sub, scale);
    let x = h.win_w * 0.5 - w * 0.5;
    let y = h.win_h - 132.0;
    rect(x - 14.0, y - 8.0, w + 28.0, 26.0, [0.0, 0.0, 0.0, 0.55]);
    text_shadow(sub, x, y, scale, WHITE);
}

unsafe fn draw_prompt(h: &HudState) {
    let Some(p) = h.interact_prompt else { return };
    let scale = 1.5;
    let w = text_width(p, scale);
    let x = h.win_w * 0.5 - w * 0.5;
    let y = h.win_h * 0.5 + 62.0;
    rect(x - 14.0, y - 8.0, w + 28.0, 26.0, [0.0, 0.0, 0.0, 0.62]);
    rect_outline(x - 14.0, y - 8.0, w + 28.0, 26.0, 1.2, GOLD);
    text_shadow(p, x, y, scale, GOLD);
}

unsafe fn draw_status(h: &HudState) {
    let s = format!("{:.0} FPS   {}", h.fps, format_time(h.elapsed));
    text_shadow(&s, h.win_w - 168.0, 16.0, 1.0, [0.60, 0.62, 0.66, 0.9]);
}

// ---------------------------------------------------------------------------
// Full-screen states
// ---------------------------------------------------------------------------

pub unsafe fn draw_mission_passed(win_w: f32, win_h: f32, elapsed: f32, cash: u32, kills: u32, accuracy: f32) {
    let viewport = ow_math::Vec2::new(win_w, win_h);
    let tree = crate::ui::mission_passed_tree(elapsed, cash, kills, accuracy, viewport);
    crate::ui::draw_trees(&[tree], viewport);
}

pub unsafe fn draw_mission_failed(win_w: f32, win_h: f32, reason: &str, checkpoint_name: &str) {
    let viewport = ow_math::Vec2::new(win_w, win_h);
    let tree = crate::ui::mission_failed_tree(reason, checkpoint_name, viewport);
    crate::ui::draw_trees(&[tree], viewport);
}

pub unsafe fn draw_letterbox(win_w: f32, win_h: f32, frac: f32, color: [f32; 4]) {
    if frac <= 0.001 {
        return;
    }
    let h = win_h * frac * 0.5;
    begin_2d(win_w, win_h);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
    rect(0.0, 0.0, win_w, h, color);
    rect(0.0, win_h - h, win_w, h, color);
    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    end_2d();
}

pub unsafe fn draw_fade(win_w: f32, win_h: f32, alpha: f32) {
    if alpha <= 0.002 {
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

pub unsafe fn draw_pause_menu(win_w: f32, win_h: f32, view: &PauseMenuView) {
    use crate::menu::{MenuItem, MENU_ITEMS};

    begin_2d(win_w, win_h);
    gl::glDisable(gl::GL_DEPTH_TEST);
    gl::glEnable(gl::GL_BLEND);
    gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);

    rect(0.0, 0.0, win_w, win_h, [0.0, 0.0, 0.0, 0.52]);

    let panel_w = 640.0;
    let panel_h = 460.0;
    let x = (win_w - panel_w) * 0.5;
    let y = (win_h - panel_h) * 0.5;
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

        let value = match item {
            MenuItem::MasterVolume => {
                if view.muted {
                    "MUTED".to_string()
                } else {
                    format!("{:.0}%", view.volume * 100.0)
                }
            }
            MenuItem::Mute => {
                if view.muted {
                    "OFF".to_string()
                } else {
                    "ON".to_string()
                }
            }
            MenuItem::Sensitivity => format!("{:.2}X", view.sensitivity),
            MenuItem::Restart => {
                if view.restart_enabled {
                    String::new()
                } else {
                    "UNAVAILABLE".to_string()
                }
            }
            _ => String::new(),
        };
        if !value.is_empty() {
            let vw = text_width(&value, 1.3);
            text(
                &value,
                x + panel_w - 36.0 - vw,
                row_y + 2.0,
                1.3,
                if selected { GOLD } else { DIM },
            );
        }
        row_y += 44.0;
    }

    text(view.footer, x + 30.0, y + panel_h - 30.0, 1.0, DIM);

    gl::glDisable(gl::GL_BLEND);
    gl::glEnable(gl::GL_DEPTH_TEST);
    end_2d();
}

/// Draws the engine logo / title card used by `--splash`.
pub unsafe fn draw_title_card(win_w: f32, win_h: f32) {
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
}
