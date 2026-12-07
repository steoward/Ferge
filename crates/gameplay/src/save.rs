//! Versioned, checksummed native save slots.
//!
//! Grand-V keeps its Story and Sandbox saves in browser storage, which is
//! scoped to the launcher origin, can be cleared by the browser, and is capped
//! by the storage quota. Ferge writes real files: one slot per mode, atomic
//! replace, CRC-protected payload and an explicit format version so an old save
//! is rejected with a clear error instead of crashing the game.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SAVE_MAGIC: [u8; 4] = *b"FRGS";
pub const SAVE_FORMAT_VERSION: u16 = 1;
pub const MAX_SLOTS: u8 = 9;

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
    pub flags: u64,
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

    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(96);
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

        let mut out = Vec::with_capacity(payload.len() + 16);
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
        if version != SAVE_FORMAT_VERSION {
            return Err(SaveError::UnsupportedVersion(version));
        }
        let length = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
        let payload_start: usize = 10;
        let payload_end = payload_start
            .checked_add(length)
            .ok_or(SaveError::Corrupt("payload length overflow"))?;
        if payload_end + 4 > bytes.len() {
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

        Self::decode_payload(payload)
    }

    fn decode_payload(payload: &[u8]) -> Result<Self, SaveError> {
        let mut reader = Reader::new(payload);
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
        };
        save.sanitize();
        Ok(save)
    }

    /// Replaces non-finite or out-of-range values so a hand-edited save cannot
    /// poison the simulation.
    pub fn sanitize(&mut self) {
        self.slot = self.slot.clamp(1, MAX_SLOTS);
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
            for value in &mut vehicle.rotation {
                *value = finite_or(*value, 0.0);
            }
            if vehicle.rotation[3] == 0.0 {
                vehicle.rotation = [0.0, 0.0, 0.0, 1.0];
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
    }

    /// Writes the slot atomically and returns its path.
    pub fn write_slot(&self, directory: &Path) -> Result<PathBuf, SaveError> {
        let path = slot_path(directory, self.mode, self.slot);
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
        let path = slot_path(directory, mode, slot);
        let bytes = std::fs::read(&path)?;
        let mut save = Self::decode(&bytes)?;
        save.mode = mode;
        save.slot = slot.clamp(1, MAX_SLOTS);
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

/// File name of one slot. Story and Sandbox never collide.
pub fn slot_path(directory: &Path, mode: GameMode, slot: u8) -> PathBuf {
    directory.join(format!("{}_{:02}.fgs", mode.as_str(), slot))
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
