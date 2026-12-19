//! Persistent native engine settings.
//!
//! Graphics, audio and controller options live in a per-user file that can
//! be edited offline. The format is a deliberately small INI
//! subset: unknown keys are ignored, out-of-range values are clamped, and the
//! file is written atomically so a crash mid-save cannot corrupt it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use crate::pacing::FrameCap;

pub const SETTINGS_SCHEMA: u32 = 1;

/// Resolution, presentation and quality options.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoSettings {
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    pub vsync: bool,
    pub frame_cap: FrameCap,
    /// Internal render scale (`0.5` = half resolution upscaled by the presenter).
    pub render_scale: f32,
    /// Temporal anti-aliasing on the deferred path (off for parity captures).
    pub taa: bool,
    /// Draw the blended overlays into the HDR image before the TAA resolve
    /// instead of after the post composite (`overlay_in_hdr` in the INI).
    ///
    /// On by default, reproducing the pre-setting image. Only honoured while
    /// [`Self::taa`] is on: without a resolve there is no history to join, and
    /// the legacy chain stays byte-identical.
    pub overlay_in_hdr: bool,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fullscreen: false,
            vsync: true,
            frame_cap: FrameCap::Fps60,
            render_scale: 1.0,
            taa: false,
            overlay_in_hdr: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioSettings {
    pub master_volume: f32,
    pub muted: bool,
    pub music_volume: f32,
    pub effects_volume: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            master_volume: 0.8,
            muted: false,
            music_volume: 0.7,
            effects_volume: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputSettings {
    pub mouse_sensitivity: f32,
    pub invert_y: bool,
    /// Radial XInput stick dead zone, in normalized units.
    pub gamepad_dead_zone: f32,
    pub gamepad_vibration: bool,
    /// Key-binding overrides keyed by action name, written as
    /// `bind.<action>=<key>` under `[input]`.
    ///
    /// Only actions the player changed are stored; the default map lives in
    /// code. Names are opaque here (the input layer owns the action and key
    /// vocabulary) and unknown entries are ignored when applied. A repeated
    /// action keeps its earlier values in [`BindingOverrides::superseded`],
    /// so a later value that names no key cannot destroy an earlier valid one.
    pub bindings: BindingOverrides,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            mouse_sensitivity: 1.0,
            invert_y: false,
            gamepad_dead_zone: 0.18,
            gamepad_vibration: true,
            bindings: BindingOverrides::default(),
        }
    }
}

/// Key-binding overrides plus the values a later duplicate replaced.
///
/// The INI stores one `bind.<action>=<key>` line per assignment and a
/// hand-edited file may repeat an action. The effective map keeps the
/// documented last-wins value, but earlier values are not thrown away: the
/// input layer owns the key vocabulary, so it must still be able to fall back
/// to `bind.jump=j` when a later `bind.jump=garbage` turns out not to name a
/// key. [`EngineSettings::to_ini`] writes only the effective map.
///
/// The map APIs are available through `Deref`/`DerefMut`, so existing readers
/// of [`InputSettings::bindings`] keep working unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindingOverrides {
    effective: BTreeMap<String, String>,
    superseded: BTreeMap<String, Vec<String>>,
}

impl BindingOverrides {
    /// The effective override map, one value per action.
    pub fn effective(&self) -> &BTreeMap<String, String> {
        &self.effective
    }

    /// Values an earlier duplicate assigned to `action`, oldest first.
    ///
    /// The effective value is not included; see [`Self::candidates`] for the
    /// full newest-first sequence.
    pub fn superseded(&self, action: &str) -> &[String] {
        self.superseded.get(action).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Every value assigned to `action`, effective first, then newest to
    /// oldest. Empty when the action is absent.
    pub fn candidates(&self, action: &str) -> impl Iterator<Item = &str> {
        self.effective
            .get(action)
            .map(String::as_str)
            .into_iter()
            .chain(self.superseded(action).iter().rev().map(String::as_str))
    }

    /// Records one `bind.<action>=<key>` assignment, keeping the value it
    /// replaces as a fallback candidate.
    pub fn insert_candidate(&mut self, action: String, key: String) {
        if let Some(previous) = self.effective.insert(action.clone(), key) {
            self.superseded.entry(action).or_default().push(previous);
        }
    }

    /// Forgets the superseded candidates of `action` once a consumer picked
    /// its final value.
    pub fn clear_superseded(&mut self, action: &str) {
        self.superseded.remove(action);
    }

    /// Normalizes and drops unrepresentable entries, promoting the newest
    /// representable earlier value when the effective one cannot be written.
    fn sanitize(&mut self) {
        let mut per_action = std::mem::take(&mut self.superseded);
        for (action, key) in std::mem::take(&mut self.effective) {
            per_action.entry(action).or_default().push(key);
        }
        for (action, values) in per_action {
            let action = action.trim().to_ascii_lowercase();
            if !valid_ini_token(&action, MAX_BINDING_NAME_LEN) {
                continue;
            }
            let mut kept: Vec<String> = values
                .into_iter()
                .filter_map(|value| {
                    let value = value.trim().to_ascii_lowercase();
                    valid_ini_token(&value, MAX_BINDING_NAME_LEN).then_some(value)
                })
                .collect();
            if let Some(effective) = kept.pop() {
                self.effective.insert(action.clone(), effective);
                if !kept.is_empty() {
                    self.superseded.insert(action, kept);
                }
            }
        }
    }
}

impl std::ops::Deref for BindingOverrides {
    type Target = BTreeMap<String, String>;

