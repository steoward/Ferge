//! Bitmap 5x7 font and the mission HUD overlay.
//!
//! All drawing happens inside an orthographic 2D projection set up by
//! [`crate::render::begin_2d`]. Nothing here allocates per frame except the
//! formatted `String`s, which are reused.

// These are thin wrappers over OpenGL entry points: every one requires a
// current GL context. That single contract is documented here instead of on
// each function.
#![allow(clippy::missing_safety_doc)]

use ow_math::{Mat4, Vec2};
use ow_platform::gl;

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
// HUD widget state
// ---------------------------------------------------------------------------
//
// Every widget is a plain value with pure layout/state functions, so timing,
// clamping and geometry are testable without a GL context. The `draw_*`
// functions further down only rasterise what these describe.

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
    /// The band never covers more than this share of the shorter side.
    pub const MAX_BAND_SHARE: f32 = 0.35;
    /// Peak alpha of the red edge.
    pub const PEAK_ALPHA: f32 = 0.45;

    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `amount` to the current intensity, clamped to 0..=1. Non-finite
    /// amounts are ignored. Returns the new intensity.
    pub fn kick(&mut self, amount: f32) -> f32 {
        let amount = if amount.is_finite() {
            amount.max(0.0)
        } else {
            0.0
        };
        self.intensity = (self.intensity + amount).clamp(0.0, 1.0);
        self.intensity
    }

    /// Raises the intensity to at least `amount` (a live damage value can
    /// drive the vignette without re-kicking it every frame).
    pub fn raise_to(&mut self, amount: f32) -> f32 {
        if amount.is_finite() {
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
    pub fn band_width(&self, viewport: Vec2) -> f32 {
        let short = viewport.x.min(viewport.y).max(0.0);
        (short * Self::BAND_SHARE * self.alpha()).clamp(0.0, short * Self::MAX_BAND_SHARE)
    }

    /// Four edge bands (top, bottom, left, right) at the full band width.
    pub fn bands(&self, viewport: Vec2) -> [Rect; 4] {
        self.bands_at(viewport, 1.0)
    }

    /// Edge bands scaled by `scale` (used for the soft inner falloff).
    pub fn bands_at(&self, viewport: Vec2, scale: f32) -> [Rect; 4] {
        let w = self.band_width(viewport) * scale.max(0.0);
        let vw = viewport.x.max(0.0);
        let vh = viewport.y.max(0.0);
        [
            Rect::new(0.0, 0.0, vw, w),
            Rect::new(0.0, vh - w, vw, w),
            Rect::new(0.0, 0.0, w, vh),
            Rect::new(vw - w, 0.0, w, vh),
        ]
    }
}

/// Feeds health changes into a [`DamageVignette`].
///
/// Every health drop kicks the vignette proportionally to the damage taken;
/// healing and respawns never do.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DamageWatcher {
    last_health: Option<f32>,
    pub vignette: DamageVignette,
}

impl DamageWatcher {
    /// Health lost for a full-intensity flash.
    pub const FULL_FLASH_DAMAGE: f32 = 20.0;
    /// Smallest kick for any nonzero damage.
    pub const MIN_KICK: f32 = 0.2;

    pub fn new() -> Self {
        Self::default()
    }

    /// Observes `health`, advances the fade by `dt` and returns the vignette
    /// intensity after the update.
    pub fn observe(&mut self, health: f32, dt: f32) -> f32 {
        if !health.is_finite() {
            return self.vignette.update(dt);
        }
        if let Some(previous) = self.last_health {
            let lost = previous - health;
            if lost > 0.0 {
                self.vignette
                    .kick((lost / Self::FULL_FLASH_DAMAGE).clamp(Self::MIN_KICK, 1.0));
            }
        }
        self.last_health = Some(health);
        self.vignette.update(dt)
    }

