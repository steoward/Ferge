//! Versioned, checksummed native save slots.
//!
//! Ferge stores Story and Sandbox saves in separate files. Each write uses
//! atomic replacement, a CRC-protected payload and an explicit version so
//! incompatible saves can be rejected before loading.
//!
//! # Payload versions
//!
//! Version 1 is the original payload: the world position, vehicle, cash and the
//! free-form `flags` word. Version 2 appends the new world state (wanted,
//! ambient, the active mission id, the vehicle catalog, map waypoints) and the
//! progression fields (money, completed missions, unlocked activities) after
//! the version 1 fields. The migration is therefore explicit: a reader parses
//! the version 1 prefix exactly as before, then either stops (version 1) or
//! reads the extension block (version 2). Every extension field has a
//! documented default that a migrated version 1 save receives, and
//! [`SaveGame::encode`] only ever writes version 2.
//!
//! The Prologue keeps its own version tag for the mission state it packs into
//! [`SaveGame::flags`] and [`SaveGame::drift_score`] (`INVENTORY_VERSION` in
//! `prologue/src/app.rs`). That scheme versions the *contents* of two opaque
//! fields; this header versions the file layout. They are independent: version
//! 2 keeps both fields byte for byte, so a Prologue payload written under the
//! version 1 file format still decodes unchanged after migration.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SAVE_MAGIC: [u8; 4] = *b"FRGS";
/// Payload version written by [`SaveGame::encode`].
pub const SAVE_FORMAT_VERSION: u16 = 2;
/// Original payload version. Still read; it migrates into version 2 on load.
pub const SAVE_FORMAT_VERSION_V1: u16 = 1;
pub const MAX_SLOTS: u8 = 9;

/// Wanted star levels the format carries (the Prologue's `wanted::MAX_STARS`).
pub const MAX_WANTED_STARS: u8 = 5;
/// Longest mission or activity id, in UTF-8 bytes.
pub const MAX_SAVE_ID_LEN: usize = 64;
/// Most vehicle catalog codes one save carries.
pub const MAX_VEHICLE_CATALOG: usize = 64;
/// Most map waypoints one save carries.
pub const MAX_MAP_WAYPOINTS: usize = 32;
/// Most completed mission ids one save carries.
pub const MAX_COMPLETED_MISSIONS: usize = 64;
/// Most unlocked activity ids one save carries.
pub const MAX_UNLOCKED_ACTIVITIES: usize = 64;

const FLAG_HAS_VEHICLE: u16 = 1 << 0;
const FLAG_ENGINE_RUNNING: u16 = 1 << 1;

/// Which campaign the save belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GameMode {
    #[default]
    Story,
    Sandbox,
}

impl GameMode {
    pub fn as_str(self) -> &'static str {
        match self {
            GameMode::Story => "story",
            GameMode::Sandbox => "sandbox",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "story" => Some(GameMode::Story),
            "sandbox" => Some(GameMode::Sandbox),
            _ => None,
        }
    }
}

/// Serializable vehicle state (position, orientation and drivetrain).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleSnapshot {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub linear_velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub gear: i32,
    pub engine_rpm: f32,
    pub engine_running: bool,
}

impl Default for VehicleSnapshot {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            linear_velocity: [0.0; 3],
            angular_velocity: [0.0; 3],
            gear: 1,
            engine_rpm: 800.0,
            engine_running: true,
        }
    }
}

/// Wanted-system state restored on load (payload version 2).
///
/// Mirrors the persistent part of the Prologue's `Wanted`: the current level,
/// accumulated heat, the police search centre and how long the player has been
/// hidden or outside it. Active waves are not saved; the response respawns
/// them from the level on load.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WantedSnapshot {
    /// Star level, `0..=MAX_WANTED_STARS`.
    pub level: u8,
    /// Accumulated crime heat.
    pub heat: f32,
    /// Last known search centre.
    pub search_center: [f32; 3],
    /// Seconds hidden or outside the search area.
    pub search_time: f32,
    /// Seconds outside the search area.
    pub escape_time: f32,
    /// Whether the player was hidden.
    pub hidden: bool,
    /// Whether heat was decaying.
    pub evading: bool,
}

/// Ambient-life state restored on load (payload version 2).
///
/// Ambient bodies are respawned around the player, so a save keeps only what
/// makes the simulation deterministic again: the RNG seed and elapsed time.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AmbientSnapshot {
    /// Deterministic RNG seed.
    pub seed: u64,
    /// Elapsed simulation time in seconds.
    pub sim_time: f32,
}

/// One marker on the map screen (payload version 2).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MapWaypoint {
    /// World-space point on the map plane, as `(x, z)`.
    pub position: [f32; 2],
    /// Marker kind. The game assigns the meaning; `ow-gameplay` only stores it.
    pub kind: u8,
}

/// Everything a slot needs to resume play.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveGame {
    pub mode: GameMode,
    pub slot: u8,
    pub saved_at_unix: u64,
    pub playtime_secs: f64,
    /// Mission / progress stage index.
    pub mission_stage: u32,
    /// 0 = primary character, 1 = second character (prologue switching).
    pub character: u8,
    pub player_position: [f32; 3],
    pub player_yaw: f32,
    pub player_health: f32,
    pub cash: u32,
    pub vehicle: Option<VehicleSnapshot>,
    pub weather: u8,
    pub time_hours: f32,
    pub drift_score: u64,
    /// Bitfield for free-form progress flags (collected items, unlocks, ...).
    ///
    /// The Prologue packs its own versioned mission payload here; see the
    /// module docs on how that scheme relates to the file format version.
    pub flags: u64,

    // -- payload version 2 --------------------------------------------------
    /// Wanted-system state. Default on a migrated version 1 save.
    pub wanted: WantedSnapshot,
    /// Ambient-life state. Default on a migrated version 1 save.
    pub ambient: AmbientSnapshot,
    /// Id of the mission being played, if any.
    pub mission_id: Option<String>,
    /// Vehicle catalog codes the player has unlocked. The game owns the code
    /// space; `ow-gameplay` only stores and bounds it.
    pub vehicle_catalog: Vec<u16>,
    /// Player-set map waypoints.
    pub map_waypoints: Vec<MapWaypoint>,
    /// Persistent player balance. [`Self::cash`] is the on-mission counter the
    /// Prologue has always written; `money` is the banked total.
    pub money: u64,
    /// Ids of missions the player has completed.
    pub completed_missions: Vec<String>,
    /// Ids of side activities the player has unlocked.
    pub unlocked_activities: Vec<String>,
}