    fn deref(&self) -> &Self::Target {
        &self.effective
    }
}

impl std::ops::DerefMut for BindingOverrides {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.effective
    }
}

/// Persistent network trust state.
///
/// Known-host pins are stored as opaque text because the networking layer
/// (`ow-net`) owns their format: a TOFU pin is 64 lowercase hex digits
/// (`TofuStore::to_persisted`). Keeping them opaque avoids a dependency edge
/// between the two crates and, importantly, means a corrupt pin is preserved
/// for the networking layer to reject instead of being silently dropped here
/// (which would downgrade the next connection to first-use trust).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetSettings {
    /// Pin text keyed by server name, written as `known_host.<name>=<pin>`
    /// under `[net]`. Host names are stored lowercased by the INI parser.
    pub known_hosts: BTreeMap<String, String>,
}

impl NetSettings {
    /// Pin text stored for `server`, if any.
    ///
    /// Server names are normalized the same way the INI parser does it
    /// (trimmed, lowercased), so callers can look up the address they dialed.
    /// The stored map is public and may contain keys inserted with their
    /// original case; lookup normalizes those too instead of reporting a
    /// present pin as absent (which would downgrade to first-use trust).
    pub fn known_host(&self, server: &str) -> Option<&str> {
        let server = normalize_host(server);
        self.known_hosts
            .get(&server)
            .or_else(|| {
                self.known_hosts
                    .iter()
                    .find(|(host, _)| normalize_host(host) == server)
                    .map(|(_, pin)| pin)
            })
            .map(String::as_str)
    }

    /// Stores opaque pin text for `server`; empty text removes the entry.
    ///
    /// The text is not validated here on purpose: a corrupt pin must be kept
    /// (and later rejected by the networking layer), not treated as absent.
    pub fn set_known_host(&mut self, server: &str, pin: &str) {
        let server = normalize_host(server);
        let pin = pin.trim();
        if pin.is_empty() {
            self.known_hosts.remove(&server);
        } else {
            self.known_hosts.insert(server, pin.to_string());
        }
    }
}

/// Canonical spelling of a server name for pin lookup.
fn normalize_host(server: &str) -> String {
    server.trim().to_ascii_lowercase()
}

/// Newest mode the player used, so the launcher can resume it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GameModePreference {
    #[default]
    Story,
    Sandbox,
}

impl GameModePreference {
    pub fn as_str(self) -> &'static str {
        match self {
            GameModePreference::Story => "story",
            GameModePreference::Sandbox => "sandbox",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "story" => Some(GameModePreference::Story),
            "sandbox" => Some(GameModePreference::Sandbox),
            _ => None,
        }
    }
}

/// Complete persisted engine configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineSettings {
    pub schema: u32,
    pub video: VideoSettings,
    pub audio: AudioSettings,
    pub input: InputSettings,
    pub net: NetSettings,
    pub last_mode: GameModePreference,
    pub last_slot: u8,
    pub show_performance: bool,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            schema: SETTINGS_SCHEMA,
            video: VideoSettings::default(),
            audio: AudioSettings::default(),
            input: InputSettings::default(),
            net: NetSettings::default(),
            last_mode: GameModePreference::default(),
            last_slot: 1,
            show_performance: true,
        }
    }
}

impl EngineSettings {
    /// Clamps every value into a range the renderer and input code can trust.
    pub fn sanitized(mut self) -> Self {
        self.schema = SETTINGS_SCHEMA;
        self.video.width = self.video.width.clamp(320, 7680);
        self.video.height = self.video.height.clamp(200, 4320);
        self.video.render_scale = clamp_finite(self.video.render_scale, 0.25, 2.0, 1.0);
        self.audio.master_volume = clamp_finite(self.audio.master_volume, 0.0, 1.0, 0.8);
        self.audio.music_volume = clamp_finite(self.audio.music_volume, 0.0, 1.0, 0.7);
        self.audio.effects_volume = clamp_finite(self.audio.effects_volume, 0.0, 1.0, 1.0);
        self.input.mouse_sensitivity = clamp_finite(self.input.mouse_sensitivity, 0.05, 10.0, 1.0);
        self.input.gamepad_dead_zone =
            clamp_finite(self.input.gamepad_dead_zone, 0.0, 0.9, 0.18);
        self.input.bindings.sanitize();
        self.net.known_hosts = clean_known_hosts(std::mem::take(&mut self.net.known_hosts));
        self.last_slot = self.last_slot.clamp(1, 9);
        self
    }