    /// Forgets the last health sample (checkpoint restarts, new mission).
    pub fn reset(&mut self) {
        self.last_health = None;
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

    pub fn alpha(&self) -> f32 {
        (1.0 - self.age / Self::LIFETIME).clamp(0.0, 1.0)
    }

    pub fn is_alive(&self) -> bool {
        self.age < Self::LIFETIME
    }

    /// Diagonal tick length; headshots get a longer, wider mark.
    pub fn tick_len(&self) -> f32 {
        if self.headshot {
            10.0
        } else {
            7.0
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

    pub fn iter(&self) -> impl Iterator<Item = &HitMarker> {
        self.slots.iter().flatten()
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
pub fn hit_marker_segments(cx: f32, cy: f32, gap: f32, len: f32) -> [Segment; 4] {
    let gap = gap.max(0.0);
    let len = len.max(0.0);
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
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WantedStars {
    last_level: Option<f32>,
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
    /// Fraction of a level needed before the next star shows as half full.
    pub const HALF_FILL_THRESHOLD: f32 = 0.5;

    pub fn new() -> Self {
        Self::default()
    }

    /// Fill of star `index` for a fractional `level`.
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

    /// Feeds the current level: a change restarts the pulse, then the pulse
    /// decays by `dt`. Returns the pulse 0..=1.
    pub fn observe(&mut self, level: f32, dt: f32) -> f32 {
        let level = sanitize_wanted(level);
        let changed = match self.last_level {
            Some(previous) => (previous - level).abs() > 1e-4,
            None => level > 0.0,
        };
        if changed {
            self.pulse = 1.0;
        }
        self.last_level = Some(level);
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

    /// Scale multiplier for a star: filled stars pulse, empty ones do not.
    pub fn star_scale(&self, fill: f32) -> f32 {
        if fill > 0.0 {
            1.0 + self.pulse * Self::PULSE_SCALE
        } else {
            1.0
        }
    }

    /// Top-right row origin for `viewport`, clamped onto the screen.
    pub fn origin_for_viewport(viewport: Vec2) -> Vec2 {
        Vec2::new(
            (viewport.x - 18.0 - 5.0 * Self::STAR_SPACING).max(8.0),
            96.0,
        )
    }

    /// Lays the five stars out from `origin`.
    pub fn layout(&self, origin: Vec2, level: f32) -> [StarSlot; Self::COUNT as usize] {
        std::array::from_fn(|index| {
            let index = index as u32;
            let fill = Self::star_fill(level, index);
            StarSlot {
                center: Vec2::new(
                    origin.x + 8.0 + index as f32 * Self::STAR_SPACING,
                    origin.y + 12.0,
                ),
                fill,
                scale: Self::BASE_SCALE * self.star_scale(fill),
            }
        })
    }
}

fn sanitize_wanted(level: f32) -> f32 {
    if level.is_finite() {
        level.clamp(0.0, WantedStars::COUNT as f32)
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

    /// Bottom-left placement for `viewport`.
    pub fn for_viewport(viewport: Vec2) -> Self {
        Self {
            center: Vec2::new(
                Self::MARGIN + Self::RADIUS,
                viewport.y - Self::MARGIN - Self::RADIUS,
            ),
            radius: Self::RADIUS,
        }
    }

    /// Rotates a world-space offset into the player-relative screen frame.
    ///
    /// Matches the legacy blip transform: `x' = dx*cos - dz*sin`,
    /// `y' = dx*sin + dz*cos`, so yaw 0 keeps world north (-Z) up.
    pub fn project_offset(&self, world: Vec2, player: Vec2, yaw: f32, scale: f32) -> Vec2 {
        let dx = world.x - player.x;
        let dz = world.y - player.y;
        let (sin, cos) = yaw.sin_cos();
        Vec2::new((dx * cos - dz * sin) * scale, (dx * sin + dz * cos) * scale)
    }

    /// Clamps a screen offset onto the map disc, keeping its bearing.
    /// Returns the absolute point and whether it was clamped.
    pub fn clamp_to_disc(&self, offset: Vec2, inset: f32) -> (Vec2, bool) {
        let limit = (self.radius - inset.max(0.0)).max(0.0);
        let length = offset.length();
        if length <= limit || length <= f32::EPSILON {
            (self.center + offset, false)
        } else {
            (self.center + offset * (limit / length), true)
        }
    }

    /// Mission marker for an absolute world position: on the disc when in
    /// range, pinned to the rim (same bearing) when out of it.
    pub fn blip(&self, world: Vec2, player: Vec2, yaw: f32, scale: f32) -> (Vec2, bool) {
        let offset = self.project_offset(world, player, yaw, scale);
        self.clamp_to_disc(offset, Self::RIM_INSET)
    }

    /// North (world -Z) marker on the rim, rotated with the player.
    pub fn north(&self, yaw: f32) -> Vec2 {
        let offset = self.project_offset(Vec2::new(0.0, -1.0), Vec2::ZERO, yaw, 1.0)
            * (self.radius - Self::RIM_INSET);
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
    /// Arc of `fraction` starting at the top (90 degrees) and sweeping
    /// clockwise.
    pub fn from_top(cx: f32, cy: f32, r_in: f32, r_out: f32, fraction: f32) -> Self {
        let fraction = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            cx,
            cy,
            r_in: r_in.max(0.0),
            r_out: r_out.max(0.0),
            start_deg: 90.0,
            sweep_deg: -360.0 * fraction,
        }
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
    /// Reload progress 0..=1 while reloading, `None` otherwise.
    pub reload: Option<f32>,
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

    /// Attaches a clamped reload progress.
    pub fn reloading(mut self, progress: f32) -> Self {
        self.reload = Some(if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        });
        self
    }

    pub fn is_reloading(&self) -> bool {
        self.reload.is_some()
    }

    pub fn magazine_fraction(&self) -> f32 {
        if self.capacity == 0 {
            0.0
        } else {
            (self.magazine as f32 / self.capacity as f32).clamp(0.0, 1.0)
        }
    }

    pub fn text(&self) -> String {
        format!("{} / {}", self.magazine, self.reserve)
    }

    /// Magazine ring, always available.
    pub fn magazine_arc(&self, cx: f32, cy: f32, r_in: f32, r_out: f32) -> RingArc {
        RingArc::from_top(cx, cy, r_in, r_out, self.magazine_fraction())
    }

    /// Reload ring, only while a reload is in progress.
    pub fn reload_arc(&self, cx: f32, cy: f32, r_in: f32, r_out: f32) -> Option<RingArc> {
        self.reload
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
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmmoLayout {
    pub text: Vec2,
    pub bar: Rect,
    pub ring_center: Vec2,
    pub ring_in: f32,
    pub ring_out: f32,
}

impl AmmoLayout {
    pub const MARGIN: f32 = 18.0;

    pub fn for_viewport(viewport: Vec2) -> Self {
        let x = (viewport.x - 240.0).max(8.0);
        let bar_y = (viewport.y - 94.0).max(8.0);
        let bar_w = 180.0_f32.min((viewport.x - x - 8.0).max(0.0));
        Self {
            text: Vec2::new(x, (bar_y - 18.0).max(8.0)),
            bar: Rect::new(x, bar_y, bar_w, 6.0),
            ring_center: Vec2::new((viewport.x - 40.0).max(8.0), bar_y + 3.0),
            ring_in: 10.0,
            ring_out: 14.0,
        }
    }
}

/// Optional HUD inputs the retained app state does not carry.
///
/// [`draw`] uses a fresh default (no hit markers, no ammo gauge); the app can
/// keep one of these across frames and pass it to [`draw_with_extras`] to feed
/// damage, fractional wanted levels, hit markers and reload progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudExtras {
    /// Recent damage 0..=1 (raises the health-drop vignette).
    pub damage: f32,
    /// Fractional wanted level for half stars; `None` uses [`HudState::wanted`].
    pub wanted_exact: Option<f32>,
    /// Ammo/reload readout; `None` draws nothing extra.
    pub ammo: Option<AmmoGauge>,
    /// Recent hits, aged by `dt` on every draw.
    pub hits: HitMarkers,
    /// Fixed step for HUD animations; non-positive values fall back to
    /// [`crate::FIXED_DT`].
    pub dt: f32,
}

impl Default for HudExtras {
    fn default() -> Self {
        Self {
            damage: 0.0,
            wanted_exact: None,
            ammo: None,
            hits: HitMarkers::default(),
            dt: crate::FIXED_DT,
        }
    }
}

impl HudExtras {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sanitised frame step.
    pub fn dt(&self) -> f32 {
        if self.dt.is_finite() && self.dt > 0.0 {
            self.dt
        } else {
            crate::FIXED_DT
        }
    }
}

/// Animation state that must survive between immediate-mode HUD frames.
#[derive(Default)]
struct HudAnimations {
    damage: DamageWatcher,
    wanted: WantedStars,
}

thread_local! {
    static HUD_ANIM: std::cell::RefCell<HudAnimations> =
        std::cell::RefCell::new(HudAnimations::default());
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
    let mut extras = HudExtras::default();
    draw_with_extras(h, &mut extras);
}

/// Draws the HUD, feeding the optional widgets from `extras`.
///
/// The retained panels and their cache are unchanged; every new widget is
/// immediate-mode and laid out from the pure helpers above. `extras` is
/// mutable so hit markers age and the caller can keep the state across frames.
pub unsafe fn draw_with_extras(h: &HudState, extras: &mut HudExtras) {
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

    let dt = extras.dt();
    extras.hits.update(dt);
    let (vignette, stars) = HUD_ANIM.with(|cell| {
        let mut anim = cell.borrow_mut();
        anim.damage.vignette.raise_to(extras.damage);
        anim.damage.observe(h.health, dt);
        anim.wanted
            .observe(extras.wanted_exact.unwrap_or(h.wanted as f32), dt);
        (anim.damage.vignette, anim.wanted)
    });
    let wanted_level = extras.wanted_exact.unwrap_or(h.wanted as f32);

    draw_damage_vignette(h, &vignette);
    draw_crosshair(h);
    draw_hit_markers(extras.hits, h.win_w * 0.5, h.win_h * 0.5);
    if stars.pulse() > 0.001 {
        draw_wanted_flash(h, &stars, wanted_level);
    }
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
unsafe fn draw_hit_markers(markers: HitMarkers, cx: f32, cy: f32) {
    for marker in markers.iter() {
        let width = if marker.headshot { 2.4 } else { 1.8 };
        for tick in hit_marker_segments(cx, cy, 9.0, marker.tick_len()) {
            line(tick.x0, tick.y0, tick.x1, tick.y1, width, marker.color());
        }
    }
}

/// Transient wanted-star row shown while the level-change pulse is active.
unsafe fn draw_wanted_flash(h: &HudState, stars: &WantedStars, level: f32) {
    let origin = WantedStars::origin_for_viewport(Vec2::new(h.win_w, h.win_h));
    for slot in stars.layout(origin, level) {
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

/// Five-point star filled from the left: `fill` 0 is empty, 0.5 is the left
/// half and 1 is the whole star.
unsafe fn draw_star_shape(cx: f32, cy: f32, s: f32, fill: f32, color: [f32; 4]) {
    if fill <= 0.0 || s <= 0.0 {
        return;
    }
    let fill = fill.clamp(0.0, 1.0);
    // Horizontal split: 0 -> left edge, 0.5 -> centre, 1 -> right edge.
    let split = cx + (fill * 2.0 - 1.0) * s * 7.0;
    gl::glColor4f(color[0], color[1], color[2], color[3]);
    gl::glBegin(gl::GL_TRIANGLES);
    for i in 0..5 {
        let outer_a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / 5.0;
        let inner = outer_a + std::f32::consts::TAU / 10.0;
        let outer_b = outer_a + std::f32::consts::TAU / 5.0;
        let points = [
            (cx, cy),
            (cx + outer_a.cos() * s * 7.0, cy + outer_a.sin() * s * 7.0),
            (cx + inner.cos() * s * 3.0, cy + inner.sin() * s * 3.0),
            (cx, cy),
            (cx + inner.cos() * s * 3.0, cy + inner.sin() * s * 3.0),
            (cx + outer_b.cos() * s * 7.0, cy + outer_b.sin() * s * 7.0),
        ];
        for (x, y) in points {
            gl::glVertex2f(x.min(split), y);
        }
    }
    gl::glEnd();
}

/// Ammo text, magazine bar and reload ring in the bottom-right corner.
unsafe fn draw_ammo_gauge(h: &HudState, gauge: &AmmoGauge) {
    let layout = AmmoLayout::for_viewport(Vec2::new(h.win_w, h.win_h));
    let color = if gauge.magazine == 0 { RED } else { GOLD };
    text_shadow(&gauge.text(), layout.text.x, layout.text.y, 1.3, color);
    if gauge.is_reloading() {
        text_shadow(
            "RELOADING",
            layout.text.x + 72.0,
            layout.text.y,
            1.0,
            BLUE,
        );
    }

    let [track, fill] = gauge.bar(layout.bar.x, layout.bar.y, layout.bar.w, layout.bar.h);
    rect(track.x, track.y, track.w, track.h, [0.10, 0.10, 0.12, 0.9]);
    rect(fill.x, fill.y, fill.w, fill.h, color);
    if let Some(reload) = gauge.reload {
        rect(
            track.x,
            track.y,
            track.w * reload.clamp(0.0, 1.0),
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
    draw_star_shape(cx, cy, s, 1.0, color);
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
    let map = MinimapLayout::for_viewport(Vec2::new(h.win_w, h.win_h));
    let (cx, cy) = (map.center.x, map.center.y);
    let r = map.radius;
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

    // Blips: world offsets relative to the player, rotated into the map
    // frame and pinned to the rim when out of range so the bearing survives.
    for (bx, bz, kind) in h.blips {
        let offset = map.project_offset(Vec2::new(*bx, *bz), Vec2::ZERO, yaw, scale);
        let (position, clamped) = map.clamp_to_disc(offset, MinimapLayout::RIM_INSET);
        let col = match kind {
            0 => [0.95, 0.82, 0.30, 1.0],  // objective
            1 => [0.35, 0.62, 0.96, 1.0],  // police
            2 => [0.45, 0.85, 0.45, 1.0],  // ally
            _ => [0.90, 0.30, 0.28, 1.0],  // enemy
        };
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
        approx_rect(bands[2], Rect::new(0.0, 0.0, 108.0, 600.0));
        approx_rect(bands[3], Rect::new(692.0, 0.0, 108.0, 600.0));
        approx(vignette.bands_at(viewport, 0.5)[0].h, 54.0);

        // The band is proportional to the shorter side and never vanishes.
        approx(vignette.band_width(Vec2::new(100.0, 40.0)), 7.2);
        assert_eq!(vignette.band_width(Vec2::ZERO), 0.0);
        assert_eq!(vignette.bands(Vec2::ZERO)[0], Rect::new(0.0, 0.0, 0.0, 0.0));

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
    fn wanted_row_origin_stays_on_screen() {
        assert_eq!(
            WantedStars::origin_for_viewport(Vec2::new(1280.0, 720.0)),
            Vec2::new(1162.0, 96.0)
        );
        assert_eq!(
            WantedStars::origin_for_viewport(Vec2::new(50.0, 40.0)).x,
            8.0
        );
    }

    // -- Minimap -----------------------------------------------------------

    #[test]
    fn minimap_anchors_bottom_left_and_projects_offsets() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));
        assert_eq!(map.center, Vec2::new(104.0, 616.0));
        assert_eq!(map.radius, MinimapLayout::RADIUS);

        let identity = map.project_offset(Vec2::new(10.0, 0.0), Vec2::ZERO, 0.0, 1.0);
        assert_eq!(identity, Vec2::new(10.0, 0.0));

        let quarter =
            map.project_offset(Vec2::new(10.0, 0.0), Vec2::ZERO, std::f32::consts::FRAC_PI_2, 1.0);
        approx(quarter.x, 0.0);
        approx(quarter.y, 10.0);

        // Player position is subtracted before rotating, and scale applies.
        let relative = map.project_offset(Vec2::new(15.0, 5.0), Vec2::new(5.0, 5.0), 0.0, 2.0);
        assert_eq!(relative, Vec2::new(20.0, 0.0));
    }

    #[test]
    fn minimap_blips_clamp_to_the_rim_and_keep_their_bearing() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));

        let (near, clamped) = map.blip(Vec2::new(3.0, 4.0), Vec2::ZERO, 0.0, 1.0);
        assert!(!clamped);
        assert_eq!(near, map.center + Vec2::new(3.0, 4.0));

        let (far, clamped) = map.blip(Vec2::new(0.0, -1000.0), Vec2::ZERO, 0.0, 1.0);
        assert!(clamped);
        let offset = far - map.center;
        approx(offset.length(), map.radius - MinimapLayout::RIM_INSET);
        approx(offset.x, 0.0);
        assert!(offset.y < 0.0); // still north

        // A zero offset never divides by zero.
        let (centre, clamped) = map.clamp_to_disc(Vec2::ZERO, 8.0);
        assert!(!clamped);
        assert_eq!(centre, map.center);
    }

    #[test]
    fn minimap_north_marker_rotates_with_the_player() {
        let map = MinimapLayout::for_viewport(Vec2::new(1280.0, 720.0));

        let north = map.north(0.0);
        approx(north.x, map.center.x);
        assert!(north.y < map.center.y);
        approx(
            (north - map.center).length(),
            map.radius - MinimapLayout::RIM_INSET,
        );

        let turned = map.north(std::f32::consts::FRAC_PI_2);
        assert!(turned.x > map.center.x);
        approx(turned.y, map.center.y);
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

    // -- Ammo gauge --------------------------------------------------------

    #[test]
    fn ammo_gauge_fractions_and_reload_clamp() {
        let gauge = AmmoGauge::new(15, 30, 90);
        approx(gauge.magazine_fraction(), 0.5);
        assert_eq!(gauge.text(), "15 / 90");
        assert!(!gauge.is_reloading());

        approx(AmmoGauge::new(99, 30, 0).magazine_fraction(), 1.0);
        assert_eq!(AmmoGauge::new(3, 0, 0).magazine_fraction(), 0.0);

        assert_eq!(gauge.reloading(0.25).reload, Some(0.25));
        assert_eq!(gauge.reloading(2.0).reload, Some(1.0));
        assert_eq!(gauge.reloading(-1.0).reload, Some(0.0));
        assert_eq!(gauge.reloading(f32::NAN).reload, Some(0.0));
        assert!(gauge.reloading(0.25).is_reloading());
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
        assert_eq!(arc.start_deg, 90.0);
        approx(arc.sweep_deg, -180.0);
        approx(arc.fraction(), 0.5);
        assert!(gauge.reload_arc(100.0, 100.0, 10.0, 14.0).is_none());

        let reload = gauge
            .reloading(0.25)
            .reload_arc(100.0, 100.0, 10.0, 14.0)
            .unwrap();
        approx(reload.sweep_deg, -90.0);
    }

    #[test]
    fn ammo_layout_anchors_bottom_right_and_clamps_on_small_windows() {
        let layout = AmmoLayout::for_viewport(Vec2::new(1280.0, 720.0));
        assert_eq!(layout.text, Vec2::new(1040.0, 608.0));
        assert_eq!(layout.bar, Rect::new(1040.0, 626.0, 180.0, 6.0));
        assert_eq!(layout.ring_center, Vec2::new(1240.0, 629.0));

        let small = AmmoLayout::for_viewport(Vec2::new(120.0, 80.0));
        assert_eq!(small.bar.x, 8.0);
        assert_eq!(small.bar.y, 8.0);
        assert_eq!(small.bar.w, 104.0);
        assert!(small.text.y >= 8.0);
        assert!(small.ring_center.x >= 8.0);
    }

    #[test]
    fn hud_extras_dt_falls_back_to_the_fixed_step() {
        let extras = HudExtras::default();
        approx(extras.dt(), crate::FIXED_DT);
        approx(extras.dt(), 1.0 / 60.0);

        let mut broken = HudExtras {
            dt: f32::NAN,
            ..HudExtras::default()
        };
        approx(broken.dt(), crate::FIXED_DT);
        broken.dt = 0.0;
        approx(broken.dt(), crate::FIXED_DT);
        broken.dt = 0.02;
        approx(broken.dt(), 0.02);
    }
}