impl Default for SaveGame {
    fn default() -> Self {
        Self {
            mode: GameMode::Story,
            slot: 1,
            saved_at_unix: 0,
            playtime_secs: 0.0,
            mission_stage: 0,
            character: 0,
            player_position: [0.0; 3],
            player_yaw: 0.0,
            player_health: 100.0,
            cash: 0,
            vehicle: None,
            weather: 0,
            time_hours: 12.0,
            drift_score: 0,
            flags: 0,
            wanted: WantedSnapshot::default(),
            ambient: AmbientSnapshot::default(),
            mission_id: None,
            vehicle_catalog: Vec::new(),
            map_waypoints: Vec::new(),
            money: 0,
            completed_missions: Vec::new(),
            unlocked_activities: Vec::new(),
        }
    }
}

impl SaveGame {
    /// A new save stamped with the current wall-clock time.
    pub fn new(mode: GameMode, slot: u8) -> Self {
        Self {
            mode,
            slot,
            saved_at_unix: now_unix(),
            ..Default::default()
        }
    }

    /// Renders a human-readable summary for the load menu.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        let hours = (self.playtime_secs / 3600.0) as u32;
        let minutes = ((self.playtime_secs % 3600.0) / 60.0) as u32;
        let _ = write!(
            out,
            "{} slot {}/{:<9} stage {}  ${}  {}h{:02}m",
            self.mode.as_str(),
            self.slot,
            "",
            self.mission_stage,
            self.cash,
            hours,
            minutes
        );
        out
    }

    /// Encodes the save as a version 2 file.
    ///
    /// Variable-length fields saturate at their documented caps: lists keep
    /// their first entries and ids keep their longest UTF-8 prefix, so the
    /// output is always decodable. Use [`Self::write_slot`] to also sanitise
    /// numeric state before writing.
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(192);
        // -- version 1 prefix (unchanged by version 2) ----------------------
        payload.push(self.mode as u8);
        payload.push(self.slot);
        let mut flags = 0u16;
        if self.vehicle.is_some() {
            flags |= FLAG_HAS_VEHICLE;
        }
        if self.vehicle.map(|v| v.engine_running).unwrap_or(false) {
            flags |= FLAG_ENGINE_RUNNING;
        }
        payload.extend_from_slice(&flags.to_le_bytes());
        payload.extend_from_slice(&self.saved_at_unix.to_le_bytes());
        payload.extend_from_slice(&self.playtime_secs.to_le_bytes());
        payload.extend_from_slice(&self.mission_stage.to_le_bytes());
        payload.push(self.character);
        write_vec3(&mut payload, self.player_position);
        payload.extend_from_slice(&self.player_yaw.to_le_bytes());
        payload.extend_from_slice(&self.player_health.to_le_bytes());
        payload.extend_from_slice(&self.cash.to_le_bytes());

        if let Some(vehicle) = self.vehicle {
            write_vec3(&mut payload, vehicle.position);
            for component in vehicle.rotation {
                payload.extend_from_slice(&component.to_le_bytes());
            }
            write_vec3(&mut payload, vehicle.linear_velocity);
            write_vec3(&mut payload, vehicle.angular_velocity);
            payload.extend_from_slice(&vehicle.gear.to_le_bytes());
            payload.extend_from_slice(&vehicle.engine_rpm.to_le_bytes());
        }

        payload.push(self.weather);
        payload.extend_from_slice(&self.time_hours.to_le_bytes());
        payload.extend_from_slice(&self.drift_score.to_le_bytes());
        payload.extend_from_slice(&self.flags.to_le_bytes());

        // -- version 2 extension -------------------------------------------
        payload.push(self.wanted.level.min(MAX_WANTED_STARS));
        payload.extend_from_slice(&self.wanted.heat.to_le_bytes());
        write_vec3(&mut payload, self.wanted.search_center);
        payload.extend_from_slice(&self.wanted.search_time.to_le_bytes());
        payload.extend_from_slice(&self.wanted.escape_time.to_le_bytes());
        payload.push(self.wanted.hidden as u8);
        payload.push(self.wanted.evading as u8);

        payload.extend_from_slice(&self.ambient.seed.to_le_bytes());
        payload.extend_from_slice(&self.ambient.sim_time.to_le_bytes());

        write_optional_string(&mut payload, self.mission_id.as_deref());

        let catalog = &self.vehicle_catalog
            [..self.vehicle_catalog.len().min(MAX_VEHICLE_CATALOG)];
        payload.extend_from_slice(&(catalog.len() as u16).to_le_bytes());
        for code in catalog {
            payload.extend_from_slice(&code.to_le_bytes());
        }

        let waypoints = &self.map_waypoints[..self.map_waypoints.len().min(MAX_MAP_WAYPOINTS)];
        payload.extend_from_slice(&(waypoints.len() as u16).to_le_bytes());
        for waypoint in waypoints {
            payload.extend_from_slice(&waypoint.position[0].to_le_bytes());
            payload.extend_from_slice(&waypoint.position[1].to_le_bytes());
            payload.push(waypoint.kind);
        }

        payload.extend_from_slice(&self.money.to_le_bytes());
        write_id_list(&mut payload, &self.completed_missions, MAX_COMPLETED_MISSIONS);
        write_id_list(
            &mut payload,
            &self.unlocked_activities,
            MAX_UNLOCKED_ACTIVITIES,
        );

        let mut out = Vec::with_capacity(payload.len() + 14);
        out.extend_from_slice(&SAVE_MAGIC);
        out.extend_from_slice(&SAVE_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&crc32(&payload).to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SaveError> {
        if bytes.len() < 14 {
            return Err(SaveError::Corrupt("file shorter than the save header"));
        }
        if bytes[0..4] != SAVE_MAGIC {
            return Err(SaveError::BadMagic);
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != SAVE_FORMAT_VERSION && version != SAVE_FORMAT_VERSION_V1 {
            return Err(SaveError::UnsupportedVersion(version));
        }
        let length = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
        let payload_start: usize = 10;
        let payload_end = payload_start
            .checked_add(length)
            .ok_or(SaveError::Corrupt("payload length overflow"))?;
        // Checked so a hostile length cannot overflow `usize` on 32-bit targets.
        let checksum_end = payload_end
            .checked_add(4)
            .ok_or(SaveError::Corrupt("payload length overflow"))?;
        if checksum_end > bytes.len() {
            return Err(SaveError::Corrupt("payload extends past end of file"));
        }
        let payload = &bytes[payload_start..payload_end];
        let expected = u32::from_le_bytes([
            bytes[payload_end],
            bytes[payload_end + 1],
            bytes[payload_end + 2],
            bytes[payload_end + 3],
        ]);
        if crc32(payload) != expected {
            return Err(SaveError::Corrupt("checksum mismatch"));
        }

        Self::decode_payload(payload, version)
    }

    /// Parses one payload.
    ///
    /// The version 1 prefix is parsed identically for both versions; the
    /// version 2 block is read only for a version 2 file, so a version 1 save
    /// migrates by keeping the documented [`Default`] of every extension field.
    fn decode_payload(payload: &[u8], version: u16) -> Result<Self, SaveError> {
        let mut reader = Reader::new(payload);
        // -- version 1 prefix (unchanged by version 2) ----------------------
        let mode = match reader.u8()? {
            0 => GameMode::Story,
            1 => GameMode::Sandbox,
            other => return Err(SaveError::CorruptValue("mode", other as u32)),
        };
        let slot = reader.u8()?;
        let flags = reader.u16()?;
        let saved_at_unix = reader.u64()?;
        let playtime_secs = reader.f64()?;
        let mission_stage = reader.u32()?;
        let character = reader.u8()?;
        let player_position = reader.vec3()?;
        let player_yaw = reader.f32()?;
        let player_health = reader.f32()?;
        let cash = reader.u32()?;

        let vehicle = if flags & FLAG_HAS_VEHICLE != 0 {
            let position = reader.vec3()?;
            let rotation = [
                reader.f32()?,
                reader.f32()?,
                reader.f32()?,
                reader.f32()?,
            ];
            let linear_velocity = reader.vec3()?;
            let angular_velocity = reader.vec3()?;
            let gear = reader.i32()?;
            let engine_rpm = reader.f32()?;
            Some(VehicleSnapshot {
                position,
                rotation,
                linear_velocity,
                angular_velocity,
                gear,
                engine_rpm,
                engine_running: flags & FLAG_ENGINE_RUNNING != 0,
            })
        } else {
            None
        };

        let weather = reader.u8()?;
        let time_hours = reader.f32()?;
        let drift_score = reader.u64()?;
        let progress_flags = reader.u64()?;

        let mut save = SaveGame {
            mode,
            slot,
            saved_at_unix,
            playtime_secs,
            mission_stage,
            character,
            player_position,
            player_yaw,
            player_health,
            cash,
            vehicle,
            weather,
            time_hours,
            drift_score,
            flags: progress_flags,
            ..Default::default()
        };

        // -- version 2 extension -------------------------------------------
        match version {
            SAVE_FORMAT_VERSION_V1 => {
                // Migration: the extension fields keep their defaults.
            }
            SAVE_FORMAT_VERSION => {
                save.wanted = WantedSnapshot {
                    level: reader.u8()?,
                    heat: reader.f32()?,
                    search_center: reader.vec3()?,
                    search_time: reader.f32()?,
                    escape_time: reader.f32()?,
                    hidden: reader.flag("wanted.hidden")?,
                    evading: reader.flag("wanted.evading")?,
                };
                save.ambient = AmbientSnapshot {
                    seed: reader.u64()?,
                    sim_time: reader.f32()?,
                };
                save.mission_id = reader.optional_string("mission_id", MAX_SAVE_ID_LEN)?;
                save.vehicle_catalog =
                    reader.u16_list("vehicle_catalog", MAX_VEHICLE_CATALOG)?;
                save.map_waypoints = reader.map_waypoints()?;
                save.money = reader.u64()?;
                save.completed_missions =
                    reader.string_list("completed_missions", MAX_COMPLETED_MISSIONS)?;
                save.unlocked_activities =
                    reader.string_list("unlocked_activities", MAX_UNLOCKED_ACTIVITIES)?;
            }
            other => return Err(SaveError::UnsupportedVersion(other)),
        }

        // The payload is exactly the documented fields: no forward-compatible
        // slack, so a hand-edited length cannot smuggle bytes past the parser.
        reader.finish()?;
        save.sanitize();
        Ok(save)
    }

    /// Replaces non-finite or out-of-range values so a hand-edited save cannot
    /// poison the simulation.
    pub fn sanitize(&mut self) {
        self.slot = self.slot.clamp(1, MAX_SLOTS);
        self.character = self.character.min(1);
        if !self.playtime_secs.is_finite() || self.playtime_secs < 0.0 {
            self.playtime_secs = 0.0;
        }
        for value in &mut self.player_position {
            *value = finite_or(*value, 0.0);
        }
        self.player_yaw = finite_or(self.player_yaw, 0.0);
        self.player_health = finite_or(self.player_health, 100.0).clamp(0.0, 1000.0);
        self.time_hours = if self.time_hours.is_finite() {
            self.time_hours.rem_euclid(24.0)
        } else {
            12.0
        };
        if let Some(vehicle) = self.vehicle.as_mut() {
            for value in &mut vehicle.position {
                *value = finite_or(*value, 0.0);
            }
            // Normalize instead of component-wise fallback: a valid 180-degree
            // turn has w == 0 and must not collapse to identity, while a
            // non-finite or zero quaternion has no direction and does.
            let rotation_len_sq: f32 = vehicle.rotation.iter().map(|c| c * c).sum();
            if !rotation_len_sq.is_finite() || rotation_len_sq <= f32::EPSILON {
                vehicle.rotation = [0.0, 0.0, 0.0, 1.0];
            } else {
                let inv_len = 1.0 / rotation_len_sq.sqrt();
                for component in &mut vehicle.rotation {
                    *component *= inv_len;
                }
            }
            for value in &mut vehicle.linear_velocity {
                *value = finite_or(*value, 0.0);
            }
            for value in &mut vehicle.angular_velocity {
                *value = finite_or(*value, 0.0);
            }
            vehicle.gear = vehicle.gear.clamp(-1, 6);
            vehicle.engine_rpm = finite_or(vehicle.engine_rpm, 800.0).clamp(0.0, 12000.0);
        }
        // Version 2 state follows the same policy as the version 1 floats:
        // structural problems are typed errors in `decode`, while non-finite
        // numbers are repaired here so a hand-edited save cannot poison the
        // simulation.
        self.wanted.level = self.wanted.level.min(MAX_WANTED_STARS);
        self.wanted.heat = finite_or(self.wanted.heat, 0.0).max(0.0);
        for value in &mut self.wanted.search_center {
            *value = finite_or(*value, 0.0);
        }
        self.wanted.search_time = finite_or(self.wanted.search_time, 0.0).max(0.0);
        self.wanted.escape_time = finite_or(self.wanted.escape_time, 0.0).max(0.0);
        self.ambient.sim_time = finite_or(self.ambient.sim_time, 0.0).max(0.0);
        for waypoint in &mut self.map_waypoints {
            for value in &mut waypoint.position {
                *value = finite_or(*value, 0.0);
            }
        }
    }

    /// Writes the slot atomically and returns its path.
    pub fn write_slot(&self, directory: &Path) -> Result<PathBuf, SaveError> {
        let slot = checked_slot(self.slot)?;
        let path = slot_path(directory, self.mode, slot);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = self.clone().sanitized_save().encode();
        write_atomic(&path, &bytes)?;
        Ok(path)
    }

    fn sanitized_save(mut self) -> Self {
        self.sanitize();
        self
    }

    pub fn read_slot(directory: &Path, mode: GameMode, slot: u8) -> Result<Self, SaveError> {
        let slot = checked_slot(slot)?;
        let path = slot_path(directory, mode, slot);
        let bytes = std::fs::read(&path)?;
        let mut save = Self::decode(&bytes)?;
        save.mode = mode;
        save.slot = slot;
        Ok(save)
    }

    /// Loads the newest slot of a mode, if any exist.
    pub fn load_latest(directory: &Path, mode: GameMode) -> Option<Self> {
        list_slots(directory, mode)
            .into_iter()
            .max_by_key(|info| info.saved_at_unix)
            .and_then(|info| Self::read_slot(directory, mode, info.slot).ok())
    }
}

/// Writes through a sibling temp file and renames, so an interrupted save can
/// never leave a half-written slot behind.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write as _;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            Err(err)
        }
    }
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