    /// Usage-preserving defaults when the file is missing or unreadable.
    pub fn load_or_default(path: &Path) -> Self {
        Self::load(path).unwrap_or_default()
    }

    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        let text = std::fs::read_to_string(path).map_err(SettingsError::Io)?;
        Ok(Self::from_ini(&text))
    }

    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(SettingsError::Io)?;
            }
        }
        let text = self.clone().sanitized().to_ini();
        crate::filesystem::FileSystem::write_bytes_atomic(path, text.as_bytes())
            .map_err(SettingsError::Io)
    }

    /// Serializes the settings to the INI subset understood by [`Self::from_ini`].
    pub fn to_ini(&self) -> String {
        let mut out = String::with_capacity(512);
        out.push_str("; Ferge engine settings. Safe to edit by hand.\n");
        let _ = writeln!(out, "[engine]");
        let _ = writeln!(out, "schema={}", SETTINGS_SCHEMA);
        let _ = writeln!(out, "last_mode={}", self.last_mode.as_str());
        let _ = writeln!(out, "last_slot={}", self.last_slot);
        let _ = writeln!(out, "show_performance={}", u8::from(self.show_performance));

        out.push_str("\n[video]\n");
        let _ = writeln!(out, "width={}", self.video.width);
        let _ = writeln!(out, "height={}", self.video.height);
        let _ = writeln!(out, "fullscreen={}", u8::from(self.video.fullscreen));
        let _ = writeln!(out, "vsync={}", u8::from(self.video.vsync));
        let _ = writeln!(out, "frame_cap={}", self.video.frame_cap.as_str());
        let _ = writeln!(out, "render_scale={:.2}", self.video.render_scale);
        let _ = writeln!(out, "taa={}", u8::from(self.video.taa));
        let _ = writeln!(
            out,
            "overlay_in_hdr={}",
            u8::from(self.video.overlay_in_hdr)
        );

        out.push_str("\n[audio]\n");
        let _ = writeln!(out, "master_volume={:.2}", self.audio.master_volume);
        let _ = writeln!(out, "music_volume={:.2}", self.audio.music_volume);
        let _ = writeln!(out, "effects_volume={:.2}", self.audio.effects_volume);
        let _ = writeln!(out, "muted={}", u8::from(self.audio.muted));

        out.push_str("\n[input]\n");
        let _ = writeln!(out, "mouse_sensitivity={:.2}", self.input.mouse_sensitivity);
        let _ = writeln!(out, "invert_y={}", u8::from(self.input.invert_y));
        let _ = writeln!(
            out,
            "gamepad_dead_zone={:.2}",
            self.input.gamepad_dead_zone
        );
        let _ = writeln!(
            out,
            "gamepad_vibration={}",
            u8::from(self.input.gamepad_vibration)
        );
        // Only overrides are written; the default binding map lives in code.
        // Entries that would corrupt the INI are filtered exactly like
        // `save` does through `sanitized()`, so a direct `to_ini` caller gets
        // the same guarantee as the disk path. The format stores one key per
        // action: a multi-key binding set collapses to its persisted entry.
        for (action, key) in clean_bindings(self.input.bindings.effective().clone()) {
            let _ = writeln!(out, "bind.{action}={key}");
        }

        out.push_str("\n[net]\n");
        // Pin text is opaque and may contain characters the INI cannot carry
        // verbatim (comment markers, control characters, very long values):
        // encode it losslessly instead of dropping it, so the networking layer
        // always gets a chance to reject a corrupt pin (fail closed).
        for (host, pin) in clean_known_hosts(self.net.known_hosts.clone()) {
            let _ = writeln!(
                out,
                "known_host.{}={}",
                encode_ini_text(&host),
                encode_ini_text(&pin)
            );
        }
        out
    }

    /// Parses the INI subset.
    ///
    /// Missing entries keep their defaults. A value that fails to parse is
    /// ignored, so an earlier well-formed duplicate still applies; numeric
    /// values must be finite and are then clamped by [`Self::sanitized`]. A
    /// repeated `bind.*` action keeps its last value as the effective one and
    /// every earlier value as a fallback candidate (see [`BindingOverrides`]).
    /// A UTF-8 BOM is stripped from the start of the file and from each line.
    pub fn from_ini(text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut settings = EngineSettings::default();
        let mut section = String::new();

        for raw_line in text.lines() {
            let raw = raw_line.trim();
            let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
            let line = raw.split([';', '#']).next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_ascii_lowercase();
                continue;
            }
            // Known-host pins are opaque: take the value verbatim so a pin
            // that starts with (or contains) ';'/'#' is not eaten as a
            // comment and turned into "no pin" (first-use trust). The prefix
            // is matched case-insensitively like every other key in the file:
            // a `KNOWN_HOST.` line must not fall through and be dropped, which
            // would silently downgrade the host to first-use trust.
            if section == "net" {
                const PIN_PREFIX: &str = "known_host.";
                // `get` (not a str slice): the prefix length may split a
                // multibyte character, which must fall through to the generic
                // parser instead of panicking.
                if raw
                    .get(..PIN_PREFIX.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PIN_PREFIX))
                {
                    let rest = &raw[PIN_PREFIX.len()..];
                    if let Some((host, value)) = rest.split_once('=') {
                        let host = decode_ini_text(host.trim()).trim().to_ascii_lowercase();
                        let pin = decode_ini_text(value.trim()).trim().to_string();
                        if !host.is_empty() && !pin.is_empty() {
                            settings.net.known_hosts.insert(host, pin);
                        }
                    }
                    continue;
                }
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();

            match (section.as_str(), key.as_str()) {
                ("engine", "schema") => {
                    if let Ok(v) = value.parse::<u32>() {
                        settings.schema = v;
                    }
                }
                ("engine", "last_mode") => {
                    if let Some(mode) = GameModePreference::parse(value) {
                        settings.last_mode = mode;
                    }
                }
                ("engine", "last_slot") => {
                    if let Ok(v) = value.parse::<u8>() {
                        settings.last_slot = v;
                    }
                }
                ("engine", "show_performance") => {
                    settings.show_performance = parse_bool(value).unwrap_or(settings.show_performance);
                }
                ("video", "width") => {
                    if let Ok(v) = value.parse::<u32>() {
                        settings.video.width = v;
                    }
                }
                ("video", "height") => {
                    if let Ok(v) = value.parse::<u32>() {
                        settings.video.height = v;
                    }
                }
                ("video", "fullscreen") => {
                    settings.video.fullscreen =
                        parse_bool(value).unwrap_or(settings.video.fullscreen);
                }
                ("video", "vsync") => {
                    settings.video.vsync = parse_bool(value).unwrap_or(settings.video.vsync);
                }
                ("video", "frame_cap") => {
                    if let Some(cap) = FrameCap::parse(value) {
                        settings.video.frame_cap = cap;
                    }
                }
                ("video", "render_scale") => {
                    if let Some(v) = value.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        settings.video.render_scale = v;
                    }
                }
                ("video", "taa") => {
                    settings.video.taa = parse_bool(value).unwrap_or(settings.video.taa);
                }
                ("video", "overlay_in_hdr") => {
                    settings.video.overlay_in_hdr =
                        parse_bool(value).unwrap_or(settings.video.overlay_in_hdr);
                }
                ("audio", "master_volume") => {
                    if let Some(v) = value.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        settings.audio.master_volume = v;
                    }
                }
                ("audio", "music_volume") => {
                    if let Some(v) = value.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        settings.audio.music_volume = v;
                    }
                }
                ("audio", "effects_volume") => {
                    if let Some(v) = value.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        settings.audio.effects_volume = v;
                    }
                }
                ("audio", "muted") => {
                    settings.audio.muted = parse_bool(value).unwrap_or(settings.audio.muted);
                }
                ("input", "mouse_sensitivity") => {
                    if let Some(v) = value.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        settings.input.mouse_sensitivity = v;
                    }
                }
                ("input", "invert_y") => {
                    settings.input.invert_y = parse_bool(value).unwrap_or(settings.input.invert_y);
                }
                ("input", "gamepad_dead_zone") => {
                    if let Some(v) = value.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        settings.input.gamepad_dead_zone = v;
                    }
                }
                ("input", "gamepad_vibration") => {
                    settings.input.gamepad_vibration =
                        parse_bool(value).unwrap_or(settings.input.gamepad_vibration);
                }
                ("input", key) if key.starts_with("bind.") => {
                    let action = key["bind.".len()..].trim();
                    if !action.is_empty() && !value.is_empty() {
                        // Every assignment is a candidate. The effective map
                        // keeps the documented last-wins value while earlier
                        // ones stay available to the input layer, which owns
                        // the key vocabulary: a later value that names no key
                        // must not silently discard an earlier valid one.
                        settings
                            .input
                            .bindings
                            .insert_candidate(action.to_string(), value.to_string());
                    }
                }
                _ => {}
            }
        }

        settings.sanitized()
    }
}