fn write_vec3(out: &mut Vec<u8>, values: [f32; 3]) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

/// Longest prefix of `text` at most `max` bytes, cut on a char boundary so a
/// saturated id stays valid UTF-8.
fn utf8_prefix(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Writes an optional id: a presence byte, then the bounded string. An empty id
/// is written as absent, because a present id is never empty on decode.
fn write_optional_string(out: &mut Vec<u8>, text: Option<&str>) {
    match text.filter(|text| !text.is_empty()) {
        Some(text) => {
            out.push(1);
            let text = utf8_prefix(text, MAX_SAVE_ID_LEN);
            out.extend_from_slice(&(text.len() as u16).to_le_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        None => out.push(0),
    }
}

/// Writes a bounded list of ids, keeping the first `max` entries.
fn write_id_list(out: &mut Vec<u8>, ids: &[String], max: usize) {
    let ids = &ids[..ids.len().min(max)];
    out.extend_from_slice(&(ids.len() as u16).to_le_bytes());
    for id in ids {
        let id = utf8_prefix(id, MAX_SAVE_ID_LEN);
        out.extend_from_slice(&(id.len() as u16).to_le_bytes());
        out.extend_from_slice(id.as_bytes());
    }
}

/// File name of one slot. Story and Sandbox never collide.
///
/// `slot` is used verbatim; callers that touch the filesystem validate it
/// first so an out-of-range slot cannot create an orphan file.
pub fn slot_path(directory: &Path, mode: GameMode, slot: u8) -> PathBuf {
    directory.join(format!("{}_{:02}.fgs", mode.as_str(), slot))
}

/// Validates a slot number against the `1..=MAX_SLOTS` range of the format.
fn checked_slot(slot: u8) -> Result<u8, SaveError> {
    if (1..=MAX_SLOTS).contains(&slot) {
        Ok(slot)
    } else {
        Err(SaveError::CorruptValue("slot", slot as u32))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlotInfo {
    pub mode: GameMode,
    pub slot: u8,
    pub saved_at_unix: u64,
    pub playtime_secs: f64,
    pub mission_stage: u32,
    pub path: PathBuf,
}

/// Lists readable slots for a mode, skipping corrupt or foreign files.
pub fn list_slots(directory: &Path, mode: GameMode) -> Vec<SlotInfo> {
    let mut slots = Vec::new();
    for slot in 1..=MAX_SLOTS {
        let path = slot_path(directory, mode, slot);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(save) = SaveGame::decode(&bytes) else {
            continue;
        };
        slots.push(SlotInfo {
            mode,
            slot,
            saved_at_unix: save.saved_at_unix,
            playtime_secs: save.playtime_secs,
            mission_stage: save.mission_stage,
            path,
        });
    }
    slots
}

pub fn delete_slot(directory: &Path, mode: GameMode, slot: u8) -> Result<(), SaveError> {
    let slot = checked_slot(slot)?;
    let path = slot_path(directory, mode, slot);
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SaveError::Io(err)),
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], SaveError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(SaveError::Corrupt("offset overflow"))?;
        if end > self.data.len() {
            return Err(SaveError::Corrupt("truncated payload"));
        }
        let slice = &self.data[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, SaveError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, SaveError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, SaveError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i32(&mut self) -> Result<i32, SaveError> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64, SaveError> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn f32(&mut self) -> Result<f32, SaveError> {
        Ok(f32::from_bits(self.u32()?))
    }

    fn f64(&mut self) -> Result<f64, SaveError> {
        Ok(f64::from_bits(self.u64()?))
    }

    fn vec3(&mut self) -> Result<[f32; 3], SaveError> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }

    /// A 0/1 boolean; any other byte is a typed error instead of a silent
    /// truthy value.
    fn flag(&mut self, field: &'static str) -> Result<bool, SaveError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(SaveError::CorruptValue(field, u32::from(other))),
        }
    }

    /// A bounded, non-empty UTF-8 string.
    fn string(&mut self, field: &'static str, max: usize) -> Result<String, SaveError> {
        let len = self.u16()? as usize;
        if len == 0 || len > max {
            return Err(SaveError::CorruptValue(field, len as u32));
        }
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| SaveError::Corrupt("string is not UTF-8"))
    }

    fn optional_string(
        &mut self,
        field: &'static str,
        max: usize,
    ) -> Result<Option<String>, SaveError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.string(field, max)?)),
            other => Err(SaveError::CorruptValue(field, u32::from(other))),
        }
    }

    /// A bounded element count. The cap is checked before anything is
    /// allocated or read, so a hostile count cannot drive a huge allocation.
    fn count(&mut self, field: &'static str, max: usize) -> Result<usize, SaveError> {
        let count = self.u16()? as usize;
        if count > max {
            return Err(SaveError::CorruptValue(field, count as u32));
        }
        Ok(count)
    }

    fn u16_list(&mut self, field: &'static str, max: usize) -> Result<Vec<u16>, SaveError> {
        let count = self.count(field, max)?;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(self.u16()?);
        }
        Ok(out)
    }

    fn string_list(
        &mut self,
        field: &'static str,
        max: usize,
    ) -> Result<Vec<String>, SaveError> {
        let count = self.count(field, max)?;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(self.string(field, MAX_SAVE_ID_LEN)?);
        }
        Ok(out)
    }

    fn map_waypoints(&mut self) -> Result<Vec<MapWaypoint>, SaveError> {
        let count = self.count("map_waypoints", MAX_MAP_WAYPOINTS)?;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(MapWaypoint {
                position: [self.f32()?, self.f32()?],
                kind: self.u8()?,
            });
        }
        Ok(out)
    }

    /// Rejects trailing bytes: the payload must be exactly the fields the
    /// version documents.
    fn finish(&self) -> Result<(), SaveError> {
        if self.offset == self.data.len() {
            Ok(())
        } else {
            Err(SaveError::Corrupt("trailing payload bytes"))
        }
    }
}