/// Longest accepted binding override name.
///
/// The longest canonical names are `vehicle_steer_right` (action) and
/// `gamepad_right_shoulder` (key); the cap leaves room for `custom:` ids while
/// keeping a hand-edited file from smuggling megabyte-long names around.
const MAX_BINDING_NAME_LEN: usize = 64;

/// Longest `[net]` text written verbatim.
///
/// This is not a rejection limit: longer host or pin text is hex-escaped by
/// [`encode_ini_text`] and preserved, because dropping it would silently
/// downgrade the host to first-use trust.
const MAX_KNOWN_HOST_LEN: usize = 255;

/// Whether `text` can be written as an INI key token without corrupting the
/// file or the parser.
fn valid_ini_token(text: &str, max_len: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_len
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, '=' | ';' | '#' | '[' | ']'))
}

/// Prefix marking escaped `[net]` text.
const HEX_TEXT_PREFIX: &str = "hex:";

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0F) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().as_chunks::<2>().0 {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
    }
    Some(out)
}

/// Encodes one opaque `[net]` token so any text round-trips through the INI.
///
/// Readable tokens stay verbatim; anything the INI cannot carry safely
/// (comment markers, control characters, oversized or already-prefixed text)
/// becomes `hex:<utf8 bytes>`. Decoding never invents trust: malformed text is
/// handed to the networking layer, which rejects it.
fn encode_ini_text(text: &str) -> String {
    if valid_ini_token(text, MAX_KNOWN_HOST_LEN) && !text.starts_with(HEX_TEXT_PREFIX) {
        text.to_string()
    } else {
        format!("{HEX_TEXT_PREFIX}{}", hex_encode(text.as_bytes()))
    }
}

/// Reverses [`encode_ini_text`]; unparseable text is kept verbatim.
fn decode_ini_text(text: &str) -> String {
    if let Some(encoded) = text.strip_prefix(HEX_TEXT_PREFIX) {
        if let Some(bytes) = hex_decode(encoded) {
            if let Ok(decoded) = String::from_utf8(bytes) {
                return decoded;
            }
        }
    }
    text.to_string()
}

/// Normalizes binding override names and drops entries that would corrupt
/// the INI or the parser: empty names, `=`/`;`/`#`/brackets, control
/// characters (including line breaks) and oversized names.
fn clean_bindings(bindings: BTreeMap<String, String>) -> BTreeMap<String, String> {
    bindings
        .into_iter()
        .filter_map(|(action, key)| {
            let action = action.trim().to_ascii_lowercase();
            let key = key.trim().to_ascii_lowercase();
            (valid_ini_token(&action, MAX_BINDING_NAME_LEN)
                && valid_ini_token(&key, MAX_BINDING_NAME_LEN))
            .then_some((action, key))
        })
        .collect()
}