#[derive(Debug)]
pub enum SaveError {
    Io(io::Error),
    BadMagic,
    UnsupportedVersion(u16),
    Corrupt(&'static str),
    CorruptValue(&'static str, u32),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Io(err) => write!(f, "save I/O error: {err}"),
            SaveError::BadMagic => write!(f, "not a Ferge save file"),
            SaveError::UnsupportedVersion(v) => {
                write!(f, "unsupported save format version {v}")
            }
            SaveError::Corrupt(reason) => write!(f, "corrupt save: {reason}"),
            SaveError::CorruptValue(field, value) => {
                write!(f, "corrupt save: bad {field} value {value}")
            }
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SaveError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for SaveError {
    fn from(err: io::Error) -> Self {
        SaveError::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let unique = format!(
            "ferge_save_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn out_of_range_slots_are_rejected_instead_of_written() {
        let dir = temp_dir("slot_range");
        for slot in [0u8, MAX_SLOTS + 1] {
            let save = SaveGame::new(GameMode::Story, slot);
            assert!(matches!(
                save.write_slot(&dir),
                Err(SaveError::CorruptValue("slot", _))
            ));
            // No orphan file the rest of the API could never list or load.
            assert!(!slot_path(&dir, GameMode::Story, slot).exists());
            assert!(matches!(
                SaveGame::read_slot(&dir, GameMode::Story, slot),
                Err(SaveError::CorruptValue("slot", _))
            ));
            assert!(matches!(
                delete_slot(&dir, GameMode::Story, slot),
                Err(SaveError::CorruptValue("slot", _))
            ));
        }

        // A valid slot still round-trips.
        let mut save = SaveGame::new(GameMode::Story, 3);
        save.mission_stage = 5;
        save.write_slot(&dir).expect("write valid slot");
        assert_eq!(
            SaveGame::read_slot(&dir, GameMode::Story, 3)
                .expect("read valid slot")
                .mission_stage,
            5
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn vehicle_orientation_is_normalized_not_discarded() {
        let mut save = SaveGame::new(GameMode::Story, 1);

        // 180 degrees around Y: unit length but w == 0, a real orientation.
        save.vehicle = Some(VehicleSnapshot {
            rotation: [0.0, 1.0, 0.0, 0.0],
            ..VehicleSnapshot::default()
        });
        let rotation = SaveGame::decode(&save.encode())
            .expect("decode")
            .vehicle
            .expect("vehicle")
            .rotation;
        assert!((rotation[1] - 1.0).abs() < 1e-6);
        assert!(rotation[3].abs() < 1e-6);

        // Non-unit quaternions are renormalized.
        save.vehicle = Some(VehicleSnapshot {
            rotation: [0.0, 0.0, 0.0, 2.0],
            ..VehicleSnapshot::default()
        });
        let rotation = SaveGame::decode(&save.encode())
            .expect("decode")
            .vehicle
            .expect("vehicle")
            .rotation;
        assert_eq!(rotation, [0.0, 0.0, 0.0, 1.0]);

        // Degenerate or non-finite orientations fall back to identity.
        for bad in [
            [0.0; 4],
            [f32::NAN, 0.0, 0.0, 1.0],
            [f32::INFINITY, 0.0, 0.0, 1.0],
        ] {
            save.vehicle = Some(VehicleSnapshot {
                rotation: bad,
                ..VehicleSnapshot::default()
            });
            let rotation = SaveGame::decode(&save.encode())
                .expect("decode")
                .vehicle
                .expect("vehicle")
                .rotation;
            assert_eq!(rotation, [0.0, 0.0, 0.0, 1.0]);
        }
    }

    #[test]
    fn character_is_clamped_to_the_documented_range() {
        let mut save = SaveGame::new(GameMode::Story, 1);
        save.character = 7;
        assert_eq!(SaveGame::decode(&save.encode()).expect("decode").character, 1);
    }

    #[test]
    fn hostile_payload_length_is_rejected_without_overflow() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&SAVE_MAGIC);
        bytes.extend_from_slice(&SAVE_FORMAT_VERSION.to_le_bytes());
        // On 32-bit targets `10 + length` lands on usize::MAX, so the
        // following `+ 4` for the checksum must be checked, not wrapped.
        bytes.extend_from_slice(&(u32::MAX - 10).to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        assert!(matches!(SaveGame::decode(&bytes), Err(SaveError::Corrupt(_))));
    }

    #[test]
    fn truncation_at_every_offset_is_a_typed_error() {
        let mut save = SaveGame::new(GameMode::Sandbox, 2);
        save.vehicle = Some(VehicleSnapshot::default());
        let bytes = save.encode();

        // Every proper prefix is a short header, a payload that runs past the
        // end of the file, or a truncated checksum - never a panic and never a
        // silently accepted save.
        for len in 0..bytes.len() {
            assert!(
                SaveGame::decode(&bytes[..len]).is_err(),
                "a save truncated to {len} of {} bytes decoded",
                bytes.len()
            );
        }
        assert!(SaveGame::decode(&bytes).is_ok());
    }

    #[test]
    fn unknown_payload_mode_is_a_typed_error() {
        let bytes = SaveGame::new(GameMode::Story, 1).encode();
        let length = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
        let payload_end = 10 + length;
        let mut hostile = bytes;
        hostile[10] = 2; // Only 0 = Story and 1 = Sandbox exist.
        let crc = crc32(&hostile[10..payload_end]);
        hostile[payload_end..payload_end + 4].copy_from_slice(&crc.to_le_bytes());
        assert!(matches!(
            SaveGame::decode(&hostile),
            Err(SaveError::CorruptValue("mode", 2))
        ));
    }

    /// A version 1 payload with every float slot set to `bad`, wrapped in a
    /// valid header and a correct checksum: the shape a hand-edited save has
    /// once someone fixes the CRC. A save file is untrusted input, so `decode`
    /// has to survive this without a poisoned or out-of-range world state; it
    /// also exercises the v1 migration, which must not change any of these
    /// repairs.
    fn poisoned_save_bytes(bad: f32) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.push(GameMode::Story as u8);
        payload.push(1);
        payload.extend_from_slice(&(FLAG_HAS_VEHICLE | FLAG_ENGINE_RUNNING).to_le_bytes());
        payload.extend_from_slice(&0u64.to_le_bytes()); // saved_at_unix
        payload.extend_from_slice(&f64::NAN.to_le_bytes()); // playtime_secs
        payload.extend_from_slice(&0u32.to_le_bytes()); // mission_stage
        payload.push(0); // character
        for _ in 0..3 {
            payload.extend_from_slice(&bad.to_le_bytes()); // player_position
        }
        payload.extend_from_slice(&bad.to_le_bytes()); // player_yaw
        payload.extend_from_slice(&bad.to_le_bytes()); // player_health
        payload.extend_from_slice(&0u32.to_le_bytes()); // cash
        for _ in 0..13 {
            payload.extend_from_slice(&bad.to_le_bytes()); // vehicle pos/rot/velocities
        }
        payload.extend_from_slice(&i32::MIN.to_le_bytes()); // gear
        payload.extend_from_slice(&bad.to_le_bytes()); // engine_rpm
        payload.push(200); // weather
        payload.extend_from_slice(&bad.to_le_bytes()); // time_hours
        payload.extend_from_slice(&0u64.to_le_bytes()); // drift_score
        payload.extend_from_slice(&0u64.to_le_bytes()); // progress flags

        let mut out = Vec::new();
        out.extend_from_slice(&SAVE_MAGIC);
        out.extend_from_slice(&SAVE_FORMAT_VERSION_V1.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&crc32(&payload).to_le_bytes());
        out
    }

    #[test]
    fn a_hand_edited_save_loads_into_finite_in_range_state() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let bytes = poisoned_save_bytes(bad);
            let save = SaveGame::decode(&bytes)
                .unwrap_or_else(|err| panic!("a checksum-valid save must decode, got {err:?}"));
            assert!(
                save.player_position.iter().all(|value| value.is_finite()),
                "player_position survived as {:?}",
                save.player_position
            );
            assert!(save.player_yaw.is_finite(), "yaw survived as {}", save.player_yaw);
            assert!(
                (0.0..=1000.0).contains(&save.player_health),
                "health survived as {}",
                save.player_health
            );
            assert!(save.playtime_secs.is_finite() && save.playtime_secs >= 0.0);
            assert!(
                (0.0..24.0).contains(&save.time_hours),
                "time_hours survived as {}",
                save.time_hours
            );
            let vehicle = save.vehicle.expect("the vehicle flag was set");
            assert!(vehicle.position.iter().all(|value| value.is_finite()));
            assert!(vehicle.linear_velocity.iter().all(|value| value.is_finite()));
            assert!(vehicle.angular_velocity.iter().all(|value| value.is_finite()));
            let len_sq: f32 = vehicle.rotation.iter().map(|value| value * value).sum();
            assert!(
                (len_sq - 1.0).abs() < 1e-3,
                "rotation must come back a unit quaternion, got {len_sq}"
            );
            assert!((0.0..=12000.0).contains(&vehicle.engine_rpm));
            assert!((-1..=6).contains(&vehicle.gear), "gear survived as {}", vehicle.gear);
        }
    }

    #[test]
    fn corrupt_save_headers_are_typed_errors_not_silent_substitutions() {
        let valid = SaveGame::new(GameMode::Story, 1).encode();
        assert!(matches!(SaveGame::decode(&[]), Err(SaveError::Corrupt(_))));

        let mut bad_magic = valid.clone();
        bad_magic[0] ^= 0xFF;
        assert!(matches!(SaveGame::decode(&bad_magic), Err(SaveError::BadMagic)));

        let mut bad_version = valid.clone();
        bad_version[4] = 0xFF;
        bad_version[5] = 0x00;
        assert!(matches!(
            SaveGame::decode(&bad_version),
            Err(SaveError::UnsupportedVersion(0x00FF))
        ));

        let mut bad_checksum = valid.clone();
        let last = bad_checksum.len() - 1;
        bad_checksum[last] ^= 0xFF;
        assert!(matches!(SaveGame::decode(&bad_checksum), Err(SaveError::Corrupt(_))));

        let mut truncated = valid;
        truncated.truncate(truncated.len() - 6);
        assert!(matches!(SaveGame::decode(&truncated), Err(SaveError::Corrupt(_))));
    }

    // -- Payload versioning -------------------------------------------------

    /// Bytes version 2 appends to a version 1 payload with no mission id and
    /// empty collections: wanted (27) + ambient (12) + mission presence (1) +
    /// three counts and one money field (2 + 2 + 8 + 2 + 2).
    const V2_EXTENSION_LEN: usize = 56;
    /// Version 1 payload without a vehicle.
    const V1_PLAIN_LEN: usize = 70;
    /// Version 1 vehicle block (position, rotation, velocities, gear, rpm).
    const V1_VEHICLE_LEN: usize = 60;

    fn wrap_payload(version: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&SAVE_MAGIC);
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out.extend_from_slice(&crc32(payload).to_le_bytes());
        out
    }

    fn payload_of(file: &[u8]) -> Vec<u8> {
        let length = u32::from_le_bytes([file[6], file[7], file[8], file[9]]) as usize;
        file[10..10 + length].to_vec()
    }

    /// The exact payload a version 1 writer produced, every field non-default.
    fn v1_payload() -> Vec<u8> {
        let mut payload = Vec::new();
        payload.push(GameMode::Sandbox as u8);
        payload.push(3);
        payload.extend_from_slice(&(FLAG_HAS_VEHICLE | FLAG_ENGINE_RUNNING).to_le_bytes());
        payload.extend_from_slice(&1_700_000_000u64.to_le_bytes());
        payload.extend_from_slice(&1234.5f64.to_le_bytes());
        payload.extend_from_slice(&7u32.to_le_bytes());
        payload.push(1);
        write_vec3(&mut payload, [1.0, 2.0, 3.0]);
        payload.extend_from_slice(&0.5f32.to_le_bytes());
        payload.extend_from_slice(&90.0f32.to_le_bytes());
        payload.extend_from_slice(&555u32.to_le_bytes());
        write_vec3(&mut payload, [4.0, 5.0, 6.0]);
        for component in [0.0f32, 0.0, 0.0, 1.0] {
            payload.extend_from_slice(&component.to_le_bytes());
        }
        write_vec3(&mut payload, [7.0, 8.0, 9.0]);
        write_vec3(&mut payload, [0.1, 0.2, 0.3]);
        payload.extend_from_slice(&2i32.to_le_bytes());
        payload.extend_from_slice(&1500.0f32.to_le_bytes());
        payload.push(4);
        payload.extend_from_slice(&18.25f32.to_le_bytes());
        payload.extend_from_slice(&99u64.to_le_bytes());
        payload.extend_from_slice(&0xDEAD_BEEF_CAFE_F00Du64.to_le_bytes());
        payload
    }

    /// A save with every field set to a distinct, sanitize-stable value.
    fn populated_save() -> SaveGame {
        let mut save = SaveGame::new(GameMode::Sandbox, 4);
        save.saved_at_unix = 1_700_000_123;
        save.playtime_secs = 4321.5;
        save.mission_stage = 6;
        save.character = 1;
        save.player_position = [1.5, -2.0, 3.25];
        save.player_yaw = 1.25;
        save.player_health = 87.5;
        save.cash = 1234;
        save.vehicle = Some(VehicleSnapshot {
            position: [10.0, 0.5, -42.0],
            // 180 degrees around Y: unit length and exactly preserved.
            rotation: [0.0, 1.0, 0.0, 0.0],
            linear_velocity: [0.0, 0.0, 22.0],
            angular_velocity: [0.0, 0.2, 0.0],
            gear: 4,
            engine_rpm: 5200.0,
            engine_running: true,
        });
        save.weather = 4;
        save.time_hours = 18.25;
        save.drift_score = 12_345;
        save.flags = 0x1234_5678_9ABC_DEF0;
        save.wanted = WantedSnapshot {
            level: 3,
            heat: 42.5,
            search_center: [5.0, 0.0, -7.0],
            search_time: 2.5,
            escape_time: 1.5,
            hidden: true,
            evading: false,
        };
        save.ambient = AmbientSnapshot {
            seed: 0x5EED_A3B1_4C0F_2D77,
            sim_time: 321.25,
        };
        save.mission_id = Some("prologue-heist".to_string());
        save.vehicle_catalog = vec![0, 1, 2, 3];
        save.map_waypoints = vec![
            MapWaypoint {
                position: [12.5, -3.5],
                kind: 1,
            },
            MapWaypoint {
                position: [-8.0, 4.25],
                kind: 2,
            },
        ];
        save.money = 987_654_321_012;
        save.completed_missions = vec!["prologue-heist".to_string(), "district-chase".to_string()];
        save.unlocked_activities = vec!["street-race".to_string(), "robbery".to_string()];
        save
    }

    /// A version 1 file migrates field by field: every old field survives and
    /// every version 2 field takes its documented default.
    #[test]
    fn a_v1_save_migrates_every_v2_field_to_its_default() {
        let save = SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION_V1, &v1_payload()))
            .expect("a version 1 save migrates");

        // Version 1 fields, unchanged.
        assert_eq!(save.mode, GameMode::Sandbox);
        assert_eq!(save.slot, 3);
        assert_eq!(save.saved_at_unix, 1_700_000_000);
        assert_eq!(save.playtime_secs, 1234.5);
        assert_eq!(save.mission_stage, 7);
        assert_eq!(save.character, 1);
        assert_eq!(save.player_position, [1.0, 2.0, 3.0]);
        assert_eq!(save.player_yaw, 0.5);
        assert_eq!(save.player_health, 90.0);
        assert_eq!(save.cash, 555);
        assert_eq!(save.weather, 4);
        assert_eq!(save.time_hours, 18.25);
        assert_eq!(save.drift_score, 99);
        assert_eq!(save.flags, 0xDEAD_BEEF_CAFE_F00D);
        let vehicle = save.vehicle.expect("the vehicle flag was set");
        assert_eq!(vehicle.position, [4.0, 5.0, 6.0]);
        assert_eq!(vehicle.rotation, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(vehicle.gear, 2);
        assert_eq!(vehicle.engine_rpm, 1500.0);
        assert!(vehicle.engine_running);

        // Version 2 fields, one pin per field.
        assert_eq!(save.wanted, WantedSnapshot::default());
        assert_eq!(save.wanted.level, 0);
        assert_eq!(save.wanted.heat, 0.0);
        assert_eq!(save.wanted.search_center, [0.0; 3]);
        assert_eq!(save.wanted.search_time, 0.0);
        assert_eq!(save.wanted.escape_time, 0.0);
        assert!(!save.wanted.hidden);
        assert!(!save.wanted.evading);
        assert_eq!(save.ambient, AmbientSnapshot::default());
        assert_eq!(save.ambient.seed, 0);
        assert_eq!(save.ambient.sim_time, 0.0);
        assert_eq!(save.mission_id, None);
        assert!(save.vehicle_catalog.is_empty());
        assert!(save.map_waypoints.is_empty());
        assert_eq!(save.money, 0);
        assert!(save.completed_missions.is_empty());
        assert!(save.unlocked_activities.is_empty());
    }