/// Normalizes known-host entries without ever discarding pin text.
///
/// A pin the networking layer would reject must still reach it: dropping it
/// here would silently turn the next connection into first-use trust. The INI
/// boundary escapes anything unrepresentable (see [`encode_ini_text`]); only
/// an absent pin (empty text) or an empty host is dropped.
fn clean_known_hosts(known_hosts: BTreeMap<String, String>) -> BTreeMap<String, String> {
    known_hosts
        .into_iter()
        .filter_map(|(host, pin)| {
            let host = host.trim().to_ascii_lowercase();
            let pin = pin.trim().to_string();
            (!host.is_empty() && !pin.is_empty()).then_some((host, pin))
        })
        .collect()
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

/// Per-user directory for settings and saves.
///
/// `%APPDATA%\Ferge` on Windows, the XDG data directory elsewhere, and a
/// project-local fallback when no home directory is available.
pub fn user_data_dir(app: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join(app);
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".local").join("share").join(app);
        }
    }
    PathBuf::from(".ferge").join(app)
}

/// Path of the settings file inside [`user_data_dir`].
pub fn default_settings_path(app: &str) -> PathBuf {
    user_data_dir(app).join("settings.ini")
}

#[derive(Debug)]
pub enum SettingsError {
    Io(io::Error),
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingsError::Io(err) => write!(f, "settings I/O error: {err}"),
        }
    }
}