    #[test]
    fn a_v2_round_trip_preserves_every_field() {
        let save = populated_save();
        let bytes = save.encode();
        assert_eq!(
            u16::from_le_bytes([bytes[4], bytes[5]]),
            SAVE_FORMAT_VERSION,
            "encode writes the current version"
        );
        let loaded = SaveGame::decode(&bytes).expect("a valid save decodes");
        assert_eq!(loaded, save);

        // Explicit pins for the version 2 block (struct equality covers the
        // rest, but these name every new field).
        assert_eq!(loaded.wanted, save.wanted);
        assert_eq!(loaded.ambient, save.ambient);
        assert_eq!(loaded.mission_id.as_deref(), Some("prologue-heist"));
        assert_eq!(loaded.vehicle_catalog, vec![0, 1, 2, 3]);
        assert_eq!(loaded.map_waypoints, save.map_waypoints);
        assert_eq!(loaded.money, 987_654_321_012);
        assert_eq!(loaded.completed_missions, save.completed_missions);
        assert_eq!(loaded.unlocked_activities, save.unlocked_activities);
    }

    /// The exact payload sizes pin the field order and widths: any inserted,
    /// dropped or resized field changes these numbers.
    #[test]
    fn the_v2_payload_layout_is_pinned() {
        let plain = payload_of(&SaveGame::new(GameMode::Story, 1).encode());
        assert_eq!(plain.len(), V1_PLAIN_LEN + V2_EXTENSION_LEN);

        let mut with_vehicle = SaveGame::new(GameMode::Story, 1);
        with_vehicle.vehicle = Some(VehicleSnapshot::default());
        let with_vehicle = payload_of(&with_vehicle.encode());
        assert_eq!(
            with_vehicle.len(),
            V1_PLAIN_LEN + V1_VEHICLE_LEN + V2_EXTENSION_LEN
        );
    }

    #[test]
    fn a_corrupted_v2_checksum_is_rejected() {
        let mut bytes = populated_save().encode();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        assert!(matches!(
            SaveGame::decode(&bytes),
            Err(SaveError::Corrupt("checksum mismatch"))
        ));

        // A payload byte flipped without fixing the CRC is caught the same way.
        let mut bytes = populated_save().encode();
        bytes[10] ^= 0xFF;
        assert!(matches!(
            SaveGame::decode(&bytes),
            Err(SaveError::Corrupt("checksum mismatch"))
        ));
    }

    #[test]
    fn trailing_payload_bytes_are_rejected_in_both_versions() {
        let mut payload = payload_of(&populated_save().encode());
        payload.push(0);
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)),
            Err(SaveError::Corrupt("trailing payload bytes"))
        ));

        // The version 1 migration is exact too: it has no slack for a future
        // field, which is what the version number is for.
        let mut payload = v1_payload();
        payload.push(0);
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION_V1, &payload)),
            Err(SaveError::Corrupt("trailing payload bytes"))
        ));
    }

    /// Every proper prefix of the version 2 block is a typed error: a
    /// truncated payload never decodes as a shorter valid save.
    #[test]
    fn every_truncation_of_the_v2_extension_is_a_typed_error() {
        let mut save = populated_save();
        save.vehicle = None;
        let file = save.encode();
        let payload = payload_of(&file);

        for end in V1_PLAIN_LEN..payload.len() {
            let bytes = wrap_payload(SAVE_FORMAT_VERSION, &payload[..end]);
            assert!(
                SaveGame::decode(&bytes).is_err(),
                "a version 2 payload cut to {end} of {} bytes decoded",
                payload.len()
            );
        }
        assert!(SaveGame::decode(&file).is_ok());
    }

    #[test]
    fn huge_collection_counts_are_typed_errors() {
        let base = payload_of(&SaveGame::new(GameMode::Story, 1).encode());
        assert_eq!(base.len(), V1_PLAIN_LEN + V2_EXTENSION_LEN);

        // Offsets in the version 2 block with an empty mission id and no lists.
        let counts = [
            (110usize, "vehicle_catalog", MAX_VEHICLE_CATALOG),
            (112, "map_waypoints", MAX_MAP_WAYPOINTS),
            (122, "completed_missions", MAX_COMPLETED_MISSIONS),
            (124, "unlocked_activities", MAX_UNLOCKED_ACTIVITIES),
        ];
        for (offset, field, max) in counts {
            for hostile in [(max + 1) as u16, u16::MAX] {
                let mut payload = base.clone();
                payload[offset..offset + 2].copy_from_slice(&hostile.to_le_bytes());
                match SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)) {
                    Err(SaveError::CorruptValue(name, value)) => {
                        assert_eq!(name, field);
                        assert_eq!(value, u32::from(hostile));
                    }
                    other => panic!("{field} count {hostile} decoded as {other:?}"),
                }
            }
        }
    }

    #[test]
    fn hostile_v2_field_values_are_typed_errors() {
        let base = payload_of(&SaveGame::new(GameMode::Story, 1).encode());

        let mut payload = base.clone();
        payload[95] = 2; // wanted.hidden
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)),
            Err(SaveError::CorruptValue("wanted.hidden", 2))
        ));

        let mut payload = base.clone();
        payload[96] = 0xFF; // wanted.evading
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)),
            Err(SaveError::CorruptValue("wanted.evading", 0xFF))
        ));

        let mut payload = base.clone();
        payload[109] = 2; // mission_id presence
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)),
            Err(SaveError::CorruptValue("mission_id", 2))
        ));

        // A present id is never empty.
        let mut payload = base.clone();
        payload[109] = 1;
        payload[110..112].copy_from_slice(&0u16.to_le_bytes());
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)),
            Err(SaveError::CorruptValue("mission_id", 0))
        ));

        // An id longer than the cap is rejected before it is read.
        let mut payload = base.clone();
        payload[109] = 1;
        payload[110..112].copy_from_slice(&((MAX_SAVE_ID_LEN + 1) as u16).to_le_bytes());
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)),
            Err(SaveError::CorruptValue("mission_id", 65))
        ));

        // A well-sized id with invalid UTF-8.
        let mut payload = base;
        payload[109] = 1;
        payload[110..112].copy_from_slice(&2u16.to_le_bytes());
        payload[112..114].copy_from_slice(&[0xFF, 0xFE]);
        assert!(matches!(
            SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload)),
            Err(SaveError::Corrupt("string is not UTF-8"))
        ));
    }

    #[test]
    fn non_finite_v2_state_is_sanitized() {
        let mut save = SaveGame::new(GameMode::Story, 1);
        save.map_waypoints = vec![MapWaypoint {
            position: [1.0, 2.0],
            kind: 3,
        }];
        let mut payload = payload_of(&save.encode());

        payload[70] = 200; // wanted.level: clamped
        payload[71..75].copy_from_slice(&f32::NAN.to_le_bytes()); // heat
        payload[75..79].copy_from_slice(&f32::INFINITY.to_le_bytes()); // search x
        payload[79..83].copy_from_slice(&f32::NEG_INFINITY.to_le_bytes()); // search y
        payload[83..87].copy_from_slice(&f32::NAN.to_le_bytes()); // search z
        payload[87..91].copy_from_slice(&f32::NAN.to_le_bytes()); // search time
        payload[91..95].copy_from_slice(&f32::NEG_INFINITY.to_le_bytes()); // escape time
        payload[105..109].copy_from_slice(&f32::NAN.to_le_bytes()); // ambient time
        payload[114..118].copy_from_slice(&f32::NAN.to_le_bytes()); // waypoint x
        payload[118..122].copy_from_slice(&f32::INFINITY.to_le_bytes()); // waypoint z

        let loaded = SaveGame::decode(&wrap_payload(SAVE_FORMAT_VERSION, &payload))
            .expect("a checksum-valid save must decode");
        assert_eq!(loaded.wanted.level, MAX_WANTED_STARS);
        assert_eq!(loaded.wanted.heat, 0.0);
        assert_eq!(loaded.wanted.search_center, [0.0; 3]);
        assert_eq!(loaded.wanted.search_time, 0.0);
        assert_eq!(loaded.wanted.escape_time, 0.0);
        assert_eq!(loaded.ambient.sim_time, 0.0);
        assert_eq!(
            loaded.map_waypoints,
            vec![MapWaypoint {
                position: [0.0, 0.0],
                kind: 3,
            }]
        );
    }

    #[test]
    fn encode_saturates_the_bounded_collections() {
        let mut save = SaveGame::new(GameMode::Story, 1);
        // 30 three-byte chars = 90 bytes. The 64-byte cap falls mid-character,
        // so the prefix must stop at 63 bytes (21 chars) to stay valid UTF-8.
        save.mission_id = Some("€".repeat(30));
        save.vehicle_catalog = (0..(MAX_VEHICLE_CATALOG as u16 + 5)).collect();
        save.map_waypoints = vec![
            MapWaypoint {
                position: [1.0, 2.0],
                kind: 7,
            };
            MAX_MAP_WAYPOINTS + 5
        ];
        save.completed_missions =
            vec!["m".repeat(MAX_SAVE_ID_LEN + 1); MAX_COMPLETED_MISSIONS + 5];
        save.unlocked_activities = vec!["a".to_string(); MAX_UNLOCKED_ACTIVITIES + 5];

        let loaded = SaveGame::decode(&save.encode()).expect("saturated output decodes");
        assert_eq!(loaded.mission_id, Some("€".repeat(21)));
        assert_eq!(
            loaded.vehicle_catalog,
            (0..MAX_VEHICLE_CATALOG as u16).collect::<Vec<_>>()
        );
        assert_eq!(loaded.map_waypoints.len(), MAX_MAP_WAYPOINTS);
        assert!(loaded.map_waypoints.iter().all(|waypoint| waypoint.kind == 7));
        assert_eq!(loaded.completed_missions.len(), MAX_COMPLETED_MISSIONS);
        assert!(loaded
            .completed_missions
            .iter()
            .all(|id| id.len() == MAX_SAVE_ID_LEN));
        assert_eq!(loaded.unlocked_activities.len(), MAX_UNLOCKED_ACTIVITIES);
    }

    #[test]
    fn a_future_payload_version_is_rejected() {
        let bytes = wrap_payload(3, &v1_payload());
        assert!(matches!(
            SaveGame::decode(&bytes),
            Err(SaveError::UnsupportedVersion(3))
        ));
    }
}