impl std::error::Error for SettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SettingsError::Io(err) => Some(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir() -> PathBuf {
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ow_settings_{}_{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_round_trip_through_ini() {
        let default = EngineSettings::default();
        assert_eq!(EngineSettings::from_ini(&default.to_ini()), default);
    }

    #[test]
    fn ini_parses_known_values_and_ignores_unknown_ones() {
        let text = "\
[engine]
last_mode=sandbox
last_slot=3
show_performance=0
[input]
invert_y=yes
mouse_sensitivity=2.5
[unknown]
whatever=1
";
        let settings = EngineSettings::from_ini(text);
        assert_eq!(settings.last_mode, GameModePreference::Sandbox);
        assert_eq!(settings.last_slot, 3);
        assert!(!settings.show_performance);
        assert!(settings.input.invert_y);
        assert_eq!(settings.input.mouse_sensitivity, 2.5);
    }

    #[test]
    fn binding_overrides_round_trip_through_ini() {
        let mut settings = EngineSettings::default();
        assert!(
            !settings.to_ini().contains("bind."),
            "defaults must not write binding lines"
        );

        settings
            .input
            .bindings
            .insert("jump".to_string(), "j".to_string());
        settings
            .input
            .bindings
            .insert("move_forward".to_string(), "i".to_string());
        let text = settings.to_ini();
        assert!(text.contains("bind.jump=j"), "{text}");
        assert!(text.contains("bind.move_forward=i"), "{text}");
        assert_eq!(EngineSettings::from_ini(&text), settings);
    }

    #[test]
    fn binding_overrides_parse_tolerantly() {
        let text = "\
[input]
bind.jump=space
bind.jump=J
bind.move_forward=not_a_real_key
bind.unknown_action=q
bind.=x
bind.broken=
bind.reload= r ; trailing comment
[other]
bind.ignored=w
";
        let settings = EngineSettings::from_ini(text);
        let bindings = &settings.input.bindings;
        // Duplicates keep the last valid value; names are normalized.
        assert_eq!(bindings.get("jump"), Some(&"j".to_string()));
        // Unknown names are opaque at this layer and survive for the input
        // layer to accept or reject.
        assert_eq!(bindings.get("move_forward"), Some(&"not_a_real_key".to_string()));
        assert_eq!(bindings.get("unknown_action"), Some(&"q".to_string()));
        assert_eq!(bindings.get("reload"), Some(&"r".to_string()));
        // Empty halves and other sections are ignored.
        assert_eq!(bindings.len(), 4);
        assert!(!bindings.contains_key(""));
        assert!(!bindings.contains_key("ignored"));
    }

    #[test]
    fn repeated_binding_assignments_keep_every_candidate() {
        let text = "\
[input]
bind.jump=j
bind.jump=garbage
bind.sprint=shift_left
bind.sprint=shift_right
";
        let settings = EngineSettings::from_ini(text);
        let bindings = &settings.input.bindings;
        // The effective map keeps the documented last-wins value...
        assert_eq!(bindings.get("jump"), Some(&"garbage".to_string()));
        assert_eq!(bindings.get("sprint"), Some(&"shift_right".to_string()));
        // ...and earlier values stay available for the layer that owns the
        // key vocabulary.
        assert_eq!(
            bindings.superseded("jump"),
            ["j".to_string()].as_slice()
        );
        assert_eq!(
            bindings.candidates("jump").collect::<Vec<_>>(),
            vec!["garbage", "j"]
        );
        assert_eq!(
            bindings.superseded("sprint"),
            ["shift_left".to_string()].as_slice()
        );
    }

    #[test]
    fn a_later_unrepresentable_binding_keeps_the_earlier_valid_one() {
        let settings = EngineSettings::from_ini("[input]\nbind.jump=j\nbind.jump=bad=value\n");
        assert_eq!(
            settings.input.bindings.get("jump"),
            Some(&"j".to_string()),
            "an unrepresentable later value must not erase the earlier one"
        );
        assert!(settings.input.bindings.superseded("jump").is_empty());
    }

    #[test]
    fn valid_binding_duplicates_still_take_the_last_value() {
        let settings = EngineSettings::from_ini("[input]\nbind.jump=j\nbind.jump=k\n");
        assert_eq!(settings.input.bindings.get("jump"), Some(&"k".to_string()));
        assert_eq!(
            settings.input.bindings.superseded("jump"),
            ["j".to_string()].as_slice()
        );

        // An earlier invalid value does not block the valid later one.
        let settings = EngineSettings::from_ini("[input]\nbind.jump=garbage\nbind.jump=j\n");
        assert_eq!(settings.input.bindings.get("jump"), Some(&"j".to_string()));
        assert_eq!(
            settings.input.bindings.superseded("jump"),
            ["garbage".to_string()].as_slice()
        );
    }

    #[test]
    fn to_ini_round_trips_the_binding_value_that_was_kept() {
        for text in [
            "[input]\nbind.jump=j\nbind.jump=garbage\n",
            "[input]\nbind.jump=j\nbind.jump=bad=value\n",
            "[input]\nbind.jump=garbage\nbind.jump=j\n",
        ] {
            let settings = EngineSettings::from_ini(text);
            let reparsed = EngineSettings::from_ini(&settings.to_ini());
            assert_eq!(
                reparsed.input.bindings.effective(),
                settings.input.bindings.effective(),
                "{text}"
            );
        }
    }

    #[test]
    fn binding_names_that_would_corrupt_the_ini_are_dropped() {
        let mut settings = EngineSettings::default();
        settings
            .input
            .bindings
            .insert(" Jump ".to_string(), " Space ".to_string());
        settings
            .input
            .bindings
            .insert("bad=action".to_string(), "x".to_string());
        settings
            .input
            .bindings
            .insert("newline".to_string(), "a\nb".to_string());
        settings
            .input
            .bindings
            .insert("empty".to_string(), "  ".to_string());

        let clean = settings.sanitized();
        assert_eq!(clean.input.bindings.len(), 1);
        assert_eq!(
            clean.input.bindings.get("jump"),
            Some(&"space".to_string())
        );
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let text = "\
[video]
width=1
height=99999
render_scale=99
[audio]
master_volume=-3
[input]
gamepad_dead_zone=5
[engine]
last_slot=0
";
        let settings = EngineSettings::from_ini(text);
        assert_eq!(settings.video.width, 320);
        assert_eq!(settings.video.height, 4320);
        assert_eq!(settings.video.render_scale, 2.0);
        assert_eq!(settings.audio.master_volume, 0.0);
        assert_eq!(settings.input.gamepad_dead_zone, 0.9);
        assert_eq!(settings.last_slot, 1);
    }

    #[test]
    fn temporal_aa_round_trips_through_ini() {
        let mut settings = EngineSettings::default();
        assert!(!settings.video.taa, "TAA must stay opt-in by default");
        settings.video.taa = true;

        let parsed = EngineSettings::from_ini(&settings.to_ini());
        assert!(parsed.video.taa);
        assert_eq!(parsed, settings);

        // A malformed value is ignored instead of failing the file.
        assert!(!EngineSettings::from_ini("[video]\ntaa=maybe\n").video.taa);
        assert!(EngineSettings::from_ini("[video]\ntaa=yes\n").video.taa);
    }

    #[test]
    fn overlay_hdr_policy_round_trips_through_ini_with_an_on_default() {
        let mut settings = EngineSettings::default();
        assert!(
            settings.video.overlay_in_hdr,
            "the default must reproduce the pre-setting image"
        );
        assert!(settings.to_ini().contains("overlay_in_hdr=1"));

        settings.video.overlay_in_hdr = false;
        let text = settings.to_ini();
        assert!(text.contains("overlay_in_hdr=0"), "{text}");
        let parsed = EngineSettings::from_ini(&text);
        assert!(!parsed.video.overlay_in_hdr);
        assert_eq!(parsed, settings);

        // A malformed value falls back to the documented default instead of
        // failing the file, like every other boolean in the section.
        assert!(
            EngineSettings::from_ini("[video]\noverlay_in_hdr=maybe\n")
                .video
                .overlay_in_hdr
        );
        assert!(
            !EngineSettings::from_ini("[video]\noverlay_in_hdr=off\n")
                .video
                .overlay_in_hdr
        );
        // A later malformed duplicate keeps the earlier valid value.
        assert!(
            !EngineSettings::from_ini("[video]\noverlay_in_hdr=0\noverlay_in_hdr=maybe\n")
                .video
                .overlay_in_hdr
        );
    }

    #[test]
    fn malformed_duplicates_keep_the_last_valid_value() {
        // An unparseable value never overrides an earlier well-formed
        // assignment: the last *valid* duplicate wins.
        assert!(EngineSettings::from_ini("[video]\ntaa=1\ntaa=maybe\n").video.taa);
        assert!(EngineSettings::from_ini("[video]\ntaa=maybe\ntaa=1\n").video.taa);
        assert!(!EngineSettings::from_ini("[video]\ntaa=1\ntaa=0\n").video.taa);
        assert!(EngineSettings::from_ini("[audio]\nmuted=1\nmuted=nonsense\n").audio.muted);
    }

    #[test]
    fn utf8_bom_does_not_drop_the_first_section() {
        let text = "\u{feff}[video]\ntaa=1\nwidth=1600\n[audio]\nmuted=1\n";
        let settings = EngineSettings::from_ini(text);
        assert!(settings.video.taa);
        assert_eq!(settings.video.width, 1600);
        assert!(settings.audio.muted);
    }

    #[test]
    fn non_finite_duplicates_keep_the_earlier_valid_value() {
        let text = "\
[audio]
master_volume=0.42
master_volume=NaN
music_volume=0.3
music_volume=inf
[video]
render_scale=0.5
render_scale=1e999
[input]
mouse_sensitivity=2.0
mouse_sensitivity=-inf
";
        let settings = EngineSettings::from_ini(text);
        assert_eq!(settings.audio.master_volume, 0.42);
        assert_eq!(settings.audio.music_volume, 0.3);
        assert_eq!(settings.video.render_scale, 0.5);
        assert_eq!(settings.input.mouse_sensitivity, 2.0);
    }

    #[test]
    fn bom_after_a_leading_comment_is_stripped_per_line() {
        let text = "; comment\n\u{feff}[audio]\nmuted=1\nmaster_volume=0.11\n";
        let settings = EngineSettings::from_ini(text);
        assert!(settings.audio.muted);
        assert_eq!(settings.audio.master_volume, 0.11);
    }

    #[test]
    fn non_finite_values_fall_back_to_defaults() {
        let text = "[audio]\nmaster_volume=NaN\n[video]\nrender_scale=inf\n";
        let settings = EngineSettings::from_ini(text);
        assert_eq!(settings.audio.master_volume, 0.8);
        assert_eq!(settings.video.render_scale, 1.0);
    }

    #[test]
    fn save_and_load_round_trip_through_the_atomic_writer() {
        let dir = temp_dir();
        let path = dir.join("nested").join("settings.ini");

        let mut settings = EngineSettings::default();
        settings.video.width = 1920;
        settings.video.height = 1080;
        settings.video.frame_cap = FrameCap::Fps144;
        settings.audio.master_volume = 0.42;
        settings.last_mode = GameModePreference::Sandbox;
        settings.last_slot = 4;

        settings.save(&path).unwrap();
        assert!(path.is_file());
        assert_eq!(EngineSettings::load(&path).unwrap(), settings);

        // Missing files degrade to defaults instead of failing.
        assert_eq!(
            EngineSettings::load_or_default(&dir.join("missing.ini")),
            EngineSettings::default()
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn user_data_paths_end_with_the_app_and_file_name() {
        let dir = user_data_dir("Ferge");
        assert!(dir.ends_with("Ferge"), "{dir:?}");
        assert!(default_settings_path("Ferge").ends_with("settings.ini"));
    }

    #[test]
    fn binding_names_with_comment_or_section_markers_are_dropped() {
        let mut settings = EngineSettings::default();
        for (action, key) in [
            ("jump;comment", "j"),
            ("reload", "j#comment"),
            ("sprint", "j[x]"),
            ("[section]", "j"),
            ("interact", "a\tb"),
        ] {
            settings
                .input
                .bindings
                .insert(action.to_string(), key.to_string());
        }
        settings
            .input
            .bindings
            .insert("jump".to_string(), "j".to_string());

        let clean = settings.sanitized();
        assert_eq!(clean.input.bindings.len(), 1, "{:?}", clean.input.bindings);
        assert_eq!(clean.input.bindings.get("jump"), Some(&"j".to_string()));
    }

    #[test]
    fn oversized_binding_names_are_dropped() {
        let mut settings = EngineSettings::default();
        settings.input.bindings.insert(
            "a".repeat(MAX_BINDING_NAME_LEN + 1),
            "j".to_string(),
        );
        settings.input.bindings.insert(
            "jump".to_string(),
            "k".repeat(MAX_BINDING_NAME_LEN + 1),
        );
        assert!(settings.sanitized().input.bindings.is_empty());
    }

    #[test]
    fn to_ini_sanitizes_binding_entries_directly() {
        let mut settings = EngineSettings::default();
        settings
            .input
            .bindings
            .insert("jump".to_string(), "j\n[evil]".to_string());
        settings
            .input
            .bindings
            .insert("reload".to_string(), "r".to_string());

        let text = settings.to_ini();
        assert!(!text.contains("evil"), "{text}");
        assert!(text.contains("bind.reload=r"), "{text}");
        // The emitted file parses back without inventing a section.
        let parsed = EngineSettings::from_ini(&text);
        assert_eq!(parsed.input.bindings.len(), 1);
    }

    #[test]
    fn known_host_pins_round_trip_through_ini() {
        let pin = "0123456789abcdef".repeat(4);
        let mut settings = EngineSettings::default();
        assert!(
            !settings.to_ini().contains("known_host."),
            "defaults must not write pin lines"
        );
        settings
            .net
            .known_hosts
            .insert("Example.Test:7777".to_string(), pin.clone());

        let text = settings.to_ini();
        assert!(text.contains("[net]"), "{text}");
        let parsed = EngineSettings::from_ini(&text);
        // The INI parser lowercases keys, like every other section.
        assert_eq!(parsed.net.known_hosts.get("example.test:7777"), Some(&pin));
        assert_eq!(parsed, settings.sanitized());
    }

    #[test]
    fn net_settings_load_and_store_pins_by_server_name() {
        let pin = "ab".repeat(32);
        let mut settings = EngineSettings::default();
        assert_eq!(settings.net.known_host(" Example.Test "), None);

        settings.net.set_known_host("Example.Test", &pin);
        assert_eq!(settings.net.known_host("example.test"), Some(pin.as_str()));
        assert_eq!(settings.net.known_host("other.test"), None);

        // The stored pin survives disk-shaped serialization.
        let parsed = EngineSettings::from_ini(&settings.to_ini());
        assert_eq!(parsed.net.known_host("EXAMPLE.TEST"), Some(pin.as_str()));

        // Empty text is "no pin", not an empty-string pin.
        settings.net.set_known_host("example.test", " ");
        assert_eq!(settings.net.known_host("example.test"), None);
        assert!(settings.net.known_hosts.is_empty());
    }

    #[test]
    fn malformed_pin_text_survives_the_round_trip_for_the_net_layer() {
        let text = "\
[net]
known_host.good=not-a-valid-pin
known_host.short=ab
known_host.bad=action=x
known_host.=emptyhost
";
        let settings = EngineSettings::from_ini(text);
        // Opaque pin text is preserved verbatim: the networking layer must be
        // able to reject it instead of seeing "no pin" and trusting on first
        // use.
        assert_eq!(
            settings.net.known_hosts.get("good"),
            Some(&"not-a-valid-pin".to_string())
        );
        assert_eq!(settings.net.known_hosts.get("short"), Some(&"ab".to_string()));
        // Even `=` survives in the opaque value: only comment markers and
        // line breaks would corrupt the INI.
        assert_eq!(
            settings.net.known_hosts.get("bad"),
            Some(&"action=x".to_string())
        );
        assert!(!settings.net.known_hosts.contains_key(""));
        // The preserved text survives a write/parse cycle unchanged.
        assert_eq!(EngineSettings::from_ini(&settings.to_ini()), settings);
    }

    #[test]
    fn known_host_lookup_normalizes_directly_inserted_keys() {
        // `known_hosts` is a public map: a caller (or the test above) may
        // insert a host with its original case without going through
        // `set_known_host`. Lookup must still find it, like every other
        // host spelling, instead of silently reporting "no pin" (which
        // would downgrade the next connection to first-use trust).
        let mut settings = EngineSettings::default();
        settings
            .net
            .known_hosts
            .insert("Example.Test:7777".to_string(), "ab".to_string());
        assert_eq!(settings.net.known_host("example.test:7777"), Some("ab"));
        assert_eq!(settings.net.known_host(" EXAMPLE.Test:7777 "), Some("ab"));
        assert_eq!(settings.net.known_host("other.test:7777"), None);
    }

    #[test]
    fn known_host_entries_are_never_dropped_by_sanitization() {
        let mut settings = EngineSettings::default();
        settings
            .net
            .known_hosts
            .insert("host[evil]".to_string(), "aa".to_string());
        settings
            .net
            .known_hosts
            .insert("host".to_string(), "bb\n[evil]".to_string());
        settings
            .net
            .known_hosts
            .insert(" ok ".to_string(), " cc ".to_string());

        let clean = settings.sanitized();
        assert_eq!(clean.net.known_hosts.len(), 3, "{:?}", clean.net.known_hosts);
        assert_eq!(clean.net.known_host(" ok "), Some("cc"));
        assert_eq!(clean.net.known_host("host[evil]"), Some("aa"));
        assert_eq!(clean.net.known_host("host"), Some("bb\n[evil]"));

        // Even the unrepresentable host/control-character pin survives the
        // INI boundary, so the net layer can still reject it.
        assert_eq!(EngineSettings::from_ini(&clean.to_ini()), clean);
    }

    #[test]
    fn corrupt_pin_classes_are_preserved_for_the_net_layer() {
        // Every class the QA review named: oversized, leading comment marker,
        // control characters. Plus a pin that looks like our escape prefix and
        // an embedded newline.
        let cases = [
            ("long", "a".repeat(300)),
            ("semicolon", ";not-a-pin".to_string()),
            ("hash", "#not-a-pin".to_string()),
            ("control", "aa\u{1}bb\tcc".to_string()),
            ("newline", "aa\nbb".to_string()),
            ("marker", "hex:00".to_string()),
        ];
        let mut settings = EngineSettings::default();
        for (host, pin) in &cases {
            settings.net.set_known_host(host, pin);
        }

        let parsed = EngineSettings::from_ini(&settings.to_ini());
        for (host, pin) in &cases {
            assert_eq!(
                parsed.net.known_host(host),
                Some(pin.as_str()),
                "{host} must not silently become first-use trust"
            );
        }
        assert_eq!(parsed, settings);
    }

    #[test]
    fn hand_written_pin_lines_keep_comment_markers() {
        let text = "\
[net]
known_host.semi=;abc
known_host.hash=#def
known_host.spaced = value ; still pin text
";
        let settings = EngineSettings::from_ini(text);
        assert_eq!(settings.net.known_host("semi"), Some(";abc"));
        assert_eq!(settings.net.known_host("hash"), Some("#def"));
        assert_eq!(settings.net.known_host("spaced"), Some("value ; still pin text"));
    }

    #[test]
    fn uppercase_pin_prefix_is_not_dropped_to_first_use_trust() {
        // Keys are case-insensitive everywhere else in the INI, so the opaque
        // pin branch must match its prefix the same way: dropping the line
        // would silently downgrade the host to first-use trust.
        let text = "\
[NET]
KNOWN_HOST.upper=;corrupt-pin
Known_Host.mixed=#also-corrupt
";
        let settings = EngineSettings::from_ini(text);
        assert_eq!(settings.net.known_host("upper"), Some(";corrupt-pin"));
        assert_eq!(settings.net.known_host("mixed"), Some("#also-corrupt"));
    }

    #[test]
    fn multibyte_text_before_a_pin_prefix_does_not_panic() {
        // Byte 11 of this line lands inside the sixth 'é' (5 x 2 + 1), so a
        // str slice at the prefix length would panic. It must fall through to
        // the generic parser instead.
        let text = "[net]\nééééééx=pin\n";
        let settings = EngineSettings::from_ini(text);
        assert!(settings.net.known_hosts.is_empty());
    }
}
