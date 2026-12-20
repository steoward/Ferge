//! Application shell: window, render loop, system ownership and frame assembly.
//!
//! The binary in `main.rs` only parses arguments and calls [`run`]; everything
//! else lives here so the loop can be exercised without duplicating setup.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ow_audio::EqBand;
use ow_gameplay::save::{GameMode, SaveError, SaveGame, VehicleSnapshot, MAX_SLOTS};
use ow_math::{Mat4, Vec2, Vec3, Vec4};
use ow_net::secure::AuthenticatedTrust;
use ow_net::state::EntityKind;
use ow_net::{Ed25519Identity, TofuStore};
use ow_platform::pacing::{FramePacer, PacerConfig};
use ow_platform::settings::{
    default_settings_path, user_data_dir, EngineSettings, GameModePreference,
};
use ow_platform::xinput::{Gamepad, GamepadButton};
use ow_platform::{FileSystem, NativeWindow};
use ow_render::gpu_deferred::GpuDeferred;
use ow_world::streaming::{SectorId, StreamRequest};

use crate::{
    activities::{ActivityOutcome, SideActivities},
    actors::{ActorState, PLAYER_HEIGHT},
    assets::{AssetLibrary, AssetRoots},
    audio::{Ambient, Audio, MusicSource, MusicState, Sound, Stinger},
    camera::{CameraMode, CameraRig},
    collision,
    free_roam::{
        FreeRoam, FreeRoamConfig, FreeRoamSaveError, MissionMarker, Refusal, WorldMode,
        MAX_WAYPOINTS,
    },
    fx::Fx,
    geom::{self, MeshBuf},
    hud::{self, AmmoGauge, HudExtras, HudState},
    input::{InputState, PlayerInput, Rumble},
    interiors::{DoorUpdate, InteriorError, InteriorSession, InteriorSet, PortalTransition},
    level::{District, Level, NavGraph, CASH_REQUIRED},
    menu::{
        key_vkey, MasterBusOptions, MenuAction, MenuFingerprint, MenuKeys, PauseMenu, StatusView,
        WeaponStatus,
    },
    mission::{
        stage_unit, Checkpoint, HitFeedback, InventorySnapshot, Mission, MissionEvent,
        SavedMissionPosition, Stage, WeaponSnapshot,
    },
    navigator::{FollowStatus, NavAgent, Navigator, Path as NavPath, PathCursor},
    missions::{Status, CHASE_MISSION_ID, STEALTH_MISSION_ID},
    netplay::{
        CoopConfig, CoopEvent, CoopHost, CoopInput, CoopJoin, NetplayConfig, NetplayEntity,
        NetplayError, NetplayMode, NetplaySession,
    },
    render::{self, CameraView, Renderer, ShadowCaster, ShadowKind, StreamApply},
    smoke::{SmokeRun, DEFAULT_SMOKE_FRAMES},
    ui,
    vehicles::Car,
    wanted::{SpawnSlot, UnitKind, Wanted, WantedEvent},
    weapons::{SwitchResult, Weapon, WeaponClass, WeaponKind, WeaponSlot},
    world_stream::WorldStream,
    FIXED_DT,
};

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Options {
    pub width: u32,
    pub height: u32,
    pub assets: Option<PathBuf>,
    /// Exit after this many frames.
    ///
    /// `Some(0)` runs no frames at all: the loop checks the budget before its
    /// first iteration and the final screenshot frame is skipped too, because
    /// there is no frame to capture.
    pub frames: Option<u64>,
    /// Drive the game with the scripted input sequence and validate the result.
    pub smoke: bool,
    /// Write one BMP screenshot.
    pub screenshot: Option<PathBuf>,
    /// Start with audio muted.
    pub no_audio: bool,
    /// Show the title card before the mission starts.
    pub splash: bool,
    /// Capture a frame every N frames (debug/observation).
    pub shot_every: Option<u64>,
    /// Base path for periodic captures (`<prefix>_<frame>.bmp`).
    pub shot_prefix: Option<PathBuf>,
    /// Render the opaque scene through the GPU deferred pipeline (default).
    pub gpu_deferred: bool,
    /// Skin characters in the G-buffer vertex shader instead of on the CPU.
    pub gpu_skinning: bool,
    /// Optional two-peer netplay session. Disabled by default, so
    /// single-player is untouched; `--netplay` fills it and [`NETPLAY_ENV`] is
    /// the fallback when the flag is absent (see [`resolve_netplay_config`]).
    pub netplay: NetplayConfig,
    /// Whether [`Self::netplay`] came from the command line.
    ///
    /// This is what lets an explicit `--netplay off` override a
    /// `FERGE_NETPLAY=host:...` environment value: a disabled config alone
    /// cannot be told apart from "the flag was not given".
    pub netplay_explicit: bool,
    /// One on/off flag per module of the frame pipeline (default: all on).
    pub systems: SystemFlags,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            assets: None,
            frames: None,
            smoke: false,
            screenshot: None,
            no_audio: false,
            splash: false,
            shot_every: None,
            shot_prefix: None,
            gpu_deferred: true,
            gpu_skinning: false,
            netplay: NetplayConfig::disabled(),
            netplay_explicit: false,
            systems: SystemFlags::all(),
        }
    }
}

// ---------------------------------------------------------------------------
// System order and module flags
// ---------------------------------------------------------------------------

/// One module of the app's fixed frame order.
///
/// The discriminants are the bit positions [`SystemFlags`] uses; the order
/// itself lives in [`SystemId::ORDER`] and is pinned by
/// `the_system_order_is_the_documented_one`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SystemId {
    Stream = 0,
    Ambient = 1,
    Navigator = 2,
    Actors = 3,
    Wanted = 4,
    Mission = 5,
    Audio = 6,
    Hud = 7,
    Render = 8,
    Netplay = 9,
}

impl SystemId {
    /// The one order the app runs its modules in: stream -> ambient ->
    /// navigator -> actors -> wanted -> mission -> audio -> HUD -> render ->
    /// netplay.
    ///
    /// This is the order from the wave-24 `app-wiring` package. Reordering the
    /// list reorders the game: the schedule test fails, and every flag
    /// combination is asserted to stay a subsequence of it.
    pub const ORDER: [SystemId; 10] = [
        SystemId::Stream,
        SystemId::Ambient,
        SystemId::Navigator,
        SystemId::Actors,
        SystemId::Wanted,
        SystemId::Mission,
        SystemId::Audio,
        SystemId::Hud,
        SystemId::Render,
        SystemId::Netplay,
    ];

    /// Number of modules; also the width of [`SystemFlags`].
    pub const COUNT: usize = Self::ORDER.len();

    /// Stable name used by the CLI (`--systems`, `--without`) and tests.
    pub fn name(self) -> &'static str {
        match self {
            SystemId::Stream => "stream",
            SystemId::Ambient => "ambient",
            SystemId::Navigator => "navigator",
            SystemId::Actors => "actors",
            SystemId::Wanted => "wanted",
            SystemId::Mission => "mission",
            SystemId::Audio => "audio",
            SystemId::Hud => "hud",
            SystemId::Render => "render",
            SystemId::Netplay => "netplay",
        }
    }

    /// Reverse of [`Self::name`], case-insensitive; unknown names are `None`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ORDER
            .into_iter()
            .find(|system| system.name().eq_ignore_ascii_case(name.trim()))
    }

    const fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

/// One on/off flag per module, so a failing system can be bisected from the
/// command line without a rebuild.
///
/// Every flag defaults ON for the shipped game; `--without NAME[,NAME...]`
/// turns modules off and `--systems NAME[,NAME...]` runs only those. See
/// [`Self::schedule`] for the fixed order the enabled ones run in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemFlags {
    bits: u16,
}

impl SystemFlags {
    /// Every module off (an empty schedule).
    pub const fn none() -> Self {
        Self { bits: 0 }
    }

    /// Every module on, the shipped default.
    pub const fn all() -> Self {
        Self {
            bits: (1 << SystemId::COUNT) - 1,
        }
    }

    /// Whether `system` runs.
    pub const fn enabled(self, system: SystemId) -> bool {
        self.bits & system.bit() != 0
    }

    /// Turns one module on or off.
    pub fn set(&mut self, system: SystemId, enabled: bool) {
        if enabled {
            self.bits |= system.bit();
        } else {
            self.bits &= !system.bit();
        }
    }

    /// [`Self::set`] as a builder step.
    pub fn with(mut self, system: SystemId, enabled: bool) -> Self {
        self.set(system, enabled);
        self
    }

    /// The enabled modules in the fixed order.
    ///
    /// Pure over the flags: two frames with the same flags always visit the
    /// same sequence, which is what keeps the smoke path deterministic.
    pub fn schedule(self) -> Vec<SystemId> {
        SystemId::ORDER
            .into_iter()
            .filter(|system| self.enabled(*system))
            .collect()
    }
}

impl Default for SystemFlags {
    fn default() -> Self {
        Self::all()
    }
}

/// Visits the enabled modules in the fixed order.
///
/// The single traversal shared by the app loop and the order tests: the app
/// passes its dispatch closure, a test passes a recorder. Iterating the fixed
/// array keeps a steady-state step allocation-free.
fn run_schedule(flags: SystemFlags, mut visit: impl FnMut(SystemId)) {
    for system in SystemId::ORDER {
        if flags.enabled(system) {
            visit(system);
        }
    }
}

// ---------------------------------------------------------------------------
// Netplay opt-in
// ---------------------------------------------------------------------------

/// Environment variable used when `--netplay` was not given:
/// `host:ADDR`, `join:ADDR` (`ADDR` is `IP:port`) or `off`.
///
/// It exists because the binary can configure netplay without a flag (and the
/// flag parser lives in `main.rs` while the session lives here). Precedence is
/// explicit option, then this variable, then disabled; an explicit
/// `--netplay off` also wins over an enabled environment value.
pub const NETPLAY_ENV: &str = "FERGE_NETPLAY";

/// Parses one [`NETPLAY_ENV`] value.
///
/// `off` (and an empty value) is the disabled default. Anything else names a
/// role and the other peer's socket address; the local socket binds to an
/// ephemeral port.
pub fn parse_netplay_setting(value: &str) -> Result<NetplayConfig, String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("off") {
        return Ok(NetplayConfig::disabled());
    }
    let split = value
        .find([':', '='])
        .ok_or_else(|| format!("{NETPLAY_ENV} must be `host:ADDR`, `join:ADDR` or `off`"))?;
    let (role, address) = (&value[..split], &value[split + 1..]);
    let peer: SocketAddr = address
        .parse()
        .map_err(|_| format!("{NETPLAY_ENV}: `{address}` is not an IP:port address"))?;
    let config = match role.to_ascii_lowercase().as_str() {
        "host" => NetplayConfig::host(peer),
        "join" => NetplayConfig::join(peer),
        other => {
            return Err(format!(
                "{NETPLAY_ENV}: unknown mode `{other}` (use host or join)"
            ))
        }
    };
    config.validate().map_err(|error| error.to_string())?;
    Ok(config)
}

/// Resolves the session configuration: an explicit enabled [`Options`] value
/// wins, otherwise the environment opt-in is parsed, otherwise netplay is
/// disabled.
///
/// This is the historical entry point: it treats an enabled config as
/// explicit and a disabled one as "not given", because a bare
/// [`NetplayConfig`] cannot say which it is. [`resolve_netplay_config_explicit`]
/// is the same rule with that fact supplied by the caller (the CLI parser
/// knows whether `--netplay` appeared, including `--netplay off`).
pub fn resolve_netplay_config(
    explicit: &NetplayConfig,
    env: Option<&str>,
) -> Result<NetplayConfig, String> {
    resolve_netplay_config_explicit(explicit, explicit.mode.is_enabled(), env)
}

/// Resolves the session configuration with an explicit "was it given" flag.
///
/// Precedence: `explicit` when `explicit_set` (or when it is enabled), then
/// `env`, then disabled. `explicit_set` is what makes `--netplay off` override
/// `FERGE_NETPLAY=host:...` instead of falling through to it.
pub fn resolve_netplay_config_explicit(
    explicit: &NetplayConfig,
    explicit_set: bool,
    env: Option<&str>,
) -> Result<NetplayConfig, String> {
    if explicit_set || explicit.mode.is_enabled() {
        explicit.validate().map_err(|error| error.to_string())?;
        return Ok(explicit.clone());
    }
    match env {
        Some(value) => parse_netplay_setting(value),
        None => Ok(NetplayConfig::disabled()),
    }
}

/// App-level netplay composition.
///
/// Owns the co-op slice ([`CoopHost`] or [`CoopJoin`]) around one
/// [`NetplaySession`], plus the app-side state around it: the host world of the
/// last step (for shot presentation), the events of the last step and the
/// entities the renderer draws. [`App::new`] builds it from [`Options`] (or
/// [`NETPLAY_ENV`]) so the driver is constructed by production code, not only
/// by tests; [`NetplayDriver::pair`] is the same composition over the
/// in-process transport for the loopback integration tests.
///
/// A disabled configuration composes no driver at all ([`Self::from_config`]
/// returns `None`), so single-player never enters the co-op code and
/// [`NetplayMode::Disabled`] stays the inert session it always was.
pub struct NetplayDriver {
    peer: NetplayPeer,
    /// Host world of the last step, kept for shot presentation (muzzle, hit).
    world: Vec<NetplayEntity>,
    /// Co-op events produced by the last [`Self::step_world`].
    events: Vec<CoopEvent>,
    /// Entities the renderer draws: the host's joining player, or the join's
    /// remote world interpolated between snapshots.
    render_world: Vec<NetplayEntity>,
}

/// The co-op half a driver wraps. There is no `Disabled` variant: a disabled
/// configuration composes no driver at all.
enum NetplayPeer {
    Host(CoopHost),
    Join(CoopJoin),
}

/// Entity id the prologue replicates for its player.
const PLAYER_NETPLAY_ID: u32 = 1;

impl NetplayDriver {
    /// Builds the driver for `config`; a disabled configuration returns
    /// `Ok(None)` and never touches the network.
    ///
    /// The production path is the authenticated transport: the local endpoint
    /// uses a fresh per-process Ed25519 identity, and a join trusts the host
    /// on first use (there is no pinning UI yet). The plain constructors stay
    /// for the deterministic in-process loopback.
    pub fn from_config(config: &NetplayConfig) -> Result<Option<Self>, NetplayError> {
        if !config.mode.is_enabled() {
            return Ok(None);
        }
        let identity = Ed25519Identity::generate().ok_or(NetplayError::InvalidConfig(
            "no OS randomness for the netplay identity",
        ))?;
        let trust = match config.mode {
            NetplayMode::Join => Some(AuthenticatedTrust::Tofu(TofuStore::new())),
            _ => None,
        };
        let session =
            NetplaySession::new_authenticated(config, identity, trust)?;
        let coop = CoopConfig {
            tick_rate: config.tick_rate,
            max_entities: config.max_entities,
            ..CoopConfig::default()
        };
        let driver = match config.mode {
            NetplayMode::Host => Self::with_host(CoopHost::from_session(session, &coop)?),
            NetplayMode::Join => Self::with_join(CoopJoin::from_session(session, &coop)?),
            // The early return above owns it; kept total so a new mode cannot
            // silently compose the wrong half.
            NetplayMode::Disabled => return Ok(None),
        };
        Ok(Some(driver))
    }

    /// Two drivers wired together in-process, used by the loopback tests.
    pub fn pair(tick_rate: f64, max_entities: usize) -> Result<(Self, Self), NetplayError> {
        Self::pair_with_config(&CoopConfig {
            tick_rate,
            max_entities,
            ..CoopConfig::default()
        })
    }

    /// [`Self::pair`] over the authenticated transport (real handshake,
    /// ChaCha20-Poly1305 header keys), used by the authenticated loopback test.
    pub fn pair_authenticated(
        tick_rate: f64,
        max_entities: usize,
    ) -> Result<(Self, Self), NetplayError> {
        Self::pair_with_config(&CoopConfig {
            tick_rate,
            max_entities,
            authenticated: true,
            ..CoopConfig::default()
        })
    }

    /// Two drivers over one in-process co-op pair, with the full slice
    /// configuration (link, spawn, weapon, pending window, ...).
    pub fn pair_with_config(config: &CoopConfig) -> Result<(Self, Self), NetplayError> {
        let (host, join) = CoopHost::pair(config)?;
        Ok((Self::with_host(host), Self::with_join(join)))
    }

    fn with_host(host: CoopHost) -> Self {
        Self {
            peer: NetplayPeer::Host(host),
            world: Vec::new(),
            events: Vec::new(),
            render_world: Vec::new(),
        }
    }

    fn with_join(join: CoopJoin) -> Self {
        Self {
            peer: NetplayPeer::Join(join),
            world: Vec::new(),
            events: Vec::new(),
            render_world: Vec::new(),
        }
    }

    pub fn session(&self) -> &NetplaySession {
        match &self.peer {
            NetplayPeer::Host(host) => host.session(),
            NetplayPeer::Join(join) => join.session(),
        }
    }

    /// The authoritative half, when this driver is a host.
    pub fn host(&self) -> Option<&CoopHost> {
        match &self.peer {
            NetplayPeer::Host(host) => Some(host),
            NetplayPeer::Join(_) => None,
        }
    }

    /// The joining half, when this driver is a join.
    pub fn join(&self) -> Option<&CoopJoin> {
        match &self.peer {
            NetplayPeer::Host(_) => None,
            NetplayPeer::Join(join) => Some(join),
        }
    }

    /// The host world as a join has applied it (empty on the host, which owns
    /// the authoritative state instead).
    pub fn remote_world(&self) -> &[NetplayEntity] {
        match &self.peer {
            NetplayPeer::Host(_) => &[],
            NetplayPeer::Join(join) => join.remote_world(),
        }
    }

    /// Entities to draw this frame.
    ///
    /// On a join these are the remote entities interpolated between the last
    /// received snapshots (never extrapolated); on a host it is the joining
    /// player's authoritative body. The raw [`Self::remote_world`] stays
    /// available for callers that want the last applied state.
    pub fn render_world(&self) -> &[NetplayEntity] {
        &self.render_world
    }

    /// Co-op events from the most recent [`Self::step_world`].
    pub fn events(&self) -> &[CoopEvent] {
        &self.events
    }

    /// Host world of the last step (empty on a join).
    pub fn world(&self) -> &[NetplayEntity] {
        &self.world
    }

    /// One entity of the host world of the last step, by id.
    pub fn world_entity(&self, id: u32) -> Option<NetplayEntity> {
        self.world.iter().copied().find(|entity| entity.id == id)
    }

    /// Muzzle origin and direction of the joining player's authoritative copy
    /// on the host: exactly the eye and facing its shot was resolved from.
    pub fn remote_shot_pose(&self) -> Option<(Vec3, Vec3)> {
        let pose = self.host()?.remote_pose();
        let origin = pose.position + Vec3::new(0.0, PLAYER_HEIGHT - 0.14, 0.0);
        let direction = Vec3::new(pose.yaw.sin(), 0.0, pose.yaw.cos());
        Some((origin, direction))
    }

    /// One fixed step, keeping the historical single-entity entry point.
    pub fn step(
        &mut self,
        dt: f64,
        local: Option<NetplayEntity>,
    ) -> Result<&[CoopEvent], NetplayError> {
        self.step_with_input(dt, local, None)
    }

    /// [`Self::step`] with the local co-op input sample for a joining peer.
    ///
    /// A host ignores `input`: it has no local prediction, the joining
    /// player's input arrives on the wire.
    pub fn step_with_input(
        &mut self,
        dt: f64,
        local: Option<NetplayEntity>,
        input: Option<CoopInput>,
    ) -> Result<&[CoopEvent], NetplayError> {
        match local {
            Some(entity) => self.step_world(dt, std::slice::from_ref(&entity), input),
            None => self.step_world(dt, &[], input),
        }
    }

    /// One fixed step with the host world the caller authoritatively owns.
    ///
    /// A host runs [`CoopHost::step`]: it applies the joining player's input
    /// exactly once, resolves shots against `world`, replicates the world plus
    /// the joining player and answers authority/combat. A join runs
    /// [`CoopJoin::step`]: it records `input` into the numbered input window,
    /// repeats the unacknowledged window, applies replication, interpolates
    /// and reconciles its prediction. `world` is the host's; a join never
    /// authors it.
    pub fn step_world(
        &mut self,
        dt: f64,
        world: &[NetplayEntity],
        input: Option<CoopInput>,
    ) -> Result<&[CoopEvent], NetplayError> {
        let mut buffer = std::mem::take(&mut self.events);
        buffer.clear();
        let outcome = match &mut self.peer {
            NetplayPeer::Host(host) => {
                self.world.clear();
                self.world.extend_from_slice(world);
                host.step(dt, &self.world)
                    .map(|events| buffer.extend_from_slice(events))
            }
            NetplayPeer::Join(join) => join
                .step(dt, input)
                .map(|events| buffer.extend_from_slice(events)),
        };
        self.events = buffer;
        outcome?;
        self.refresh_render_world();
        Ok(&self.events)
    }

    /// Rebuilds the draw list from the current peer state.
    fn refresh_render_world(&mut self) {
        self.render_world.clear();
        match &self.peer {
            NetplayPeer::Host(host) => self.render_world.push(host.remote_player()),
            NetplayPeer::Join(join) => {
                self.render_world
                    .extend(join.render_entities().into_iter().map(|entity| {
                        NetplayEntity::new(entity.id, entity.position, entity.velocity, entity.yaw)
                            .with_kind(entity.kind)
                            .with_model(entity.model)
                    }));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

pub struct App {
    // Field order is a lifetime invariant, not style: Rust drops fields in
    // declaration order, and `window` owns the GL context. Every field that
    // owns GL objects (`renderer`, `assets`, ...) must be declared before
    // `window`, or its `Drop` runs after the context is gone and the delete
    // calls are lost (the leaked water-normal texture came from exactly
    // that). Keep `window` last; `gl_owners_are_declared_before_the_window`
    // pins it.
    renderer: Renderer,
    assets: AssetLibrary,
    level: Level,
    mission: Mission,
    camera: CameraRig,
    fx: Fx,
    audio: Audio,
    input: InputState,
    /// Module flags for this run: one per system, all on by default.
    systems: SystemFlags,
    /// Optional two-peer driver; `None` when netplay is disabled (default)
    /// or its module flag is off.
    netplay: Option<NetplayDriver>,
    /// Camera-driven sector streaming for the loaded level.
    world_stream: WorldStream,
    /// Stream requests waiting for the renderer/collision adoption.
    stream_queue: StreamQueue,
    /// The free-roam world: its own wanted/ambient authority, the parked
    /// vehicle catalog, map waypoints, activities and the mission markers a
    /// run starts from. It owns the street's ambient life in every mode.
    free_roam: FreeRoam,
    /// The free-roam police response: the world `Wanted`'s waves materialised
    /// as actors (foot cops) and vehicle spawns (cruisers) on the level's
    /// staging markers. Idle while the heist or a world mission owns the
    /// scripted response.
    free_roam_police: FreeRoamPolice,
    /// Hosts the mission behind a started free-roam activity.
    side_activities: SideActivities,
    /// Scratch mission the running activity drives; the heist keeps its own.
    activity_host: Option<Mission>,
    /// Portal and door runtime for the loaded district.
    interiors: InteriorSession,
    /// Sector metadata (portals) and interior declarations of the level.
    district: District,
    /// Previous interact state, so a door or marker is used on the press edge
    /// instead of every held frame.
    prev_interact: bool,
    /// Change detector between the game's target and the audio director, so a
    /// held stage does not re-open the beds every fixed step.
    director: DirectorSync,
    /// The dialogue line currently on screen, fed by the director's events.
    subtitle: hud::Subtitle,

    frames: u64,
    frame_time_sum: f64,

    smoke: Option<SmokeRun>,
    pending_shot: Option<PathBuf>,
    shot_every: Option<u64>,
    shot_prefix: Option<PathBuf>,
    exit_requested: bool,
    print_fps: bool,
    menu: PauseMenu,
    /// Virtual menu cursor, driven by mouse deltas while the menu is open.
    menu_cursor: Option<Vec2>,
    /// Previous left-button state, for edge-triggered menu clicks.
    menu_click_held: bool,
    /// Inputs of the retained pause screen currently on the stack, so the
    /// screen is only rebuilt when something that shapes it changes.
    pause_key: Option<(MenuFingerprint, Vec2)>,
    /// Retained UI shell: HUD layer, screen stack, notifications, transition.
    ui: ui::UiShell,
    /// Reused command buffer for one shell layout.
    ui_commands: Vec<ui::UiCommand>,
    /// Full-map state kept across open/close (the shell owns the open screen).
    map: MapSession,
    /// One-shot map keys of the last presented frame (edge detection).
    prev_map_keys: MapKeys,
    /// Virtual map cursor, driven by mouse deltas while the map is open.
    map_cursor: Option<Vec2>,
    /// Previous left-button state, for edge-triggered waypoint clicks.
    map_click_held: bool,
    /// Reused buffers for one full-map frame.
    map_frame: MapFrame,
    settings: EngineSettings,
    settings_path: PathBuf,
    /// TAA value last applied to the menu row and renderer, so a later save
    /// can tell an explicit toggle from an unrelated settings change.
    taa_row: bool,
    /// Explicit temporal-history drops requested by the app on restarts.
    taa_history: TaaHistory,

    /// Fixed-timestep simulation clock and presentation limiter.
    pacer: FramePacer,
    /// XInput pad merged into the keyboard/mouse input.
    gamepad: Gamepad,
    /// Decaying rumble envelope applied to the pad motors.
    rumble: Rumble,
    /// Immediate-mode HUD widget state (hit markers, ammo gauge, pulses).
    hud_extras: HudExtras,
    /// Short on-screen confirmation for quick keys.
    toast: Option<Toast>,
    prev_quick_save: bool,
    prev_quick_load: bool,
    prev_frame_cap: bool,
    prev_dead_zone: bool,
    /// Previous state of the bribe key, so one press pays once.
    prev_bribe: bool,
    /// Previous state of the weapon switch keys (1/2/3 slots, Q cycle).
    prev_weapon_keys: [bool; 4],
    /// Reusable event buffer for one fixed simulation step. Draining it every
    /// step and keeping the allocation is what makes a steady-state frame (60
    /// of them a second) allocation-free here.
    sim_events: Vec<MissionEvent>,
    /// One ground-shadow candidate per actor, gathered each frame and reused so
    /// the submission costs no allocation in steady state.
    shadow_casters: Vec<render::ShadowCaster>,
    /// Directory holding the per-mode quick-save slots.
    save_dir: PathBuf,
    /// Autosave policy state: the checkpoint and stage already handled, so a
    /// safe point writes exactly once.
    autosave: AutosaveTracker,
    /// Owns the GL context: declared last so it is dropped last.
    window: NativeWindow,
}

/// Short-lived confirmation line for a quick key.
struct Toast {
    text: String,
    remaining: f32,
}

impl Toast {
    const SECONDS: f32 = 2.5;

    fn new(text: String) -> Self {
        Self {
            text,
            remaining: Self::SECONDS,
        }
    }

    /// Opacity in `0..=1`, fading out over the last half second.
    fn alpha(&self) -> f32 {
        (self.remaining / 0.5).clamp(0.0, 1.0)
    }
}

/// Bounded record of stream requests between the streamer and their consumers.
///
/// The streaming manager decides which sectors must load, unload or change
/// LOD; the renderer mirrors that decision in its static-batch residency
/// ([`Renderer::apply_stream_requests`]). The app drains this queue into that
/// path once per fixed step, inside the `stream` system.
///
/// # Overflow policy
///
/// A request is never queued twice for one sector: a later request for a
/// sector already pending is folded into it ([`merge_pending`], latest state
/// wins). When the backlog is full, a request that could only be a typed
/// no-op for the mirror is dropped first; an Unload of a sector the mirror
/// holds is *never* dropped - losing it would leave that sector resident
/// forever (its buffers never freed until the next `upload_level`). A request
/// that still cannot be kept is the newest one, so the drop is visible in
/// [`Self::dropped`].
///
/// The app does not rely on that policy: it drains in chunks while pushing
/// ([`push_stream_requests`]), so a teleport larger than [`Self::CAPACITY`]
/// is applied in pieces and nothing is lost.
#[derive(Debug, Default)]
struct StreamQueue {
    pending: Vec<StreamRequest>,
    /// Requests recorded since startup.
    total: u64,
    /// Requests folded into an earlier pending request for the same sector.
    coalesced: u64,
    /// Requests refused because the backlog was full and they could not be
    /// kept without breaking the mirror.
    dropped: u64,
    /// Requests whose outcome changed the renderer (load/unload/LOD).
    applied: u64,
    /// Requests the renderer answered as typed no-ops (already resident,
    /// unknown sector, unchanged LOD). Expected after a level swap, never an
    /// error.
    no_ops: u64,
    /// Pending requests discarded because their level was replaced.
    discarded: u64,
    /// Sectors the renderer mirror holds resident, replayed from the applied
    /// outcomes. The overflow policy consults it so a real Unload outranks a
    /// no-op.
    resident: BTreeSet<SectorId>,
}

/// The sector a request is about.
fn request_sector(request: StreamRequest) -> SectorId {
    match request {
        StreamRequest::Load { id, .. }
        | StreamRequest::Unload { id }
        | StreamRequest::SetLod { id, .. } => id,
    }
}

/// Folds `new` into the pending intent `old` for the same sector: the latest
/// state wins.
///
/// A Load followed by an Unload keeps the Unload (applying it is a no-op when
/// the mirror never held the sector), and the reverse keeps the Load; a SetLod
/// upgrades a pending Load and is a no-op after an Unload.
fn merge_pending(old: StreamRequest, new: StreamRequest) -> StreamRequest {
    match (old, new) {
        // A later state-setting request replaces the earlier one.
        (_, StreamRequest::Load { id, lod }) => StreamRequest::Load { id, lod },
        (_, StreamRequest::Unload { id }) => StreamRequest::Unload { id },
        // SetLod only re-tiers a resident sector.
        (StreamRequest::Load { id, .. }, StreamRequest::SetLod { lod, .. }) => {
            StreamRequest::Load { id, lod }
        }
        (StreamRequest::Unload { id }, StreamRequest::SetLod { .. }) => {
            StreamRequest::Unload { id }
        }
        (_, new @ StreamRequest::SetLod { .. }) => new,
    }
}

impl StreamQueue {
    /// Maximum backlog kept for the consumer before the overflow policy runs.
    const CAPACITY: usize = 256;

    /// Records `request`, folding it into an earlier pending request for the
    /// same sector instead of queueing a second one.
    ///
    /// See the type docs for the overflow policy: it degrades by dropping
    /// no-ops first, never a resident Unload, and only then the newest.
    fn push(&mut self, request: StreamRequest) {
        self.total = self.total.saturating_add(1);
        let id = request_sector(request);
        if let Some(index) = self
            .pending
            .iter()
            .position(|pending| request_sector(*pending) == id)
        {
            self.coalesced = self.coalesced.saturating_add(1);
            let old = self.pending.remove(index);
            // Keep the sector's original position: coalescing changes the
            // intent, not the fairness order.
            self.pending.insert(index, merge_pending(old, request));
            return;
        }
        if self.pending.len() < Self::CAPACITY || self.make_room_for(request) {
            self.pending.push(request);
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Whether a full backlog can accept `request`, dropping the oldest entry
    /// that cannot change the mirror to make room.
    ///
    /// A resident Unload is the one request that must never be lost, so it is
    /// kept even when nothing can be evicted (a soft overflow); every other
    /// request is refused when the backlog holds only real changes.
    fn make_room_for(&mut self, request: StreamRequest) -> bool {
        let essential = matches!(request, StreamRequest::Unload { id } if self.resident.contains(&id));
        if let Some(index) = self.pending.iter().position(|r| self.is_mirror_noop(*r)) {
            self.pending.remove(index);
            self.dropped = self.dropped.saturating_add(1);
            return true;
        }
        essential
    }

    /// Whether applying `request` to the current mirror would be a typed
    /// no-op.
    fn is_mirror_noop(&self, request: StreamRequest) -> bool {
        match request {
            StreamRequest::Load { id, .. } => self.resident.contains(&id),
            StreamRequest::Unload { id } => !self.resident.contains(&id),
            StreamRequest::SetLod { id, .. } => !self.resident.contains(&id),
        }
    }

    /// Requests recorded but not yet applied, oldest first.
    fn pending(&self) -> &[StreamRequest] {
        &self.pending
    }

    /// Drops the requests still pending because the level they were planned
    /// against is being replaced.
    ///
    /// The renderer's mirror is reset by [`Renderer::upload_level`] at the
    /// same moment (the `LevelDirty` arm of [`App::apply_events`]), so
    /// replaying them afterwards could only create phantom residency: a Load
    /// for a sector the new level does not have would mark it resident with
    /// no batches, and its later real Load would be an `AlreadyResident`
    /// no-op that never uploads. The stream re-registers and re-decides from
    /// scratch, so nothing is lost.
    fn discard_pending(&mut self) {
        self.discarded = self.discarded.saturating_add(self.pending.len() as u64);
        self.pending.clear();
        // `upload_level` reset the mirror: nothing is resident through the
        // stream any more, so the policy's view must reset with it.
        self.resident.clear();
    }
}

/// Hands every queued stream request to `apply` once, oldest first.
///
/// This is the app's single hand-off from the streaming manager's decisions
/// to the consumers that mirror them (the renderer's static-batch residency).
/// An empty queue is a true no-op: `apply` is not called, so a steady-state
/// frame neither allocates nor touches renderer state.
///
/// [`StreamApply`] is a total outcome type - a stale or duplicate request is
/// `UnknownSector`, `AlreadyResident` or `LodUnchanged`, never an error - so
/// every outcome is matched and counted instead of panicking. The applied
/// outcomes also replay the mirror's residency for the overflow policy. The
/// request buffer keeps its capacity for the next drain.
fn apply_stream_queue(
    queue: &mut StreamQueue,
    mut apply: impl FnMut(&[StreamRequest]) -> Vec<StreamApply>,
) {
    if queue.pending.is_empty() {
        return;
    }
    let mut requests = std::mem::take(&mut queue.pending);
    let outcomes = apply(&requests);
    for outcome in &outcomes {
        match outcome {
            StreamApply::Loaded { .. }
            | StreamApply::Unloaded { .. }
            | StreamApply::LodChanged { .. } => {
                queue.applied = queue.applied.saturating_add(1);
            }
            StreamApply::AlreadyResident
            | StreamApply::UnknownSector
            | StreamApply::LodUnchanged => {
                queue.no_ops = queue.no_ops.saturating_add(1);
            }
        }
    }
    for (request, outcome) in requests.iter().zip(&outcomes) {
        match (request, outcome) {
            (
                StreamRequest::Load { id, .. },
                StreamApply::Loaded { .. } | StreamApply::AlreadyResident,
            ) => {
                queue.resident.insert(*id);
            }
            (
                StreamRequest::Unload { id },
                StreamApply::Unloaded { .. } | StreamApply::UnknownSector,
            ) => {
                queue.resident.remove(id);
            }
            _ => {}
        }
    }
    requests.clear();
    queue.pending = requests;
}

/// Pushes `requests` in order, draining through `apply` whenever the backlog
/// reaches [`StreamQueue::CAPACITY`], then drains the rest.
///
/// This is the app's hand-off: chunked draining means the queue never has to
/// choose between dropping a Load (a permanent draw hole) and an Unload (a
/// permanent mirror leak) when one update emits more requests than the
/// backlog holds.
fn push_stream_requests(
    queue: &mut StreamQueue,
    requests: impl IntoIterator<Item = StreamRequest>,
    mut apply: impl FnMut(&[StreamRequest]) -> Vec<StreamApply>,
) {
    for request in requests {
        queue.push(request);
        if queue.pending.len() >= StreamQueue::CAPACITY {
            apply_stream_queue(queue, &mut apply);
        }
    }
    apply_stream_queue(queue, &mut apply);
}

/// Advances sector streaming from one camera pose and records its requests.
///
/// Free function so a headless test can drive the same path the app loop does
/// without a window: the app only adds the live camera and player velocity.
fn drive_world_stream(
    stream: &mut WorldStream,
    queue: &mut StreamQueue,
    camera: &CameraRig,
    velocity: Vec3,
    frame: u64,
) {
    stream.update_from_camera(camera, velocity, frame);
    for request in stream.drain_requests() {
        queue.push(request);
    }
}

/// Edge-triggered weapon switch requests from the hotkey state.
///
/// `keys` is `[slot 1, slot 2, slot 3, cycle]` for this frame and `previous`
/// the same array from the last one. Only a fresh press counts, so holding a
/// key cannot re-trigger a switch. Extracted from the window polling so the
/// edge logic is testable headless.
fn weapon_switch_edges(keys: [bool; 4], previous: [bool; 4]) -> (Option<WeaponSlot>, bool) {
    let pressed = |index: usize| keys[index] && !previous[index];
    let slot = WeaponSlot::ALL
        .into_iter()
        .enumerate()
        .find(|(index, _)| pressed(*index))
        .map(|(_, slot)| slot);
    (slot, pressed(WeaponSlot::COUNT))
}

/// Toast line for a weapon hotkey result, if it is worth showing.
///
/// A successful switch names the newly equipped weapon; an empty slot or an
/// active cooldown is explained so a dropped press is never silent. Cycling
/// onto the only carried weapon says nothing: nothing changed.
fn weapon_switch_feedback(result: SwitchResult, equipped: &str) -> Option<String> {
    match result {
        SwitchResult::Switched { .. } => Some(format!("WEAPON: {equipped}")),
        SwitchResult::AlreadyCurrent => None,
        SwitchResult::Empty => Some("NO WEAPON IN THAT SLOT".to_string()),
        SwitchResult::CoolingDown { .. } => Some("WEAPON SWITCH: COOLDOWN".to_string()),
        SwitchResult::Reloading => Some("WEAPON SWITCH: RELOADING".to_string()),
    }
}

/// What one bribe key press did, for the toast and the tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BribeOutcome {
    /// The wanted level was already zero; nothing was charged.
    Calm,
    /// The wallet cannot cover the price; nothing changed.
    Short { cost: u32, cash: u32 },
    /// The level was cleared and exactly `cost` was deducted.
    Paid { cost: u32 },
}

/// Pays the bribe for `wanted` out of `cash` on a fresh key press.
///
/// `pressed` is the key this frame and `was_pressed` its state on the previous
/// one: a held key returns `None`, so one press pays once. [`Wanted::try_bribe`]
/// is the money authority - it refuses a negative or short amount, caps the
/// price and returns exactly what it charged - so the wallet is only ever
/// reduced by that returned amount (never below zero).
fn bribe_on_press(
    wanted: &mut Wanted,
    cash: &mut u32,
    pressed: bool,
    was_pressed: bool,
) -> Option<BribeOutcome> {
    if !pressed || was_pressed {
        return None;
    }
    let cost = wanted.bribe_cost();
    match wanted.try_bribe(i64::from(*cash)) {
        Some(paid) => {
            *cash = cash.saturating_sub(paid);
            Some(BribeOutcome::Paid { cost: paid })
        }
        None if wanted.level() == 0 => Some(BribeOutcome::Calm),
        None => Some(BribeOutcome::Short { cost, cash: *cash }),
    }
}

/// Toast line for one bribe outcome.
fn bribe_feedback(outcome: BribeOutcome) -> String {
    match outcome {
        BribeOutcome::Calm => "NO WANTED LEVEL TO BRIBE".to_string(),
        BribeOutcome::Short { cost, cash } => {
            format!("BRIBE REFUSED: NEED ${cost} (HAVE ${cash})")
        }
        BribeOutcome::Paid { cost } => format!("BRIBE PAID: -${cost}"),
    }
}

/// Settles a TAA request against the active rendering path.
///
/// Returns the value the menu should display and, when the request cannot be
/// honoured, the message to surface. TAA only exists on the GPU deferred path:
/// on the forward/fallback path an enable request is refused instead of being
/// stored as an ON toggle that does nothing, while turning it off always
/// succeeds.
fn settle_taa_request(requested: bool, supported: bool) -> (bool, Option<&'static str>) {
    if requested && !supported {
        (false, Some("TAA NEEDS THE GPU DEFERRED PATH"))
    } else {
        (requested, None)
    }
}

/// Settles the GPU deferred opt-in against the pipeline that actually exists.
///
/// `use_gpu_deferred` must not outrun the pipeline: `Renderer::render` clears the
/// frame and draws the sky as soon as the flag is set, and only then tests for
/// the pipeline, so a flag without one double-clears and draws the sky twice
/// (`qa-prologue-render.md` §6, gap 4). This is that decision, pulled out of the
/// single assignment site so it can be pinned: dropping the capability operand
/// fails `gpu_deferred_never_outruns_the_pipeline` instead of silently restoring
/// the fall-through.
fn settle_gpu_deferred(requested: bool, pipeline_present: bool) -> bool {
    requested && pipeline_present
}

/// Settles the TAA row for a settings batch and decides what to persist.
///
/// Returns the value the menu should display, the refusal message when the
/// request cannot be honoured, and the new `video.taa` preference (`None`
/// keeps the stored one). `previous` is the row value last applied. Only a
/// path that can honour TAA, or an explicit toggle that was not refused, may
/// rewrite the preference: an unrelated settings save on the forward path
/// must not clobber a stored `true` with the effective `false` the row shows
/// there.
fn settle_taa_update(
    requested: bool,
    previous: bool,
    supported: bool,
) -> (bool, Option<&'static str>, Option<bool>) {
    let (resolved, refusal) = settle_taa_request(requested, supported);
    let persist = if refusal.is_some() {
        // The refusal is surfaced and the row flips back off; the stored
        // preference stays exactly as the player left it.
        None
    } else if supported || requested != previous {
        // Either the active path honours the row, or the player just toggled
        // it, so the resolved value is the player's choice.
        Some(resolved)
    } else {
        // Some other field was saved: leave the TAA preference untouched.
        None
    };
    (resolved, refusal, persist)
}

/// Records explicit temporal-history drops requested by the app.
///
/// The renderer already drops its history when the camera itself jumps
/// (`GpuDeferred::render` detects the cut from the view/projection pair). A
/// checkpoint restart, a loaded save or a mission restart replaces the world
/// *under* a camera that may keep its pose, which that automatic check cannot
/// see, so the app requests the drop explicitly on those paths.
///
/// The real reset needs the GL-backed deferred pipeline, so the request count
/// is the headless observable: the tests pin that a restart requests exactly
/// one drop and that ordinary frames request none.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct TaaHistory {
    /// Drops requested so far.
    resets: u32,
}

impl TaaHistory {
    /// Requests one history drop from `gpu` (when the deferred pipeline
    /// exists) and records the request.
    fn reset(&mut self, gpu: Option<&GpuDeferred>) {
        self.resets = self.resets.saturating_add(1);
        if let Some(gpu) = gpu {
            gpu.reset_taa_history();
        }
    }

    /// Number of drops requested so far.
    #[cfg(test)]
    fn resets(&self) -> u32 {
        self.resets
    }
}

/// The free-roam foot cop palette: coat, trousers, skin, hair.
const FREE_ROAM_COP_PALETTE: [Vec4; 4] = [
    Vec4::new(0.11, 0.15, 0.32, 1.0),
    Vec4::new(0.08, 0.09, 0.12, 1.0),
    Vec4::new(0.72, 0.55, 0.43, 1.0),
    Vec4::new(0.09, 0.07, 0.06, 1.0),
];

/// The free-roam foot cop's fallback humanoid, built once for the process.
///
/// Rebuild key: none. The palette is the constant [`FREE_ROAM_COP_PALETTE`],
/// whose 16 `f32` bit patterns never change, so - exactly like the actor
/// fallback cache - one template serves every frame. The cop's position and
/// yaw are applied as the draw transform and are deliberately not baked into
/// the mesh. If the palette ever becomes per-cop, key the cache by its exact
/// colour bits instead of dropping this one.
fn free_roam_cop_body() -> &'static MeshBuf {
    use std::sync::OnceLock;

    static BODY: OnceLock<MeshBuf> = OnceLock::new();
    BODY.get_or_init(|| {
        #[cfg(test)]
        COP_BODY_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        geom::build_fallback_humanoid(FREE_ROAM_COP_PALETTE)
    })
}

/// Test-only build counter: a steady frame must not rebuild the cop template.
#[cfg(test)]
static COP_BODY_BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Appends one free-roam foot cop's body and records its draw run.
fn append_free_roam_cop_body(
    out: &mut MeshBuf,
    runs: &mut Vec<render::ActorRun>,
    id: u64,
    position: Vec3,
    yaw: f32,
) {
    let model = geom::trs(position, yaw, Vec3::ONE);
    let start = out.indices.len();
    out.append_transformed(free_roam_cop_body(), &model, Vec4::ONE);
    record_actor_run(out, runs, id, model, start);
}

/// Records the index range `start..` of `out` as one entity's dynamic run.
///
/// A build that emitted nothing records no run, so the entity simply has no
/// draw (and its history is retired by absence at the next frame).
fn record_actor_run(
    out: &MeshBuf,
    runs: &mut Vec<render::ActorRun>,
    entity_id: u64,
    model: Mat4,
    start: usize,
) {
    let index_count = out.indices.len().saturating_sub(start);
    if index_count > 0 {
        runs.push(render::ActorRun {
            entity_id,
            index_start: start as u32,
            index_count: index_count as u32,
            model,
        });
    }
}

/// Restarts the mission from its checkpoint and drops the temporal history
/// the restart makes stale.
///
/// This is the one entry point for a discontinuous camera/world replacement:
/// [`Mission::restart_from_checkpoint`] respawns the player and rebuilds the
/// world, so the previous frame's history would ghost into the restored scene.
/// The app's checkpoint restart, fail-screen reload and save load all go
/// through it; future call sites must too instead of calling the mission
/// directly. The camera returns to third person at the same time, because a
/// restored spawn has no cutscene or vehicle pose to inherit.
fn restart_mission(
    mission: &mut Mission,
    level: &mut Level,
    camera: &mut CameraRig,
    taa: &mut TaaHistory,
    gpu: Option<&GpuDeferred>,
) -> Vec<MissionEvent> {
    let events = mission.restart_from_checkpoint(level);
    camera.set_mode(CameraMode::ThirdPerson);
    taa.reset(gpu);
    events
}

// ---------------------------------------------------------------------------
// Full map screen
// ---------------------------------------------------------------------------
//
// `hud::MapScreen` (district body, roads, markers, blips, waypoint, player
// arrow) and `ui::UiShell`'s `ScreenKind::Map(hud::MapView)` already exist;
// this section is the app wiring that makes them reachable in game and routes
// input to them. The shell owns the open screen; `MapSession` only keeps the
// view (zoom, focus, waypoint) across open/close.

/// Key that toggles the full map: `M`.
///
/// Chosen after reading the existing input map: `M` is not one of
/// [`menu::DEFAULT_BINDINGS`] and not in [`menu::RESERVED_KEYS`], so on a
/// fresh install nothing else reads it. The pad's `Back` button is the map
/// toggle too; [`crate::input::merge_gamepad`] assigns no action to it.
const MAP_TOGGLE_VKEY: i32 = 0x4D;
/// `+`/`=` zooms the full map in.
const MAP_ZOOM_IN_VKEY: i32 = 0xBB;
/// `-` zooms the full map out.
const MAP_ZOOM_OUT_VKEY: i32 = 0xBD;
/// Backspace clears the full map's waypoint.
const MAP_CLEAR_VKEY: i32 = 0x08;

/// Key that pays off the free-roam wanted level: `B`.
///
/// Not one of [`menu::DEFAULT_BINDINGS`] and not in [`menu::RESERVED_KEYS`],
/// so on a fresh install nothing else reads it. The press is edge-detected
/// like the other quick keys: a held key pays once.
const BRIBE_VKEY: i32 = 0x42;

/// Screen pixels a full map pan covers per second at full deflection.
const MAP_PAN_SPEED: f32 = 480.0;

/// Most road segments the full map draws. The district graph is small; the
/// cap only keeps a hand-built graph from growing the overlay unboundedly.
const MAP_ROAD_LIMIT: usize = 2048;

/// Blip kind of the full map's waypoint (the gold objective pin).
const MAP_WAYPOINT_KIND: u8 = hud::MinimapLayout::BLIP_OBJECTIVE;

/// One-shot keys of the full map, polled once per presented frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MapKeys {
    toggle: bool,
    zoom_in: bool,
    zoom_out: bool,
    clear: bool,
}

impl MapKeys {
    /// The same keys edge-triggered against the previous frame: a held key
    /// fires once, however many fixed steps the frame runs.
    fn edges(self, previous: Self) -> Self {
        let edge = |now: bool, before: bool| now && !before;
        Self {
            toggle: edge(self.toggle, previous.toggle),
            zoom_in: edge(self.zoom_in, previous.zoom_in),
            zoom_out: edge(self.zoom_out, previous.zoom_out),
            clear: edge(self.clear, previous.clear),
        }
    }
}

/// The app's full map: the shell owns the open screen, this keeps the view
/// (zoom, focus, waypoint) across open/close.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MapSession {
    view: hud::MapView,
}

impl MapSession {
    /// Opens the map above the current screen, centred on `player`. An
    /// already visible map keeps its view: the shell refuses the second push.
    fn open(&mut self, shell: &mut ui::UiShell, player: Vec2) -> bool {
        self.view.open_at(player);
        shell.open_map(self.view)
    }

    /// Closes the visible map and keeps its view.
    ///
    /// The shell's own `close_map` is the guard, so this can never pop a
    /// non-map screen (the pause menu pushed above the map, for example).
    fn close(&mut self, shell: &mut ui::UiShell) -> bool {
        let Some(view) = shell.map_view() else {
            return false;
        };
        self.view = *view;
        self.view.close();
        shell.close_map()
    }

    /// Toggles the visible map; returns whether it is visible afterwards.
    ///
    /// A map screen covered by another screen is left alone and reported
    /// closed: the covering screen owns the input now, and popping it to reach
    /// the map would close something the player is reading.
    fn toggle(&mut self, shell: &mut ui::UiShell, player: Vec2) -> bool {
        if shell.map_view().is_some() {
            self.close(shell);
            return false;
        }
        if shell.stack().screens().any(|screen| screen.is_map()) {
            return false;
        }
        self.open(shell, player);
        true
    }
}

/// Reused buffers for one full-map frame: road segments, static markers and
/// player-relative blips, in the shapes [`hud::MapScreen`] borrows.
#[derive(Default)]
struct MapFrame {
    roads: Vec<hud::MapRoad>,
    markers: Vec<hud::MapMarker>,
    blips: Vec<(f32, f32, u8)>,
}

/// District rectangle of the loaded level on the map plane (x, z).
fn map_bounds_of_level(level: &Level) -> hud::MapBounds {
    hud::MapBounds::new(
        Vec2::new(level.bounds_min.x, level.bounds_min.z),
        Vec2::new(level.bounds_max.x, level.bounds_max.z),
    )
}

/// Fills `out` with the district's road segments, capped at
/// [`MAP_ROAD_LIMIT`].
///
/// An edge naming a node the graph does not have is skipped: the loader
/// rejects those, but a hand-built graph may still hold one.
fn map_roads_into(graph: &NavGraph, out: &mut Vec<hud::MapRoad>) {
    out.clear();
    for edge in graph.edges.iter().take(MAP_ROAD_LIMIT) {
        let (Some(from), Some(to)) = (graph.node_at(edge.from), graph.node_at(edge.to)) else {
            continue;
        };
        out.push(hud::MapRoad::new(
            Vec2::new(from.pos.x, from.pos.z),
            Vec2::new(to.pos.x, to.pos.z),
        ));
    }
}

/// Pans the visible map by a held axis for one fixed step.
///
/// `pan` is the screen-space motion of the view centre (`x` right, `y` down),
/// the drag [`hud::MapView::pan_by`] documents. That method clamps the focus
/// to the district, so a held key cannot walk the map off it.
fn pan_visible_map(shell: &mut ui::UiShell, layout: &hud::MapLayout, pan: Vec2, dt: f32) {
    let Some(view) = shell.map_view_mut() else {
        return;
    };
    let dt = if dt.is_finite() {
        dt.clamp(0.0, 0.25)
    } else {
        0.0
    };
    view.pan_by(layout, pan * (MAP_PAN_SPEED * dt));
}

/// One zoom step of the visible map; the layout's zoom policy clamps it.
fn zoom_visible_map(shell: &mut ui::UiShell, zoom_in: bool) {
    let Some(view) = shell.map_view_mut() else {
        return;
    };
    if zoom_in {
        view.zoom_in();
    } else {
        view.zoom_out();
    }
}

/// Sets the visible map's waypoint from a screen click, returning the stored
/// world point (already clamped to the district by the layout).
///
/// A click outside the map rect is ignored: the header, the footer and the
/// window margin are not the map.
fn click_visible_map(
    shell: &mut ui::UiShell,
    layout: &hud::MapLayout,
    screen: Vec2,
) -> Option<Vec2> {
    if !layout.rect.contains(screen) {
        return None;
    }
    let view = shell.map_view_mut()?;
    Some(view.set_waypoint(layout, screen))
}

/// Mirrors the full map's single waypoint into the free-roam world, whose save
/// payload already carries map waypoints.
///
/// The map shows one pin, so the world's list becomes exactly that pin:
/// replacing it in place would leave older pins the map cannot show or
/// remove. `None` clears the list. A non-finite point is refused without
/// touching the list.
fn mirror_map_waypoint(world: &mut FreeRoam, waypoint: Option<Vec2>) -> Result<(), Refusal> {
    match waypoint {
        Some(point) if point.x.is_finite() && point.y.is_finite() => {
            world.clear_waypoints();
            world.set_waypoint(point, MAP_WAYPOINT_KIND)
        }
        Some(_) => Err(Refusal::InvalidWaypoint),
        None => {
            world.clear_waypoints();
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Free-roam police response
// ---------------------------------------------------------------------------

/// Seconds between path replans for a free-roam foot cop whose goal is still.
const RESPONSE_REPATH_INTERVAL: f32 = 0.75;

/// How far the goal may drift before a foot cop's plan is rebuilt (m).
const RESPONSE_GOAL_SLOP: f32 = 2.0;

/// One foot cop of the free-roam police response: a navigation agent.
///
/// Foot cops are agents, not vehicles: the shared [`Navigator`] steers them
/// along a baked path toward the player, the same model the district
/// integration session drives its roster with. `slot` is the unit's identity
/// across reconciles and `marker` is the `cop_N` staging index it occupies, so
/// the level's authored staging stays the cap on the line.
struct ResponseCop {
    /// Wave slot that requested the unit.
    slot: SpawnSlot,
    /// Marker index within the level's `cop_N` list.
    marker: usize,
    /// Stable render id for the body's draw history.
    id: u64,
    /// Kinematic state the navigator steers.
    agent: NavAgent,
    /// Progress along `path`.
    cursor: PathCursor,
    /// Plan toward the player, rebuilt when stale or when the goal moves.
    path: Option<NavPath>,
    /// Goal the current plan was made for.
    goal: Vec3,
    /// Seconds until the next replan.
    repath: f32,
}

/// One cruiser of the free-roam response: a vehicle spawn, not an actor.
struct ResponseCruiser {
    /// Wave slot that requested the unit.
    slot: SpawnSlot,
    /// Marker index within the level's `police_car_N` list.
    marker: usize,
    /// The spawned vehicle.
    car: Car,
}

/// The free-roam half of the police response contract.
///
/// The world [`Wanted`] is the authority for *what* the response is; this host
/// materialises it into real actors: foot cops as navigation agents and
/// cruisers as vehicles, each on one of the level's staging markers. It drains
/// the authority's wave events and then reconciles against the live roster, so
/// a dropped event (the module's backlog is bounded), a restore or a level swap
/// cannot leave a unit or a marker behind. The heist [`Mission`] keeps its own
/// response for the scripted run; exactly one of the two hosts is active.
#[derive(Default)]
struct FreeRoamPolice {
    cops: Vec<ResponseCop>,
    cruisers: Vec<ResponseCruiser>,
    /// Scratch buffer for one step's events (reused, so a steady frame does
    /// not allocate).
    events: Vec<WantedEvent>,
    /// Next render id handed to a spawned cop; ids are never reused.
    next_id: u64,
}

/// Whether the free-roam police host owns the response this step.
///
/// The heist is the boot run and keeps its own wanted authority and response
/// until it ends; free roam owns the world's only after it has passed. A
/// world-started mission ([`WorldMode::Mission`]) also keeps its scripted
/// response, so the host is idle there too.
fn free_roam_police_active(mode: WorldMode, heist_stage: Stage) -> bool {
    mode == WorldMode::FreeRoam && heist_stage == Stage::Passed
}

/// Every component finite.
fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Resolves a staged foot cop onto the ground like the heist's cop spawn.
fn ground_response_cop(level: &Level, pos: Vec3) -> Vec3 {
    if !vec3_finite(pos) {
        return pos;
    }
    let mut feet = collision::resolve_spawn(level, pos + Vec3::new(0.0, 0.02, 0.0));
    if let Some(ground) = level
        .terrain_height(feet.x, feet.z)
        .filter(|h| h.is_finite())
    {
        feet.y = ground;
        feet = collision::resolve_spawn(level, feet);
    }
    feet
}

impl FreeRoamPolice {
    fn new() -> Self {
        Self::default()
    }

    fn cops(&self) -> &[ResponseCop] {
        &self.cops
    }

    fn cruisers(&self) -> &[ResponseCruiser] {
        &self.cruisers
    }

    /// Materialised units (foot cops plus cruisers).
    fn len(&self) -> usize {
        self.cops.len() + self.cruisers.len()
    }

    fn is_empty(&self) -> bool {
        self.cops.is_empty() && self.cruisers.is_empty()
    }

    /// Applies one step of the world response and steers the foot cops.
    ///
    /// The wave events are the primary spawn/despawn stream; the reconcile
    /// afterwards is the safety net for the bounded backlog and for restores.
    fn tick(
        &mut self,
        wanted: &mut Wanted,
        level: &Level,
        nav: &mut Navigator,
        player: Vec3,
        dt: f32,
    ) {
        let mut events = std::mem::take(&mut self.events);
        events.clear();
        events.extend(wanted.drain_events());
        for event in events.drain(..) {
            match event {
                WantedEvent::WaveSpawned { index, .. } => {
                    self.spawn_wave(wanted, level, player, index)
                }
                WantedEvent::WaveDespawned { index } => self.despawn_wave(index),
                WantedEvent::Cleared { .. } => self.clear(),
                _ => {}
            }
        }
        self.events = events;
        self.reconcile(wanted, level, player);
        self.steer(level, nav, player, dt);
    }

    /// Brings the roster in line with the authority's live waves.
    fn reconcile(&mut self, wanted: &Wanted, level: &Level, player: Vec3) {
        let live: Vec<u32> = wanted.waves().iter().map(|wave| wave.index).collect();
        let mut stale: Vec<u32> = self
            .cops
            .iter()
            .map(|unit| unit.slot.wave)
            .chain(self.cruisers.iter().map(|unit| unit.slot.wave))
            .filter(|wave| !live.contains(wave))
            .collect();
        stale.sort_unstable();
        stale.dedup();
        // Newest wave first, matching the authority's own despawn order.
        for wave in stale.into_iter().rev() {
            self.despawn_wave(wave);
        }
        for slot in wanted.pending_spawns() {
            self.spawn_slot(level, player, slot);
        }
    }

    /// Spawns the units of one wave, cruisers before foot cops and each by
    /// slot (the order [`Wanted::pending_spawns`] documents).
    fn spawn_wave(&mut self, wanted: &Wanted, level: &Level, player: Vec3, index: u32) {
        let Some(wave) = wanted.wave(index) else {
            return;
        };
        let slots: Vec<SpawnSlot> = wave.slots().to_vec();
        for slot in slots {
            self.spawn_slot(level, player, slot);
        }
    }

    /// Spawns one slot on the first free staging marker of its kind.
    ///
    /// Idempotent for a slot already live, and a no-op once every marker of
    /// the kind is taken: the level's staging is the cap on the line.
    fn spawn_slot(&mut self, level: &Level, player: Vec3, slot: SpawnSlot) {
        if self.has_slot(slot) {
            return;
        }
        let used: Vec<usize> = match slot.kind {
            UnitKind::Cruiser => self.cruisers.iter().map(|unit| unit.marker).collect(),
            UnitKind::FootCop => self.cops.iter().map(|unit| unit.marker).collect(),
        };
        let Some(staged) = stage_unit(level, slot, &used) else {
            return;
        };
        match slot.kind {
            UnitKind::Cruiser => {
                let mut car = Car::suv(staged.pos, staged.yaw);
                car.model = if slot.slot.is_multiple_of(2) {
                    "policeold1"
                } else {
                    "policeold2"
                };
                self.cruisers.push(ResponseCruiser {
                    slot,
                    marker: staged.marker,
                    car,
                });
            }
            UnitKind::FootCop => {
                let feet = ground_response_cop(level, staged.pos);
                if !vec3_finite(feet) {
                    return;
                }
                let agent = NavAgent::cop(feet, crate::actors::angle_to(feet, player));
                let id = self.next_id;
                self.next_id = self.next_id.wrapping_add(1);
                self.cops.push(ResponseCop {
                    slot,
                    marker: staged.marker,
                    id,
                    agent,
                    cursor: PathCursor::new(),
                    path: None,
                    goal: player,
                    repath: 0.0,
                });
            }
        }
    }

    fn has_slot(&self, slot: SpawnSlot) -> bool {
        self.cops.iter().any(|unit| unit.slot == slot)
            || self.cruisers.iter().any(|unit| unit.slot == slot)
    }

    /// Removes exactly the units one wave owns; their markers become free for
    /// the next wave.
    fn despawn_wave(&mut self, index: u32) {
        self.cops.retain(|unit| unit.slot.wave != index);
        self.cruisers.retain(|unit| unit.slot.wave != index);
    }

    /// Releases every unit (the authority cleared the level).
    fn clear(&mut self) {
        self.cops.clear();
        self.cruisers.clear();
    }

    /// Steers every foot cop along its plan toward the player.
    ///
    /// A cop replans when it has no usable path, when the goal moved, when the
    /// bake changed (the old path is stale) or every
    /// [`RESPONSE_REPATH_INTERVAL`]. An unreachable goal leaves it standing: an
    /// agent never walks through a wall to fake pursuit.
    fn steer(&mut self, level: &Level, nav: &mut Navigator, player: Vec3, dt: f32) {
        if !vec3_finite(player) {
            return;
        }
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        nav.sync(level);
        for cop in &mut self.cops {
            if cop
                .path
                .as_ref()
                .is_some_and(|path| !nav.path_is_current(path))
            {
                cop.path = None;
            }
            cop.repath = (cop.repath - dt).max(0.0);
            let goal_moved = collision::dist_xz(cop.goal, player) > RESPONSE_GOAL_SLOP;
            if cop.path.is_none() || goal_moved || cop.repath <= 0.0 {
                cop.path = nav.find_path(cop.agent.position, player);
                cop.cursor.reset();
                cop.goal = player;
                cop.repath = RESPONSE_REPATH_INTERVAL;
            }
            let Some(path) = cop.path.as_ref() else {
                continue;
            };
            match nav.follow(path, &mut cop.cursor, &mut cop.agent, dt) {
                FollowStatus::Moving => {}
                FollowStatus::Arrived | FollowStatus::Idle | FollowStatus::Stale => {
                    cop.path = None;
                    cop.repath = 0.0;
                }
            }
        }
    }
}

impl App {
    pub fn new(opts: &Options) -> Result<Self, String> {
        let w = if opts.width == 0 { 1280 } else { opts.width };
        let h = if opts.height == 0 { 720 } else { opts.height };

        let window = NativeWindow::new("Ferge - Prologue (Ludendorff 2004)", w, h)?;
        window.init_gl_context()?;
        window.set_vsync(false);

        if let Some((vendor, renderer, version)) = window.get_gl_renderer_info() {
            println!("[GPU] {vendor} | {renderer} | OpenGL {version}");
        }

        let roots = AssetRoots::resolve(opts.assets.as_deref());
        let assets = AssetLibrary::load(roots);

        let base = assets_base(&assets);
        let (level, district, interior_set) = load_world(&base);

        println!(
            "[LEVEL] source: {} | batches: {} | colliders: {} | markers: {} | triangles: {}",
            level.source,
            level.batches.len(),
            level.colliders.len(),
            level.markers.len(),
            level.total_triangles()
        );

        let renderer = Renderer::new(w, h, &level)?;
        let mut renderer = renderer;
        renderer.use_gpu_deferred = settle_gpu_deferred(opts.gpu_deferred, renderer.gpu_deferred.is_some());
        debug_assert!(
            !renderer.use_gpu_deferred || renderer.gpu_deferred.is_some(),
            "the deferred flag must not outrun the pipeline"
        );
        renderer.use_gpu_skinning = opts.gpu_skinning;

        let mut assets = assets;
        assets.upload_textures();
        assets.report();
        println!("[ASSETS] model search path:");
        for d in assets.roots.models_dirs() {
            println!(
                "[ASSETS]   {}{}",
                d.display(),
                if d.exists() { "" } else { " (missing)" }
            );
        }

        let mut audio = Audio::new(&Audio::resolve_root(&base), !opts.no_audio);
        load_director_tracks(&mut audio);
        println!("[AUDIO] {}", audio.report());

        let settings_path = default_settings_path("Ferge");
        let settings = EngineSettings::load_or_default(&settings_path);
        // The master-bus values live as extra keys in the same INI's [audio]
        // section, so they are read from the raw text next to the typed ones.
        let settings_text = std::fs::read_to_string(&settings_path).unwrap_or_default();
        // Apply the persisted presentation preference once it is known; the
        // window was created with vsync off so GL init never blocks on it.
        window.set_vsync(settings.video.vsync);
        audio.set_master_volume(if settings.audio.muted {
            0.0
        } else {
            settings.audio.master_volume
        });
        let mut menu = PauseMenu::new(
            settings.audio.master_volume,
            settings.audio.muted,
            settings.input.mouse_sensitivity,
        );
        menu.taa = settings.video.taa;
        menu.render_scale = render::sanitize_render_scale(settings.video.render_scale);
        menu.overlay_in_hdr = settings.video.overlay_in_hdr;
        menu.invert_y = settings.input.invert_y;
        menu.master_bus = MasterBusOptions::from_ini(&settings_text);
        // Defaults live in code; the file only carries the player's overrides.
        menu.load_bindings(&settings.input.bindings);
        if let Some(summary) = menu.binding_load_report().summary() {
            eprintln!("[BINDINGS] {summary}");
        }
        let (taa, taa_refusal) = settle_taa_request(settings.video.taa, renderer.taa_supported());
        menu.taa = taa;
        renderer.set_taa_enabled(taa);
        // The overlay policy has no path gate: every rendering path can keep the
        // overlays in the legacy chain. Applying the persisted value is a no-op
        // unless it differs from the renderer default, so startup never drops
        // history it does not have to.
        renderer.set_overlay_in_hdr(settings.video.overlay_in_hdr);
        // The render scale sizes the deferred targets and the 3D viewport;
        // the menu row and the persisted value keep the sanitised request.
        renderer.set_render_scale(menu.render_scale);
        menu.render_scale = renderer.render_scale();
        if let Some(message) = taa_refusal {
            // The forward/fallback path has no TAA consumer: keep the menu
            // honest for this run instead of showing an ON row that does
            // nothing. The persisted setting is left untouched until the
            // player edits it.
            eprintln!("[RENDER] {message}; video.taa ignored on this path");
        }

        // The audio module starts with the master chain bypassed; activate the
        // prologue profile once here, then the menu values take over (they may
        // bypass it again if the player switched the MASTER BUS row off).
        if audio.is_enabled() {
            audio.apply_default_master_chain();
        }
        apply_master_bus(&mut audio, &menu.master_bus);

        let mut input = InputState::new();
        input.set_sensitivity(0.0022 * settings.input.mouse_sensitivity);
        input.set_invert_y(settings.input.invert_y);

        // Netplay is opt-in: an explicit `--netplay` value wins (including
        // `off`), then the environment, then the disabled default. A disabled
        // config builds no session and binds no socket, and the netplay module
        // flag turns the whole driver off for bisection.
        let netplay_env = std::env::var(NETPLAY_ENV).ok();
        let netplay_config = resolve_netplay_config_explicit(
            &opts.netplay,
            opts.netplay_explicit,
            netplay_env.as_deref(),
        )?;
        let netplay = if opts.systems.enabled(SystemId::Netplay) {
            NetplayDriver::from_config(&netplay_config)
                .map_err(|error| format!("netplay: {error}"))?
        } else {
            None
        };
        if let Some(driver) = netplay.as_ref() {
            println!("[NETPLAY] mode {:?} enabled", driver.session().mode());
        }

        let mission = Mission::with_suv_handling(&level, assets.vehicle_handling("rancherxl"));
        let camera = CameraRig::new();

        // The world composes the wanted authority, the street's ambient life,
        // the vehicle catalog, activities and mission markers. Both world
        // modules are installed according to the app's own flags, so
        // `--without ambient` (or wanted) removes exactly that system.
        let mut free_roam = FreeRoam::new(&level, free_roam_config(opts.systems));
        let side_activities = SideActivities::new();
        side_activities.register(&mut free_roam);
        register_world_markers(&mut free_roam, &level);
        let interiors = InteriorSession::new(interior_set);

        let pacer = FramePacer::with_config(PacerConfig {
            cap: settings.video.frame_cap,
            simulation_hz: 60,
            ..PacerConfig::default()
        });
        let gamepad = Gamepad::new(0).with_dead_zone(settings.input.gamepad_dead_zone);
        let save_dir = save_directory();
        // The mission captures its cold-open checkpoint before the first frame:
        // seed the policy with it so startup is a baseline, not an autosave.
        let autosave = AutosaveTracker::new(&mission);

        let smoke = if opts.smoke {
            Some(SmokeRun::new(
                opts.frames.unwrap_or(DEFAULT_SMOKE_FRAMES),
                opts.screenshot.as_ref().map(|p| p.display().to_string()),
            ))
        } else {
            None
        };

        // The stream is a headless mirror of the level: at the shipped budget
        // the whole Prologue stays resident, so nothing it decides changes
        // what is drawn until the renderer consumes the requests.
        let world_stream = WorldStream::for_level(&level);

        Ok(Self {
            renderer,
            assets,
            level,
            mission,
            camera,
            fx: Fx::new(0x9E37_79B9_7F4A_7C15),
            audio,
            input,
            systems: opts.systems,
            netplay,
            world_stream,
            stream_queue: StreamQueue::default(),
            free_roam,
            free_roam_police: FreeRoamPolice::new(),
            side_activities,
            activity_host: None,
            interiors,
            district,
            prev_interact: false,
            director: DirectorSync::default(),
            subtitle: hud::Subtitle::default(),
            frames: 0,
            frame_time_sum: 0.0,
            smoke,            pending_shot: None,
            shot_every: opts.shot_every,
            shot_prefix: opts.shot_prefix.clone(),
            exit_requested: false,
            print_fps: opts.frames.is_none() && !opts.smoke,
            menu,
            menu_cursor: None,
            menu_click_held: false,
            pause_key: None,
            ui: ui::UiShell::new(),
            ui_commands: Vec::new(),
            map: MapSession::default(),
            prev_map_keys: MapKeys::default(),
            map_cursor: None,
            map_click_held: false,
            map_frame: MapFrame::default(),
            settings,
            settings_path,
            taa_row: taa,
            taa_history: TaaHistory::default(),
            pacer,
            gamepad,
            rumble: Rumble::default(),
            // The app accumulates the frame step itself; `Default`'s fixed
            // step is for the simple thread-local draw path.
            hud_extras: HudExtras {
                dt: 0.0,
                ..HudExtras::default()
            },
            toast: None,
            prev_quick_save: false,
            prev_quick_load: false,
            prev_frame_cap: false,
            prev_dead_zone: false,
            prev_bribe: false,
            prev_weapon_keys: [false; 4],
            sim_events: Vec::with_capacity(32),
            shadow_casters: Vec::with_capacity(24),
            save_dir,
            autosave,
            window,
        })
    }

    /// Main loop. Returns the process exit code.
    pub fn run(&mut self, opts: &Options) -> i32 {
        self.window.set_mouse_capture(!opts.smoke);

        if splash_allowed(opts.splash, opts.smoke, self.frames, opts.frames) {
            let (w, h) = self.window.client_size();
            unsafe { hud::draw_title_card(w as f32, h as f32) };
            self.window.swap_buffers();
            std::thread::sleep(Duration::from_millis(700));
        }

        let frame_limit = opts.frames;
        let paced = !opts.smoke && frame_limit.is_none();
        if paced {
            // Asset loading and the splash card happened before the loop; do
            // not let their wall time arrive as one giant simulation frame.
            self.pacer.reset();
        }

        while self.window.process_messages() && self.window.is_open() {
            // Checked before the first iteration: `--frames 0` must run no
            // simulation steps, not one.
            if frame_budget_spent(self.frames, frame_limit) {
                break;
            }
            if self.exit_requested {
                break;
            }

            self.handle_hotkeys();

            if paced {
                // Fixed 60 Hz simulation, presentation limited by the
                // configured frame cap (or by vsync when it is enabled).
                let timing = self.pacer.begin_frame();
                if timing.steps > 0 {
                    let input = self.sample_player_input(timing.steps);
                    for index in 0..timing.steps {
                        let step_input =
                            fixed_step_input(&input, index as usize, timing.steps as usize);
                        self.simulate(&step_input);
                    }
                    self.present(&input, timing.steps);
                } else {
                    // Nothing to simulate yet at a high refresh rate: redraw
                    // the current state so the window keeps presenting.
                    self.present(&PlayerInput::default(), 0);
                }
                self.pacer.end_frame();
            } else {
                let input = match self.smoke.as_mut() {
                    Some(s) => s.input(&self.mission, &self.level, &self.camera),
                    None => self.sample_player_input(1),
                };
                self.step(&input);
            }
            self.frames += 1;

            if let Some(s) = self.smoke.as_mut() {
                s.tick();
                s.observe(&self.mission);
                if s.finished(&self.mission) {
                    break;
                }
            }
        }

        // Settings are persisted where they change (menu edits, quick keys),
        // not on exit: an unconditional exit save rewrites the file even for a
        // launch-and-quit, discarding hand edits, comments and unknown
        // sections and bumping the mtime for nothing.

        // One final frame so a screenshot requested on the last simulated frame
        // is captured even when the frame budget ran out first. A smoke run
        // already wrote its own screenshot, so do not overwrite it. A zero
        // frame budget runs nothing, so there is no frame to capture.
        if self.smoke.is_none() && self.frames > 0 {
            if let Some(path) = opts.screenshot.clone() {
                self.pending_shot = Some(path);
                self.step(&PlayerInput::default());
            }
        }

        if let Some(smoke) = self.smoke.take() {
            let report = smoke.finish();
            println!("[SMOKE] {}", report.summary());
            println!("[SMOKE] stages: {:?}", report.stages);
            if let Some(path) = &report.screenshot {
                println!("[SMOKE] screenshot: {}", path);
            }
            if report.errors.is_empty() {
                println!("[SMOKE] PASS");
                return 0;
            }
            for e in &report.errors {
                eprintln!("[SMOKE] FAIL: {}", e);
            }
            return 1;
        }

        if self.print_fps && self.frames > 0 {
            println!(
                "[PERF] {} frames | avg {:.2} ms",
                self.frames,
                self.frame_time_sum / self.frames as f64 * 1000.0
            );
        }
        0
    }

    /// Releases GL-owned resources explicitly while the window's GL context
    /// is still current.
    ///
    /// This runs after the main loop and before the window is dropped. It is
    /// idempotent (the renderer zeroes each handle it deletes), so the
    /// renderer's `Drop` fallback stays a no-op. The field-order invariant on
    /// [`App`] covers everything this does not release explicitly.
    fn shutdown(&mut self) {
        self.renderer.release_gl_resources();
    }

    /// One simulation + render step, kept for smoke runs and the final
    /// screenshot frame.
    pub fn step(&mut self, input: &PlayerInput) {
        self.simulate(input);
        self.present(input, 1);
    }

    /// One fixed simulation step: menu, mission, effects, audio and rumble.
    pub fn simulate(&mut self, input: &PlayerInput) {
        let dt = FIXED_DT;

        // The full map is a pause-like overlay: held move axes pan it instead
        // of walking the player, and the world below stays frozen. No-op when
        // the map is not the visible screen.
        self.pan_map_step(input);

        // --- Pause / settings menu ---
        // A smoke run has no interactive user, so window key state must never
        // pause it (a stray Escape used to freeze the simulation).
        let menu_action = if self.smoke.is_some() {
            MenuAction::None
        } else {
            self.menu.update(&self.window)
        };
        // The fade follows the menu's open state, including the frame it
        // closes, so the pause screen can fade out before it is popped.
        self.menu.advance_fade(dt);
        if self.menu.take_dirty() {
            self.settings.audio.master_volume = self.menu.master_volume;
            self.settings.audio.muted = self.menu.muted;
            self.settings.input.mouse_sensitivity = self.menu.sensitivity;
            self.settings.input.invert_y = self.menu.invert_y;
            // Merge instead of replacing: unknown/future bind.* entries (and
            // entries the prologue rejected on load) survive a volume change.
            self.menu
                .merge_binding_overrides(&mut self.settings.input.bindings);
            let (taa, taa_refusal, taa_persist) =
                settle_taa_update(self.menu.taa, self.taa_row, self.renderer.taa_supported());
            // Refused (forward path): flip the row back off so the menu shows
            // what actually happens, and say why.
            self.menu.taa = taa;
            self.taa_row = taa;
            self.renderer.set_taa_enabled(taa);
            if let Some(message) = taa_refusal {
                self.flash(message.to_string());
            }
            // An unrelated save (volume, bindings, ...) keeps the stored
            // preference; only an honoured row or an explicit toggle rewrites
            // it.
            if let Some(taa) = taa_persist {
                self.settings.video.taa = taa;
            }
            // The overlay policy is always honourable, so the row is the
            // preference: a change requests one history drop, re-applying the
            // same value none.
            self.renderer.set_overlay_in_hdr(self.menu.overlay_in_hdr);
            self.settings.video.overlay_in_hdr = self.menu.overlay_in_hdr;
            // A rebuild can be refused (out of memory); the row reads back the
            // effective scale so the menu and the INI never promise one the
            // frame is not rendered at.
            self.renderer.set_render_scale(self.menu.render_scale);
            self.menu.render_scale = self.renderer.render_scale();
            self.settings.video.render_scale = self.menu.render_scale;
            self.input.set_invert_y(self.menu.invert_y);
            self.persist_settings();
        }
        let master = self.menu.effective_volume();
        self.audio.set_master_volume(master);
        self.sync_master_bus();
        let sensitivity = self.menu.sensitivity;
        self.input.set_sensitivity(0.0022 * sensitivity);
        match menu_action {
            MenuAction::Quit => {
                self.exit_requested = true;
                return;
            }
            MenuAction::RestartCheckpoint => self.restart_checkpoint(),
            MenuAction::Resume | MenuAction::None => {}
        }

        if !self.world_frozen() {
            // --- Meta input (mission screens) ---
            if self.mission.is_failed() && input.reload {
                self.restart_checkpoint();
            }
            if self.mission.is_finished() && input.enter_exit {
                self.exit_requested = true;
            }
        }

        // --- Simulation, in the fixed system order ---
        self.run_step_schedule(dt, input);

        if !self.world_frozen() {
            let focus = self.camera.pivot;
            self.fx.update(dt, focus);
        }

        // An overlay owns the screen and freezes the simulation, so the HUD
        // behind it freezes too instead of ageing under the overlay; the shell
        // still advances so notifications and the screen fade never stall.
        self.ui.advance(dt);
        self.tick_toast(dt);
        self.tick_rumble(dt);
    }

    /// One fixed step through the fixed system order ([`SystemId::ORDER`]).
    ///
    /// Every enabled module is visited exactly once; a disabled one is skipped
    /// without touching its state. The pause menu and the full map freeze the
    /// simulation systems but not the ones in [`runs_while_paused`].
    fn run_step_schedule(&mut self, dt: f32, input: &PlayerInput) {
        let paused = self.world_frozen();
        // One edge for every interact consumer this step (interior doors, world
        // activities, mission markers): the press is consumed once, not by
        // each system that reads the held key.
        let interact = input.interact && !self.prev_interact;
        self.prev_interact = input.interact;
        let flags = self.systems;
        run_schedule(flags, |system| {
            if paused && !runs_while_paused(system) {
                return;
            }
            match system {
                SystemId::Stream => self.drive_world_stream(),
                // The free-roam world is one tick over both its wanted
                // authority and its ambient life; it runs at the first of its
                // two owning modules that is enabled, exactly once per step.
                SystemId::Ambient | SystemId::Wanted => {
                    if world_tick_owner(flags) == Some(system) {
                        self.step_world(dt);
                    }
                }
                SystemId::Navigator => self.sync_navigator(),
                // Actors simulate inside `Mission::update`; the app owns only
                // their presentation adoption (actor geometry), which the flag
                // gates in `present`.
                SystemId::Actors => {}
                SystemId::Mission => {
                    self.step_mission_system(dt, input);
                    // The interior poll reads the position the mission just
                    // moved the player to: a crossing places the player at the
                    // arrival point and re-centres the stream there.
                    self.poll_interiors();
                    self.drain_stream_requests();
                    self.step_activities(dt);
                    self.step_world_mission();
                    self.step_world_input(interact);
                }
                SystemId::Audio => self.update_audio(),
                SystemId::Hud => self.step_hud(dt),
                // The 3D frame is assembled in `present`; nothing to do here.
                SystemId::Render => {}
                SystemId::Netplay => self.pump_netplay(input),
            }
        });
    }

    /// One mission step: the world update, the script beat and their events.
    fn step_mission_system(&mut self, dt: f32, input: &PlayerInput) {
        let mut events = take_event_buffer(&mut self.sim_events);
        step_mission(
            &mut self.mission,
            dt,
            input,
            &mut self.level,
            &mut self.camera,
            &mut events,
        );
        self.sim_events = self.apply_events(events);
        // The mission step is the only place a checkpoint is captured or the
        // run ends, so the policy observes right after it.
        self.autosave_if_due();
    }

    /// One fixed step of the free-roam world around the player.
    ///
    /// The player position (the truck while driving) is the spawn focus and
    /// the resolved camera view gives the street a facing, exactly like the
    /// audio listener: a cinematic rail keeps the crowd around what is on
    /// screen. The world ticks its own wanted authority and ambient life;
    /// the scripted heist wanted stays on the mission, so the two never fight
    /// over one level.
    fn step_world(&mut self, dt: f32) {
        let view = self.camera.view();
        let forward = (view.look - view.pos).normalize();
        let player = minimap_anchor(&self.mission);
        // The mission owns police detection while a run plays; the free-roam
        // authority is only ever fed the world's own state.
        let hidden = false;
        self.free_roam.update(dt, player, forward, hidden);
        // Materialise the world's police response into free-roam actors. The
        // heist (and a world-started mission) keeps its own scripted response,
        // so the host runs only once free roam owns the street.
        let actors_on = self.systems.enabled(SystemId::Actors);
        if actors_on && free_roam_police_active(self.free_roam.mode(), self.mission.stage) {
            if let Some(wanted) = self.free_roam.wanted_mut() {
                self.free_roam_police.tick(
                    wanted,
                    &self.level,
                    self.mission.navigator_mut(),
                    player,
                    dt,
                );
            }
        }
    }

    /// Re-syncs the mission's shared navigator with the live level.
    ///
    /// The mission owns the one bake every agent reads and already re-syncs it
    /// after it edits a collider; this entry is the app's scheduled owner, so a
    /// level change made outside the mission (a restart, a streamed sector) is
    /// adopted on the next step. `NavSync::Unchanged` is the steady state.
    fn sync_navigator(&mut self) {
        self.mission.navigator_mut().sync(&self.level);
    }

    /// Feeds the HUD widgets one step; the wanted flag gates the star reads.
    ///
    /// The level itself is decided by the mission's `Wanted` authority. With
    /// the wanted system off the HUD shows no stars at all, so a wanted
    /// failure and a HUD failure can be told apart.
    fn step_hud(&mut self, dt: f32) {
        let frozen = self.world_frozen();
        feed_hud_extras_for_step(&mut self.hud_extras, &self.mission, dt, frozen);
        // Runs while paused on purpose: the director's clock is the mixed
        // audio, not the world's, so a line's Hide still arrives on time while
        // the simulation is frozen.
        drain_subtitles(&mut self.audio, &mut self.subtitle);
        // Once the heist has ended the free-roam world owns the wanted level.
        // Its authority is a whole star, not a scripted fractional beat.
        if self.mission.stage == Stage::Passed {
            self.hud_extras.wanted_exact =
                self.free_roam.wanted().map(|wanted| wanted.level() as f32);
        }
        if !self.systems.enabled(SystemId::Wanted) {
            self.hud_extras.wanted_exact = None;
        }
    }

    /// The wanted level the HUD shows: the free-roam world's after the heist
    /// ends, the scripted mission's while a run owns the frame.
    fn hud_wanted_level(&self) -> u32 {
        if self.mission.stage == Stage::Passed {
            self.free_roam.wanted().map_or(0, |wanted| wanted.level())
        } else {
            self.mission.wanted.level()
        }
    }

    /// Advances sector streaming from the live camera, then drains the
    /// resulting requests into the renderer's static-batch mirror.
    fn drive_world_stream(&mut self) {
        let velocity = if self.mission.in_vehicle {
            let car = &self.mission.car;
            Vec3::new(car.yaw.sin(), 0.0, car.yaw.cos()) * car.speed()
        } else {
            self.mission.player.actor.vel
        };
        self.world_stream
            .update_from_camera(&self.camera, velocity, self.frames);
        let requests = self.world_stream.drain_requests();
        let App {
            renderer,
            world_stream,
            stream_queue,
            ..
        } = self;
        // Chunked: a teleport can decide more transitions than the backlog
        // holds, and dropping one would desync the mirror for good.
        push_stream_requests(stream_queue, requests, |requests| {
            renderer.apply_stream_requests(requests, &*world_stream)
        });
    }

    /// Polls the interior session at the player's position after the mission
    /// moved them.
    ///
    /// A crossing is applied whole: the player stands at the arrival point,
    /// the camera snaps there (so the next stream step does not immediately
    /// leave again), and the stream re-centres on the arrival point and hands
    /// its sector swap to the queue. The caller drains it.
    fn poll_interiors(&mut self) {
        let transition = step_interiors(
            &mut self.interiors,
            &self.district,
            &mut self.mission.player.actor.feet,
            &mut self.camera,
            &mut self.world_stream,
            &mut self.stream_queue,
            self.frames,
        );
        if let Some(transition) = transition {
            println!(
                "[INTERIOR] crossed '{}' into {:?}",
                transition.portal, transition.interior
            );
        }
    }

    /// One fixed step of the running side activity, driven by the live player
    /// and vehicle through its scratch host.
    fn step_activities(&mut self, dt: f32) {
        let Some(outcome) = step_activity(
            &mut self.side_activities,
            &mut self.free_roam,
            &mut self.activity_host,
            &self.mission,
            dt,
        ) else {
            return;
        };
        match outcome {
            ActivityOutcome::Passed { id, cash } => {
                self.mission.cash = self.mission.cash.saturating_add(cash);
                self.flash(format!("ACTIVITY PASSED: {id} +${cash}"));
            }
            ActivityOutcome::Failed { id, reason } => {
                self.flash(format!("ACTIVITY FAILED: {id} ({reason})"));
            }
            ActivityOutcome::Abandoned { id } => {
                self.flash(format!("ACTIVITY ABANDONED: {id}"));
            }
        }
    }

    /// Ends a world-started mission on the mission side once its run passes, so
    /// the world returns to free roam and its markers can start the next one.
    fn step_world_mission(&mut self) {
        if self.free_roam.mode() != WorldMode::Mission {
            return;
        }
        // Only content missions are started from the world; the heist is the
        // boot run and keeps its own stage machine.
        if !self.mission.content_mission_active() {
            return;
        }
        if matches!(self.mission.director().status(), Some(Status::Passed)) {
            self.free_roam.end_mission(true);
        }
    }

    /// Uses the interact press once: an interior door first, then a free-roam
    /// activity or mission marker.
    fn step_world_input(&mut self, interact: bool) {
        if !interact {
            return;
        }
        let player = self.mission.player.position();
        let door = interact_with_interior_door(
            &mut self.interiors,
            &mut self.level,
            self.mission.navigator_mut(),
            player,
        );
        if let Some(result) = door {
            match result {
                Ok(update) if update.changed => {
                    self.flash(format!("DOOR: {:?}", update.nav));
                }
                Ok(_) => {}
                Err(error) => self.flash(format!("DOOR: {error}")),
            }
            return;
        }
        if self.free_roam.mode() != WorldMode::FreeRoam {
            return;
        }
        if self.side_activities.active_id().is_none() {
            if let Ok(id) = self.side_activities.start(&mut self.free_roam, player) {
                self.activity_host = Some(Mission::new(&self.level));
                self.flash(format!("ACTIVITY: {id}"));
                return;
            }
        }
        if let Ok(id) = self.free_roam.use_marker(player, &mut self.mission) {
            self.flash(format!("MISSION: {id}"));
        }
    }

    /// Applies the queued stream requests to the renderer.
    ///
    /// Runs right after the stream update that filled the queue, so a sector
    /// transition takes effect in the same fixed step it was decided. The
    /// renderer reports one typed outcome per request; stale or duplicate
    /// requests are counted no-ops, never a panic (see
    /// [`apply_stream_queue`]). An empty queue leaves the renderer untouched.
    fn drain_stream_requests(&mut self) {
        let App {
            renderer,
            world_stream,
            stream_queue,
            ..
        } = self;
        apply_stream_queue(stream_queue, |requests| {
            renderer.apply_stream_requests(requests, &*world_stream)
        });
    }

    /// One fixed step of the optional netplay driver.
    ///
    /// The co-op host publishes the local player's pose and resolves the
    /// joining player's input; the join samples its own input into the
    /// prediction protocol and reconciles on authority. A transport error is
    /// terminal for the session, so it is reported once and the driver is
    /// dropped while the rest of the game keeps running.
    fn pump_netplay(&mut self, input: &PlayerInput) {
        if self.netplay.is_none() {
            return;
        }
        let local = NetplayEntity::new(
            PLAYER_NETPLAY_ID,
            self.mission.player.position(),
            self.mission.player.actor.vel,
            self.mission.player.actor.yaw,
        );
        // The pause menu and the full map freeze the simulation; the network
        // session keeps running, but held keys must not fire or move the
        // predicted body while the player is reading an overlay.
        let coop_input = (!self.world_frozen()).then(|| self.coop_input(input));
        let mut ended = false;
        if let Some(netplay) = self.netplay.as_mut() {
            if let Err(error) = netplay.step_with_input(FIXED_DT as f64, Some(local), coop_input) {
                eprintln!("[NETPLAY] session ended: {error}");
                ended = true;
            }
        }
        if ended {
            self.netplay = None;
            return;
        }
        self.present_netplay();
    }

    /// The co-op input sample for this fixed step: movement in world space
    /// (the mission's own camera-relative basis), the aim heading and the fire
    /// bit.
    fn coop_input(&self, input: &PlayerInput) -> CoopInput {
        let yaw = self.camera.yaw;
        let (sin, cos) = (yaw.sin(), yaw.cos());
        let mut wish = Vec3::new(input.right, 0.0, input.forward);
        if wish.length() > 1.0 {
            wish = wish.normalize();
        }
        let movement = Vec3::new(
            sin * wish.z + cos * wish.x,
            0.0,
            cos * wish.z - sin * wish.x,
        );
        CoopInput::new(movement, yaw, input.shoot)
    }

    /// Routes the co-op events of the last netplay step into presentation.
    ///
    /// A host-side [`CoopEvent::RemoteShot`] is a real shot of the joining
    /// player resolved by the authoritative weapon, so it becomes the same
    /// muzzle/hit effects a local shot produces. A join-side
    /// [`CoopEvent::CombatReconciled`] is the host's correction of the
    /// predicted weapon: the HUD ammo follows the reconciled prediction instead
    /// of the mission's local weapon.
    fn present_netplay(&mut self) {
        let mut fx = take_event_buffer(&mut self.sim_events);
        let mut ammo = None;
        let mut shot_sound = None;
        {
            let Some(netplay) = self.netplay.as_ref() else {
                self.sim_events = fx;
                return;
            };
            for event in netplay.events() {
                match event {
                    CoopEvent::Connected => println!("[NETPLAY] peer connected"),
                    CoopEvent::RemoteShot {
                        fired: true, hit, ..
                    } => {
                        let Some((origin, dir)) = netplay.remote_shot_pose() else {
                            continue;
                        };
                        fx.push(MissionEvent::MuzzleFlash(origin + dir * 0.6, dir));
                        let sound = match netplay.host().map(|host| host.remote_weapon().class()) {
                            Some(WeaponClass::Rifle | WeaponClass::Smg | WeaponClass::Sniper) => {
                                Sound::Rifle
                            }
                            _ => Sound::Pistol,
                        };
                        shot_sound = Some((sound, origin));
                        if let Some(id) = hit {
                            if let Some(target) = netplay.world_entity(*id) {
                                let point = match target.kind {
                                    EntityKind::Player | EntityKind::Ped => {
                                        target.position + Vec3::new(0.0, PLAYER_HEIGHT * 0.6, 0.0)
                                    }
                                    _ => target.position + Vec3::new(0.0, 1.0, 0.0),
                                };
                                match target.kind {
                                    EntityKind::Player | EntityKind::Ped => {
                                        fx.push(MissionEvent::Blood(point, dir))
                                    }
                                    _ => fx.push(MissionEvent::Impact(point, dir * -1.0)),
                                }
                            }
                        }
                    }
                    CoopEvent::CombatReconciled { .. } => {
                        if let Some(join) = netplay.join() {
                            ammo = Some(ammo_gauge(join.predicted_weapon().weapon()));
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(gauge) = ammo {
            self.hud_extras.ammo = Some(gauge);
        }
        if let Some((sound, origin)) = shot_sound {
            self.audio.play_at(sound, Some(origin));
        }
        self.sim_events = self.apply_events(fx);
    }

    /// Renders the current state and presents one frame.
    ///
    /// `sim_steps` is the number of fixed simulation steps simulated since
    /// the previous presented frame (0 for a pure redraw); the renderer
    /// advances its time-driven visuals by it instead of by the present.
    pub fn present(&mut self, input: &PlayerInput, sim_steps: u32) {
        let frame_start = Instant::now();

        // Keep the viewport and the deferred targets in step with the window.
        // `Renderer::resize` is transactional, so a failed rebuild keeps the
        // working pipeline.
        let (w, h) = self.window.client_size();
        if client_size_changed((self.renderer.width, self.renderer.height), (w, h)) {
            self.renderer.resize(w, h);
        }

        // --- Frame assembly ---
        if self.systems.enabled(SystemId::Render) {
            self.renderer.begin_frame(sim_steps);
            // Resolve the view once and reuse it: the rail/look-at/shake layers
            // only exist in `view()`, so the dynamic-geometry LOD anchor must
            // not read the pre-blend rig pose.
            let view = self.camera.view();
            self.build_dynamic_geometry(view.pos);
            let (right, up) = camera_basis(&view);
            {
                let snow = self.fx.snow.packed();
                self.renderer.build_snow(snow, right, up);
            }
            self.fx.build(&mut self.renderer.dyn_particles, right, up);

            let env = self.mission.env_for_player();
            let bank_tex = self.assets.texture("bank").map(|t| t.gl_id).unwrap_or(0);
            let snow_tex = self.assets.texture("snow").map(|t| t.gl_id).unwrap_or(0);
            let realbank_tex = self
                .assets
                .texture("realbank")
                .map(|t| t.gl_id)
                .unwrap_or(bank_tex);
            self.renderer
                .render(&view, env, bank_tex, snow_tex, realbank_tex);
        }

        // --- Overlays ---
        // The full map replaces the immediate HUD body while it is visible:
        // it is drawn after this block (before the shell's overlay layout, as
        // `UiShell` documents) and its backdrop covers the whole window.
        if self.systems.enabled(SystemId::Hud) && !self.map_open() {
            self.draw_overlays(w, h);
        }
        let viewport = Vec2::new(w as f32, h as f32);
        // Pointer first so a hovered row is rebuilt into the screen this frame.
        self.update_menu_pointer(viewport, input);
        self.sync_pause_screen(viewport);
        // The map's own pointer input is applied before it is drawn, so a
        // click shows on the frame that made it.
        self.drive_map_pointer(viewport, input);
        if self.systems.enabled(SystemId::Hud) {
            self.draw_full_map(w, h);
        }
        // The shell layers the visible screen over the HUD trees, then
        // notifications and the screen transition. Only the pause screen
        // carries the menu's fade-out alpha; every other layer keeps its own.
        let screen_opacity = match self.ui.current() {
            Some(screen) if screen.name == "pause" => self.menu.fade_alpha(),
            _ => 1.0,
        };
        self.ui.layout_into_with_screen_opacity(
            viewport,
            screen_opacity,
            &mut self.ui_commands,
        );
        unsafe {
            ui::draw_commands(&self.ui_commands, viewport);
        }

        // Screenshots must be read before the buffer swap.
        let requested = match self.pending_shot.take() {
            Some(p) => Some(p),
            None => self
                .smoke
                .as_mut()
                .and_then(|s| s.wants_screenshot(&self.mission))
                .map(PathBuf::from),
        };
        if let Some(path) = requested {
            self.capture(&path, w, h);
        }

        // Periodic observation captures for playing/debugging the mission.
        if let (Some(prefix), Some(every)) = (&self.shot_prefix, self.shot_every) {
            if every > 0 && self.frames.is_multiple_of(every) {
                let stem = prefix.file_stem().and_then(|s| s.to_str()).unwrap_or("frame");
                let ext = prefix.extension().and_then(|s| s.to_str()).unwrap_or("bmp");
                let path = prefix.with_file_name(format!("{stem}_{:05}.{ext}", self.frames));
                self.capture(&path, w, h);
            }
        }

        self.window.swap_buffers();

        let elapsed = frame_start.elapsed().as_secs_f64();
        self.frame_time_sum += elapsed;

        if self.print_fps && self.frames.is_multiple_of(120) {
            self.window.set_title(&format!(
                "Ferge - Prologue | {:.0} FPS | {:?}",
                1.0 / elapsed.max(1e-6),
                self.mission.stage
            ));
        }
    }

    // -- Frame pieces ------------------------------------------------------

    /// Samples the window and resolves the rebindable digital actions
    /// through the menu's live binding map.
    ///
    /// Look and mouse fields come from [`InputState`]; the binding map
    /// replaces the fixed key table for movement and combat so a rebind takes
    /// effect on the next frame. `enter_exit` stays hard-coded (`F`) in
    /// [`InputState`]; [`crate::menu::RESERVED_KEYS`] keeps it (and the menu
    /// keys) out of capture so the two can never double-trigger. The XInput
    /// pad is then merged into the same [`PlayerInput`], so both sources feed
    /// one action stream. `look_steps` is the number of fixed steps this frame
    /// will run: stick look is a per-step velocity, so it is integrated over
    /// that many steps before [`fixed_step_input`] splits it back.
    fn sample_player_input(&mut self, look_steps: u32) -> PlayerInput {
        let mut input = self.input.sample(&self.window);
        let resolved = self.menu.resolve_input(|key| {
            key_vkey(key).is_some_and(|vkey| self.window.is_key_down(vkey))
        });
        input.forward = resolved.forward;
        input.right = resolved.right;
        input.sprint = resolved.sprint;
        input.jump = resolved.jump;
        input.interact = resolved.interact;
        input.reload = resolved.reload;
        input.shoot = resolved.attack;
        input.aim = resolved.aim;

        let pad = self.gamepad.poll();
        let previous = self.gamepad.previous();
        // Stick look is a velocity integrated per fixed step, so a multi-step
        // frame needs that many steps' worth before `fixed_step_input` splits
        // it back into one step each. The mouse delta is already per frame.
        crate::input::merge_gamepad(
            &previous,
            &pad,
            FIXED_DT * look_steps.max(1) as f32,
            self.menu.invert_y,
            &mut input,
        );
        // Pad map controls: Back toggles the full map (the keyboard's `M`),
        // and while it is open the shoulders zoom. Checked before Start so a
        // single frame can never both open the menu and toggle the map.
        if !self.menu.open {
            if pad.just_pressed(&previous, GamepadButton::Back) {
                self.toggle_full_map();
            }
            if self.map_open() {
                if pad.just_pressed(&previous, GamepadButton::RightShoulder) {
                    zoom_visible_map(&mut self.ui, true);
                }
                if pad.just_pressed(&previous, GamepadButton::LeftShoulder) {
                    zoom_visible_map(&mut self.ui, false);
                }
            }
        }
        // Start opens and closes the pause menu exactly like Escape. The menu
        // owns its own edge state, so injecting one synthetic key frame is
        // enough and the next real poll clears it again.
        if pad.just_pressed(&previous, GamepadButton::Start) {
            self.menu.handle(MenuKeys {
                esc: true,
                ..MenuKeys::default()
            });
        }
        input
    }

    /// Keeps the retained pause screen in sync with the pause menu.
    ///
    /// The menu opens and closes inside `PauseMenu::update`, so the stack is
    /// reconciled from the current state each frame. The screen is rebuilt
    /// whenever the menu model or viewport changes, and popped once the menu
    /// is closed and its fade-out has finished (Resume/Escape, restart or
    /// quit).
    fn sync_pause_screen(&mut self, viewport: Vec2) {
        // The INVENTORY screen mirrors the values the HUD already draws; the
        // menu keeps no gameplay state of its own.
        if self.menu.open {
            let wanted = self.hud_wanted_level();
            let activity = self.side_activities.active_id();
            let status = inventory_status(&self.mission, wanted, activity);
            self.menu.set_status(Some(status));
        }
        if !self.menu.open && self.menu.fade_done() {
            if self.ui.current().is_some_and(|screen| screen.name == "pause") {
                self.ui.pop();
            }
            self.pause_key = None;
            return;
        }
        let restart_enabled = self.mission.stage.is_playing() || self.mission.is_failed();
        let fingerprint = self.menu.fingerprint(restart_enabled);
        let pause_on_stack = self
            .ui
            .current()
            .is_some_and(|current| current.name == "pause");
        if pause_cache_hit(self.pause_key, fingerprint, viewport, pause_on_stack) {
            return;
        }
        let model = self.menu.model(restart_enabled);
        let screen = ui::pause_menu_screen(model, viewport);
        if pause_on_stack {
            // Replace in one stack operation: a pop+push would run two
            // transitions for one logical screen change.
            self.ui.replace(screen);
        } else {
            self.ui.push(screen);
        }
        self.pause_key = Some((fingerprint, viewport));
    }

    /// Drives a virtual menu cursor from the mouse and focuses the hovered row.
    ///
    /// The physical cursor is captured and re-centred during play, so there is
    /// no absolute position to read; the per-frame delta already sampled into
    /// [`PlayerInput`] moves a virtual cursor instead. Hovering focuses a row
    /// and a left click selects it; activation stays on the keyboard.
    fn update_menu_pointer(&mut self, viewport: Vec2, input: &PlayerInput) {
        if !self.menu.open || self.menu.is_capturing() || self.smoke.is_some() {
            self.menu_cursor = None;
            self.menu_click_held = false;
            return;
        }

        let cursor = self
            .menu_cursor
            .get_or_insert(Vec2::new(viewport.x * 0.5, viewport.y * 0.5));
        cursor.x = (cursor.x + input.mouse_dx).clamp(0.0, viewport.x);
        cursor.y = (cursor.y + input.mouse_dy).clamp(0.0, viewport.y);
        let cursor = *cursor;

        let Some(screen) = self.ui.current().filter(|screen| screen.name == "pause") else {
            return;
        };
        let mut focus = ui::FocusState::new(screen.tree.interactive_rects(viewport));
        if focus.focus_at(cursor) {
            self.menu.set_selected(focus.index);
        }

        let held = self.window.is_left_mouse_down();
        if held && !self.menu_click_held {
            if let Some(index) = focus.hit_index(cursor) {
                self.menu.set_selected(index);
            }
        }
        self.menu_click_held = held;
    }

    // -- Full map ----------------------------------------------------------

    /// Whether the full map is the visible screen.
    fn map_open(&self) -> bool {
        self.ui.map_view().is_some()
    }

    /// Whether an overlay freezes the world this step: the pause menu or the
    /// full map.
    fn world_frozen(&self) -> bool {
        self.menu.open || self.map_open()
    }

    /// Toggles the full map (`M` / pad `Back`).
    fn toggle_full_map(&mut self) {
        let anchor = minimap_anchor(&self.mission);
        let player = Vec2::new(anchor.x, anchor.z);
        if self.map_open() {
            self.close_full_map();
        } else {
            self.open_full_map(player);
        }
    }

    /// Opens the map above the current screen and keeps the world's pin.
    fn open_full_map(&mut self, player: Vec2) {
        // Show the pin the world (and a save round-trip) already carries.
        self.map.view.waypoint = self.free_roam.waypoints().last().map(|w| w.position);
        self.map.open(&mut self.ui, player);
        self.map_cursor = None;
        self.map_click_held = false;
    }

    /// Closes the visible map, keeping its view and mirroring its pin.
    fn close_full_map(&mut self) {
        self.map.close(&mut self.ui);
        self.persist_map_waypoint();
        self.map_cursor = None;
        self.map_click_held = false;
    }

    /// Copies the shell's live view into the retained one.
    fn capture_map_view(&mut self) {
        if let Some(view) = self.ui.map_view() {
            self.map.view = *view;
        }
    }

    /// Writes the retained map pin into the world, where the save reads it.
    fn persist_map_waypoint(&mut self) {
        if let Err(refusal) = mirror_map_waypoint(&mut self.free_roam, self.map.view.waypoint) {
            eprintln!("[MAP] waypoint not saved: {refusal}");
        }
    }

    /// Layout of the visible map for the current window and district.
    fn map_layout(&self) -> Option<hud::MapLayout> {
        let view = self.ui.map_view()?;
        let (w, h) = self.window.client_size();
        Some(hud::MapLayout::for_viewport(
            Vec2::new(w as f32, h as f32),
            map_bounds_of_level(&self.level),
            view.focus,
            view.zoom,
        ))
    }

    /// One fixed step of held map panning (WASD/arrows/stick while the map
    /// owns the screen).
    fn pan_map_step(&mut self, input: &PlayerInput) {
        let pan = Vec2::new(input.right, input.forward);
        if pan == Vec2::ZERO {
            return;
        }
        let Some(layout) = self.map_layout() else {
            return;
        };
        pan_visible_map(&mut self.ui, &layout, pan, FIXED_DT);
        self.capture_map_view();
    }

    /// Routes the pointer to the visible map once per presented frame: the
    /// virtual cursor follows the mouse delta and a fresh left click sets the
    /// waypoint. Same pattern as the pause menu's cursor (the physical one is
    /// captured, so there is no absolute position to read).
    fn drive_map_pointer(&mut self, viewport: Vec2, input: &PlayerInput) {
        if !self.map_open() {
            self.map_cursor = None;
            self.map_click_held = false;
            return;
        }
        let cursor = self
            .map_cursor
            .get_or_insert(Vec2::new(viewport.x * 0.5, viewport.y * 0.5));
        cursor.x = (cursor.x + input.mouse_dx).clamp(0.0, viewport.x);
        cursor.y = (cursor.y + input.mouse_dy).clamp(0.0, viewport.y);
        let cursor = *cursor;

        let held = self.window.is_left_mouse_down();
        if held && !self.map_click_held {
            self.set_map_waypoint(cursor);
        }
        self.map_click_held = held;
    }

    /// Sets the map pin from a screen click and persists it.
    fn set_map_waypoint(&mut self, screen: Vec2) {
        let Some(layout) = self.map_layout() else {
            return;
        };
        if click_visible_map(&mut self.ui, &layout, screen).is_some() {
            self.capture_map_view();
            self.persist_map_waypoint();
        }
    }

    /// Clears the map pin and persists the empty world list.
    fn clear_map_waypoint(&mut self) {
        if let Some(view) = self.ui.map_view_mut() {
            view.clear_waypoint();
        }
        self.capture_map_view();
        self.persist_map_waypoint();
    }

    /// Yaw of the map's player arrow: the vehicle's while driving, exactly
    /// like [`Self::hud_state`]'s compass source.
    fn map_player_yaw(&self) -> f32 {
        if self.mission.in_vehicle {
            self.mission.car.yaw
        } else {
            self.mission.player.actor.yaw
        }
    }

    /// Refills the map frame buffers from the live world.
    fn fill_map_frame(&mut self, anchor: Vec3) {
        let frame = &mut self.map_frame;
        map_roads_into(&self.district.road_graph, &mut frame.roads);
        frame.markers.clear();
        if let Some((position, kind)) = objective_marker(&self.mission, &self.level) {
            frame.markers.push(hud::MapMarker::new(
                Vec2::new(position.x, position.z),
                kind,
            ));
        }
        frame.blips.clear();
        frame.blips.extend(mission_blips(&self.mission, &self.level, anchor));
        if let Some(netplay) = self.netplay.as_ref() {
            frame.blips.extend(netplay_blips(netplay.render_world(), anchor));
        }
    }

    /// Draws the full-map body when it is the visible screen.
    ///
    /// Called before the shell's overlay layout, the order [`ui::UiShell`]
    /// documents; a degenerate viewport is skipped by
    /// [`hud::draw_map_screen`]'s own 2D policy.
    fn draw_full_map(&mut self, w: u32, h: u32) {
        let Some(view) = self.ui.map_view().copied() else {
            return;
        };
        let anchor = minimap_anchor(&self.mission);
        self.fill_map_frame(anchor);
        let district = self
            .district
            .sector_at(anchor)
            .map(|sector| sector.name.as_str())
            .unwrap_or("");
        let screen = hud::MapScreen {
            bounds: map_bounds_of_level(&self.level),
            district,
            roads: &self.map_frame.roads,
            markers: &self.map_frame.markers,
            blips: &self.map_frame.blips,
            anchor: Vec2::new(anchor.x, anchor.z),
            player: Vec2::new(anchor.x, anchor.z),
            player_yaw: self.map_player_yaw(),
            view,
        };
        unsafe {
            hud::draw_map_screen(w as f32, h as f32, &screen);
        }
    }

    /// Gathers one ground-shadow candidate per drawn body for this frame.
    ///
    /// The pass draws a blob only for candidates it accepts (on the ground,
    /// finite), but the decision of *what* is a body belongs here: the same
    /// actor and vehicle lists the geometry builder walks, in the same order, so
    /// a shadow cannot outlive the body it belongs to or appear for a body that
    /// is not drawn.
    ///
    /// Two shapes feed it. A person is placed by its feet and its own walk
    /// velocity; a vehicle is placed by its last road height (`Car::ground_y`,
    /// which is what `Car::build` anchors the chassis to) and its chassis
    /// velocity, and it grounds against the vehicle threshold rather than the
    /// walker one — see `render::vehicle_is_grounded` for why the two differ.
    /// The train is deliberately absent: it is a 40 m rail vehicle whose contact
    /// patches are per-bogie, and one blob under its middle would be a lie.
    fn collect_shadow_casters(&mut self) {
        let casters = &mut self.shadow_casters;
        casters.clear();
        if self.systems.enabled(SystemId::Actors) {
            let mut cast = |actor: &crate::actors::Actor| {
                casters.push(ShadowCaster {
                    pos: actor.feet,
                    yaw: actor.yaw,
                    scale: ShadowKind::Character.footprint(),
                    kind: ShadowKind::Character,
                    grounded: render::actor_is_grounded(actor.feet, actor.vel),
                });
            };
            cast(&self.mission.player.actor);
            cast(&self.mission.trevor.actor);
            cast(&self.mission.brad.actor);
            for hostage in &self.mission.hostages {
                cast(&hostage.actor);
            }
            for cop in &self.mission.cops {
                cast(&cop.actor);
            }
            // Free-roam foot cops are nav agents, so their shadow comes from
            // the agent pose; a zero velocity lets the grounded test decide
            // from the position alone.
            for cop in self.free_roam_police.cops() {
                casters.push(ShadowCaster {
                    pos: cop.agent.position,
                    yaw: cop.agent.yaw,
                    scale: ShadowKind::Character.footprint(),
                    kind: ShadowKind::Character,
                    grounded: render::actor_is_grounded(cop.agent.position, Vec3::ZERO),
                });
            }
        }
        {
            let mut cast = |car: &crate::vehicles::Car| {
                let chassis = car.pos();
                // The contact patch, not the chassis centre: the blob belongs on
                // the surface the wheels are on, and `ground_y` is exactly the
                // height `Car::build` anchors the body to.
                let patch = Vec3::new(chassis.x, car.ground_y, chassis.z);
                casters.push(ShadowCaster {
                    pos: patch,
                    yaw: car.yaw,
                    scale: ShadowKind::Vehicle.footprint(),
                    kind: ShadowKind::Vehicle,
                    grounded: render::vehicle_is_grounded(patch, car.vehicle.linear_velocity),
                });
            };
            cast(&self.mission.car);
            for car in &self.mission.police_cars {
                cast(car);
            }
            for pursuit in &self.mission.pursuits {
                cast(&pursuit.car);
            }
            for cruiser in self.free_roam_police.cruisers() {
                cast(&cruiser.car);
            }
        }
        // Replicated bodies are part of the scene too: the join draws them, so
        // they ground exactly like the local bodies of the same kind. The draw
        // list is the interpolated one, so a remote body grounds where it is
        // drawn rather than at the last raw snapshot.
        if let Some(netplay) = self.netplay.as_ref() {
            render::push_remote_shadow_casters(casters, netplay.render_world());
        }
    }

    fn build_dynamic_geometry(&mut self, viewer: Vec3) {
        self.collect_shadow_casters();
        self.renderer.build_ground_shadows(&self.shadow_casters);
        if self.systems.enabled(SystemId::Actors) {
            self.mission.build_actors(
                &mut self.renderer.dyn_actors,
                &mut self.renderer.dyn_textured,
                Some(&mut self.assets),
                viewer,
                4,
            );
            // The skinned append paths record their plain-buffer runs on the
            // batch (they only see the batch, not the renderer); take them
            // before anything else appends.
            self.renderer
                .dyn_actor_runs
                .append(&mut self.renderer.dyn_textured.actor_runs);
        }
        if let Some(ambient) = self.free_roam.ambient() {
            ambient.draw(&mut self.renderer.dyn_actors);
        }
        // Free-roam foot cops are nav agents with no model of their own: draw
        // the fallback humanoid in police colours, one stable run per agent so
        // its history follows the cop instead of its list slot.
        if self.systems.enabled(SystemId::Actors) && !self.free_roam_police.cops().is_empty() {
            let cops = self.free_roam_police.cops();
            let out = &mut self.renderer.dyn_actors;
            let runs = &mut self.renderer.dyn_actor_runs;
            for cop in cops {
                append_free_roam_cop_body(out, runs, cop.id, cop.agent.position, cop.agent.yaw);
            }
        }
        // One run per vehicle: local-space geometry plus its own model, so a
        // driving car keeps its history. Skid marks are road-space trails and
        // stay outside the run as plain geometry.
        let assets = &self.assets;
        let start = self.renderer.dyn_actors.indices.len();
        let model = self
            .mission
            .car
            .build_local(&mut self.renderer.dyn_actors, Some(assets));
        record_actor_run(
            &self.renderer.dyn_actors,
            &mut self.renderer.dyn_actor_runs,
            self.mission.car.render_id,
            model,
            start,
        );
        self.mission
            .car
            .skids
            .append_to(&mut self.renderer.dyn_actors);
        for c in &self.mission.police_cars {
            let start = self.renderer.dyn_actors.indices.len();
            let model = c.build_local(&mut self.renderer.dyn_actors, Some(assets));
            record_actor_run(
                &self.renderer.dyn_actors,
                &mut self.renderer.dyn_actor_runs,
                c.render_id,
                model,
                start,
            );
            c.skids.append_to(&mut self.renderer.dyn_actors);
        }
        // Free-roam cruisers are vehicle spawns, drawn exactly like the
        // heist's police cars (one run per vehicle, skids outside it).
        for cruiser in self.free_roam_police.cruisers() {
            let start = self.renderer.dyn_actors.indices.len();
            let model = cruiser
                .car
                .build_local(&mut self.renderer.dyn_actors, Some(assets));
            record_actor_run(
                &self.renderer.dyn_actors,
                &mut self.renderer.dyn_actor_runs,
                cruiser.car.render_id,
                model,
                start,
            );
            cruiser.car.skids.append_to(&mut self.renderer.dyn_actors);
        }
        for p in &self.mission.pursuits {
            let start = self.renderer.dyn_actors.indices.len();
            let model = p.build_local(&mut self.renderer.dyn_actors, Some(assets));
            record_actor_run(
                &self.renderer.dyn_actors,
                &mut self.renderer.dyn_actor_runs,
                p.car.render_id,
                model,
                start,
            );
            p.car.skids.append_to(&mut self.renderer.dyn_actors);
        }
        if matches!(self.mission.stage, Stage::TrainCrossing | Stage::Passed) {
            let start = self.renderer.dyn_actors.indices.len();
            let model = self.mission.train.build_local(&mut self.renderer.dyn_actors);
            record_actor_run(
                &self.renderer.dyn_actors,
                &mut self.renderer.dyn_actor_runs,
                self.mission.train.render_id,
                model,
                start,
            );
        }
        if self.mission.c4_planted && !self.mission.vault_open {
            let p = self.mission.c4_pos;
            let mut m = MeshBuf::new();
            m.aabb(
                p,
                Vec3::new(0.16, 0.11, 0.06),
                Vec4::new(0.14, 0.15, 0.16, 1.0),
                1.0,
            );
            m.aabb(
                p + Vec3::new(0.0, 0.10, 0.0),
                Vec3::new(0.03, 0.02, 0.03),
                Vec4::new(0.95, 0.16, 0.12, 1.0),
                1.0,
            );
            self.renderer
                .dyn_actors
                .append_transformed(&m, &Mat4::IDENTITY, Vec4::ONE);
        }
        // The remote bodies are drawn with their own kind/model/pose, from the
        // interpolated draw list. They are never inserted into the mission, so
        // local input cannot drive these entities; this is presentation only.
        if let Some(netplay) = self.netplay.as_ref() {
            self.renderer.build_remote_entities(netplay.render_world());
        }
    }

    fn draw_overlays(&mut self, w: u32, h: u32) {
        unsafe {
            if self.fx.damage_flash > 0.01 {
                self.renderer
                    .draw_screen_flash(self.fx.damage_flash * 0.45, [0.55, 0.02, 0.02, 1.0]);
            }
            if self.fx.flash > 0.01 {
                self.renderer
                    .draw_screen_flash(self.fx.flash * 0.8, [1.0, 0.92, 0.78, 1.0]);
            }

            if self.camera.mode == CameraMode::Cutscene {
                hud::draw_letterbox(w as f32, h as f32, 0.16, [0.0, 0.0, 0.0, 1.0]);
            }

            {
                let anchor = minimap_anchor(&self.mission);
                let mut blips = mission_blips(&self.mission, &self.level, anchor);
                // The peer's bodies are on the HUD map too, at the poses they
                // are drawn with; they are display-only and never enter the
                // mission entity lists.
                if let Some(netplay) = self.netplay.as_ref() {
                    blips.extend(netplay_blips(netplay.render_world(), anchor));
                }
                let mut extras = self.hud_extras;
                let state = self.hud_state(w as f32, h as f32, &blips);
                let drew = hud::draw_with_extras(&state, &mut extras);
                // Only a draw that actually aged the widgets may consume the
                // step fed by the simulation: a degenerate viewport draws
                // nothing and must leave it for the next real frame.
                consume_hud_step(&mut extras, drew);
                self.hud_extras = extras;
            }

            match self.mission.stage {
                Stage::Passed => hud::draw_mission_passed(
                    w as f32,
                    h as f32,
                    self.mission.total_time,
                    self.mission.cash,
                    self.mission.cops_killed,
                    self.mission.accuracy(),
                ),
                Stage::Failed => hud::draw_mission_failed(
                    w as f32,
                    h as f32,
                    &self.mission.failed_reason,
                    self.mission.last_checkpoint_name,
                ),
                _ => {}
            }

            if self.mission.fade > 0.002 {
                hud::draw_fade(w as f32, h as f32, self.mission.fade);
            }

            if let Some(toast) = &self.toast {
                let scale = 2.0;
                let width = hud::text_width(&toast.text, scale);
                hud::text_shadow(
                    &toast.text,
                    (w as f32 - width) * 0.5,
                    h as f32 - 96.0,
                    scale,
                    [1.0, 0.95, 0.55, toast.alpha()],
                );
            }
        }
    }

    fn hud_state<'a>(&'a self, w: f32, h: f32, blips: &'a [(f32, f32, u8)]) -> HudState<'a> {
        let in_vehicle = self.mission.in_vehicle;
        let yaw = if in_vehicle {
            self.mission.car.yaw
        } else {
            self.mission.player.actor.yaw
        };
        let crosshair = if self.mission.player.actor.state == ActorState::Aim {
            0.32
        } else {
            0.78
        };

        HudState {
            win_w: w,
            win_h: h,
            objective: &self.mission.objective,
            objective_sub: None,
            // A spoken line owns the slot while it runs; the mission's
            // scripted subtitle is the fallback when no dialogue is active.
            subtitle: self.subtitle.text().or(if self.mission.subtitle.is_empty() {
                None
            } else {
                Some(self.mission.subtitle.as_str())
            }),
            money: self.mission.cash,
            money_required: CASH_REQUIRED,
            health: self.mission.player.health,
            max_health: self.mission.player.max_health,
            ammo: self.mission.weapon().reserve,
            magazine: self.mission.weapon().in_magazine,
            weapon: self.mission.hud_weapon(),
            cops_remaining: self.mission.cops_remaining(),
            // The scripted beat owns the wanted level while a run plays; after
            // it passes, the free-roam world's authority takes over. The
            // wanted flag removes the row entirely so a wanted failure and a
            // HUD failure can be bisected.
            wanted: if self.systems.enabled(SystemId::Wanted) {
                let world_owns = self.mission.stage == Stage::Passed;
                hud::wanted_stars(
                    self.mission.stage.is_playing() || world_owns,
                    self.hud_wanted_level(),
                )
            } else {
                0
            },
            speed_kmh: self.mission.car.speed_kmh(),
            in_vehicle,
            fps: if self.frames > 0 {
                (self.frames as f64 / self.frame_time_sum.max(1e-6)) as f32
            } else {
                0.0
            },
            elapsed: self.mission.total_time,
            crosshair_spread: crosshair,
            show_crosshair: self.camera.mode != CameraMode::Cutscene,
            interact_prompt: self.mission.interact_prompt(),
            heading_deg: (-yaw).to_degrees().rem_euclid(360.0),
            player_yaw: yaw,
            blips,
        }
    }

    /// Drains one simulation step's events into the FX/audio/rumble subsystems
    /// and hands the (now empty) buffer back for the next step.
    ///
    /// The buffer is returned rather than dropped so a steady-state frame never
    /// allocates for it: the step runs at a fixed 60 Hz, so a fresh `Vec` there
    /// was an allocation per frame.
    fn apply_events(&mut self, mut events: Vec<MissionEvent>) -> Vec<MissionEvent> {
        // Landed-shot feedback rides beside the FX stream (the `Blood` event
        // carries no headshot flag), so drain it first.
        for feedback in self.mission.drain_hit_feedback() {
            note_hit_feedback(&mut self.hud_extras, feedback);
        }
        for e in events.drain(..) {
            match e {
                MissionEvent::Sound(s) => {
                    let position = self.sound_position(s);
                    self.audio.play_at(s, position);
                }
                MissionEvent::Loop(s) => {
                    let position = self.sound_position(s);
                    self.audio.play_loop_at(s, position);
                }
                MissionEvent::StopLoop(s) => self.audio.stop_loop(s),
                MissionEvent::Explosion(pos) => {
                    self.free_roam.on_gunshot(pos);
                    self.fx.explosion(pos);
                    self.camera.add_shake(0.9);
                    self.rumble.kick(1.0, 1.0, 0.35);
                }
                MissionEvent::CashBurst(pos) => self.fx.cash_burst(pos),
                MissionEvent::MuzzleFlash(origin, dir) => {
                    self.free_roam.on_gunshot(origin);
                    self.fx.muzzle_smoke(origin, dir);
                }
                MissionEvent::Blood(pos, dir) => {
                    self.fx.blood(pos, dir);
                    self.rumble.kick(0.20, 0.10, 0.08);
                }
                MissionEvent::Impact(pos, n) => {
                    self.fx.impact_sparks(pos, n);
                    self.rumble.kick(0.35, 0.15, 0.12);
                }
                MissionEvent::Shake(a) => {
                    self.camera.add_shake(a);
                    let a = a.clamp(0.0, 1.0);
                    self.rumble.kick(a, a * 0.6, 0.18);
                }
                MissionEvent::Flash(f) => self.fx.flash = (self.fx.flash + f).min(1.0),
                MissionEvent::LevelDirty => {
                    self.renderer.upload_level(&self.level);
                    // The vault door left the level: the stream's payload
                    // handles index into the new batch list, so re-register
                    // instead of keeping stale handles. With streaming off
                    // nothing indexes them, so the registration is skipped.
                    if self.systems.enabled(SystemId::Stream) {
                        self.world_stream.register_level(&self.level);
                    }
                    // `upload_level` just reset the renderer's mirror to the
                    // full upload, so requests still queued against the old
                    // batch list must not replay into the new one; the
                    // re-registered stream decides from scratch.
                    self.stream_queue.discard_pending();
                }
            }
        }
        events
    }

    /// Writes the settings file, reporting a failure instead of dropping it.
    ///
    /// `EngineSettings` does not model the prologue's master-bus values, so
    /// the INI it generates is merged with them before the atomic write.
    fn persist_settings(&self) {
        let text = self
            .menu
            .master_bus
            .merge_into_ini(&self.settings.clone().sanitized().to_ini());
        if let Some(parent) = self
            .settings_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            if let Err(err) = std::fs::create_dir_all(parent) {
                eprintln!(
                    "[SETTINGS] failed to create {}: {err}",
                    parent.display()
                );
                return;
            }
        }
        if let Err(err) = FileSystem::write_bytes_atomic(&self.settings_path, text.as_bytes()) {
            eprintln!(
                "[SETTINGS] failed to save {}: {err}",
                self.settings_path.display()
            );
        }
    }

    /// Pushes the menu's master-bus values into the live audio chain.
    fn sync_master_bus(&mut self) {
        apply_master_bus(&mut self.audio, &self.menu.master_bus);
    }

    /// Keeps the mixer's listener on the camera, moves the looping emitters to
    /// where they are this frame, only then refreshes occlusion, and finally
    /// steers the music/ambience director.
    fn update_audio(&mut self) {
        // The listener follows the resolved view, not the pre-blend rig pose:
        // during a cinematic rail the rendered eye is `view()`, so the mixer
        // must hear from there too.
        let (listener, forward) = listener_pose(&self.camera.view());
        let siren = nearest_pursuit(&self.mission, listener);
        let alarm = self.mission.c4_planted.then_some(self.mission.c4_pos);
        maintain_positional_audio(
            &mut self.audio,
            listener,
            forward,
            siren,
            alarm,
            &self.level,
        );
        sync_radio(&mut self.audio, self.mission.stage);
        self.sync_director();
    }

    /// Pushes the mission's dynamic music state and the ambient bed into the
    /// audio director, and accents a music-state change with its stinger.
    ///
    /// Only on a change: the director re-opens a bed whenever it is asked for
    /// a state that is not running, and a missing track never runs, so an
    /// unconditional call would retry the open every frame.
    fn sync_director(&mut self) {
        // The interior blend is derived from the listener against the bank
        // reverb zone, which `update_audio` just refreshed.
        let target = director_target(self.mission.stage, self.audio.interior_blend());
        self.director.apply(&mut self.audio, target);
    }

    /// World position for a one-shot sound, so gunfire, explosions and the
    /// train are heard from where they happen instead of from the player.
    fn sound_position(&self, s: Sound) -> Option<Vec3> {
        match s {
            // Ambient wind is a non-positional bed.
            Sound::Wind => None,
            Sound::Siren => nearest_pursuit(&self.mission, self.camera.view().pos)
                .or_else(|| Some(self.mission.car.pos())),
            Sound::Alarm => Some(self.mission.c4_pos),
            Sound::Explosion => Some(if self.mission.c4_planted {
                self.mission.c4_pos
            } else {
                self.mission.car.pos()
            }),
            Sound::Impact => Some(if self.mission.in_vehicle {
                self.mission.car.pos()
            } else {
                self.mission.player.position()
            }),
            Sound::Cash => Some(self.mission.player.position()),
            Sound::TrainHorn | Sound::TrainCrash => Some(self.mission.train.pos),
            Sound::Pistol | Sound::Rifle => Some(self.mission.player.eye()),
        }
    }

    fn capture(&self, path: &Path, w: u32, h: u32) {
        unsafe {
            let rgba = hud::read_framebuffer_rgba(w as i32, h as i32);
            match hud::save_rgba_bmp(path, w as i32, h as i32, &rgba) {
                Ok(()) => println!("[SHOT] saved {} ({}x{})", path.display(), w, h),
                Err(e) => eprintln!("[SHOT] failed to write {}: {}", path.display(), e),
            }
        }
    }

    // -- Quick keys, saves and feedback -------------------------------------

    /// Edge-detects the quick keys once per presented frame.
    ///
    /// F5/F9 quick save and load into the active per-mode slot, F3 cycles the
    /// frame cap and F4 the gamepad dead zone; both are written back to
    /// `settings.ini` exactly like a menu edit. 1/2/3 select an inventory slot
    /// and Q cycles weapons.
    ///
    /// The full map's one-shot keys are polled here too: `M` toggles it (the
    /// pad's `Back` does the same in [`Self::sample_player_input`]), `+`/`-`
    /// zoom and Backspace clears its waypoint. While the map owns the screen,
    /// the gameplay quick keys below are inert.
    fn handle_hotkeys(&mut self) {
        if self.smoke.is_some() {
            return;
        }
        let map_keys = MapKeys {
            toggle: self.window.is_key_down(MAP_TOGGLE_VKEY),
            zoom_in: self.window.is_key_down(MAP_ZOOM_IN_VKEY),
            zoom_out: self.window.is_key_down(MAP_ZOOM_OUT_VKEY),
            clear: self.window.is_key_down(MAP_CLEAR_VKEY),
        };
        let map_edges = map_keys.edges(self.prev_map_keys);
        self.prev_map_keys = map_keys;
        if map_edges.toggle && !self.menu.open {
            self.toggle_full_map();
        }
        if self.map_open() {
            if map_edges.zoom_in {
                zoom_visible_map(&mut self.ui, true);
            }
            if map_edges.zoom_out {
                zoom_visible_map(&mut self.ui, false);
            }
            if map_edges.clear {
                self.clear_map_waypoint();
            }
        }
        let gaming = !self.menu.open && !self.map_open();

        let f3 = self.window.is_key_down(0x72);
        let f4 = self.window.is_key_down(0x73);
        let f5 = self.window.is_key_down(0x74);
        let f9 = self.window.is_key_down(0x78);
        let bribe = self.window.is_key_down(BRIBE_VKEY);
        let weapon_keys = [
            self.window.is_key_down(0x31),
            self.window.is_key_down(0x32),
            self.window.is_key_down(0x33),
            self.window.is_key_down(0x51),
        ];

        if f5 && !self.prev_quick_save && gaming {
            self.quick_save();
        }
        if f9 && !self.prev_quick_load && gaming {
            self.quick_load();
        }
        if f3 && !self.prev_frame_cap {
            let cap = self.settings.video.frame_cap.next();
            self.settings.video.frame_cap = cap;
            self.pacer.set_cap(cap);
            self.persist_settings();
            self.flash(format!("FRAME CAP: {cap}"));
        }
        if f4 && !self.prev_dead_zone {
            let dead_zone = next_dead_zone(self.settings.input.gamepad_dead_zone);
            self.settings.input.gamepad_dead_zone = dead_zone;
            self.gamepad.set_dead_zone(dead_zone);
            self.persist_settings();
            self.flash(format!("GAMEPAD DEAD ZONE: {dead_zone:.2}"));
        }
        if gaming {
            let (slot, cycle) = weapon_switch_edges(weapon_keys, self.prev_weapon_keys);
            let mut feedback = None;
            if let Some(slot) = slot {
                let result = self.mission.switch_weapon(slot, &mut self.camera);
                feedback = weapon_switch_feedback(result, self.mission.weapon().spec().name);
            }
            if cycle {
                let result = self.mission.cycle_weapon(true, &mut self.camera);
                let line = weapon_switch_feedback(result, self.mission.weapon().spec().name);
                // A slot press in the same frame just set the switch cooldown,
                // so the cycle is refused right after it: keep the slot line
                // instead of replacing it with a misleading cooldown warning.
                if result.switched() || feedback.is_none() {
                    feedback = line;
                }
            }
            if let Some(line) = feedback {
                self.flash(line);
            }
            self.bribe_wanted(bribe);
        }

        self.prev_frame_cap = f3;
        self.prev_dead_zone = f4;
        self.prev_quick_save = f5;
        self.prev_quick_load = f9;
        self.prev_weapon_keys = weapon_keys;
        self.prev_bribe = bribe;
    }

    /// Pays the bribe for the free-roam wanted level on a fresh key press.
    ///
    /// The free-roam authority is the one the HUD reads once the heist has
    /// ended ([`Self::hud_wanted_level`]), so the key is inert while the
    /// scripted run owns the wanted level. The wallet is the same mission cash
    /// the HUD shows and the save writes; [`Wanted::try_bribe`] decides
    /// affordability and returns the exact price charged, so the deduction is
    /// that price and the level clears in the same call.
    fn bribe_wanted(&mut self, pressed: bool) {
        if self.mission.stage != Stage::Passed {
            return;
        }
        let previous = self.prev_bribe;
        let App {
            free_roam,
            mission,
            ..
        } = self;
        let outcome = free_roam
            .wanted_mut()
            .and_then(|wanted| bribe_on_press(wanted, &mut mission.cash, pressed, previous));
        if let Some(outcome) = outcome {
            self.flash(bribe_feedback(outcome));
        }
    }

    /// Writes the current mission to the active slot of the active mode.
    ///
    /// The dedicated autosave slot is refused, so F5 and the autosave policy
    /// never share a file: an autosave cannot replace a manual save and a
    /// manual save cannot replace an autosave. Loading it stays possible: F9
    /// reads the active slot and falls back to the newest slot.
    fn quick_save(&mut self) {
        if !quick_save_allowed(self.mission.stage) {
            self.flash("CANNOT SAVE ON THE FAIL SCREEN".to_string());
            return;
        }
        let (mode, slot) = quick_slot(&self.settings);
        if !manual_slot_allowed(slot) {
            self.flash(format!("SLOT {slot} IS THE AUTOSAVE SLOT"));
            return;
        }
        let save = save_from_mission(&self.mission, Some(&self.free_roam), mode, slot);
        match save.write_slot(&self.save_dir) {
            Ok(_) => {
                self.settings.last_mode = mode_preference(mode);
                self.settings.last_slot = slot;
                self.persist_settings();
                self.flash(format!(
                    "SAVED {} SLOT {}",
                    mode.as_str().to_ascii_uppercase(),
                    slot
                ));
            }
            Err(err) => {
                eprintln!("[SAVE] failed to write slot: {err}");
                self.flash(format!("SAVE FAILED: {err}"));
            }
        }
    }

    /// Restores the active slot, or the newest slot of the mode when the
    /// active one is empty. Reports instead of failing when nothing exists.
    fn quick_load(&mut self) {
        let (mode, slot) = quick_slot(&self.settings);
        let save = match SaveGame::read_slot(&self.save_dir, mode, slot) {
            Ok(save) => save,
            Err(_) => match SaveGame::load_latest(&self.save_dir, mode) {
                Some(save) => save,
                None => {
                    self.flash(format!(
                        "NO {} SAVE TO LOAD",
                        mode.as_str().to_ascii_uppercase()
                    ));
                    return;
                }
            },
        };
        let loaded_slot = save.slot;
        let loaded_mode = save.mode;
        if let Err(error) = self.apply_save(&save) {
            self.flash(error.to_string());
            return;
        }
        self.settings.last_mode = mode_preference(loaded_mode);
        self.settings.last_slot = loaded_slot;
        self.persist_settings();
        self.flash(format!(
            "LOADED {} SLOT {}",
            loaded_mode.as_str().to_ascii_uppercase(),
            loaded_slot
        ));
    }

    /// Writes the autosave slot when the mission just crossed a safe point.
    ///
    /// The policy is [`AutosaveTracker`]: a checkpoint capture or the pass
    /// screen writes once, and the fail screen is refused by the same rule as
    /// F5 ([`quick_save_allowed`]). The write reuses the manual save's payload
    /// builder and atomic slot writer ([`autosave_step`]). A smoke run is a
    /// verification harness, not a player, so it never writes the player's
    /// autosave slot.
    fn autosave_if_due(&mut self) {
        if self.smoke.is_some() {
            return;
        }
        let (mode, _) = quick_slot(&self.settings);
        match autosave_step(
            &mut self.autosave,
            &self.mission,
            &self.free_roam,
            mode,
            &self.save_dir,
        ) {
            Ok(Some((cue, _))) => self.flash(format!(
                "AUTOSAVED {} - {} SLOT {}",
                cue.label(),
                mode.as_str().to_ascii_uppercase(),
                AUTOSAVE_SLOT
            )),
            Ok(None) => {}
            Err(err) => {
                eprintln!("[SAVE] failed to write the autosave slot: {err}");
                self.flash(format!("AUTOSAVE FAILED: {err}"));
            }
        }
    }

    /// Applies a loaded save: restores the mission position it carries, then
    /// rebuilds the mission from the checkpoint.
    ///
    /// Returns a typed error with nothing changed when the payload names a
    /// mission or objective this build does not know, or carries a corrupt
    /// free-roam block, so a damaged save cannot replace the run in progress.
    fn apply_save(&mut self, save: &SaveGame) -> Result<(), ApplySaveError> {
        apply_save_to_run(save, &mut self.mission, &mut self.free_roam)?;
        self.restart_checkpoint();
        Ok(())
    }

    /// Restarts the mission from its checkpoint and drops the temporal history
    /// the restart makes stale.
    ///
    /// The menu's restart row, the fail screen's reload and a loaded save all
    /// land here, so every discontinuous replacement shares one path. Ordinary
    /// frames never call it: the renderer's own camera-cut detection covers a
    /// camera that jumps during continuous play, while a reset every frame
    /// would throw the history away.
    fn restart_checkpoint(&mut self) {
        let events = {
            let gpu = self.renderer.gpu_deferred.as_ref();
            restart_mission(
                &mut self.mission,
                &mut self.level,
                &mut self.camera,
                &mut self.taa_history,
                gpu,
            )
        };
        self.sim_events = self.apply_events(events);
        self.reset_hud_animations();
    }

    fn flash(&mut self, text: String) {
        println!("[QUICK] {text}");
        self.toast = Some(Toast::new(text));
    }

    fn tick_toast(&mut self, dt: f32) {
        let frozen = self.world_frozen();
        tick_toast_for_step(&mut self.toast, dt, frozen);
    }
    /// Advances and applies the rumble envelope. Only talks to XInput while a
    /// pulse is alive, so an idle pad is never spammed with zero vibrations.
    fn tick_rumble(&mut self, dt: f32) {
        if !self.rumble.is_active() {
            return;
        }
        let (left, right) = self.rumble.tick(dt);
        self.gamepad.rumble(left, right);
    }

    /// Clears every HUD animation on a mission/checkpoint restart: the
    /// caller-owned extras and the thread-local extras behind [`hud::draw`].
    fn reset_hud_animations(&mut self) {
        self.hud_extras.reset_animations();
        self.hud_extras.dt = 0.0;
        hud::reset_hud_animations();
    }

    pub fn mission(&self) -> &Mission {
        &self.mission
    }

    pub fn level(&self) -> &Level {
        &self.level
    }
}

/// World position the minimap centres on: the truck while driving, the
/// player's feet otherwise. Matches the yaw source in [`App::hud_state`].
fn minimap_anchor(mission: &Mission) -> Vec3 {
    if mission.in_vehicle {
        mission.car.pos()
    } else {
        mission.player.position()
    }
}

/// Marker the HUD points at: world position plus minimap blip kind.
///
/// The heist keeps its hand-written stage mapping (the shootout target is the
/// live truck position, not the parked staging marker). A content mission has
/// no stage of its own, so its active run's marker is used instead: the
/// current objective's, or the checkpoint objective a retry would re-enter
/// once the run is finished, exactly like `Mission::content_mission_position`.
/// The marker's kind picks the blip, so a vehicle target is not drawn as a
/// plain objective dot.
fn objective_marker(mission: &Mission, level: &Level) -> Option<(Vec3, u8)> {
    if mission.content_mission_active() {
        let run = mission.director().run()?;
        let index = match run.current_id() {
            Some(current) => run.def().index_of(current)?,
            None => run.checkpoint_index(),
        };
        let marker = run.def().objectives.get(index)?.marker?;
        let position = level.marker(marker.name)?.pos;
        return Some((position, hud::MinimapLayout::marker_blip(marker.kind)));
    }
    heist_objective_position(mission, level)
        .map(|position| (position, hud::MinimapLayout::BLIP_OBJECTIVE))
}

/// World position of the current objective marker (see [`objective_marker`]).
fn objective_position(mission: &Mission, level: &Level) -> Option<Vec3> {
    objective_marker(mission, level).map(|(position, _)| position)
}

/// The heist's stage-to-objective mapping.
///
/// The positions come from the same level markers the mission logic reads
/// (`teller`, `vault`, `train_trigger`), so the minimap cannot drift from the
/// actual target; the shootout target is the getaway truck itself.
fn heist_objective_position(mission: &Mission, level: &Level) -> Option<Vec3> {
    let marker = |name: &str| level.marker(name).map(|marker| marker.pos);
    match mission.stage {
        Stage::FollowTrevor | Stage::HostageControl => marker("teller"),
        Stage::PlantC4 | Stage::BlowVault | Stage::CollectCash => marker("vault"),
        Stage::StreetShootout => Some(mission.car.pos()),
        Stage::Getaway => marker("train_trigger"),
        _ => None,
    }
}

/// Appends a player-relative `(x, z, kind)` minimap blip when the anchor, the
/// source and their difference are all finite; a non-finite source would only
/// reach the HUD as a fabricated rim point, and a non-finite difference (two
/// finite positions can still overflow) would lose its bearing the same way.
fn push_blip(blips: &mut Vec<(f32, f32, u8)>, player: Vec3, position: Vec3, kind: u8) {
    if !(player.x.is_finite() && player.z.is_finite()) {
        return;
    }
    if !(position.x.is_finite() && position.z.is_finite()) {
        return;
    }
    let (dx, dz) = (position.x - player.x, position.z - player.z);
    if dx.is_finite() && dz.is_finite() {
        blips.push((dx, dz, kind));
    }
}

/// Player-relative minimap blips for the current mission frame.
///
/// Live cops are enemies, cruisers are police and the active run's objective
/// marker is the gold mission marker (see [`objective_marker`]). Every blip is
/// kept however far away: the minimap pins out-of-range ones to its rim, which
/// is exactly how a distant target stays visible.
fn mission_blips(mission: &Mission, level: &Level, player: Vec3) -> Vec<(f32, f32, u8)> {
    let mut blips = Vec::with_capacity(
        mission.cops.len() + mission.police_cars.len() + mission.pursuits.len() + 1,
    );
    for cop in &mission.cops {
        if cop.actor.is_alive() {
            push_blip(
                &mut blips,
                player,
                cop.actor.feet,
                hud::MinimapLayout::BLIP_ENEMY,
            );
        }
    }
    for car in &mission.police_cars {
        push_blip(
            &mut blips,
            player,
            car.pos(),
            hud::MinimapLayout::BLIP_POLICE,
        );
    }
    for pursuit in &mission.pursuits {
        push_blip(
            &mut blips,
            player,
            pursuit.car.pos(),
            hud::MinimapLayout::BLIP_POLICE,
        );
    }
    if let Some((target, kind)) = objective_marker(mission, level) {
        push_blip(&mut blips, player, target, kind);
    }
    blips
}

/// Player-relative minimap blips for the join's replicated world.
///
/// The peer's bodies are display-only markers: characters are ally green,
/// vehicles police blue and objects the gold objective pin, matching the
/// shapes the mission map already distinguishes. Nothing here is inserted into
/// the mission, so a remote entity can never be driven by local input.
fn netplay_blips(entities: &[NetplayEntity], player: Vec3) -> Vec<(f32, f32, u8)> {
    let mut blips = Vec::with_capacity(entities.len());
    for entity in entities {
        let kind = match entity.kind {
            EntityKind::Player | EntityKind::Ped => hud::MinimapLayout::BLIP_ALLY,
            EntityKind::Vehicle => hud::MinimapLayout::BLIP_POLICE,
            EntityKind::Object => hud::MinimapLayout::BLIP_OBJECTIVE,
        };
        push_blip(&mut blips, player, entity.position, kind);
    }
    blips
}

/// Ammo/reload readout for `weapon`: magazine, capacity and reload progress.
fn ammo_gauge(weapon: &Weapon) -> AmmoGauge {
    let gauge = AmmoGauge::new(
        weapon.in_magazine,
        weapon.spec().magazine,
        weapon.reserve,
    );
    if weapon.is_reloading() {
        gauge.reloading(weapon.reload_progress())
    } else {
        gauge
    }
}

/// Feeds the immediate-mode HUD widgets from the current mission state.
///
/// The frame step accumulates across fixed simulation steps and is consumed
/// by the next draw ([`App::draw_overlays`] zeroes it), so a presentation-only
/// redraw cannot age the widgets twice. It is clamped like the other animation
/// clocks so one hitch cannot skip whole fades.
fn feed_hud_extras(extras: &mut HudExtras, mission: &Mission, dt: f32) {
    extras.dt = (extras.dt + dt).clamp(0.0, 0.25);
    extras.ammo = Some(ammo_gauge(mission.weapon()));
    // The display level folds the scripted beat's fractional phase; the
    // public integer level alone would never show a half star.
    extras.wanted_exact = Some(mission.wanted_display());
}

/// [`feed_hud_extras`] for one fixed simulation step, skipped while the pause
/// menu owns the screen.
///
/// The pause menu freezes the simulation, so the HUD behind it must freeze too:
/// feeding the step while it is open would keep the damage vignette, the hit
/// markers and the wanted-star pulse ageing underneath an overlay the player
/// reads as a still frame, and they would jump when the game resumes.
fn feed_hud_extras_for_step(extras: &mut HudExtras, mission: &Mission, dt: f32, paused: bool) {
    if paused {
        return;
    }
    feed_hud_extras(extras, mission, dt);
}

/// Consumes the HUD's accumulated animation step once a draw has used it.
///
/// `hud::draw_with_extras` reports `false` when it drew nothing (a degenerate
/// viewport); the step the simulation fed must then survive to the next real
/// frame instead of being zeroed, or a minimised window silently eats the hit
/// markers and fades.
fn consume_hud_step(extras: &mut HudExtras, drew: bool) {
    if drew {
        extras.dt = 0.0;
    }
}

/// Ages the toast line by one simulation step, skipped while the pause menu
/// owns the screen.
///
/// [`App::draw_overlays`] paints the toast *before* the pause screen, so a
/// message raised just before a pause — or raised by the pause menu itself, as
/// the TAA refusal is — would spend its whole 2.5 s lifetime hidden underneath
/// the overlay and be gone the moment the player resumes. Freezing the clock
/// keeps the message intact until a frame can actually show it.
fn tick_toast_for_step(toast: &mut Option<Toast>, dt: f32, paused: bool) {
    if paused {
        return;
    }
    if let Some(current) = toast.as_mut() {
        current.remaining -= dt;
    }
    if toast.as_ref().is_some_and(|current| current.remaining <= 0.0) {
        *toast = None;
    }
}

/// Takes the reusable simulation event buffer, empty and ready for one step.
///
/// The step runs 60 times a second, so the buffer is drained rather than
/// replaced: `apply_events` hands it back and the capacity survives, leaving a
/// steady-state frame with no allocation for the event stream.
fn take_event_buffer(buffer: &mut Vec<MissionEvent>) -> Vec<MissionEvent> {
    let mut events = std::mem::take(buffer);
    events.clear();
    events
}

/// One fixed mission step in the app's order: the world update, then the
/// script beat, sharing one event buffer.
///
/// The update is deliberately not gated on the stage. [`Mission::update`]'s
/// `Failed` branch is narrow (player tick, headlight latch, scripted-camera
/// release) and the fade/subtitle clocks at its top keep decaying there.
/// Skipping it while failed left a checkpoint-restart fade stuck dark, the
/// fail screen's headlights frozen at their last value and a cinematic rail
/// (death during the police-arrival cutscene) active forever. `tick_script`
/// still runs after the update so a same-frame death pre-empts the beat and
/// beat events append after the update's in the shared buffer.
fn step_mission(
    mission: &mut Mission,
    dt: f32,
    input: &PlayerInput,
    level: &mut Level,
    camera: &mut CameraRig,
    events: &mut Vec<MissionEvent>,
) {
    mission.update(dt, input, level, camera, events);
    mission.tick_script(dt, events);
}

/// Routes one landed-shot feedback into the HUD hit markers. Headshots draw
/// their distinct (longer, red) marker.
fn note_hit_feedback(extras: &mut HudExtras, feedback: HitFeedback) {
    extras.hits.hit(feedback.headshot());
}

/// Mirrors the menu's master-bus options into the audio chain.
///
/// The chain is activated with the prologue profile the first time the toggle
/// needs it, then the menu values override the individual EQ bands and the
/// limiter. Turning the toggle off bypasses every section instead of leaving
/// stale processing enabled.
fn apply_master_bus(audio: &mut Audio, options: &MasterBusOptions) {
    if !options.enabled {
        if audio.master_chain_active() {
            audio.bypass_master_chain();
        }
        return;
    }
    if !audio.master_chain_active() {
        audio.apply_default_master_chain();
    }
    audio.set_eq_gain(EqBand::LowShelf, options.eq_low_db);
    audio.set_eq_gain(EqBand::Peak, options.eq_mid_db);
    audio.set_eq_gain(EqBand::HighShelf, options.eq_high_db);
    audio.set_limiter_enabled(options.limiter);
    audio.set_limiter_threshold(options.limiter_threshold);
}

/// World position of the closest pursuit car to `listener`.
fn nearest_pursuit(mission: &Mission, listener: Vec3) -> Option<Vec3> {
    mission
        .pursuits
        .iter()
        .map(|p| p.car.pos())
        .min_by(|a, b| {
            (*a - listener)
                .length_squared()
                .partial_cmp(&(*b - listener).length_squared())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// Mixer operations performed in a fixed order every frame.
///
/// The seam keeps the ordering testable without a live audio device: the
/// regression test records the call sequence.
trait PositionalAudio {
    fn set_listener(&mut self, position: Vec3, forward: Vec3);
    fn move_loop(&mut self, sound: Sound, position: Vec3);
    fn refresh_occlusion(&mut self, level: &Level);
}

impl PositionalAudio for Audio {
    fn set_listener(&mut self, position: Vec3, forward: Vec3) {
        Audio::set_listener(self, position, forward);
    }

    fn move_loop(&mut self, sound: Sound, position: Vec3) {
        Audio::set_loop_position(self, sound, position);
    }

    fn refresh_occlusion(&mut self, level: &Level) {
        Audio::update_occlusion(self, level);
    }
}

/// Mixer listener eye and unit forward direction from a resolved camera view.
///
/// The rail, look-at and shake layers live only in [`CameraRig::view`], so the
/// listener must be derived from that pose: reading `camera.pos` directly
/// would keep the audio at the gameplay eye during a cutscene.
fn listener_pose(view: &CameraView) -> (Vec3, Vec3) {
    (view.pos, (view.look - view.pos).normalize())
}

/// One frame of positional-audio maintenance, in the only correct order:
/// listener, moving emitters, then occlusion raycasts.
///
/// Raycasting before moving would test the previous frame's siren position
/// and cache its factor for the new voice.
fn maintain_positional_audio(
    audio: &mut impl PositionalAudio,
    listener: Vec3,
    forward: Vec3,
    siren: Option<Vec3>,
    alarm: Option<Vec3>,
    level: &Level,
) {
    audio.set_listener(listener, forward);
    if let Some(position) = siren {
        audio.move_loop(Sound::Siren, position);
    }
    if let Some(position) = alarm {
        audio.move_loop(Sound::Alarm, position);
    }
    audio.refresh_occlusion(level);
}

/// Whether the radio bed underscores `stage`.
///
/// It follows the police response and the chase that ends the mission; the
/// bank interior, the opening drive and the end screens stay dry.
fn radio_stage(stage: Stage) -> bool {
    matches!(
        stage,
        Stage::PoliceArrival | Stage::StreetShootout | Stage::Getaway | Stage::TrainCrossing
    )
}

/// Starts or stops the radio bed to match `stage`; both calls are no-ops when
/// nothing changes.
fn sync_radio(audio: &mut Audio, stage: Stage) {
    if radio_stage(stage) {
        audio.start_radio();
    } else {
        audio.stop_radio();
    }
}

/// Dynamic music state for a mission stage.
///
/// The heist's police response is the combat bed, the chase and finale are the
/// chase bed, and the end screens get their own; everything else is explore.
/// The audio director cross-fades between them, so this is the whole mapping
/// the app owns.
fn music_state_for(stage: Stage) -> MusicState {
    match stage {
        Stage::PoliceArrival | Stage::StreetShootout => MusicState::Combat,
        Stage::Getaway | Stage::TrainCrossing => MusicState::Chase,
        Stage::Passed => MusicState::Pass,
        Stage::Failed => MusicState::Fail,
        _ => MusicState::Explore,
    }
}

/// Ambient bed for the listener's place in the bank: the interior bed once the
/// reverb-zone blend is more than half, the street otherwise.
fn ambient_for_interior(interior_blend: f32) -> Ambient {
    if interior_blend > 0.5 {
        Ambient::Interior
    } else {
        Ambient::Street
    }
}

/// Stinger that accents entering a music state; explore has no accent.
fn stinger_for(state: MusicState) -> Option<Stinger> {
    match state {
        MusicState::Explore => None,
        MusicState::Combat => Some(Stinger::Combat),
        MusicState::Chase => Some(Stinger::Chase),
        MusicState::Pass => Some(Stinger::Pass),
        MusicState::Fail => Some(Stinger::Fail),
    }
}

/// The director's target for one frame: the stage's music bed and the ambient
/// bed selected by the bank interior blend.
fn director_target(stage: Stage, interior_blend: f32) -> (MusicState, Ambient) {
    (music_state_for(stage), ambient_for_interior(interior_blend))
}

/// The director changes one [`DirectorSync::plan`] decided to apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirectorStep {
    /// Music state to switch to, when it changed.
    music: Option<MusicState>,
    /// Ambient bed to switch to, when it changed.
    ambient: Option<Ambient>,
    /// Stinger accenting a music-state entry.
    stinger: Option<Stinger>,
}

/// Change detector between the game's target and the audio director.
///
/// The director restarts a bed whenever it is asked for a state that is not
/// running, and a missing track is never running, so pushing the target every
/// fixed step would retry a doomed open 60 times a second. The cursor emits
/// each music state and ambient bed once per change instead, and derives the
/// stinger from the music change alone (an interior/street switch inside the
/// same music state must not re-accent it).
#[derive(Default)]
struct DirectorSync {
    music: Option<MusicState>,
    ambient: Option<Ambient>,
}

impl DirectorSync {
    /// Records `target` and returns the step to apply, or `None` when neither
    /// the music state nor the ambient bed changed.
    fn plan(&mut self, target: (MusicState, Ambient)) -> Option<DirectorStep> {
        let (music, ambient) = target;
        let music_changed = self.music != Some(music);
        let ambient_changed = self.ambient != Some(ambient);
        if !music_changed && !ambient_changed {
            return None;
        }
        self.music = Some(music);
        self.ambient = Some(ambient);
        Some(DirectorStep {
            music: music_changed.then_some(music),
            ambient: ambient_changed.then_some(ambient),
            stinger: if music_changed { stinger_for(music) } else { None },
        })
    }

    /// Plans the change for `target` and pushes it to the director: the bed
    /// switch, the ambient switch and the stinger, each only when changed.
    fn apply(&mut self, audio: &mut Audio, target: (MusicState, Ambient)) -> Option<DirectorStep> {
        let step = self.plan(target)?;
        if let Some(music) = step.music {
            audio.set_music_state(music);
        }
        if let Some(ambient) = step.ambient {
            audio.set_ambient(ambient);
        }
        if let Some(stinger) = step.stinger {
            audio.play_stinger(stinger);
        }
        Some(step)
    }
}

/// Drains the director's subtitle events into the HUD's subtitle slot.
fn drain_subtitles(audio: &mut Audio, subtitle: &mut hud::Subtitle) {
    for event in audio.take_subtitle_events() {
        subtitle.apply(event);
    }
}

/// Live status for the INVENTORY front screen, read from the values the HUD
/// already draws.
///
/// A pure projection: it changes no gameplay state. `wanted` is the level the
/// HUD shows ([`App::hud_wanted_level`]) and `activity` is the running
/// free-roam activity id, if any.
fn inventory_status(mission: &Mission, wanted: u32, activity: Option<&str>) -> StatusView {
    let weapons = WeaponSlot::ALL
        .into_iter()
        .filter_map(|slot| {
            mission.inventory.slot(slot).map(|weapon| WeaponStatus {
                slot: match slot {
                    WeaponSlot::Pistol => "PISTOL",
                    WeaponSlot::Carbine => "CARBINE",
                    WeaponSlot::Pickup => "PICKUP",
                }
                .to_string(),
                name: weapon.spec().name.to_string(),
                magazine: weapon.in_magazine,
                reserve: weapon.reserve,
            })
        })
        .collect();
    let mission_state = if mission.stage == Stage::Passed {
        "MISSION PASSED".to_string()
    } else if mission.stage == Stage::Failed {
        let reason = mission.failed_reason.trim();
        if reason.is_empty() {
            "MISSION FAILED".to_string()
        } else {
            format!("MISSION FAILED: {reason}")
        }
    } else if mission.objective.is_empty() {
        mission.stage.name().to_string()
    } else {
        mission.objective.clone()
    };
    StatusView {
        weapons,
        health: mission.player.health,
        max_health: mission.player.max_health,
        cash: i64::from(mission.cash),
        wanted,
        activity: activity.map(str::to_string),
        mission: mission_state,
    }
}

/// Music bed file for `state`, under the audio root.
fn music_bed_path(root: &Path, state: MusicState) -> PathBuf {
    root.join(format!("music_{}.wav", state.name()))
}

/// Ambient bed file for `ambient`, under the audio root.
fn ambient_bed_path(root: &Path, ambient: Ambient) -> PathBuf {
    root.join(format!("ambient_{}.wav", ambient.name()))
}

/// Loads the director's beds from the audio root when the WAVs are present.
///
/// Missing tracks are normal (the prologue ships no music yet): the director
/// simply has nothing to play, and a state change then cross-fades to
/// silence. A track that exists but cannot be decoded is reported and
/// skipped, never fatal.
fn load_director_tracks(audio: &mut Audio) {
    let root = audio.root().to_path_buf();
    for state in MusicState::ALL {
        let path = music_bed_path(&root, state);
        if !path.is_file() {
            continue;
        }
        if let Err(error) = audio.load_music(state, MusicSource::File(path.clone())) {
            eprintln!("[AUDIO] music bed {} rejected: {error}", path.display());
        }
    }
    for ambient in Ambient::ALL {
        let path = ambient_bed_path(&root, ambient);
        if !path.is_file() {
            continue;
        }
        if let Err(error) = audio.load_ambient(ambient, MusicSource::File(path.clone())) {
            eprintln!("[AUDIO] ambient bed {} rejected: {error}", path.display());
        }
    }
}

/// Whether a system still runs while an overlay (the pause menu or the full
/// map) owns the screen.
///
/// The overlay freezes the simulation, so only bookkeeping it needs keeps
/// ticking: the HUD feed (which self-gates to freeze the widgets) and netplay
/// (a network session must not stall on a local pause).
fn runs_while_paused(system: SystemId) -> bool {
    matches!(system, SystemId::Hud | SystemId::Netplay)
}

/// Asset base directory (the parent of `local/`), used for `level.json` + audio.
fn assets_base(assets: &AssetLibrary) -> PathBuf {
    assets
        .roots
        .local
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("prologue/assets"))
}

// ---------------------------------------------------------------------------
// World composition
// ---------------------------------------------------------------------------

/// Loads the world: the flattened level, its district metadata and its
/// interior declarations.
///
/// Mirrors [`Level::load`]'s historical policy (authored manifest when it
/// exists, procedural Ludendorff otherwise or when it is rejected), but keeps
/// the sector/portal metadata and the `interiors` declarations the interior
/// runtime needs. A revision-1 level is one `"street"` sector with no portals
/// and no interiors, so the default game is unchanged.
fn load_world(base: &Path) -> (Level, District, InteriorSet) {
    match crate::level_data::load_district_with_interiors_from_json(base) {
        Ok(Some((district, interiors))) => {
            println!("[LEVEL] Loaded Blender-authored level from {}", base.display());
            (district.level.clone(), district, interiors)
        }
        Ok(None) => {
            println!("[LEVEL] No level.json found - building procedural Ludendorff");
            procedural_world()
        }
        Err(error) => {
            eprintln!("[LEVEL] level.json rejected ({error}), using procedural");
            procedural_world()
        }
    }
}

/// The procedural world as one district sector and no interiors.
fn procedural_world() -> (Level, District, InteriorSet) {
    let level = Level::procedural();
    let district = District::single_sector(level.clone(), "street");
    (level, district, InteriorSet::default())
}

/// Free-roam configuration mirroring the app's module flags.
///
/// Wanted and ambient are the world's own copies of the two modules: the
/// mission owns the scripted wanted authority while a run plays, and ambient
/// life lives in the world so there is exactly one street population.
fn free_roam_config(systems: SystemFlags) -> FreeRoamConfig {
    FreeRoamConfig {
        wanted: systems.enabled(SystemId::Wanted),
        ambient: systems.enabled(SystemId::Ambient),
        ..FreeRoamConfig::default()
    }
}

/// The system that steps the free-roam world this step: the first of its two
/// owning modules that is enabled.
///
/// The world's wanted authority and ambient life advance together in
/// [`FreeRoam::update`], so exactly one of the `ambient`/`wanted` schedule
/// slots may drive it; running both would tick the world twice.
fn world_tick_owner(flags: SystemFlags) -> Option<SystemId> {
    if flags.enabled(SystemId::Ambient) {
        Some(SystemId::Ambient)
    } else if flags.enabled(SystemId::Wanted) {
        Some(SystemId::Wanted)
    } else {
        None
    }
}

/// Registers the mission markers the free-roam world offers once the heist
/// ends: one per authored content mission, at the level marker it starts at.
fn register_world_markers(world: &mut FreeRoam, level: &Level) {
    for (id, title, marker) in [
        (CHASE_MISSION_ID, "District chase", "suv"),
        (STEALTH_MISSION_ID, "Bank ambush", "teller"),
    ] {
        if let Some(marker) = level.marker(marker) {
            world.add_mission_marker(MissionMarker::new(id, title, marker.pos, 3.0));
        }
    }
}

/// Ticks the running side activity with the live player and vehicle mirrored
/// into its scratch host.
///
/// The activity's mission hooks measure whoever is playing, so the host is a
/// view of the live mission (position, health, vehicle), not a second
/// simulation. The activity's own heat is handed to the free-roam wanted
/// authority so the robbery raises the world's level and losing the police
/// clears it. Returns the outcome on the step that ends the run.
fn step_activity(
    side: &mut SideActivities,
    world: &mut FreeRoam,
    host: &mut Option<Mission>,
    live: &Mission,
    dt: f32,
) -> Option<ActivityOutcome> {
    let host_mission = host.as_mut()?;
    host_mission.player.actor.feet = live.player.position();
    host_mission.player.health = live.player.health;
    host_mission.player.alive = live.player.alive;
    host_mission.in_vehicle = live.in_vehicle;
    if live.in_vehicle {
        host_mission.car = crate::vehicles::Car::suv(live.car.pos(), live.car.yaw);
    }
    if let Some(wanted) = world.wanted_mut() {
        let heat = host_mission.wanted.level();
        if wanted.level() < heat {
            wanted.force_level(heat);
        }
        host_mission.wanted.force_level(wanted.level());
    }
    let outcome = side.update(world, host_mission, dt);
    if outcome.is_some() {
        *host = None;
    }
    outcome
}

/// Polls the interior session at the player's position.
///
/// A crossing places `player` at the arrival point, snaps the camera there
/// (it is the stream's focus, so a follow camera would otherwise stream the
/// player straight back out) and advances `stream` from the arrival point with
/// zero velocity. The caller drains `queue`: swallowing the requests here
/// would hide the sector swap from the renderer.
fn step_interiors(
    session: &mut InteriorSession,
    district: &District,
    player: &mut Vec3,
    camera: &mut CameraRig,
    stream: &mut WorldStream,
    queue: &mut StreamQueue,
    frame: u64,
) -> Option<PortalTransition> {
    if session.set().is_empty() {
        return None;
    }
    let transition = session.poll(*player, district)?;
    *player = transition.arrival;
    camera.pos = transition.arrival;
    camera.pivot = transition.arrival;
    stream.update(transition.arrival, Vec3::ZERO, frame);
    for request in stream.drain_requests() {
        queue.push(request);
    }
    Some(transition)
}

/// Opens or closes the nearest declared door of the interior the player is in,
/// retagging its collider and re-syncing the navigator.
///
/// `None` when the player is not in an interior or it declares no doors. The
/// returned result is the door runtime's own: an unknown name or a missing
/// collider is a typed [`InteriorError`], never a panic.
fn interact_with_interior_door(
    session: &mut InteriorSession,
    level: &mut Level,
    nav: &mut Navigator,
    player: Vec3,
) -> Option<Result<DoorUpdate, InteriorError>> {
    let (interior, door) = {
        let current = session.current()?;
        let index = current
            .doors
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let distance = |candidate: &crate::interiors::InteriorDoor| {
                    level
                        .colliders
                        .get(candidate.collider)
                        .map_or(f32::INFINITY, |collider| {
                            (collider.center - player).length_squared()
                        })
                };
                distance(a).total_cmp(&distance(b))
            })
            .map(|(index, _)| index)?;
        (current.id.clone(), current.doors[index].name.clone())
    };
    let open = session.door_is_open(&interior, &door, level)?;
    Some(session.set_door(&interior, &door, !open, level, nav))
}

/// Whether the cached pause screen still describes the current stack.
///
/// The key alone is not enough: if the pause screen was popped or replaced,
/// a matching fingerprint would skip the rebuild forever.
fn pause_cache_hit(
    cached: Option<(MenuFingerprint, Vec2)>,
    fingerprint: MenuFingerprint,
    viewport: Vec2,
    pause_on_stack: bool,
) -> bool {
    pause_on_stack && cached == Some((fingerprint, viewport))
}

/// Whether the window's client size differs from the renderer's framebuffer.
///
/// [`Renderer::resize`] needs a live GL context because it rebuilds the
/// deferred targets, so this predicate is the part of the resize path that is
/// testable headless.
fn client_size_changed(renderer: (i32, i32), client: (u32, u32)) -> bool {
    (client.0 as i32, client.1 as i32) != renderer
}

/// Whether a frame limit has been reached.
///
/// The loop checks this before running a frame, so a zero budget runs zero
/// simulation iterations instead of the one the old post-frame check allowed.
fn frame_budget_spent(frames: u64, limit: Option<u64>) -> bool {
    limit.is_some_and(|limit| frames >= limit)
}

/// Whether the title card may be presented before the loop starts.
///
/// The splash is a presentation, so it obeys the same frame budget as the
/// loop: a zero budget must present nothing, not even the card that runs
/// before the loop's first budget check.
fn splash_allowed(splash: bool, smoke: bool, frames: u64, limit: Option<u64>) -> bool {
    splash && !smoke && !frame_budget_spent(frames, limit)
}

/// One fixed step's share of a presented frame's input.
///
/// Look is a per-frame delta (the mouse delta accumulates once per presented
/// frame), so replaying it for every fixed step of a multi-step frame would
/// rotate the camera N times for one mouse movement. The delta is split
/// instead: each step gets the difference between consecutive cumulative
/// shares, so the step deltas sum back to exactly the frame delta for every
/// step count (an even `delta / steps` is rounded per step and does not, e.g.
/// for 3 or 5 steps). One-shot edges stay on the first step only, while held
/// axes, buttons and triggers are unchanged for every step.
fn fixed_step_input(input: &PlayerInput, index: usize, steps: usize) -> PlayerInput {
    let steps = steps.max(1);
    let mut step = *input;
    if index > 0 {
        step.clear_edges();
    }
    if steps > 1 {
        step.look_yaw = look_share(input.look_yaw, index, steps);
        step.look_pitch = look_share(input.look_pitch, index, steps);
    }
    step
}

/// The `index`-th slice of `delta` across `steps`.
///
/// Slices are consecutive differences of the rounded cumulative share
/// `delta * (i / steps)`. The last cumulative share is exactly `delta`
/// (`steps / steps == 1.0`) and each difference is exact (adjacent shares
/// differ by at most a factor of two, the Sterbenz condition), so the slices
/// sum back to `delta` exactly. A non-finite delta keeps the plain division,
/// which propagates it instead of turning it into NaN.
fn look_share(delta: f32, index: usize, steps: usize) -> f32 {
    if !delta.is_finite() {
        return delta / steps as f32;
    }
    let cumulative = |i: usize| delta * (i as f32 / steps as f32);
    cumulative(index + 1) - cumulative(index)
}

/// Camera right/up vectors used to billboard particles and snow.
fn camera_basis(view: &CameraView) -> (Vec3, Vec3) {
    let fwd = (view.look - view.pos).normalize();
    let mut right = fwd.cross(Vec3::UP);
    if right.length_squared() < 1e-5 {
        right = Vec3::RIGHT;
    }
    right = right.normalize();
    let up = right.cross(fwd).normalize();
    (right, up)
}

// ---------------------------------------------------------------------------
// Saves
// ---------------------------------------------------------------------------

/// Active quick-save slot: the mode and slot the settings remember.
fn quick_slot(settings: &EngineSettings) -> (GameMode, u8) {
    (
        game_mode(settings.last_mode),
        settings.last_slot.clamp(1, MAX_SLOTS),
    )
}

/// Whether the live mission state can be written to a quick-save slot.
///
/// A save taken on the fail screen records `Stage::Failed`, and restoring it
/// enters that stage again: `enter_stage(Failed)` rebuilds nothing, so the
/// checkpoint stays failed and a restart can never leave the end screen. The
/// pass screen is fine: the mission is complete and the player can still
/// leave it.
fn quick_save_allowed(stage: Stage) -> bool {
    stage != Stage::Failed
}

/// Dedicated autosave slot: the highest bounded slot of each mode.
///
/// One slot per mode keeps the autosave set bounded, and manual quick saves
/// refuse it ([`manual_slot_allowed`]): an autosave never replaces a manual F5
/// save and F5 never replaces an autosave. The slot stays loadable - F9 reads
/// the active slot and falls back to the newest one, which includes it.
const AUTOSAVE_SLOT: u8 = MAX_SLOTS;

/// Whether a manual quick save may write `slot`.
///
/// The autosave owns [`AUTOSAVE_SLOT`]; every other slot of the bounded range
/// stays manual.
fn manual_slot_allowed(slot: u8) -> bool {
    slot != AUTOSAVE_SLOT
}

/// The safe point the autosave policy just saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutosaveCue {
    /// The mission captured (or re-captured) its checkpoint.
    Checkpoint,
    /// The heist reached its pass screen.
    MissionEnd,
}

impl AutosaveCue {
    /// Short label for the save toast.
    fn label(self) -> &'static str {
        match self {
            Self::Checkpoint => "CHECKPOINT",
            Self::MissionEnd => "MISSION END",
        }
    }
}

/// Autosave policy state: the checkpoint and stage already handled.
///
/// The policy watches the mission after every fixed step and cues at most one
/// write per transition:
///
/// - a stage that changed to `Passed` is the mission end and cues
///   [`AutosaveCue::MissionEnd`];
/// - a checkpoint replaced since the last step (a stage entry or a restart's
///   re-capture) cues [`AutosaveCue::Checkpoint`];
/// - `Failed` is refused by the same rule that refuses F5 there
///   ([`quick_save_allowed`]);
/// - anything else is idle. In particular a mission with no checkpoint never
///   cues a write, so nothing is saved before the first checkpoint.
struct AutosaveTracker {
    checkpoint: Option<Checkpoint>,
    stage: Stage,
}

impl AutosaveTracker {
    /// Seeds the tracker with the mission as it starts, so the checkpoint the
    /// mission captured before the first frame is the baseline, not a cue.
    fn new(mission: &Mission) -> Self {
        Self {
            checkpoint: mission.checkpoint.clone(),
            stage: mission.stage,
        }
    }

    /// Observes one mission step and returns the safe point it crossed.
    fn observe(&mut self, mission: &Mission) -> Option<AutosaveCue> {
        let checkpoint_changed = !same_checkpoint(mission.checkpoint.as_ref(), self.checkpoint.as_ref());
        let stage_changed = mission.stage != self.stage;
        if checkpoint_changed {
            self.checkpoint = mission.checkpoint.clone();
        }
        self.stage = mission.stage;
        if mission.checkpoint.is_none() || !quick_save_allowed(mission.stage) {
            return None;
        }
        if stage_changed && mission.stage == Stage::Passed {
            Some(AutosaveCue::MissionEnd)
        } else if checkpoint_changed {
            Some(AutosaveCue::Checkpoint)
        } else {
            None
        }
    }
}

/// Whether two checkpoints are the same capture, comparing float fields by
/// bits.
///
/// [`Checkpoint`]'s derived `PartialEq` compares its `f32` fields by value, so
/// a NaN in any of them (a broken step can leave one in health, a yaw or a
/// reload timer) never equals itself. The tracker would then report a capture
/// on every fixed step and the autosave policy would rewrite the slot each
/// step. Bitwise comparison makes the same bits equal, NaN included; every
/// non-float field keeps plain equality. A new float field on `Checkpoint`
/// must be added here.
fn same_checkpoint(a: Option<&Checkpoint>, b: Option<&Checkpoint>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.stage == b.stage
                && same_vec3_bits(a.pos, b.pos)
                && a.yaw.to_bits() == b.yaw.to_bits()
                && a.health.to_bits() == b.health.to_bits()
                && a.cash == b.cash
                && a.magazine == b.magazine
                && a.reserve == b.reserve
                && a.inventory == b.inventory
                && a.vault_open == b.vault_open
                && a.collected == b.collected
                && a.cops_killed == b.cops_killed
                && a.in_vehicle == b.in_vehicle
                && same_vec3_bits(a.car_pos, b.car_pos)
                && a.car_yaw.to_bits() == b.car_yaw.to_bits()
                && a.wanted == b.wanted
                && a.shots_fired == b.shots_fired
                && a.shots_hit == b.shots_hit
                && a.reloads.map(f32::to_bits) == b.reloads.map(f32::to_bits)
        }
        _ => false,
    }
}

/// [`same_checkpoint`]'s component rule for a position: same bits per axis.
fn same_vec3_bits(a: Vec3, b: Vec3) -> bool {
    a.x.to_bits() == b.x.to_bits() && a.y.to_bits() == b.y.to_bits() && a.z.to_bits() == b.z.to_bits()
}

/// Writes the dedicated autosave slot for `mode` and returns its path.
///
/// The payload is exactly [`save_from_mission`] with [`AUTOSAVE_SLOT`], so it
/// carries everything a manual F5 save would, and [`SaveGame::write_slot`]
/// replaces the one bounded file atomically.
fn write_autosave(
    mission: &Mission,
    world: &FreeRoam,
    mode: GameMode,
    save_dir: &Path,
) -> Result<PathBuf, SaveError> {
    save_from_mission(mission, Some(world), mode, AUTOSAVE_SLOT).write_slot(save_dir)
}

/// One autosave step: observe the mission and, on a cue, write the slot.
///
/// Returns the cue and the written path, or `None` when the step crossed no
/// safe point. The app's fixed step calls exactly this, so a pin drives the
/// same decision and writer as the game.
fn autosave_step(
    tracker: &mut AutosaveTracker,
    mission: &Mission,
    world: &FreeRoam,
    mode: GameMode,
    save_dir: &Path,
) -> Result<Option<(AutosaveCue, PathBuf)>, SaveError> {
    let Some(cue) = tracker.observe(mission) else {
        return Ok(None);
    };
    let path = write_autosave(mission, world, mode, save_dir)?;
    Ok(Some((cue, path)))
}

fn game_mode(preference: GameModePreference) -> GameMode {
    match preference {
        GameModePreference::Story => GameMode::Story,
        GameModePreference::Sandbox => GameMode::Sandbox,
    }
}

fn mode_preference(mode: GameMode) -> GameModePreference {
    match mode {
        GameMode::Story => GameModePreference::Story,
        GameMode::Sandbox => GameModePreference::Sandbox,
    }
}

/// Per-user directory holding the quick-save slots.
fn save_directory() -> PathBuf {
    user_data_dir("Ferge").join("saves")
}

// Prologue-specific progress packed into `SaveGame::flags`. `ow-gameplay`
// owns the file format, but only the prologue knows which mission state has
// to come back, so the extra fields ride in the free-form flags word.
const MAGAZINE_SHIFT: u32 = 0;
const RESERVE_SHIFT: u32 = 16;
const COLLECTED_SHIFT: u32 = 32;
const COPS_SHIFT: u32 = 40;
const WANTED_SHIFT: u32 = 48;
const IN_VEHICLE_BIT: u32 = 52;
const VAULT_OPEN_BIT: u32 = 53;

// The inventory snapshot rides across the free bits of `flags` (a version tag
// and a checksum) and `drift_score` (the payload). The prologue always wrote
// a zero drift score, so an old save has no version tag and decodes as "no
// inventory": the mission then restores the legacy single Rifle from
// `SaveProgress::magazine/reserve`, exactly like older builds did. A payload
// that fails the checksum or names an unknown weapon is also treated as
// absent instead of equipping a silently wrong weapon.
//
// Version 2 adds the mission's aggregate shot statistics in the bits the
// legacy ammo pair occupies (`SaveStats`): the inventory payload already
// carries every slot's magazine and reserve, so the pair is redundant once an
// inventory is present. Version 1 payloads stay readable and load with zero
// statistics; the version tag is what says which meaning the pair has.
const INVENTORY_VERSION_SHIFT: u32 = 35;
const INVENTORY_VERSION_MASK: u64 = 0x7;
const INVENTORY_VERSION: u64 = 2;
/// Oldest payload version still understood: it has no shot statistics.
const INVENTORY_VERSION_LEGACY: u64 = 1;
const INVENTORY_CHECK_SHIFT: u32 = 54;
const INVENTORY_CHECK_MASK: u64 = 0x3FF;
const INVENTORY_TAG_SHIFT: u32 = 62;
const INVENTORY_TAG: u64 = 0b10;
const INVENTORY_CURRENT_BITS: u32 = 2;
const INVENTORY_SLOT_SHIFT: u32 = 5;
const INVENTORY_SLOT_BITS: u32 = 19;
const INVENTORY_MAGAZINE_SHIFT: u32 = 2;
const INVENTORY_MAGAZINE_MAX: u32 = 0x1F;
const INVENTORY_RESERVE_SHIFT: u32 = 7;
const INVENTORY_RESERVE_MAX: u32 = 0xFFF;

// Version 2 shot statistics, in the legacy ammo pair's 32 bits. Each count
// saturates at 16 bits, like every other narrow field in this payload: a
// prologue mission fires far fewer than 65535 shots, so the round trip is
// exact in practice, and a saturated pair still restores a sane accuracy.
const SHOTS_FIRED_SHIFT: u32 = 0;
const SHOTS_HIT_SHIFT: u32 = 16;
const SHOTS_MASK: u64 = 0xFFFF;
/// Bits of `flags` the legacy ammo pair occupies and version 2 reuses.
const LEGACY_AMMO_MASK: u64 = 0xFFFF_FFFF;

/// Mission state that `SaveGame` has no dedicated field for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct SaveProgress {
    magazine: u32,
    reserve: u32,
    collected: [bool; 3],
    cops_killed: u32,
    wanted: u32,
    in_vehicle: bool,
    vault_open: bool,
}

impl SaveProgress {
    fn encode(self) -> u64 {
        let mut flags = 0u64;
        flags |= (self.magazine.min(0xFFFF) as u64) << MAGAZINE_SHIFT;
        flags |= (self.reserve.min(0xFFFF) as u64) << RESERVE_SHIFT;
        for (index, collected) in self.collected.iter().enumerate() {
            if *collected {
                flags |= 1 << (COLLECTED_SHIFT + index as u32);
            }
        }
        flags |= (self.cops_killed.min(0xFF) as u64) << COPS_SHIFT;
        flags |= (self.wanted.min(0x7) as u64) << WANTED_SHIFT;
        if self.in_vehicle {
            flags |= 1 << IN_VEHICLE_BIT;
        }
        if self.vault_open {
            flags |= 1 << VAULT_OPEN_BIT;
        }
        flags
    }

    fn decode(flags: u64) -> Self {
        Self {
            magazine: ((flags >> MAGAZINE_SHIFT) & 0xFFFF) as u32,
            reserve: ((flags >> RESERVE_SHIFT) & 0xFFFF) as u32,
            collected: [
                flags & (1 << COLLECTED_SHIFT) != 0,
                flags & (1 << (COLLECTED_SHIFT + 1)) != 0,
                flags & (1 << (COLLECTED_SHIFT + 2)) != 0,
            ],
            cops_killed: ((flags >> COPS_SHIFT) & 0xFF) as u32,
            wanted: ((flags >> WANTED_SHIFT) & 0x7) as u32,
            in_vehicle: flags & (1 << IN_VEHICLE_BIT) != 0,
            vault_open: flags & (1 << VAULT_OPEN_BIT) != 0,
        }
    }
}

/// Shot statistics carried by a version 2 prologue payload.
///
/// They live in the legacy ammo pair's bits (see [`SaveStats::encode`]); a
/// version 1 or 0 payload has no statistics and decodes to `None`, which the
/// checkpoint path documents as zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct SaveStats {
    shots_fired: u32,
    shots_hit: u32,
}

impl SaveStats {
    fn encode(self) -> u64 {
        (u64::from(self.shots_fired.min(SHOTS_MASK as u32)) << SHOTS_FIRED_SHIFT)
            | (u64::from(self.shots_hit.min(SHOTS_MASK as u32)) << SHOTS_HIT_SHIFT)
    }

    /// Statistics of a version 2 payload; `None` for older payloads, whose
    /// bits are the legacy ammo pair.
    fn decode(flags: u64) -> Option<Self> {
        if inventory_version(flags) != INVENTORY_VERSION {
            return None;
        }
        Some(Self {
            shots_fired: ((flags >> SHOTS_FIRED_SHIFT) & SHOTS_MASK) as u32,
            shots_hit: ((flags >> SHOTS_HIT_SHIFT) & SHOTS_MASK) as u32,
        })
    }
}

fn weapon_kind_code(kind: WeaponKind) -> u64 {
    match kind {
        WeaponKind::Pistol => 0,
        WeaponKind::Rifle => 1,
        WeaponKind::Shotgun => 2,
    }
}

fn weapon_kind_from_code(code: u64) -> Option<WeaponKind> {
    match code {
        0 => Some(WeaponKind::Pistol),
        1 => Some(WeaponKind::Rifle),
        2 => Some(WeaponKind::Shotgun),
        _ => None,
    }
}

/// Packs one inventory snapshot into the 64-bit `drift_score` payload.
///
/// Layout: equipped index (2 bits), present mask (3 bits), then one 19-bit
/// record per slot (weapon kind 2, magazine 5, reserve 12), with a 2-bit tag
/// on top. Magazine and reserve saturate at their field width; the restore
/// path clamps the magazine to the weapon's real capacity.
fn pack_inventory(snapshot: &InventorySnapshot) -> u64 {
    let mut bits = INVENTORY_TAG << INVENTORY_TAG_SHIFT;
    bits |= snapshot.current.index() as u64;
    let mut mask = 0u64;
    for slot in WeaponSlot::ALL {
        let Some(weapon) = snapshot.slots[slot.index()] else {
            continue;
        };
        mask |= 1 << slot.index();
        let shift = INVENTORY_SLOT_SHIFT + slot.index() as u32 * INVENTORY_SLOT_BITS;
        bits |= weapon_kind_code(weapon.kind) << shift;
        bits |= u64::from(weapon.magazine.min(INVENTORY_MAGAZINE_MAX))
            << (shift + INVENTORY_MAGAZINE_SHIFT);
        bits |= u64::from(weapon.reserve.min(INVENTORY_RESERVE_MAX))
            << (shift + INVENTORY_RESERVE_SHIFT);
    }
    bits |= mask << INVENTORY_CURRENT_BITS;
    bits
}

/// Inverse of [`pack_inventory`]. Rejects a missing tag, an empty inventory
/// and any record naming a weapon that does not exist.
fn unpack_inventory(bits: u64) -> Option<InventorySnapshot> {
    if bits >> INVENTORY_TAG_SHIFT != INVENTORY_TAG {
        return None;
    }
    let current = WeaponSlot::from_index((bits & 0x3) as usize)?;
    let mask = (bits >> INVENTORY_CURRENT_BITS) & 0x7;
    if mask == 0 {
        return None;
    }
    let mut slots = [None; WeaponSlot::COUNT];
    for slot in WeaponSlot::ALL {
        if mask & (1 << slot.index()) == 0 {
            continue;
        }
        let shift = INVENTORY_SLOT_SHIFT + slot.index() as u32 * INVENTORY_SLOT_BITS;
        let kind = weapon_kind_from_code((bits >> shift) & 0x3)?;
        let magazine = ((bits >> (shift + INVENTORY_MAGAZINE_SHIFT)) & 0x1F) as u32;
        let reserve = ((bits >> (shift + INVENTORY_RESERVE_SHIFT)) & 0xFFF) as u32;
        slots[slot.index()] = Some(WeaponSnapshot {
            kind,
            magazine,
            reserve,
        });
    }
    Some(InventorySnapshot { slots, current })
}

/// 10-bit checksum over the packed payload, so random bits in an unrelated
/// old save are far more likely to be rejected than mistaken for an inventory.
fn inventory_checksum(payload: u64) -> u64 {
    let mut hash = payload ^ 0x9E37_79B9_7F4A_7C15;
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    hash ^= hash >> 33;
    (hash >> 54) & INVENTORY_CHECK_MASK
}

/// Packs an inventory snapshot into `(drift_score payload, extra flag bits)`.
fn encode_inventory(snapshot: &InventorySnapshot) -> (u64, u64) {
    let payload = pack_inventory(snapshot);
    let mut flags = INVENTORY_VERSION << INVENTORY_VERSION_SHIFT;
    flags |= inventory_checksum(payload) << INVENTORY_CHECK_SHIFT;
    (payload, flags)
}

/// Version tag of the prologue payload in `flags` (0 for a legacy save).
fn inventory_version(flags: u64) -> u64 {
    (flags >> INVENTORY_VERSION_SHIFT) & INVENTORY_VERSION_MASK
}

/// Decodes the inventory snapshot written by [`encode_inventory`].
///
/// Returns `None` for a legacy save (no version tag), and for any payload
/// that fails its checksum or cannot be decoded: callers fall back to the
/// legacy single-Rifle restore instead of panicking or equipping a wrong
/// weapon. Version 1 payloads still decode: their inventory layout is the
/// same, only the ammo pair's meaning differs (see [`SaveStats`]).
fn decode_inventory(drift_score: u64, flags: u64) -> Option<InventorySnapshot> {
    let version = inventory_version(flags);
    if version != INVENTORY_VERSION && version != INVENTORY_VERSION_LEGACY {
        return None;
    }
    let checksum = (flags >> INVENTORY_CHECK_SHIFT) & INVENTORY_CHECK_MASK;
    if checksum != inventory_checksum(drift_score) {
        return None;
    }
    unpack_inventory(drift_score)
}

/// Snapshots the mission and the free-roam world into the engine's versioned
/// save format.
///
/// The world block is written first ([`FreeRoam::write_save`]: wanted, ambient,
/// waypoints, progression lists and its mode) and the mission position last:
/// the world only knows the active mission id, while the mission owns the run's
/// progress, so the final pair is always the one [`SavedMissionPosition`]
/// documents for the run that will be restored. A caller without a world
/// (`None`) writes the mission fields alone.
fn save_from_mission(
    mission: &Mission,
    world: Option<&FreeRoam>,
    mode: GameMode,
    slot: u8,
) -> SaveGame {
    let mut save = SaveGame::new(mode, slot);
    if let Some(world) = world {
        world.write_save(&mut save);
    }
    let position = mission.player.position();
    save.playtime_secs = mission.total_time.max(0.0) as f64;
    // The format has one progress field, so the id says which meaning it has
    // (see [`SavedMissionPosition`]): a content run stores its objective
    // index, the heist stores its stage index. A version 1 save has no
    // mission id and is read as the heist case.
    let saved_position = match mission.content_mission_position() {
        Some((id, objective)) => SavedMissionPosition::Content {
            id: id.to_string(),
            objective: objective as u32,
        },
        None => SavedMissionPosition::Heist {
            id: None,
            stage: mission.stage.save_index(),
        },
    };
    saved_position.write(&mut save);
    save.player_position = [position.x, position.y, position.z];
    save.player_yaw = mission.player.actor.yaw;
    save.player_health = mission.player.health;
    save.cash = mission.cash;
    save.weather = 0;
    save.time_hours = 12.0;
    let progress = SaveProgress {
        magazine: mission.weapon().in_magazine,
        reserve: mission.weapon().reserve,
        collected: mission.cash_collected,
        cops_killed: mission.cops_killed,
        wanted: mission.wanted.level(),
        in_vehicle: mission.in_vehicle,
        vault_open: mission.vault_open,
    };
    let (inventory_payload, inventory_flags) =
        encode_inventory(&InventorySnapshot::capture(&mission.inventory));
    let (shots_fired, shots_hit) = mission.inventory_shots();
    let stats = SaveStats {
        shots_fired,
        shots_hit,
    };
    // Version 2: the legacy ammo pair carries the aggregate shot statistics.
    // The inventory payload below already stores every slot's ammo, so the
    // pair is redundant for it; a version 1 reader still reads the pair as
    // ammo, which is exactly why the version tag must distinguish them.
    save.flags = (progress.encode() & !LEGACY_AMMO_MASK) | stats.encode() | inventory_flags;
    save.drift_score = inventory_payload;

    // The SUV is stored even on foot: the checkpoint needs its parking spot
    // when the mission resumes.
    let car = mission.car.pos();
    let yaw = mission.car.yaw;
    let speed = mission.car.speed();
    save.vehicle = Some(VehicleSnapshot {
        position: [car.x, car.y, car.z],
        rotation: yaw_to_quat(yaw),
        linear_velocity: [yaw.sin() * speed, 0.0, yaw.cos() * speed],
        angular_velocity: [0.0; 3],
        gear: 1,
        engine_rpm: 800.0,
        engine_running: !mission.car.destroyed,
    });
    save
}

/// Restores the mission position a save carries, before its checkpoint.
///
/// The pair is decoded by the one save rule ([`SavedMissionPosition`]): a
/// version 1 save has no mission id, and a save naming the heist keeps the
/// existing path where the checkpoint's heist stage is the position. For any
/// other registered mission, `mission_id` names it and `mission_stage`
/// carries the objective index (see [`save_from_mission`]).
///
/// Returns false and leaves the active run untouched when the id is not
/// registered or the index is out of range
/// ([`Mission::restore_mission_position`]).
fn restore_saved_mission(mission: &mut Mission, save: &SaveGame) -> bool {
    match SavedMissionPosition::read(save) {
        SavedMissionPosition::Heist { .. } => true,
        SavedMissionPosition::Content { id, objective } => {
            mission.restore_mission_position(&id, objective as usize)
        }
    }
}

// ---------------------------------------------------------------------------
// Apply a save
// ---------------------------------------------------------------------------

/// Why [`apply_save_to_run`] refused a save.
///
/// The world block is judged as a whole before anything is restored: each
/// world module treats a rejected snapshot as a typed no-op, so adopting part
/// of a corrupt block would leave wanted, ambient and the map from different
/// saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApplySaveError {
    /// The progress pair names a mission or objective this build does not
    /// know.
    UnknownMission,
    /// The world rejected its block. Carries the world's own
    /// [`FreeRoamSaveError`] instead of restating its variants, so the block
    /// and field names in the message stay the loader's.
    FreeRoam(FreeRoamSaveError),
    /// More map waypoints than the payload cap.
    TooManyWaypoints(usize),
    /// A map waypoint position is not a finite point.
    WaypointNotFinite(usize),
}

/// The world's rejection becomes the app's corruption error unchanged.
///
/// [`FreeRoamSaveError`] already names the offending block (`wanted` /
/// `ambient`) and wraps the module error that names the field, so converting
/// it must not rebuild a parallel enum: one type owns the meaning.
impl From<FreeRoamSaveError> for ApplySaveError {
    fn from(error: FreeRoamSaveError) -> Self {
        Self::FreeRoam(error)
    }
}

impl std::fmt::Display for ApplySaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownMission => f.write_str("SAVE NAMES AN UNKNOWN MISSION"),
            Self::FreeRoam(error) => write!(f, "CORRUPT FREE-ROAM SAVE: {error}"),
            Self::TooManyWaypoints(count) => {
                write!(
                    f,
                    "CORRUPT FREE-ROAM SAVE: {count} map waypoints exceed the payload cap"
                )
            }
            Self::WaypointNotFinite(index) => {
                write!(
                    f,
                    "CORRUPT FREE-ROAM SAVE: map waypoint {index} is not a finite point"
                )
            }
        }
    }
}

/// Checks the free-roam block of `save` without touching `world`.
///
/// The world-owned half is the world's own dry run ([`FreeRoam::check_save`]):
/// the exact validation [`FreeRoam::read_save`] runs before it applies
/// anything, so the app cannot drift from the loader. A rejection is the
/// world's own [`FreeRoamSaveError`] (converted by [`ApplySaveError::from`]
/// so the message keeps the block and field names). A module the world was
/// built without has nothing to adopt, so its block is not judged.
///
/// The waypoint list is the app's stricter policy: [`FreeRoam::load_waypoints`]
/// drops unplaceable entries and truncates at the cap, but a save must be
/// adopted whole or not at all, so an over-cap or non-finite list is refused
/// with its own app error.
fn check_free_roam_save(save: &SaveGame, world: &FreeRoam) -> Result<(), ApplySaveError> {
    world.check_save(save)?;
    if save.map_waypoints.len() > MAX_WAYPOINTS {
        return Err(ApplySaveError::TooManyWaypoints(save.map_waypoints.len()));
    }
    if let Some(index) = save
        .map_waypoints
        .iter()
        .position(|waypoint| !waypoint.position.iter().all(|value| value.is_finite()))
    {
        return Err(ApplySaveError::WaypointNotFinite(index));
    }
    Ok(())
}

/// Applies `save` to the run and the world, or changes nothing.
///
/// The free-roam block is validated first, so a corrupt block has nothing to
/// roll back. The mission position is restored next: it refuses an unknown id
/// or out-of-range objective without touching the active run. The checkpoint
/// then replaces the mission's save state, and the world adopts the same
/// payload last - the mission is the progress authority, so it is already at
/// the position the world reads.
///
/// The world's loader maps a heist id (or no id at all) onto free-roam mode by
/// itself ([`FreeRoam::read_save`]'s mission-id rule), so the app does not clear
/// it afterwards.
fn apply_save_to_run(
    save: &SaveGame,
    mission: &mut Mission,
    world: &mut FreeRoam,
) -> Result<(), ApplySaveError> {
    check_free_roam_save(save, world)?;
    if !restore_saved_mission(mission, save) {
        return Err(ApplySaveError::UnknownMission);
    }
    mission.checkpoint = Some(checkpoint_from_save(save));
    let outcome = world.read_save(save);
    // The pre-check above runs the loader's own dry run, so this is a
    // tripwire against the app's extra waypoint policy ever diverging from
    // what the loader accepts, not a second validation.
    debug_assert!(
        outcome.is_ok(),
        "the pre-check admitted a world block the loader rejected: {outcome:?}"
    );
    Ok(())
}

/// Ammo of the weapon [`InventorySnapshot::restore`] equips: the saved
/// current slot, or the first carried one when that slot is empty.
fn inventory_ammo(snapshot: &InventorySnapshot) -> (u32, u32) {
    let equipped = snapshot
        .slots
        .get(snapshot.current.index())
        .and_then(|slot| *slot)
        .or_else(|| snapshot.slots.iter().flatten().next().copied());
    equipped.map_or((0, 0), |weapon| (weapon.magazine, weapon.reserve))
}

/// Rebuilds a mission checkpoint from a save, restoring the stage, player,
/// weapon inventory and statistics, cash, vault and vehicle state the mission
/// needs to resume. A save written before the inventory existed decodes to
/// `None` and falls back to the legacy single-Rifle restore; one written
/// before the statistics existed loads them as zero.
fn checkpoint_from_save(save: &SaveGame) -> Checkpoint {
    let progress = SaveProgress::decode(save.flags);
    let inventory = decode_inventory(save.drift_score, save.flags);
    let stats = SaveStats::decode(save.flags);
    // A version 2 payload puts the statistics where the legacy ammo pair used
    // to be, so the ammo comes from the inventory. Only an older payload (or
    // one without any inventory) still carries it in the pair.
    let (magazine, reserve) = match (&inventory, stats) {
        (Some(inventory), Some(_)) => inventory_ammo(inventory),
        (None, Some(_)) => (0, 0),
        (_, None) => (progress.magazine, progress.reserve),
    };
    let (car_pos, car_yaw) = match save.vehicle {
        Some(vehicle) => (
            Vec3::new(
                vehicle.position[0],
                vehicle.position[1],
                vehicle.position[2],
            ),
            quat_yaw(vehicle.rotation),
        ),
        None => (Vec3::ZERO, 0.0),
    };
    let health = if save.player_health.is_finite() {
        save.player_health.clamp(1.0, 1000.0)
    } else {
        100.0
    };
    Checkpoint {
        stage: Stage::from_save_index(save.mission_stage),
        pos: Vec3::new(
            save.player_position[0],
            save.player_position[1],
            save.player_position[2],
        ),
        yaw: save.player_yaw,
        health,
        cash: save.cash,
        magazine,
        reserve,
        inventory,
        vault_open: progress.vault_open,
        collected: progress.collected,
        cops_killed: progress.cops_killed,
        in_vehicle: progress.in_vehicle,
        car_pos,
        car_yaw,
        wanted: progress.wanted.min(5),
        shots_fired: stats.map_or(0, |stats| stats.shots_fired),
        shots_hit: stats.map_or(0, |stats| stats.shots_hit),
        // The payload has no room for the transient reload timer: a loaded
        // mission starts its reloads fresh, from the saved magazines.
        reloads: [0.0; WeaponSlot::COUNT],
    }
}

fn yaw_to_quat(yaw: f32) -> [f32; 4] {
    let half = yaw * 0.5;
    [0.0, half.sin(), 0.0, half.cos()]
}

fn quat_yaw(rotation: [f32; 4]) -> f32 {
    let [_, y, _, w] = rotation;
    2.0 * y.atan2(w)
}

/// Dead-zone values F4 cycles through, from raw to heavily filtered.
const DEAD_ZONE_STEPS: [f32; 6] = [0.0, 0.10, 0.18, 0.25, 0.35, 0.50];

fn next_dead_zone(current: f32) -> f32 {
    DEAD_ZONE_STEPS
        .iter()
        .copied()
        .find(|&value| value > current + 1e-4)
        .unwrap_or(DEAD_ZONE_STEPS[0])
}

/// Entry point used by `main.rs`.
pub fn run(opts: Options) -> i32 {
    let mut app = match App::new(&opts) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[FATAL] {}", e);
            return 2;
        }
    };
    let code = app.run(&opts);
    // The window's GL context is still current here; release the renderer's
    // GL objects before returning (drop order is the fallback, not the plan).
    app.shutdown();
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activities::{RACE_COURSE, RACE_REWARD, STREET_RACE_ID};
    use crate::actors::Cop;
    use crate::ambient::AmbientRestoreError;
    use crate::camera::Ease;
    use crate::interiors::{Interior, InteriorDoor};
    use crate::level::{
        BoxCollider, CameraKey, CameraPath, ColliderTag, Level, NavEdge, NavNode, Portal, Sector,
        StaticBatch, TextureSlot, SUV_SPAWN,
    };
    use crate::mission::{response_markers, HEIST_MISSION_ID};
    use crate::missions::{CHASE_MISSION_ID, STEALTH_MISSION_ID};
    use crate::navigator::NavSync;
    use crate::render::SectorBatches;
    use crate::vehicles::{Car, PursuitCar};
    use crate::wanted::{Crime, WantedRestoreError, WantedRules, MAX_BRIBE_COST};
    use ow_world::navigation::NavBakeConfig;
    use ow_world::streaming::{ChunkLod, SectorId, StreamingBudget, StreamingConfig};
    use std::collections::BTreeMap;

    #[test]
    fn quick_slot_maps_the_mode_preference_and_clamps() {
        let mut settings = EngineSettings::default();
        assert_eq!(quick_slot(&settings), (GameMode::Story, 1));

        settings.last_mode = GameModePreference::Sandbox;
        settings.last_slot = 12;
        assert_eq!(quick_slot(&settings), (GameMode::Sandbox, MAX_SLOTS));

        settings.last_slot = 0;
        assert_eq!(quick_slot(&settings).1, 1);
    }

    #[test]
    fn mode_preference_round_trips() {
        for mode in [GameMode::Story, GameMode::Sandbox] {
            assert_eq!(game_mode(mode_preference(mode)), mode);
        }
    }

    #[test]
    fn client_size_changes_are_detected() {
        assert!(!client_size_changed((1280, 720), (1280, 720)));
        assert!(client_size_changed((1280, 720), (1920, 1080)));
        assert!(client_size_changed((1280, 720), (1280, 719)));
        assert!(client_size_changed((1280, 720), (1281, 720)));
        // A minimised window reports 0x0; `Renderer::resize` clamps it to
        // 1x1, so it still counts as a change.
        assert!(client_size_changed((1280, 720), (0, 0)));
    }

    #[test]
    fn netplay_is_disabled_by_default_and_the_env_is_only_a_fallback() {
        assert_eq!(Options::default().netplay.mode, NetplayMode::Disabled);
        assert!(NetplayDriver::from_config(&NetplayConfig::disabled())
            .expect("a disabled config is inert")
            .is_none());

        assert_eq!(
            resolve_netplay_config(&NetplayConfig::disabled(), None)
                .expect("default")
                .mode,
            NetplayMode::Disabled
        );
        let from_env =
            resolve_netplay_config(&NetplayConfig::disabled(), Some("host:127.0.0.1:9000"))
                .expect("the env opt-in parses");
        assert_eq!(from_env.mode, NetplayMode::Host);
        assert_eq!(from_env.peer, Some(SocketAddr::from(([127, 0, 0, 1], 9000))));

        // An explicit enabled option wins over the environment.
        let explicit = NetplayConfig::join(SocketAddr::from(([127, 0, 0, 1], 1)));
        let resolved =
            resolve_netplay_config(&explicit, Some("host:127.0.0.1:2")).expect("explicit");
        assert_eq!(resolved.mode, NetplayMode::Join);
        assert_eq!(resolved.peer, explicit.peer);
    }

    #[test]
    fn an_explicit_netplay_option_wins_over_the_environment_even_when_off() {
        let env = Some("host:127.0.0.1:9000");
        let resolved =
            resolve_netplay_config_explicit(&NetplayConfig::disabled(), true, env).expect("explicit off");
        assert_eq!(
            resolved.mode,
            NetplayMode::Disabled,
            "an explicit `off` must beat the environment fallback"
        );

        let explicit = NetplayConfig::join(SocketAddr::from(([127, 0, 0, 1], 1)));
        let resolved =
            resolve_netplay_config_explicit(&explicit, true, env).expect("explicit join");
        assert_eq!(resolved.mode, NetplayMode::Join);

        // Without the flag the environment is the fallback, exactly as before.
        let resolved =
            resolve_netplay_config_explicit(&NetplayConfig::disabled(), false, env).expect("env");
        assert_eq!(resolved.mode, NetplayMode::Host);
        assert_eq!(
            resolve_netplay_config(&NetplayConfig::disabled(), env)
                .expect("historical entry point")
                .mode,
            NetplayMode::Host
        );
    }

    #[test]
    fn netplay_setting_parses_roles_and_rejects_garbage() {
        assert_eq!(
            parse_netplay_setting("off").unwrap().mode,
            NetplayMode::Disabled
        );
        assert_eq!(
            parse_netplay_setting("  ").unwrap().mode,
            NetplayMode::Disabled
        );
        assert_eq!(
            parse_netplay_setting("join=127.0.0.1:9001").unwrap().mode,
            NetplayMode::Join
        );
        for bad in [
            "host",
            "peer:127.0.0.1:1",
            "host:not-an-address",
            "host:127.0.0.1",
        ] {
            assert!(parse_netplay_setting(bad).is_err(), "{bad} must be rejected");
        }
    }

    /// The app-level composition point end to end: two drivers built the way
    /// the app builds one, over the in-process transport, with the join
    /// converging on the host's last published pose.
    #[test]
    fn app_netplay_drivers_converge_over_the_loopback() {
        let (mut host, mut join) = NetplayDriver::pair(30.0, 8).expect("pair");
        assert_eq!(host.session().mode(), NetplayMode::Host);
        assert_eq!(join.session().mode(), NetplayMode::Join);
        assert!(join.remote_world().is_empty());

        let dt = FIXED_DT as f64;
        let mut last = None;
        // Values chosen to survive the wire quantizers exactly (1/32 m
        // position, 1/64 m/s velocity, zero heading), so convergence can be
        // asserted whole instead of with an epsilon.
        for index in 0..120u32 {
            let entity = NetplayEntity::new(
                1,
                Vec3::new(index as f32 * 0.5, 1.0, -2.0),
                Vec3::new(0.5, 0.0, 0.0),
                0.0,
            );
            host.step(dt, Some(entity)).expect("host step");
            join.step(dt, None).expect("join step");
            last = Some(entity);
        }
        // Drain the tail: the host stops changing and the last delta lands.
        let last = last.expect("at least one step");
        for _ in 0..120 {
            host.step(dt, Some(last)).expect("host step");
            join.step(dt, None).expect("join step");
        }

        assert!(
            join.session().is_connected(),
            "the join never received a delta"
        );
        assert_eq!(join.remote_world(), std::slice::from_ref(&last));
        assert!(
            host.remote_world().is_empty(),
            "the host has no remote world"
        );
    }

    /// A host with an empty world has no delta to publish (the driver only
    /// snapshots a `Some` local entity), so the join must connect through the
    /// session's liveness probe instead of waiting for a payload that never
    /// comes. The remote world stays empty, and the first entity afterwards
    /// still replicates.
    #[test]
    fn an_empty_world_host_still_connects_the_join_driver() {
        let (mut host, mut join) = NetplayDriver::pair(30.0, 8).expect("pair");
        let dt = FIXED_DT as f64;

        let mut steps = 0;
        while !join.session().is_connected() && steps < 120 {
            host.step(dt, None).expect("empty host step");
            join.step(dt, None).expect("join step");
            steps += 1;
        }
        assert!(
            join.session().is_connected(),
            "an empty-world host must still connect the join (after {steps} steps)"
        );
        assert!(
            join.remote_world().is_empty(),
            "a liveness probe must not create remote entities"
        );

        // The first entity after the empty start still replicates.
        let first = NetplayEntity::new(1, Vec3::new(2.0, 0.0, -1.0), Vec3::ZERO, 0.0);
        for _ in 0..240 {
            host.step(dt, Some(first)).expect("host step");
            join.step(dt, None).expect("join step");
        }
        assert_eq!(join.remote_world(), std::slice::from_ref(&first));
    }

    /// End to end through the app composition: the host moves a replicated
    /// entity, the join's *draw list* follows after the drivers step, and a
    /// local entity passed on the join cannot drive the remote one.
    #[test]
    fn join_render_list_follows_the_host_and_ignores_local_input() {
        let (mut host, mut join) = NetplayDriver::pair(30.0, 8).expect("pair");
        let dt = FIXED_DT as f64;
        let moved = NetplayEntity::new(1, Vec3::new(4.0, 1.0, -2.0), Vec3::ZERO, 0.0)
            .with_kind(EntityKind::Vehicle)
            .with_model(3);

        for _ in 0..240 {
            host.step(dt, Some(moved)).expect("host step");
            join.step(dt, None).expect("join step");
        }
        assert!(
            join.session().is_connected(),
            "the join never received the host world"
        );

        let draws = render::remote_entity_draws(join.remote_world());
        assert_eq!(draws.len(), 1, "{draws:?}");
        assert_eq!(draws[0].kind, EntityKind::Vehicle);
        assert_eq!(draws[0].model, 3);
        assert_eq!(draws[0].position, moved.position);
        assert_eq!(draws[0].heading, moved.yaw);

        // The same list feeds the frame's dynamic actor batch.
        let mut mesh = MeshBuf::new();
        assert_eq!(render::push_remote_entities(&mut mesh, join.remote_world()), 1);
        assert!(!mesh.is_empty(), "a remote entity must produce geometry");

        // Local input/entity on the join never reaches the replicated world.
        let local = NetplayEntity::new(1, Vec3::new(99.0, 0.0, 99.0), Vec3::ZERO, 1.0);
        for _ in 0..30 {
            join.step(dt, Some(local)).expect("join step");
        }
        assert_eq!(join.remote_world(), std::slice::from_ref(&moved));
        assert_eq!(
            render::remote_entity_draws(join.remote_world())[0].position,
            moved.position
        );
    }

    /// A host that stops replicating an id must remove it from the join's
    /// draw list, not leave a ghost behind.
    #[test]
    fn join_render_list_drops_entities_the_host_removed() {
        let (mut host, mut join) = NetplayDriver::pair(30.0, 8).expect("pair");
        let dt = FIXED_DT as f64;
        let first = NetplayEntity::new(1, Vec3::ZERO, Vec3::ZERO, 0.0);
        // 2 is reserved for the joining player by the co-op slice, so the
        // host's second body uses 3.
        let second = NetplayEntity::new(3, Vec3::new(8.0, 0.0, 0.0), Vec3::ZERO, 0.0);

        for _ in 0..120 {
            host.step(dt, Some(first)).expect("host step");
            join.step(dt, None).expect("join step");
        }
        assert_eq!(join.remote_world(), std::slice::from_ref(&first));

        // The host's next snapshot carries only id 3: id 1 is a removal.
        for _ in 0..240 {
            host.step(dt, Some(second)).expect("host step");
            join.step(dt, None).expect("join step");
        }
        assert_eq!(
            join.remote_world(),
            std::slice::from_ref(&second),
            "a removed remote entity must leave the draw list"
        );
    }

    /// A deterministic zero-latency link for the app-level co-op pins.
    ///
    /// The interpolation delay is wider than the default two ticks so the
    /// interpolate pin can sample a render time strictly between two received
    /// snapshots even though reliable delivery lands a couple of ticks after
    /// the snapshot's own tick.
    fn app_coop_config() -> CoopConfig {
        CoopConfig {
            interpolation_delay_ticks: 5,
            link: ow_net::transport::LinkConfig {
                latency: 0.0,
                jitter: 0.0,
                loss: 0.0,
                duplicate: 0.0,
                reorder: 0.0,
            },
            seed: 7,
            ..CoopConfig::default()
        }
    }

    /// One co-op tick at the config's snapshot rate.
    fn app_coop_dt(config: &CoopConfig) -> f64 {
        1.0 / config.tick_rate
    }

    /// The join fires, the host's authoritative weapon resolves exactly one
    /// shot against the host world, the outcome replicates back into the join's
    /// predicted weapon, and the duplicated unacknowledged window is applied
    /// only once.
    #[test]
    fn app_coop_join_fire_replicates_and_a_duplicated_input_applies_once() {
        let config = app_coop_config();
        let (mut host, mut join) = NetplayDriver::pair_with_config(&config).expect("pair");
        let dt = app_coop_dt(&config);
        let target = NetplayEntity::new(10, Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO, 0.0)
            .with_kind(EntityKind::Ped);

        // One fire sample, then a second join step before the host runs: the
        // unacknowledged window is repeated verbatim, so the host receives the
        // same frame twice.
        join.step_with_input(dt, None, Some(CoopInput::new(Vec3::ZERO, 0.0, true)))
            .expect("join fire");
        join.step_with_input(dt, None, None).expect("join repeat");

        let mut host_events = Vec::new();
        let mut join_events = Vec::new();
        for _ in 0..240 {
            host.step_world(dt, std::slice::from_ref(&target), None)
                .expect("host step");
            join.step_with_input(dt, None, None).expect("join step");
            host_events.extend_from_slice(host.events());
            join_events.extend_from_slice(join.events());
            if host_events
                .iter()
                .any(|event| matches!(event, CoopEvent::RemoteShot { fired: true, .. }))
                && join_events
                    .iter()
                    .any(|event| matches!(event, CoopEvent::CombatReconciled { .. }))
            {
                break;
            }
        }

        let host_half = host.host().expect("host half");
        assert_eq!(
            host_half.applied_inputs(),
            1,
            "the repeated input window must apply once"
        );
        assert_eq!(host_half.remote_weapon().shots_fired, 1, "one host-side shot");
        assert!(
            host_events.iter().any(|event| matches!(
                event,
                CoopEvent::RemoteShot {
                    fired: true,
                    hit: Some(10),
                    ..
                }
            )),
            "the host must resolve the shot against its world: {host_events:?}"
        );
        assert!(
            join_events
                .iter()
                .any(|event| matches!(event, CoopEvent::CombatReconciled { .. })),
            "the shot outcome must replicate back: {join_events:?}"
        );
        let join_half = join.join().expect("join half");
        assert_eq!(
            join_half.predicted_weapon().weapon().in_magazine,
            host_half.remote_weapon().in_magazine
        );
        assert_eq!(
            join_half.predicted_weapon().weapon().reserve,
            host_half.remote_weapon().reserve
        );
    }

    /// A combat report from the join is never authority: the host counts and
    /// discards it, leaving the weapon and the world untouched.
    #[test]
    fn app_coop_forged_combat_report_is_ignored() {
        use crate::netplay::{CombatState, CoopMessage, ShotResult};

        let config = app_coop_config();
        // Keep the raw join session on this side of the pair: the forgery is
        // what a hostile peer would put on the wire, and it must reach the
        // composed app-level host through the real transport.
        let (host_session, mut join_session) = NetplaySession::pair_with(
            config.tick_rate,
            config.max_entities,
            config.link,
            config.seed,
        )
        .expect("pair");
        let mut host = NetplayDriver::with_host(
            CoopHost::from_session(host_session, &config).expect("host"),
        );

        let forged = CoopMessage::Combat(CombatState {
            ack_seq: u32::MAX - 1,
            tick: 1,
            shots: vec![ShotResult {
                seq: 1,
                fired: true,
                hit: Some(PLAYER_NETPLAY_ID),
            }],
            magazine: 0,
            reserve: 0,
        });
        join_session.send_coop(&forged).expect("queue the forgery");

        let dt = app_coop_dt(&config);
        let mut clock = 0.0;
        for _ in 0..240 {
            clock += dt;
            join_session.advance(clock).expect("join clock");
            join_session.poll(clock).expect("join pump");
            host.step_world(dt, &[], None).expect("host step");
            if host
                .host()
                .is_some_and(|half| half.rejected_combat_reports() > 0)
            {
                break;
            }
        }
        let host_half = host.host().expect("host half");
        assert_eq!(host_half.rejected_combat_reports(), 1);
        assert_eq!(
            host_half.remote_weapon().in_magazine,
            WeaponClass::Pistol.spec().magazine,
            "a forged report must not touch the ammo"
        );
        assert_eq!(host_half.remote_weapon().shots_fired, 0);
        assert!(!host
            .events()
            .iter()
            .any(|event| matches!(event, CoopEvent::RemoteShot { .. })));
    }

    /// The join's draw list interpolates the remote world between snapshots
    /// instead of snapping to the newest one.
    #[test]
    fn app_coop_remote_entities_interpolate() {
        let config = app_coop_config();
        let (mut host, mut join) = NetplayDriver::pair_with_config(&config).expect("pair");
        let dt = app_coop_dt(&config);
        let first = NetplayEntity::new(1, Vec3::ZERO, Vec3::ZERO, 0.0);
        let second = NetplayEntity::new(1, Vec3::new(10.0, 0.0, 0.0), Vec3::ZERO, 0.0);

        for _ in 0..120 {
            host.step_world(dt, std::slice::from_ref(&first), None)
                .expect("host step");
            join.step_with_input(dt, None, None).expect("join step");
            if join.remote_world() == std::slice::from_ref(&first) {
                break;
            }
        }
        assert_eq!(join.remote_world(), std::slice::from_ref(&first));
        // Let several ticks pass so the two samples are far apart.
        for _ in 0..30 {
            host.step_world(dt, std::slice::from_ref(&first), None)
                .expect("host step");
            join.step_with_input(dt, None, None).expect("join step");
        }
        for _ in 0..120 {
            host.step_world(dt, std::slice::from_ref(&second), None)
                .expect("host step");
            join.step_with_input(dt, None, None).expect("join step");
            if join.remote_world() == std::slice::from_ref(&second) {
                break;
            }
        }
        assert_eq!(join.remote_world(), std::slice::from_ref(&second));

        // One more tick samples the delayed render time, which sits strictly
        // between the two snapshots: the drawn position must not jump.
        host.step_world(dt, std::slice::from_ref(&second), None)
            .expect("host step");
        join.step_with_input(dt, None, None).expect("join step");
        let drawn = join.render_world();
        let join_half = join.join().expect("join half");
        assert_eq!(drawn.len(), 1, "{drawn:?}");
        assert!(
            drawn[0].position.x > first.position.x && drawn[0].position.x < second.position.x,
            "remote entity must interpolate, got {} (samples {:?}..{:?}, tick {}, delay {})",
            drawn[0].position.x,
            join_half.interpolator().oldest_tick(),
            join_half.interpolator().newest_tick(),
            join_half.session().tick(),
            config.interpolation_delay_ticks,
        );
    }

    /// A disabled configuration composes no co-op driver at all, so the
    /// single-player path cannot enter the co-op code.
    #[test]
    fn app_netplay_disabled_composes_no_coop_driver() {
        assert_eq!(Options::default().netplay.mode, NetplayMode::Disabled);
        assert!(NetplayDriver::from_config(&NetplayConfig::disabled())
            .expect("inert")
            .is_none());
        assert_eq!(
            resolve_netplay_config_explicit(&NetplayConfig::disabled(), false, None)
                .expect("default")
                .mode,
            NetplayMode::Disabled
        );
    }

    #[test]
    fn netplay_blips_are_player_relative_and_kind_mapped() {
        let player = Vec3::new(1.0, 0.0, 2.0);
        let entities = [
            NetplayEntity::new(1, Vec3::new(4.0, 0.0, 6.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Player),
            NetplayEntity::new(2, Vec3::new(-2.0, 0.0, 2.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Vehicle),
            NetplayEntity::new(3, Vec3::new(1.0, 0.0, -1.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Object),
        ];
        assert_eq!(
            netplay_blips(&entities, player),
            vec![
                (3.0, 4.0, hud::MinimapLayout::BLIP_ALLY),
                (-3.0, 0.0, hud::MinimapLayout::BLIP_POLICE),
                (0.0, -3.0, hud::MinimapLayout::BLIP_OBJECTIVE),
            ]
        );
        // A poisoned source is skipped by the same finite check as the mission.
        let poisoned =
            NetplayEntity::new(4, Vec3::new(f32::NAN, 0.0, 0.0), Vec3::ZERO, 0.0);
        assert!(netplay_blips(&[poisoned], player).is_empty());
    }

    /// `App` owns the GL context through `window`, and Rust drops struct
    /// fields in declaration order. Every GL-owning field must therefore be
    /// declared before `window`, or its `Drop` runs after the context is
    /// destroyed (the leak behind the water-normal texture). Field order is
    /// not observable at runtime without constructing the real `App` (which
    /// needs a GL context), so pin the declaration order in the source.
    #[test]
    fn gl_owners_are_declared_before_the_window() {
        let source = include_str!("app.rs");
        let start = source.find("pub struct App {").expect("App struct");
        let body = &source[start..];
        let body = &body[..body.find("\n}").expect("App struct body")];

        let window = body.find("window: NativeWindow").expect("window field");
        for owner in ["renderer: Renderer", "assets: AssetLibrary"] {
            let field = body.find(owner).expect("GL-owning field");
            assert!(
                field < window,
                "`{owner}` must be declared before `window` so it drops while \
                 the GL context is still alive"
            );
        }
    }

    #[test]
    fn a_multi_step_frame_rotates_the_camera_once() {
        let frame = PlayerInput {
            look_yaw: 0.3,
            look_pitch: -0.12,
            forward: 1.0,
            jump: true,
            ..PlayerInput::default()
        };
        let steps = 4;
        let mut yaw = 0.0;
        let mut pitch = 0.0;
        for index in 0..steps {
            let step = fixed_step_input(&frame, index, steps);
            yaw += step.look_yaw;
            pitch += step.look_pitch;
            assert_eq!(step.forward, 1.0, "held axes survive every step");
            assert_eq!(
                step.jump,
                index == 0,
                "one-shot edges fire on the first step only"
            );
            assert!(
                step.look_yaw.abs() < frame.look_yaw.abs(),
                "each step gets a share, not the whole delta"
            );
        }
        // The regression: a 4-step frame used to apply the delta 4 times.
        assert!((yaw - frame.look_yaw).abs() < 1e-6, "yaw applied once: {yaw}");
        assert!(
            (pitch - frame.look_pitch).abs() < 1e-6,
            "pitch applied once: {pitch}"
        );

        // A single-step frame is passed through unchanged.
        let single = fixed_step_input(&frame, 0, 1);
        assert_eq!(single.look_yaw, frame.look_yaw);
        assert_eq!(single.look_pitch, frame.look_pitch);
        assert!(single.jump);
    }

    #[test]
    fn a_zero_frame_budget_runs_no_frames() {
        assert!(frame_budget_spent(0, Some(0)), "zero frames means zero frames");
        assert!(!frame_budget_spent(0, Some(1)));
        assert!(frame_budget_spent(1, Some(1)));
        assert!(frame_budget_spent(5, Some(3)));
        assert!(
            !frame_budget_spent(5, None),
            "no limit keeps the loop running"
        );
    }

    #[test]
    fn a_zero_frame_budget_presents_no_splash() {
        assert!(
            !splash_allowed(true, false, 0, Some(0)),
            "a zero budget must present nothing, splash included"
        );
        assert!(splash_allowed(true, false, 0, Some(1)));
        assert!(splash_allowed(true, false, 0, None));
        assert!(!splash_allowed(true, true, 0, None), "smoke runs skip it");
        assert!(!splash_allowed(false, false, 0, None));
    }

    #[test]
    fn every_step_count_sums_back_to_the_frame_delta() {
        for delta in [0.3f32, 0.12, 0.1, -0.45, 1.0, 123.456] {
            for steps in [2usize, 3, 4, 5, 6, 7, 11, 16] {
                let frame = PlayerInput {
                    look_yaw: delta,
                    ..PlayerInput::default()
                };
                let mut sum = 0.0f64;
                for index in 0..steps {
                    let share = fixed_step_input(&frame, index, steps).look_yaw;
                    assert!(
                        (share - delta / steps as f32).abs() <= f32::EPSILON * delta.abs(),
                        "{steps} steps of {delta}: {share} drifts from the even share"
                    );
                    sum += share as f64;
                }
                assert_eq!(
                    sum, delta as f64,
                    "{steps} steps of {delta} must sum back exactly"
                );
            }
        }
    }

    #[test]
    fn pause_cache_is_only_trusted_while_the_pause_screen_is_on_the_stack() {
        let menu = PauseMenu::new(0.8, false, 1.0);
        let fingerprint = menu.fingerprint(true);
        let viewport = Vec2::new(1280.0, 720.0);
        let cached = Some((fingerprint, viewport));

        assert!(pause_cache_hit(cached, fingerprint, viewport, true));
        assert!(
            !pause_cache_hit(cached, fingerprint, viewport, false),
            "a popped pause screen must be rebuilt, not skipped"
        );
        assert!(!pause_cache_hit(None, fingerprint, viewport, true));
        assert!(!pause_cache_hit(
            cached,
            fingerprint,
            Vec2::new(800.0, 600.0),
            true
        ));
    }

    #[derive(Default)]
    struct RecordedAudio {
        calls: Vec<&'static str>,
        loops: Vec<(Sound, Vec3)>,
    }

    impl PositionalAudio for RecordedAudio {
        fn set_listener(&mut self, _position: Vec3, _forward: Vec3) {
            self.calls.push("listener");
        }

        fn move_loop(&mut self, sound: Sound, position: Vec3) {
            self.calls.push("loop");
            self.loops.push((sound, position));
        }

        fn refresh_occlusion(&mut self, _level: &Level) {
            self.calls.push("occlusion");
        }
    }

    #[test]
    fn positional_audio_moves_the_loops_before_refreshing_occlusion() {
        let level = Level::procedural();
        assert_eq!(nearest_pursuit(&Mission::new(&level), Vec3::ZERO), None);

        let siren = Vec3::new(4.0, 1.0, -2.0);
        let alarm = Vec3::new(-3.0, 0.5, 8.0);
        let mut audio = RecordedAudio::default();
        maintain_positional_audio(
            &mut audio,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::UP,
            Some(siren),
            Some(alarm),
            &level,
        );

        assert_eq!(audio.calls, ["listener", "loop", "loop", "occlusion"]);
        assert_eq!(audio.loops, [(Sound::Siren, siren), (Sound::Alarm, alarm)]);
    }

    #[test]
    fn cinematic_rail_moves_the_audio_listener_off_the_gameplay_pose() {
        let mut camera = CameraRig::default();
        let gameplay = camera.pos;
        let path = CameraPath {
            name: "listener-rail".to_string(),
            keys: vec![
                CameraKey {
                    t: 0.0,
                    pos: gameplay + Vec3::new(12.0, 6.0, -4.0),
                    look: gameplay + Vec3::new(12.0, 6.0, 8.0),
                    fov: 40.0,
                },
                CameraKey {
                    t: 1.0,
                    pos: gameplay + Vec3::new(24.0, 8.0, -8.0),
                    look: gameplay + Vec3::new(24.0, 8.0, 4.0),
                    fov: 40.0,
                },
            ],
        };

        camera.play_rail(&path.name, 0.0, false, Ease::Linear);
        assert!(camera.update_rail(0.5, &path), "the rail is still blending");

        let view = camera.view();
        let (listener, forward) = listener_pose(&view);
        assert_eq!(listener, view.pos, "the listener is the resolved eye");
        assert_ne!(
            listener, gameplay,
            "a rail must move the listener off the gameplay pose"
        );
        assert_ne!(listener, camera.pos, "the rig pose stays pre-blend");
        let expected = (view.look - view.pos).normalize();
        assert!(
            (forward - expected).length() < 1e-6,
            "forward follows the resolved look direction"
        );
    }

    #[test]
    fn radio_follows_the_police_sequence_and_stops_at_the_end_screens() {
        for stage in [
            Stage::ColdOpen,
            Stage::FollowTrevor,
            Stage::HostageControl,
            Stage::PlantC4,
            Stage::BlowVault,
            Stage::CollectCash,
            Stage::Passed,
            Stage::Failed,
        ] {
            assert!(!radio_stage(stage), "{stage:?}");
        }
        for stage in [
            Stage::PoliceArrival,
            Stage::StreetShootout,
            Stage::Getaway,
            Stage::TrainCrossing,
        ] {
            assert!(radio_stage(stage), "{stage:?}");
        }

        let mut audio = Audio::new(Path::new("__missing_audio_assets__"), true);
        sync_radio(&mut audio, Stage::CollectCash);
        assert!(!audio.radio_playing());
        sync_radio(&mut audio, Stage::Getaway);
        assert!(audio.radio_playing());
        sync_radio(&mut audio, Stage::Getaway);
        assert!(audio.radio_playing(), "a repeated sync keeps the bed alive");
        sync_radio(&mut audio, Stage::Failed);
        assert!(!audio.radio_playing());
    }

    #[test]
    fn save_progress_round_trips() {
        let progress = SaveProgress {
            magazine: 21,
            reserve: 240,
            collected: [true, false, true],
            cops_killed: 5,
            wanted: 4,
            in_vehicle: true,
            vault_open: true,
        };
        assert_eq!(SaveProgress::decode(progress.encode()), progress);

        let empty = SaveProgress::default();
        assert_eq!(SaveProgress::decode(empty.encode()), empty);
    }

    #[test]
    fn save_progress_saturates_out_of_range_values() {
        let progress = SaveProgress {
            magazine: 1_000_000,
            reserve: 70_000,
            collected: [true, true, true],
            cops_killed: 999,
            wanted: 99,
            in_vehicle: false,
            vault_open: false,
        };
        let decoded = SaveProgress::decode(progress.encode());
        assert_eq!(decoded.magazine, 0xFFFF);
        assert_eq!(decoded.reserve, 0xFFFF);
        assert_eq!(decoded.cops_killed, 0xFF);
        assert_eq!(decoded.wanted, 0x7);

        // Bits outside the layout are ignored.
        assert_eq!(SaveProgress::decode(u64::MAX).magazine, 0xFFFF);
        assert!(SaveProgress::decode(u64::MAX).vault_open);
    }

    #[test]
    fn inventory_payload_round_trips_through_the_save_flags() {
        let snapshot = InventorySnapshot {
            slots: [
                Some(WeaponSnapshot {
                    kind: WeaponKind::Pistol,
                    magazine: 5,
                    reserve: 77,
                }),
                Some(WeaponSnapshot {
                    kind: WeaponKind::Rifle,
                    magazine: 30,
                    reserve: 240,
                }),
                Some(WeaponSnapshot {
                    kind: WeaponKind::Shotgun,
                    magazine: 6,
                    reserve: 36,
                }),
            ],
            current: WeaponSlot::Pickup,
        };
        let (payload, flags) = encode_inventory(&snapshot);
        assert_eq!(decode_inventory(payload, flags), Some(snapshot));
    }

    #[test]
    fn inventory_payload_saturates_its_narrow_fields() {
        let snapshot = InventorySnapshot {
            slots: [
                None,
                Some(WeaponSnapshot {
                    kind: WeaponKind::Rifle,
                    magazine: 99,
                    reserve: 99_999,
                }),
                None,
            ],
            current: WeaponSlot::Carbine,
        };
        let (payload, flags) = encode_inventory(&snapshot);
        let decoded = decode_inventory(payload, flags).expect("the payload decodes");
        let rifle = decoded.slots[WeaponSlot::Carbine.index()].expect("rifle");
        assert_eq!(rifle.magazine, INVENTORY_MAGAZINE_MAX);
        assert_eq!(rifle.reserve, INVENTORY_RESERVE_MAX);
    }

    #[test]
    fn legacy_and_corrupt_inventory_payloads_decode_to_none() {
        // A save from before the inventory: no version bits, drift untouched.
        assert_eq!(decode_inventory(0, 0), None);

        let snapshot = InventorySnapshot {
            slots: [
                Some(WeaponSnapshot {
                    kind: WeaponKind::Rifle,
                    magazine: 12,
                    reserve: 60,
                }),
                None,
                None,
            ],
            current: WeaponSlot::Carbine,
        };
        let (payload, flags) = encode_inventory(&snapshot);
        assert_eq!(decode_inventory(payload ^ 1, flags), None, "checksum");
        let no_version = flags & !(INVENTORY_VERSION_MASK << INVENTORY_VERSION_SHIFT);
        assert_eq!(decode_inventory(payload, no_version), None, "version");

        // An unknown weapon code is rejected instead of mapping to a wrong gun.
        let bad = payload | (3 << INVENTORY_SLOT_SHIFT);
        let bad_flags = (INVENTORY_VERSION << INVENTORY_VERSION_SHIFT)
            | (inventory_checksum(bad) << INVENTORY_CHECK_SHIFT);
        assert_eq!(decode_inventory(bad, bad_flags), None);
    }

    #[test]
    fn weapon_switch_keys_are_edge_triggered() {
        assert_eq!(
            weapon_switch_edges([false; 4], [false; 4]),
            (None, false)
        );
        assert_eq!(
            weapon_switch_edges([true, false, false, false], [false; 4]),
            (Some(WeaponSlot::Pistol), false)
        );
        assert_eq!(
            weapon_switch_edges([true, false, false, false], [true, false, false, false]),
            (None, false),
            "a held key must not re-trigger"
        );
        assert_eq!(
            weapon_switch_edges([false, true, false, true], [false; 4]),
            (Some(WeaponSlot::Carbine), true)
        );
        assert_eq!(
            weapon_switch_edges([false, false, true, false], [false; 4]),
            (Some(WeaponSlot::Pickup), false)
        );
    }

    #[test]
    fn weapon_switch_feedback_names_successes_and_explains_refusals() {
        assert_eq!(
            weapon_switch_feedback(
                SwitchResult::Switched {
                    from: WeaponSlot::Pistol,
                    to: WeaponSlot::Carbine,
                },
                "CARBINE RIFLE",
            ),
            Some("WEAPON: CARBINE RIFLE".to_string())
        );
        assert_eq!(
            weapon_switch_feedback(SwitchResult::AlreadyCurrent, "COMBAT PISTOL"),
            None,
            "nothing changed, so nothing is announced"
        );
        assert_eq!(
            weapon_switch_feedback(SwitchResult::Empty, "COMBAT PISTOL"),
            Some("NO WEAPON IN THAT SLOT".to_string())
        );
        assert_eq!(
            weapon_switch_feedback(
                SwitchResult::CoolingDown { remaining: 0.2 },
                "COMBAT PISTOL"
            ),
            Some("WEAPON SWITCH: COOLDOWN".to_string())
        );
        assert_eq!(
            weapon_switch_feedback(SwitchResult::Reloading, "COMBAT PISTOL"),
            Some("WEAPON SWITCH: RELOADING".to_string())
        );
    }

    /// Gap 4 of `docs/reviews/qa-prologue-render.md`: `use_gpu_deferred` must not
    /// outrun the pipeline. The deferred branch in `render.rs` clears the frame
    /// and draws the sky before it tests for the pipeline, so the forbidden
    /// combination costs a double clear and a second sky draw. This pins the
    /// decision behind the single assignment: an edit that drops the capability
    /// operand (`use_gpu_deferred = opts.gpu_deferred`) fails here.
    #[test]
    fn gpu_deferred_never_outruns_the_pipeline() {
        assert!(
            !settle_gpu_deferred(true, false),
            "a request without a pipeline must not enable the deferred path"
        );
        assert!(settle_gpu_deferred(true, true), "requested and present");
        assert!(
            !settle_gpu_deferred(false, true),
            "an explicit opt-out is still an opt-out"
        );
        assert!(!settle_gpu_deferred(false, false));
    }

    #[test]
    fn a_taa_request_is_refused_with_a_message_on_the_forward_path() {
        // Deferred path: the toggle is honoured silently, on and off.
        assert_eq!(settle_taa_request(true, true), (true, None));
        assert_eq!(settle_taa_request(false, true), (false, None));
        // Forward/fallback: enabling is refused and explained, so the menu
        // never keeps showing ON for a toggle with no effect.
        assert_eq!(
            settle_taa_request(true, false),
            (false, Some("TAA NEEDS THE GPU DEFERRED PATH"))
        );
        // Turning it off is honest on every path.
        assert_eq!(settle_taa_request(false, false), (false, None));
    }

    #[test]
    fn unrelated_settings_saves_keep_the_persisted_taa_preference() {
        // The player's stored preference, as loaded from the INI.
        let mut stored = true;

        // Forward path: startup showed the effective OFF, then the player
        // saved an unrelated field (volume, a binding, ...). The row did not
        // change, so the stored preference must survive untouched.
        let (shown, refusal, persist) = settle_taa_update(false, false, false);
        assert_eq!((shown, refusal), (false, None));
        if let Some(taa) = persist {
            stored = taa;
        }
        assert!(stored, "an unrelated save must keep video.taa = true");

        // Explicitly enabling TAA on the forward path is refused, surfaced,
        // and still never rewrites the stored preference.
        let (shown, refusal, persist) = settle_taa_update(true, false, false);
        assert!(!shown);
        assert_eq!(refusal, Some("TAA NEEDS THE GPU DEFERRED PATH"));
        assert_eq!(persist, None);
        assert!(stored);

        // On the deferred path the same toggle is honoured and persisted.
        let (shown, refusal, persist) = settle_taa_update(true, false, true);
        assert_eq!((shown, refusal), (true, None));
        stored = persist.expect("an honoured toggle is persisted");
        assert!(stored);

        // Toggling it back off is an explicit change too.
        let (shown, _, persist) = settle_taa_update(false, true, true);
        assert!(!shown);
        stored = persist.expect("an explicit disable is persisted");
        assert!(!stored);

        // And a later unrelated save on the deferred path keeps that value.
        let (_, _, persist) = settle_taa_update(false, false, true);
        assert_eq!(persist, Some(false));
    }

    /// A checkpoint restart replaces the world under the camera, so it must
    /// request exactly one TAA history drop: the renderer's automatic
    /// camera-cut cannot see a restart that keeps the camera pose.
    #[test]
    fn a_checkpoint_restart_requests_one_taa_reset() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut camera = CameraRig::default();
        let mut taa = TaaHistory::default();

        let events = restart_mission(&mut mission, &mut level, &mut camera, &mut taa, None);

        assert_eq!(taa.resets(), 1, "a checkpoint restart must drop TAA history");
        assert_eq!(camera.mode, CameraMode::ThirdPerson);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, MissionEvent::LevelDirty)),
            "the restart still reports its level rebuild"
        );
    }

    /// Ordinary frames evolve the world continuously and keep the history
    /// (the renderer's automatic camera-cut owns a camera that jumps during
    /// play). The only reset request in the app must stay the restart helper:
    /// a second call site would kill temporal accumulation.
    #[test]
    fn ordinary_frames_do_not_request_a_taa_reset() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut camera = CameraRig::default();
        let mut taa = TaaHistory::default();
        let mut events = Vec::new();

        for _ in 0..120 {
            step_mission(
                &mut mission,
                FIXED_DT,
                &PlayerInput::default(),
                &mut level,
                &mut camera,
                &mut events,
            );
        }

        assert_eq!(taa.resets(), 0, "an ordinary frame must keep TAA history");

        // One restart is the only thing that moves the counter, which is what
        // makes the assertion above meaningful.
        restart_mission(&mut mission, &mut level, &mut camera, &mut taa, None);
        assert_eq!(taa.resets(), 1);

        // Pin the single production call site of the counter.
        let source = include_str!("app.rs");
        let production = &source[..source.find("mod tests {").expect("the test module")];
        assert_eq!(
            production.matches("taa.reset(").count(),
            1,
            "only the restart helper may request a TAA history drop"
        );
    }

    #[test]
    fn vehicle_yaw_round_trips_through_the_saved_quaternion() {
        for yaw in [-3.0f32, -1.2, 0.0, 0.5, 2.9] {
            let restored = quat_yaw(yaw_to_quat(yaw));
            assert!(
                crate::camera::wrap_angle(restored - yaw).abs() < 1e-5,
                "{yaw} -> {restored}"
            );
        }
    }

    #[test]
    fn save_from_mission_captures_progress() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.cash = 4321;
        mission.player.health = 66.0;
        mission.weapon_mut().in_magazine = 12;
        mission.weapon_mut().reserve = 34;
        mission.weapon_mut().shots_fired = 12;
        mission.weapon_mut().shots_hit = 9;
        mission.cops_killed = 3;
        mission.wanted.force_level(2);
        mission.vault_open = true;
        mission.in_vehicle = true;
        mission.total_time = 99.5;

        let save = save_from_mission(&mission, None, GameMode::Sandbox, 4);
        assert_eq!(save.mode, GameMode::Sandbox);
        assert_eq!(save.slot, 4);
        assert_eq!(save.mission_stage, Stage::ColdOpen.save_index());
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Heist {
                id: None,
                stage: Stage::ColdOpen.save_index(),
            },
            "the heist writer stores the stage meaning with no id"
        );
        assert_eq!(save.cash, 4321);
        assert!((save.player_health - 66.0).abs() < 1e-6);
        assert!((save.playtime_secs - 99.5).abs() < 1e-6);
        let position = mission.player.position();
        assert_eq!(save.player_position, [position.x, position.y, position.z]);

        let progress = SaveProgress::decode(save.flags);
        // Version 2: the legacy ammo pair carries the shot statistics; the
        // ammo itself is in the inventory payload asserted below.
        assert_eq!(
            SaveStats::decode(save.flags),
            Some(SaveStats {
                shots_fired: 12,
                shots_hit: 9,
            })
        );
        assert_eq!(progress.cops_killed, 3);
        assert_eq!(progress.wanted, 2);
        assert!(progress.in_vehicle);
        assert!(progress.vault_open);
        assert!(save.vehicle.is_some(), "the SUV position is always saved");

        // The full inventory rides beside the legacy magazine/reserve pair.
        let inventory =
            decode_inventory(save.drift_score, save.flags).expect("the inventory is saved");
        assert_eq!(inventory.current, WeaponSlot::Carbine);
        let carbine = inventory.slots[WeaponSlot::Carbine.index()].expect("carbine");
        assert_eq!(carbine.magazine, 12);
        assert_eq!(carbine.reserve, 34);
        assert!(inventory.slots[WeaponSlot::Pistol.index()].is_some());
    }

    #[test]
    fn checkpoint_from_save_restores_the_fields() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.weapon_mut().shots_fired = 12;
        mission.weapon_mut().shots_hit = 9;
        let save = save_from_mission(&mission, None, GameMode::Story, 1);
        let checkpoint = checkpoint_from_save(&save);

        assert_eq!(checkpoint.stage, Stage::ColdOpen);
        assert_eq!(checkpoint.cash, mission.cash);
        assert_eq!(checkpoint.magazine, mission.weapon().in_magazine);
        assert_eq!(checkpoint.reserve, mission.weapon().reserve);
        assert_eq!(checkpoint.collected, mission.cash_collected);
        assert!(!checkpoint.in_vehicle);
        assert_eq!((checkpoint.shots_fired, checkpoint.shots_hit), (12, 9));
        assert_eq!(
            checkpoint.reloads,
            [0.0; WeaponSlot::COUNT],
            "the payload carries no transient reload timer"
        );
        assert_eq!(
            checkpoint.inventory,
            decode_inventory(save.drift_score, save.flags),
            "the decoded checkpoint carries the packed inventory"
        );
        assert!(checkpoint.inventory.is_some());
    }

    /// The finding's contract: a quick-save followed by a quick-load brings the
    /// mission's aggregate accuracy back bit-exactly instead of starting the
    /// loaded mission at 0%.
    #[test]
    fn a_save_load_restores_accuracy_exactly() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        // A shootout spread over two weapons: the aggregate is what a save
        // keeps (the checkpoint applies it to the equipped weapon on load).
        mission.weapon_mut().shots_fired = 12;
        mission.weapon_mut().shots_hit = 9;
        let mut camera = CameraRig::new();
        assert!(mission.switch_weapon(WeaponSlot::Pistol, &mut camera).switched());
        mission.weapon_mut().shots_fired = 3;
        mission.weapon_mut().shots_hit = 1;
        let accuracy = mission.accuracy();
        assert_eq!(mission.inventory_shots(), (15, 10));

        let save = save_from_mission(&mission, None, GameMode::Story, 1);
        let mut fresh = Mission::new(&level);
        fresh.checkpoint = Some(checkpoint_from_save(&save));
        let _ = fresh.restart_from_checkpoint(&mut level);

        assert_eq!(fresh.inventory_shots(), (15, 10));
        assert_eq!(fresh.accuracy(), accuracy, "accuracy must round-trip exactly");
    }

    /// Old saves keep loading: a version 1 payload has no statistics field, so
    /// it decodes with the documented zero default and its ammo pair intact.
    #[test]
    fn a_v1_payload_loads_its_inventory_with_zero_statistics() {
        let snapshot = InventorySnapshot {
            slots: [
                Some(WeaponSnapshot {
                    kind: WeaponKind::Pistol,
                    magazine: 4,
                    reserve: 55,
                }),
                Some(WeaponSnapshot {
                    kind: WeaponKind::Rifle,
                    magazine: 17,
                    reserve: 90,
                }),
                None,
            ],
            current: WeaponSlot::Carbine,
        };
        let payload = pack_inventory(&snapshot);
        let flags = (INVENTORY_VERSION_LEGACY << INVENTORY_VERSION_SHIFT)
            | (inventory_checksum(payload) << INVENTORY_CHECK_SHIFT)
            | SaveProgress {
                magazine: 17,
                reserve: 90,
                ..SaveProgress::default()
            }
            .encode();
        let mut save = SaveGame::new(GameMode::Story, 1);
        save.flags = flags;
        save.drift_score = payload;

        let checkpoint = checkpoint_from_save(&save);
        assert_eq!(
            checkpoint.inventory,
            Some(snapshot),
            "a v1 save still loads its inventory"
        );
        assert_eq!(
            (checkpoint.magazine, checkpoint.reserve),
            (17, 90),
            "a v1 payload keeps the legacy ammo pair"
        );
        assert_eq!(
            (checkpoint.shots_fired, checkpoint.shots_hit),
            (0, 0),
            "a v1 payload without the field loads as zero"
        );

        // And the restored mission really starts at zero accuracy.
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.checkpoint = Some(checkpoint);
        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(mission.accuracy(), 0.0);
    }

    #[test]
    fn restoring_a_save_resumes_the_mission() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.stage = Stage::Getaway;
        mission.cash = 777;
        mission.player.health = 55.0;
        mission.player.actor.health = 55.0;
        mission.weapon_mut().in_magazine = 7;
        mission.weapon_mut().reserve = 70;
        mission.in_vehicle = true;

        let save = save_from_mission(&mission, None, GameMode::Story, 2);
        assert_eq!(save.mission_id, None, "the heist keeps the stage path");
        assert_eq!(save.mission_stage, Stage::Getaway.save_index());

        let mut fresh = Mission::new(&level);
        assert!(restore_saved_mission(&mut fresh, &save));
        assert_eq!(
            fresh.director().active_id(),
            Some(HEIST_MISSION_ID),
            "a heist save never starts a content mission"
        );
        fresh.checkpoint = Some(checkpoint_from_save(&save));
        let events = fresh.restart_from_checkpoint(&mut level);

        assert_eq!(fresh.stage, Stage::Getaway);
        assert!(fresh.in_vehicle);
        assert_eq!(fresh.cash, 777);
        assert!((fresh.player.health - 55.0).abs() < 1e-3);
        assert_eq!(fresh.weapon_mut().in_magazine, 7);
        assert_eq!(fresh.weapon_mut().reserve, 70);
        assert!(events
            .iter()
            .any(|event| matches!(event, MissionEvent::LevelDirty)));
    }

    /// A save that still names the heist in `mission_id` keeps the stage
    /// meaning: the id is a name, not a switch to the content objective.
    #[test]
    fn a_heist_save_with_a_mission_id_still_restores_its_stage() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.stage = Stage::Getaway;
        let mut save = save_from_mission(&mission, None, GameMode::Story, 2);
        assert_eq!(save.mission_id, None, "the heist writer leaves the id empty");
        // Another writer (a world, or an older build) may fill the id in.
        save.mission_id = Some(HEIST_MISSION_ID.to_string());
        assert_eq!(save.mission_stage, Stage::Getaway.save_index());

        let mut fresh = Mission::new(&level);
        assert!(restore_saved_mission(&mut fresh, &save));
        assert_eq!(
            fresh.mission_position(),
            Some((HEIST_MISSION_ID, 0)),
            "the heist id must not be read as objective {}",
            save.mission_stage
        );
        fresh.checkpoint = Some(checkpoint_from_save(&save));
        let _ = fresh.restart_from_checkpoint(&mut level);
        assert_eq!(fresh.stage, Stage::Getaway);
    }

    /// A version-1 save has no mission id field at all: its word keeps
    /// loading as a heist stage, exactly as before the content missions.
    #[test]
    fn a_v1_save_without_a_mission_id_loads_its_heist_stage() {
        let mut save = SaveGame::new(GameMode::Story, 1);
        save.mission_id = None;
        save.mission_stage = Stage::StreetShootout.save_index();
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Heist {
                id: None,
                stage: Stage::StreetShootout.save_index(),
            }
        );

        let mut mission = Mission::new(&Level::procedural());
        assert!(restore_saved_mission(&mut mission, &save));
        assert_eq!(
            checkpoint_from_save(&save).stage,
            Stage::StreetShootout,
            "a v1 payload keeps its heist stage"
        );
    }

    /// The content-mission half of the save: the payload carries the run's id
    /// and objective index, and loading restores that position instead of a
    /// heist stage.
    #[test]
    fn a_content_mission_position_round_trips_through_a_save() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission
            .start_mission(STEALTH_MISSION_ID)
            .expect("the stealth mission is registered");
        assert!(mission.restore_mission_position(STEALTH_MISSION_ID, 2));
        let position = mission.content_mission_position();
        assert_eq!(position, Some((STEALTH_MISSION_ID, 2)));

        let save = save_from_mission(&mission, None, GameMode::Story, 3);
        assert_eq!(save.mission_id.as_deref(), Some(STEALTH_MISSION_ID));
        assert_eq!(
            save.mission_stage,
            2,
            "a content save carries the objective index in mission_stage"
        );
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Content {
                id: STEALTH_MISSION_ID.to_string(),
                objective: 2,
            },
            "the content writer stores the objective meaning under its id"
        );

        // The load path: restore the run by id + index, then its checkpoint.
        let mut fresh = Mission::new(&level);
        assert!(restore_saved_mission(&mut fresh, &save));
        fresh.checkpoint = Some(checkpoint_from_save(&save));
        let _ = fresh.restart_from_checkpoint(&mut level);

        assert_eq!(fresh.director().active_id(), Some(STEALTH_MISSION_ID));
        assert_eq!(fresh.content_mission_position(), position);
    }

    /// A save naming a mission or objective this build does not know is
    /// refused before the checkpoint is touched, so the run in progress
    /// survives a damaged payload.
    #[test]
    fn an_unknown_mission_in_a_save_is_refused_without_touching_the_run() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission
            .start_mission(STEALTH_MISSION_ID)
            .expect("the stealth mission is registered");
        assert!(mission.restore_mission_position(STEALTH_MISSION_ID, 3));
        let before = mission.mission_position();
        assert_eq!(before, Some((STEALTH_MISSION_ID, 3)));

        let mut save = SaveGame::new(GameMode::Story, 1);
        save.mission_id = Some("not-a-mission".to_string());
        save.mission_stage = 0;
        assert!(
            !restore_saved_mission(&mut mission, &save),
            "an unknown id is refused"
        );
        assert_eq!(mission.mission_position(), before);
        assert_eq!(mission.director().active_id(), Some(STEALTH_MISSION_ID));

        // An out-of-range objective index is refused the same way.
        save.mission_id = Some(STEALTH_MISSION_ID.to_string());
        save.mission_stage = 99;
        assert!(!restore_saved_mission(&mut mission, &save));
        assert_eq!(mission.mission_position(), before);
        assert_eq!(mission.director().active_id(), Some(STEALTH_MISSION_ID));
    }

    #[test]
    fn a_legacy_save_without_inventory_restores_the_rifle() {
        // Exactly the shape an older build wrote: ammo in `flags`, no
        // inventory version bits and an untouched drift score.
        let mut save = SaveGame::new(GameMode::Story, 1);
        save.flags = SaveProgress {
            magazine: 17,
            reserve: 90,
            ..SaveProgress::default()
        }
        .encode();
        save.drift_score = 0;

        let checkpoint = checkpoint_from_save(&save);
        assert_eq!(checkpoint.inventory, None);

        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.checkpoint = Some(checkpoint);
        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(mission.weapon().kind, WeaponKind::Rifle);
        assert_eq!(mission.weapon().in_magazine, 17);
        assert_eq!(mission.weapon().reserve, 90);
    }

    #[test]
    fn a_save_keeps_the_switched_inventory() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.inventory.give_weapon(WeaponKind::Shotgun);
        {
            let pistol = mission.inventory.slot_mut(WeaponSlot::Pistol).expect("pistol");
            pistol.in_magazine = 4;
            pistol.reserve = 55;
        }
        let mut camera = CameraRig::new();
        assert!(mission.switch_weapon(WeaponSlot::Pickup, &mut camera).switched());

        let save = save_from_mission(&mission, None, GameMode::Story, 1);
        let mut fresh = Mission::new(&level);
        fresh.checkpoint = Some(checkpoint_from_save(&save));
        let _ = fresh.restart_from_checkpoint(&mut level);

        assert_eq!(fresh.inventory.current_slot(), WeaponSlot::Pickup);
        assert_eq!(fresh.weapon().kind, WeaponKind::Shotgun);
        let pistol = fresh.inventory.slot(WeaponSlot::Pistol).expect("pistol");
        assert_eq!(pistol.in_magazine, 4);
        assert_eq!(pistol.reserve, 55);
    }

    // -- The app save path carries the free-roam world ----------------------

    /// The save format's CRC-32 (IEEE), so a hand-built version-1 payload is
    /// accepted by the real decoder.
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

    /// A version-1 save file (the payload before the progression extension)
    /// positioned at `stage`, wrapped in the real header and checksum.
    fn v1_save_bytes(stage: Stage) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.push(GameMode::Story as u8);
        payload.push(1); // slot
        payload.extend_from_slice(&0u16.to_le_bytes()); // no vehicle
        payload.extend_from_slice(&1_700_000_000u64.to_le_bytes());
        payload.extend_from_slice(&1234.5f64.to_le_bytes());
        payload.extend_from_slice(&stage.save_index().to_le_bytes());
        payload.push(0); // character
        for value in [1.0f32, 2.0, 3.0] {
            payload.extend_from_slice(&value.to_le_bytes()); // player position
        }
        payload.extend_from_slice(&0.5f32.to_le_bytes()); // yaw
        payload.extend_from_slice(&90.0f32.to_le_bytes()); // health
        payload.extend_from_slice(&555u32.to_le_bytes()); // cash
        payload.push(0); // weather
        payload.extend_from_slice(&12.0f32.to_le_bytes()); // time
        payload.extend_from_slice(&0u64.to_le_bytes()); // drift score
        payload.extend_from_slice(&0u64.to_le_bytes()); // progress flags

        let mut out = Vec::new();
        out.extend_from_slice(&ow_gameplay::save::SAVE_MAGIC);
        out.extend_from_slice(&ow_gameplay::save::SAVE_FORMAT_VERSION_V1.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&crc32(&payload).to_le_bytes());
        out
    }

    /// A world with both modules live, the shape the app builds by default.
    fn live_world(level: &Level) -> FreeRoam {
        FreeRoam::new(level, free_roam_config(SystemFlags::all()))
    }

    fn vec3_bits(value: Vec3) -> [u32; 3] {
        [value.x.to_bits(), value.y.to_bits(), value.z.to_bits()]
    }

    // -- Bribe / cash spend path -------------------------------------------

    /// W27-12: the spend path charges exactly the returned price and clears
    /// the level. A second press with a calm level charges nothing.
    #[test]
    fn bribe_clears_the_level_and_deducts_exactly_the_cost() {
        let mut wanted = Wanted::new();
        wanted.force_level(3);
        let cost = wanted.bribe_cost();
        assert_eq!(cost, 3 * WantedRules::default().bribe_per_star);
        let mut cash = 10_000;

        assert_eq!(
            bribe_on_press(&mut wanted, &mut cash, true, false),
            Some(BribeOutcome::Paid { cost })
        );
        assert_eq!(cash, 10_000 - cost, "exactly the returned price is charged");
        assert_eq!(wanted.level(), 0, "the bribe clears the level");
        assert_eq!(wanted.bribe_cost(), 0);

        assert_eq!(
            bribe_on_press(&mut wanted, &mut cash, true, false),
            Some(BribeOutcome::Calm)
        );
        assert_eq!(cash, 10_000 - cost, "a calm level charges nothing");
    }

    /// W27-12: a wallet one short of the price changes neither the cash nor
    /// the level.
    #[test]
    fn a_short_wallet_refuses_the_bribe_and_changes_nothing() {
        let mut wanted = Wanted::new();
        wanted.force_level(2);
        let cost = wanted.bribe_cost();
        let mut cash = cost - 1;

        assert_eq!(
            bribe_on_press(&mut wanted, &mut cash, true, false),
            Some(BribeOutcome::Short { cost, cash })
        );
        assert_eq!(cash, cost - 1, "a refused bribe never touches the wallet");
        assert_eq!(wanted.level(), 2, "a refused bribe never clears the level");
    }

    /// W27-12 hostile input: negative money cannot pay (the app wallet is
    /// unsigned, so the authority's signed entry is the only way in), the
    /// price is capped instead of wrapping, and the wallet deduction cannot
    /// overflow.
    #[test]
    fn hostile_money_cannot_overpay_or_wrap_the_wallet() {
        let mut wanted = Wanted::new();
        wanted.force_level(2);
        for hostile in [-1, i64::MIN] {
            assert_eq!(wanted.try_bribe(hostile), None, "{hostile} cannot pay");
        }
        assert_eq!(wanted.level(), 2, "a negative offer changes nothing");

        // Hostile rules are clamped to the caps: 20_000/star * 5 stars does
        // not wrap, it saturates at MAX_BRIBE_COST.
        let rules = WantedRules {
            bribe_per_star: u32::MAX,
            ..WantedRules::default()
        };
        let mut wanted = Wanted::with_rules(rules);
        wanted.force_level(5);
        assert_eq!(wanted.bribe_cost(), MAX_BRIBE_COST);
        // An absurd amount pays exactly the capped price, never the amount.
        assert_eq!(wanted.try_bribe(i64::MAX), Some(MAX_BRIBE_COST));

        // The wallet's own extreme: the exact deduction, no wrap.
        let mut wanted = Wanted::with_rules(rules);
        wanted.force_level(5);
        let mut cash = u32::MAX;
        assert_eq!(
            bribe_on_press(&mut wanted, &mut cash, true, false),
            Some(BribeOutcome::Paid {
                cost: MAX_BRIBE_COST
            })
        );
        assert_eq!(cash, u32::MAX - MAX_BRIBE_COST);
    }

    /// W27-12: the bribe key is edge-detected - holding it pays once, and a
    /// new level needs a fresh press.
    #[test]
    fn one_bribe_key_press_pays_once() {
        let mut wanted = Wanted::new();
        wanted.force_level(2);
        let cost = wanted.bribe_cost();
        let mut cash = 10_000;
        let mut previous = false;
        let mut paid = 0;
        // Five held frames: only the first one is a press.
        for _ in 0..5 {
            if let Some(BribeOutcome::Paid { cost }) =
                bribe_on_press(&mut wanted, &mut cash, true, previous)
            {
                paid += cost;
            }
            previous = true;
        }
        assert_eq!(paid, cost, "a held key pays once");
        assert_eq!(cash, 10_000 - cost);

        // A new level while the key is still held is not paid...
        wanted.force_level(2);
        assert_eq!(bribe_on_press(&mut wanted, &mut cash, true, true), None);
        assert_eq!(wanted.level(), 2);
        // ...only a fresh press is.
        assert!(bribe_on_press(&mut wanted, &mut cash, true, false).is_some());
        assert_eq!(wanted.level(), 0);
    }

    /// W27-12 save round trip: the cash the bribe spent and the level it
    /// cleared both survive the app's real save/load path.
    #[test]
    fn a_bribe_round_trips_through_a_save() {
        let mut level = Level::procedural();
        let mut world = live_world(&level);
        let mut mission = Mission::new(&level);
        mission.cash = 10_000;
        world.wanted_mut().expect("wanted").force_level(3);
        let cost = world.wanted().expect("wanted").bribe_cost();
        assert_eq!(
            bribe_on_press(
                world.wanted_mut().expect("wanted"),
                &mut mission.cash,
                true,
                false
            ),
            Some(BribeOutcome::Paid { cost })
        );
        assert_eq!(mission.cash, 10_000 - cost);

        let save = save_from_mission(&mission, Some(&world), GameMode::Sandbox, 1);
        let save = SaveGame::decode(&save.encode()).expect("the payload round-trips");

        let mut loaded_mission = Mission::new(&level);
        let mut loaded_world = live_world(&level);
        apply_save_to_run(&save, &mut loaded_mission, &mut loaded_world)
            .expect("the save applies");
        let _ = loaded_mission.restart_from_checkpoint(&mut level);

        assert_eq!(loaded_mission.cash, 10_000 - cost, "the spent cash is saved");
        assert_eq!(
            loaded_world.wanted().expect("wanted").level(),
            0,
            "the cleared level is saved"
        );
    }

    /// The finding: a quick-save taken in the world must carry the world, and
    /// a quick-load must bring it back exactly. The payload goes through its
    /// real encoded form, and both halves are the functions the app's
    /// `quick_save`/`apply_save` call.
    #[test]
    fn a_free_roam_save_round_trips_crime_and_waypoints_bit_exactly() {
        let level = Level::procedural();
        let mut world = live_world(&level);
        assert_eq!(world.commit_crime(Crime::Gunfire), Ok(1), "wanted is live");
        // One visible tick centres the police search, then hidden ticks accrue
        // the evasion timers without moving that centre.
        let player = Vec3::new(12.5, 0.0, -8.25);
        world.update(0.25, player, Vec3::FORWARD, false);
        world.update(0.5, player, Vec3::FORWARD, true);
        world.set_waypoint(Vec2::new(3.5, -4.25), 7).expect("finite");
        world.set_waypoint(Vec2::new(-9.75, 2.5), 2).expect("finite");

        let mission = Mission::new(&level);
        let save = save_from_mission(&mission, Some(&world), GameMode::Sandbox, 2);
        let save = SaveGame::decode(&save.encode()).expect("the payload round-trips");

        let mut loaded_mission = Mission::new(&level);
        let mut loaded_world = live_world(&level);
        apply_save_to_run(&save, &mut loaded_mission, &mut loaded_world)
            .expect("a free-roam save applies");

        let before = world.wanted().expect("wanted");
        let after = loaded_world.wanted().expect("wanted");
        assert_eq!(after.level(), before.level());
        assert_eq!(
            after.heat().to_bits(),
            before.heat().to_bits(),
            "heat must round-trip bitwise"
        );
        assert_eq!(vec3_bits(after.search_center()), vec3_bits(before.search_center()));
        assert_eq!(after.search_time().to_bits(), before.search_time().to_bits());
        assert_eq!(after.escape_time().to_bits(), before.escape_time().to_bits());
        assert_eq!(after.hidden(), before.hidden());
        assert_eq!(after.phase(), before.phase());

        let ambient = world.ambient().expect("ambient");
        let restored = loaded_world.ambient().expect("ambient");
        assert_eq!(restored.rng_seed(), ambient.rng_seed(), "the stream resumes");
        assert_eq!(
            restored.sim_time().to_bits(),
            ambient.sim_time().to_bits(),
            "the ambient clock must round-trip bitwise"
        );

        assert_eq!(loaded_world.waypoints(), world.waypoints());
        assert_eq!(loaded_world.waypoints().len(), 2);
        for (before, after) in world.waypoints().iter().zip(loaded_world.waypoints()) {
            assert_eq!(
                [before.position.x.to_bits(), before.position.y.to_bits()],
                [after.position.x.to_bits(), after.position.y.to_bits()]
            );
            assert_eq!(after.kind, before.kind);
        }
        assert_eq!(loaded_world.mode(), WorldMode::FreeRoam);
    }

    /// The heist half keeps its old meaning: no mission id, `mission_stage` is
    /// the heist stage, and the checkpoint resume is unchanged.
    #[test]
    fn a_heist_save_still_restores_through_the_app_path() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.stage = Stage::Getaway;
        mission.cash = 777;
        let world = live_world(&level);
        let save = save_from_mission(&mission, Some(&world), GameMode::Story, 1);
        assert_eq!(save.mission_id, None, "the heist keeps the stage path");
        assert_eq!(save.mission_stage, Stage::Getaway.save_index());

        let mut loaded = Mission::new(&level);
        let mut loaded_world = live_world(&level);
        // Put the world in a heist run first: the save must end it through the
        // loader's own mission-id mapping, since the app no longer clears it.
        loaded_world.add_mission_marker(MissionMarker::new(
            HEIST_MISSION_ID,
            "Prologue heist",
            Vec3::ZERO,
            3.0,
        ));
        let mut scratch = Mission::new(&level);
        assert_eq!(
            loaded_world.use_marker(Vec3::ZERO, &mut scratch),
            Ok(HEIST_MISSION_ID)
        );
        assert_eq!(loaded_world.mode(), WorldMode::Mission);
        apply_save_to_run(&save, &mut loaded, &mut loaded_world).expect("the heist save applies");
        let _ = loaded.restart_from_checkpoint(&mut level);

        assert_eq!(loaded.stage, Stage::Getaway);
        assert_eq!(loaded.cash, 777);
        assert_eq!(loaded_world.mode(), WorldMode::FreeRoam);
        // The loader owns the mission-id mapping: a heist id never becomes a
        // world run, so the app no longer clears it after applying.
        assert_eq!(loaded_world.active_mission(), None);
    }

    /// The documented rule survives the world block: the mission owns the
    /// progress word, so a world that already ended its mission cannot rewind
    /// a content run to the heist's cold open.
    #[test]
    fn the_world_block_never_reinterprets_the_missions_progress_word() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission
            .start_mission(STEALTH_MISSION_ID)
            .expect("the stealth mission is registered");
        assert!(mission.restore_mission_position(STEALTH_MISSION_ID, 2));
        let world = live_world(&level);
        assert_eq!(world.mode(), WorldMode::FreeRoam, "the world is back outside");

        let save = save_from_mission(&mission, Some(&world), GameMode::Story, 1);
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Content {
                id: STEALTH_MISSION_ID.to_string(),
                objective: 2,
            },
            "the content id keeps the objective meaning"
        );
    }

    /// A version-1 file has no world block: it migrates to the defaults and
    /// still applies its heist stage.
    #[test]
    fn a_v1_payload_still_loads_through_the_app_path() {
        let save = SaveGame::decode(&v1_save_bytes(Stage::StreetShootout))
            .expect("a version-1 save decodes");
        assert_eq!(save.mission_id, None);
        assert!(save.map_waypoints.is_empty());

        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut world = live_world(&level);
        apply_save_to_run(&save, &mut mission, &mut world).expect("a v1 save applies");

        assert_eq!(
            mission.checkpoint.expect("the checkpoint was rebuilt").stage,
            Stage::StreetShootout
        );
        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert_eq!(world.wanted().expect("wanted").level(), 0);
        assert!(world.waypoints().is_empty());
    }

    /// A corrupt world block is refused whole: neither the world nor the run
    /// in progress may change (the modules would otherwise each adopt or skip
    /// their own snapshot, half-applying one save).
    #[test]
    fn a_corrupt_free_roam_block_changes_nothing() {
        let level = Level::procedural();
        let mut world = live_world(&level);
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        world.set_waypoint(Vec2::new(4.0, 5.0), 1).expect("finite");
        let mut mission = Mission::new(&level);
        mission.stage = Stage::CollectCash;
        let stage = mission.stage;
        let position = mission.mission_position();
        let checkpoint = mission.checkpoint.clone();
        let level_before = world.wanted().expect("wanted").level();
        let heat_before = world.wanted().expect("wanted").heat().to_bits();
        let waypoints_before = world.waypoints().to_vec();

        let save = save_from_mission(&mission, Some(&world), GameMode::Story, 1);

        // A block no live authority can produce: four stars with no heat.
        let mut corrupt = save.clone();
        corrupt.wanted.level = 4;
        corrupt.wanted.heat = 0.0;
        let error =
            apply_save_to_run(&corrupt, &mut mission, &mut world).expect_err("corrupt wanted");
        assert_eq!(
            error,
            ApplySaveError::FreeRoam(FreeRoamSaveError::Wanted(WantedRestoreError::Inconsistent))
        );
        // The app wraps the world's error instead of restating it, so the
        // message still names the block and the field rule the world applied.
        let message = error.to_string();
        assert!(
            message.starts_with("CORRUPT FREE-ROAM SAVE: wanted: "),
            "{message}"
        );
        assert!(message.contains("live wanted state"), "{message}");
        assert_eq!(mission.stage, stage);
        assert_eq!(mission.mission_position(), position);
        assert_eq!(mission.checkpoint, checkpoint, "the checkpoint must not be replaced");
        assert_eq!(world.wanted().expect("wanted").level(), level_before);
        assert_eq!(world.wanted().expect("wanted").heat().to_bits(), heat_before);
        assert_eq!(world.waypoints(), waypoints_before.as_slice());

        // The ambient half is judged too, even though the file format would
        // sanitise it: a payload built in memory must not half-apply.
        let mut corrupt = save;
        corrupt.ambient.sim_time = f32::NAN;
        let error =
            apply_save_to_run(&corrupt, &mut mission, &mut world).expect_err("corrupt ambient");
        assert_eq!(
            error,
            ApplySaveError::FreeRoam(FreeRoamSaveError::Ambient(
                AmbientRestoreError::SimTimeOutOfRange
            ))
        );
        let message = error.to_string();
        assert!(
            message.starts_with("CORRUPT FREE-ROAM SAVE: ambient: "),
            "{message}"
        );
        assert_eq!(mission.stage, stage);
        assert_eq!(mission.checkpoint, checkpoint);
        assert_eq!(world.waypoints(), waypoints_before.as_slice());
    }

    /// The waypoint half of the block is the app's stricter policy: the world's
    /// batch loader would drop or truncate, but a save is adopted whole or not
    /// at all, so an unplaceable list is refused and the world keeps its map.
    #[test]
    fn an_unloadable_waypoint_list_is_refused_whole() {
        let level = Level::procedural();
        let mut world = live_world(&level);
        let mut mission = Mission::new(&level);
        world.set_waypoint(Vec2::new(4.0, 5.0), 1).expect("finite");
        let save = save_from_mission(&mission, Some(&world), GameMode::Story, 1);
        let waypoints_before = world.waypoints().to_vec();

        let mut corrupt = save.clone();
        corrupt.map_waypoints[0].position[0] = f32::NAN;
        assert_eq!(
            apply_save_to_run(&corrupt, &mut mission, &mut world),
            Err(ApplySaveError::WaypointNotFinite(0))
        );
        assert_eq!(world.waypoints(), waypoints_before.as_slice());

        let mut corrupt = save;
        corrupt.map_waypoints = vec![corrupt.map_waypoints[0]; MAX_WAYPOINTS + 1];
        assert_eq!(
            apply_save_to_run(&corrupt, &mut mission, &mut world),
            Err(ApplySaveError::TooManyWaypoints(MAX_WAYPOINTS + 1))
        );
        assert_eq!(world.waypoints(), waypoints_before.as_slice());
    }

    #[test]
    fn master_bus_options_drive_the_audio_chain() {
        let mut audio = Audio::new(Path::new("__missing_audio_assets__"), false);
        let options = MasterBusOptions {
            enabled: true,
            eq_low_db: 6.0,
            eq_mid_db: -3.0,
            eq_high_db: 1.5,
            limiter: false,
            limiter_threshold: 0.5,
        };
        apply_master_bus(&mut audio, &options);
        assert!(audio.master_chain_active());
        assert_eq!(audio.eq_band(EqBand::LowShelf).gain_db, 6.0);
        assert_eq!(audio.eq_band(EqBand::Peak).gain_db, -3.0);
        assert_eq!(audio.eq_band(EqBand::HighShelf).gain_db, 1.5);
        assert!(!audio.limiter().enabled);
        assert_eq!(audio.limiter().threshold, 0.5);

        // Turning the toggle off bypasses the whole chain.
        let off = MasterBusOptions {
            enabled: false,
            ..options
        };
        apply_master_bus(&mut audio, &off);
        assert!(!audio.master_chain_active());

        // Turning it back on re-activates the default profile and re-applies
        // the edited values.
        apply_master_bus(&mut audio, &options);
        assert!(audio.master_chain_active());
        assert_eq!(audio.eq_band(EqBand::LowShelf).gain_db, 6.0);
    }

    #[test]
    fn dead_zone_cycle_visits_every_step_and_wraps() {
        let mut value = DEAD_ZONE_STEPS[0];
        let mut seen = vec![value];
        for _ in 0..DEAD_ZONE_STEPS.len() - 1 {
            value = next_dead_zone(value);
            seen.push(value);
        }
        assert_eq!(seen, DEAD_ZONE_STEPS.to_vec());
        assert_eq!(next_dead_zone(value), DEAD_ZONE_STEPS[0], "wraps around");
        assert_eq!(next_dead_zone(0.19), 0.25, "snaps to the next step");
    }

    #[test]
    fn toast_fades_out_over_its_last_half_second() {
        let mut toast = Toast::new("SAVED STORY SLOT 1".to_string());
        assert_eq!(toast.alpha(), 1.0);
        toast.remaining = 0.25;
        assert!((toast.alpha() - 0.5).abs() < 1e-6);
        toast.remaining = 0.0;
        assert_eq!(toast.alpha(), 0.0);
    }

    #[test]
    fn hud_extras_are_fed_from_the_mission_weapon_and_hit_events() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.weapon_mut().in_magazine = 12;
        mission.weapon_mut().reserve = 34;
        mission.wanted.force_level(2);

        let mut extras = HudExtras {
            dt: 0.0,
            ..HudExtras::default()
        };
        feed_hud_extras(&mut extras, &mission, FIXED_DT);

        let gauge = extras.ammo.expect("the ammo gauge is fed");
        assert_eq!(gauge.magazine, 12);
        assert_eq!(gauge.capacity, mission.weapon_mut().spec().magazine);
        assert_eq!(gauge.reserve, 34);
        assert!(!gauge.is_reloading());
        assert_eq!(extras.wanted_exact, Some(2.0));
        assert!((extras.dt - FIXED_DT).abs() < 1e-6);

        // A landed shot feeds a hit marker; the headshot variant is marked so
        // the HUD can draw its distinct tick.
        note_hit_feedback(&mut extras, HitFeedback::Body);
        note_hit_feedback(&mut extras, HitFeedback::Headshot);
        assert_eq!(extras.hits.len(), 2);
        assert!(
            extras.hits.iter().any(|marker| marker.headshot),
            "the headshot marker keeps its flag"
        );
        // The extras the HUD draws are non-empty.
        assert!(!extras.hits.is_empty());
        assert!(extras.ammo.is_some());

        // Reload progress reaches the gauge.
        mission.weapon_mut().in_magazine = 1;
        mission.weapon_mut().begin_reload();
        assert!(mission.weapon_mut().is_reloading());
        feed_hud_extras(&mut extras, &mission, FIXED_DT);
        let gauge = extras.ammo.unwrap();
        assert!(gauge.is_reloading());
        let progress = gauge.reload_progress().unwrap();
        assert!((0.0..=1.0).contains(&progress));

        // The accumulated step is clamped so a hitch cannot skip animations.
        feed_hud_extras(&mut extras, &mission, 100.0);
        assert_eq!(extras.dt, 0.25);
    }

    #[test]
    fn hud_extras_freeze_while_the_pause_menu_is_open() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.weapon_mut().in_magazine = 7;
        mission.wanted.force_level(3);
        let mut extras = HudExtras {
            dt: 0.0,
            ..HudExtras::default()
        };

        // A live frame feeds the step, the ammo gauge and the wanted row.
        feed_hud_extras_for_step(&mut extras, &mission, FIXED_DT, false);
        assert!((extras.dt - FIXED_DT).abs() < 1e-6);
        assert_eq!(extras.ammo.map(|g| g.magazine), Some(7));
        assert_eq!(extras.wanted_exact, Some(3.0));

        // With the pause menu open nothing is fed: no step accumulates and the
        // widgets keep the state they were frozen in.
        extras.dt = 0.0;
        mission.wanted.force_level(1);
        mission.weapon_mut().in_magazine = 2;
        feed_hud_extras_for_step(&mut extras, &mission, FIXED_DT, true);
        assert_eq!(extras.dt, 0.0, "a paused frame must not age the widgets");
        assert_eq!(
            extras.ammo.map(|g| g.magazine),
            Some(7),
            "the ammo gauge must stay frozen behind the pause menu"
        );
        assert_eq!(extras.wanted_exact, Some(3.0));

        // Resuming feeds again from the frozen state.
        feed_hud_extras_for_step(&mut extras, &mission, FIXED_DT, false);
        assert!((extras.dt - FIXED_DT).abs() < 1e-6);
        assert_eq!(extras.ammo.map(|g| g.magazine), Some(2));
        assert_eq!(extras.wanted_exact, Some(1.0));
    }

    #[test]
    fn the_simulation_event_buffer_keeps_its_capacity_between_steps() {
        let mut buffer = Vec::with_capacity(32);
        let mut events = take_event_buffer(&mut buffer);
        assert!(events.is_empty(), "a step must start from an empty buffer");
        events.push(MissionEvent::Shake(0.1));
        events.push(MissionEvent::LevelDirty);
        let capacity = events.capacity();
        let start = events.as_ptr();

        // The drained buffer is what the next step takes.
        buffer = events;
        let next = take_event_buffer(&mut buffer);
        assert!(next.is_empty(), "the drained buffer must come back empty");
        assert_eq!(
            next.capacity(),
            capacity,
            "the simulation event buffer must keep its allocation between steps"
        );
        assert_eq!(
            next.as_ptr(),
            start,
            "the simulation event buffer must not be replaced between steps"
        );
    }

    #[test]
    fn a_paused_frame_does_not_expire_the_toast_it_hides() {
        let mut toast = Some(Toast::new("SETTINGS SAVED".to_string()));

        // Paused frames are drawn with the toast underneath the pause screen, so
        // they must not spend its lifetime.
        for _ in 0..600 {
            tick_toast_for_step(&mut toast, FIXED_DT, true);
        }
        assert!(toast.is_some(), "the pause menu must not eat the message it hides");
        assert_eq!(
            toast.as_ref().map(|t| t.remaining),
            Some(Toast::SECONDS),
            "a paused frame must not age the toast"
        );

        // Resuming ages it from where it froze and it still expires normally.
        tick_toast_for_step(&mut toast, FIXED_DT, false);
        let aged = toast.as_ref().map(|t| t.remaining).expect("still shown");
        assert!((aged - (Toast::SECONDS - FIXED_DT)).abs() < 1e-6);
        for _ in 0..600 {
            tick_toast_for_step(&mut toast, FIXED_DT, false);
        }
        assert!(toast.is_none(), "an unpaused toast must still expire");
    }

    #[test]
    fn a_hud_draw_that_drew_nothing_keeps_the_pending_step() {
        let mut extras = HudExtras {
            dt: 0.05,
            ..HudExtras::default()
        };
        // A zero-sized viewport makes `hud::draw_with_extras` return `false`
        // before touching the extras: the fed step must survive.
        consume_hud_step(&mut extras, false);
        assert_eq!(extras.dt, 0.05, "a skipped draw must not eat the step");
        // A real draw consumed it, so a presentation-only redraw after it does
        // not age the widgets twice.
        consume_hud_step(&mut extras, true);
        assert_eq!(extras.dt, 0.0);
    }

    #[test]
    fn minimap_blips_follow_cops_cruisers_and_the_objective() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.cops.clear();
        mission.police_cars.clear();
        mission.pursuits.clear();
        let player = Vec3::new(1.0, 0.0, 2.0);

        mission
            .cops
            .push(Cop::new(Vec3::new(6.0, 0.0, -2.0), 0.0, Vec3::ZERO));
        mission
            .police_cars
            .push(Car::suv(Vec3::new(-4.0, 0.0, 5.0), 0.0));
        mission.pursuits.push(PursuitCar::new(
            Vec3::new(0.0, 0.0, 9.0),
            0.0,
            Vec::new(),
            0.0,
        ));

        let blips = mission_blips(&mission, &level, player);
        assert_eq!(
            blips,
            vec![
                (5.0, -4.0, hud::MinimapLayout::BLIP_ENEMY),
                (-5.0, 3.0, hud::MinimapLayout::BLIP_POLICE),
                (-1.0, 7.0, hud::MinimapLayout::BLIP_POLICE),
            ],
            "the cold open has no objective blip"
        );

        // A dead cop drops off the map.
        mission.cops[0].actor.health = 0.0;
        let blips = mission_blips(&mission, &level, player);
        assert!(
            blips
                .iter()
                .all(|(_, _, kind)| *kind != hud::MinimapLayout::BLIP_ENEMY),
            "{blips:?}"
        );
    }

    #[test]
    fn minimap_blips_require_a_finite_anchor_source_and_difference() {
        let mut blips = Vec::new();
        let player = Vec3::new(1.0, 0.0, 2.0);
        push_blip(&mut blips, player, Vec3::new(4.0, 0.0, 6.0), 1);
        assert_eq!(blips, vec![(3.0, 4.0, 1)], "a finite pair is kept");

        // Non-finite anchor: the relative position is meaningless.
        push_blip(
            &mut blips,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(4.0, 0.0, 6.0),
            1,
        );
        push_blip(
            &mut blips,
            Vec3::new(0.0, 0.0, f32::INFINITY),
            Vec3::new(4.0, 0.0, 6.0),
            1,
        );
        // Non-finite source.
        push_blip(&mut blips, player, Vec3::new(f32::NAN, 0.0, 0.0), 1);
        // Both endpoints finite, but their difference overflows f32.
        push_blip(
            &mut blips,
            Vec3::new(-f32::MAX, 0.0, 0.0),
            Vec3::new(f32::MAX, 0.0, 0.0),
            1,
        );
        assert_eq!(blips, vec![(3.0, 4.0, 1)], "only the finite blip survives");
    }

    #[test]
    fn hud_wanted_follows_the_beats_fractional_phase() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        // A PoliceArrival checkpoint restarts the beat through the public path.
        let mut checkpoint = mission.checkpoint.clone().expect("cold-open checkpoint");
        checkpoint.stage = Stage::PoliceArrival;
        checkpoint.wanted = 0;
        mission.checkpoint = Some(checkpoint);
        mission.restart_from_checkpoint(&mut level);

        let mut events = Vec::new();
        let mut ticks = 0;
        while mission.wanted.level() < 4 && ticks < 600 {
            mission.tick_script(FIXED_DT, &mut events);
            ticks += 1;
        }
        assert_eq!(mission.wanted.level(), 4, "the beat escalated to its final level");

        let mut extras = HudExtras {
            dt: 0.0,
            ..HudExtras::default()
        };
        feed_hud_extras(&mut extras, &mission, FIXED_DT);
        let exact = extras.wanted_exact.expect("the wanted level is fed");
        assert!(
            exact > 3.0 && exact < 4.0,
            "the star fills fractionally while the beat runs: {exact}"
        );
    }

    /// A death during a cutscene (police arrival) or right after a checkpoint
    /// restart leaves a live rail, a not-yet-decayed fade and stale lights.
    /// `Mission::update` has a narrow `Failed` branch that settles exactly
    /// those, so the app's fixed step must keep calling it after failure.
    #[test]
    fn a_failed_mission_still_settles_its_fade_lights_and_rail() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut camera = CameraRig::default();
        let path = CameraPath {
            name: "fail-rail".to_string(),
            keys: vec![
                CameraKey {
                    t: 0.0,
                    pos: Vec3::new(0.0, 4.0, -8.0),
                    look: Vec3::ZERO,
                    fov: 50.0,
                },
                CameraKey {
                    t: 1.0,
                    pos: Vec3::new(0.0, 6.0, -12.0),
                    look: Vec3::ZERO,
                    fov: 50.0,
                },
            ],
        };
        camera.play_rail(&path.name, 0.0, false, Ease::Linear);
        assert!(camera.update_rail(0.5, &path), "the rail is blending in");

        mission.stage = Stage::Failed;
        mission.fade = 1.0;
        mission.car.headlights_on = true;
        let mut events = Vec::new();

        // One step starts the rail release instead of cutting it.
        step_mission(
            &mut mission,
            FIXED_DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert!(
            camera
                .rail
                .as_ref()
                .is_some_and(|rail| rail.release.is_some()),
            "the fail screen must release the rail"
        );

        // A second of steps finishes the fade, the rail blend and the latch.
        for _ in 0..120 {
            step_mission(
                &mut mission,
                FIXED_DT,
                &PlayerInput::default(),
                &mut level,
                &mut camera,
                &mut events,
            );
        }
        assert_eq!(mission.fade, 0.0, "the fail screen must finish fading");
        assert!(
            !mission.car.headlights_on,
            "the fail screen must latch the headlights"
        );
        assert!(
            camera.rail.is_none(),
            "the released rail must be dropped after its blend"
        );
    }

    #[test]
    fn a_fail_screen_quick_save_is_refused() {
        assert!(
            !quick_save_allowed(Stage::Failed),
            "a failed save restores into a stage that can never resume"
        );
        for stage in [
            Stage::ColdOpen,
            Stage::PoliceArrival,
            Stage::StreetShootout,
            Stage::Passed,
        ] {
            assert!(quick_save_allowed(stage), "{stage:?}");
        }
    }

    /// W22: a checkpoint field that holds a NaN is still the same capture.
    /// Derived equality over `f32` says NaN != NaN, so the old comparison
    /// reported a capture on every step and the autosave policy rewrote the
    /// slot each fixed step; the bitwise rule keeps the same bits equal.
    #[test]
    fn a_nan_checkpoint_field_is_not_a_new_capture() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.restart_from_checkpoint(&mut level);
        mission
            .checkpoint
            .as_mut()
            .expect("the restart captured a checkpoint")
            .health = f32::NAN;
        let mut tracker = AutosaveTracker::new(&mission);

        assert_eq!(
            tracker.observe(&mission),
            None,
            "the same NaN bits must not read as a new capture"
        );
        assert_eq!(
            tracker.observe(&mission),
            None,
            "and must stay quiet on the next step"
        );

        // A real change still cues, so the rule did not blind the tracker.
        mission
            .checkpoint
            .as_mut()
            .expect("the checkpoint is still captured")
            .cash += 1;
        assert_eq!(tracker.observe(&mission), Some(AutosaveCue::Checkpoint));
    }

    /// W27-17: the first checkpoint capture writes the dedicated autosave slot
    /// exactly once, with the payload a manual F5 save would produce (the slot
    /// field aside); a mission that carries no checkpoint yet writes nothing.
    #[test]
    fn a_checkpoint_autosaves_once_with_the_manual_payload() {
        let dir = std::env::temp_dir().join(format!(
            "ferge-autosave-checkpoint-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let world = live_world(&level);
        let slot_path = ow_gameplay::save::slot_path(&dir, GameMode::Story, AUTOSAVE_SLOT);

        // Before the first checkpoint: a mission that carries none has no safe
        // point, so the step writes nothing.
        mission.checkpoint = None;
        let mut tracker = AutosaveTracker::new(&mission);
        assert_eq!(
            autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
                .expect("no I/O happens"),
            None
        );
        assert!(!slot_path.exists(), "no write before the first checkpoint");

        // The first capture goes through the mission's real restart path.
        mission.restart_from_checkpoint(&mut level);
        let (cue, path) =
            autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
                .expect("the autosave writes")
                .expect("the capture is a safe point");
        assert_eq!(cue, AutosaveCue::Checkpoint);
        assert_eq!(path, slot_path);

        // The next step sees no new capture: exactly one write per checkpoint.
        assert_eq!(
            autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
                .expect("no I/O happens"),
            None
        );

        // The file is the manual save's payload: same mission, same world,
        // same encoding; only the slot field and the wall-clock stamp differ.
        let written = SaveGame::read_slot(&dir, GameMode::Story, AUTOSAVE_SLOT)
            .expect("the autosave is a readable slot");
        let mut manual = save_from_mission(&mission, Some(&world), GameMode::Story, 1);
        manual.slot = written.slot;
        manual.saved_at_unix = written.saved_at_unix;
        manual.sanitize();
        assert_eq!(written, manual);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// W27-17: the fail screen writes nothing (the existing F5 rule), while the
    /// pass screen is a mission end and writes once, and startup is a baseline.
    #[test]
    fn the_fail_screen_never_autosaves_and_the_pass_screen_writes_once() {
        let dir = std::env::temp_dir().join(format!(
            "ferge-autosave-end-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let world = live_world(&level);
        let mut tracker = AutosaveTracker::new(&mission);

        // Startup is a baseline: the cold-open checkpoint predates the frame.
        assert_eq!(
            autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
                .expect("no I/O happens"),
            None
        );

        // The fail screen is refused by the same rule as F5.
        mission.stage = Stage::Failed;
        assert_eq!(
            autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
                .expect("no I/O happens"),
            None
        );
        assert!(ow_gameplay::save::list_slots(&dir, GameMode::Story).is_empty());

        // The pass screen is the mission end: one write, then idle.
        mission.stage = Stage::Passed;
        let cue = autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
            .expect("the autosave writes")
            .expect("the pass screen is a safe point")
            .0;
        assert_eq!(cue, AutosaveCue::MissionEnd);
        assert_eq!(
            autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
                .expect("no I/O happens"),
            None
        );
        assert_eq!(ow_gameplay::save::list_slots(&dir, GameMode::Story).len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// W27-17: the autosave slot is reserved from manual F5 writes, and an
    /// autosave leaves a manual save in another slot byte-for-byte untouched.
    #[test]
    fn the_autosave_slot_is_dedicated_and_keeps_manual_saves() {
        assert!(!manual_slot_allowed(AUTOSAVE_SLOT));
        for slot in 1..=MAX_SLOTS {
            assert_eq!(
                manual_slot_allowed(slot),
                slot != AUTOSAVE_SLOT,
                "only the autosave slot is reserved, not {slot}"
            );
        }

        let dir = std::env::temp_dir().join(format!(
            "ferge-autosave-manual-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let world = live_world(&level);
        let manual_slot = 1;
        let manual_path = ow_gameplay::save::slot_path(&dir, GameMode::Story, manual_slot);
        save_from_mission(&mission, Some(&world), GameMode::Story, manual_slot)
            .write_slot(&dir)
            .expect("the manual slot writes");
        let before = std::fs::read(&manual_path).expect("the manual save is on disk");

        // A checkpoint capture autosaves into its own slot.
        let mut tracker = AutosaveTracker::new(&mission);
        let mut checkpoint = mission.checkpoint.clone().expect("cold-open checkpoint");
        checkpoint.stage = Stage::FollowTrevor;
        mission.checkpoint = Some(checkpoint);
        mission.restart_from_checkpoint(&mut level);
        assert!(
            autosave_step(&mut tracker, &mission, &world, GameMode::Story, &dir)
                .expect("the autosave writes")
                .is_some()
        );

        assert_eq!(
            std::fs::read(&manual_path).expect("the manual save is still there"),
            before,
            "the autosave must not overwrite a manual F5 save"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn minimap_objective_follows_the_stage_target() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let teller = level.marker("teller").expect("procedural teller").pos;
        let vault = level.marker("vault").expect("procedural vault").pos;
        let crossing = level
            .marker("train_trigger")
            .expect("procedural train trigger")
            .pos;

        mission.stage = Stage::FollowTrevor;
        assert_eq!(objective_position(&mission, &level), Some(teller));
        mission.stage = Stage::PlantC4;
        assert_eq!(objective_position(&mission, &level), Some(vault));
        mission.stage = Stage::StreetShootout;
        assert_eq!(
            objective_position(&mission, &level),
            Some(mission.car.pos())
        );
        mission.stage = Stage::Getaway;
        assert_eq!(objective_position(&mission, &level), Some(crossing));

        for stage in [
            Stage::ColdOpen,
            Stage::PoliceArrival,
            Stage::TrainCrossing,
            Stage::Passed,
            Stage::Failed,
        ] {
            mission.stage = stage;
            assert_eq!(objective_position(&mission, &level), None, "{stage:?}");
        }
    }

    #[test]
    fn minimap_objective_marker_switches_between_heist_and_content() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let teller = level.marker("teller").expect("procedural teller").pos;
        let crossing = level
            .marker("train_trigger")
            .expect("procedural train trigger")
            .pos;
        let suv = level.marker("suv").expect("procedural SUV").pos;

        // The heist keeps its stage mapping and its gold objective blip.
        mission.stage = Stage::FollowTrevor;
        assert_eq!(
            objective_marker(&mission, &level),
            Some((teller, hud::MinimapLayout::BLIP_OBJECTIVE))
        );

        // A content run replaces it with the run's own marker; the chase's
        // first objective is the SUV, a vehicle marker.
        mission
            .start_mission(CHASE_MISSION_ID)
            .expect("the chase is registered");
        assert_eq!(mission.director().active_id(), Some(CHASE_MISSION_ID));
        assert_eq!(
            objective_marker(&mission, &level),
            Some((suv, hud::MinimapLayout::BLIP_POLICE))
        );
        assert_eq!(objective_position(&mission, &level), Some(suv));

        // Switching back to the heist restores the stage mapping.
        mission
            .start_mission(HEIST_MISSION_ID)
            .expect("the heist is registered");
        mission.stage = Stage::Getaway;
        assert_eq!(
            objective_marker(&mission, &level),
            Some((crossing, hud::MinimapLayout::BLIP_OBJECTIVE))
        );
    }

    #[test]
    fn minimap_anchor_follows_the_truck_while_driving() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.in_vehicle = false;
        assert_eq!(minimap_anchor(&mission), mission.player.position());
        mission.in_vehicle = true;
        assert_eq!(minimap_anchor(&mission), mission.car.pos());
    }

    #[test]
    fn minimap_blips_skip_non_finite_sources() {
        let player = Vec3::ZERO;
        let mut blips = Vec::new();
        push_blip(&mut blips, player, Vec3::new(f32::NAN, 0.0, 1.0), 1);
        push_blip(&mut blips, player, Vec3::new(1.0, 0.0, f32::INFINITY), 1);
        assert!(blips.is_empty(), "{blips:?}");

        push_blip(&mut blips, player, Vec3::new(2.0, 3.0, -4.0), 1);
        assert_eq!(blips, vec![(2.0, -4.0, 1)]);
    }

    #[test]
    fn save_directory_lives_under_the_user_data_dir() {
        let dir = save_directory();
        assert!(dir.ends_with(Path::new("Ferge").join("saves")), "{dir:?}");
    }

    #[test]
    fn a_stream_request_is_queued_for_a_far_sector() {
        // A controlled level: one collider in the near sector and one 400 m
        // away, so each sector has exactly one payload of the same cost.
        let mut level = Level::procedural();
        level.batches.clear();
        level.colliders.clear();
        level.bounds_min = Vec3::new(-500.0, -50.0, -500.0);
        level.bounds_max = Vec3::new(500.0, 50.0, 500.0);
        let near_pos = Vec3::new(50.0, 1.0, 50.0);
        let far_pos = Vec3::new(450.0, 1.0, 50.0);
        level
            .colliders
            .push(crate::level::BoxCollider::solid(near_pos, Vec3::splat(1.0)));
        level
            .colliders
            .push(crate::level::BoxCollider::solid(far_pos, Vec3::splat(1.0)));

        let mut stream = tight_stream(&level);
        let near = stream.sector_of(near_pos);
        let far = stream.sector_of(far_pos);
        assert_ne!(near, far, "the fixture needs two distinct sectors");
        // Room for one sector: moving unloads the old one instead of keeping
        // both resident.
        let cost = stream
            .chunk(near)
            .expect("the near sector is registered")
            .memory_size_bytes;
        stream.set_memory_budget(cost);

        let mut queue = StreamQueue::default();
        let mut camera = CameraRig {
            pos: near_pos,
            ..CameraRig::default()
        };
        drive_world_stream(&mut stream, &mut queue, &camera, Vec3::ZERO, 1);
        assert!(
            queue
                .pending()
                .iter()
                .any(|r| matches!(r, StreamRequest::Load { id, .. } if *id == near)),
            "the camera sector must be requested: {:?}",
            queue.pending()
        );
        assert!(stream.is_resident(near), "the camera sector must stay resident");
        assert!(
            !stream.is_resident(far),
            "the budget keeps the far sector out of residency"
        );

        // Move the camera across the level: the far sector is requested and
        // the near one is given back. The queue is what the renderer and the
        // collision world will consume once they adopt the stream. The near
        // Load was never applied, so its Unload folds into it (one entry for
        // the sector, latest state) instead of queueing a second one.
        camera.pos = far_pos;
        drive_world_stream(&mut stream, &mut queue, &camera, Vec3::ZERO, 2);
        let fresh = queue.pending();
        assert!(
            fresh
                .iter()
                .any(|r| matches!(r, StreamRequest::Load { id, .. } if *id == far)),
            "moving to a far sector must queue its load: {fresh:?}"
        );
        assert!(
            fresh
                .iter()
                .any(|r| matches!(r, StreamRequest::Unload { id } if *id == near)),
            "the sector left behind must be given back: {fresh:?}"
        );
        assert_eq!(
            fresh
                .iter()
                .filter(|r| request_sector(**r) == near)
                .count(),
            1,
            "one sector keeps one pending intent: {fresh:?}"
        );
        assert_eq!(queue.coalesced, 1);
        assert_stream_counters_account(&queue);
    }

    /// Every counter an entry can end in, asserted as one sum: each queued
    /// request is applied, answered as a no-op, coalesced into another, dropped
    /// by the overflow policy, discarded by a level swap, or still pending.
    fn assert_stream_counters_account(queue: &StreamQueue) {
        assert_eq!(
            queue.total,
            queue.applied
                + queue.no_ops
                + queue.coalesced
                + queue.dropped
                + queue.discarded
                + queue.pending().len() as u64,
            "the stream counters must account for every request"
        );
    }

    #[test]
    fn the_stream_queue_coalesces_one_sectors_requests_to_their_latest_state() {
        let mut queue = StreamQueue::default();
        let sector = SectorId::new(0, 0);
        queue.push(StreamRequest::Load {
            id: sector,
            lod: ChunkLod::Low,
        });
        queue.push(StreamRequest::SetLod {
            id: sector,
            lod: ChunkLod::High,
        });
        assert_eq!(
            queue.pending(),
            [StreamRequest::Load {
                id: sector,
                lod: ChunkLod::High
            }],
            "a LOD change on a pending load keeps the load at the new tier"
        );
        assert_eq!((queue.total, queue.coalesced), (2, 1));

        // A load and an unload of the same sector keep the later state; the
        // unload is a typed no-op if the sector was never resident.
        queue.push(StreamRequest::Unload { id: sector });
        assert_eq!(queue.pending(), [StreamRequest::Unload { id: sector }]);
        assert_eq!((queue.total, queue.coalesced), (3, 2));
        assert_stream_counters_account(&queue);
    }

    #[test]
    fn the_stream_queue_never_drops_an_unload_of_a_resident_sector() {
        let mut queue = StreamQueue::default();
        let home = SectorId::new(0, 0);
        queue.push(StreamRequest::Load {
            id: home,
            lod: ChunkLod::High,
        });
        apply_stream_queue(&mut queue, |_| vec![StreamApply::Loaded { batches: 1 }]);
        assert!(queue.resident.contains(&home), "the mirror holds the sector");

        // Fill the backlog with unloads that cannot change the mirror.
        for x in 0..StreamQueue::CAPACITY as i32 {
            queue.push(StreamRequest::Unload {
                id: SectorId::new(x + 1, 0),
            });
        }
        assert_eq!(queue.pending().len(), StreamQueue::CAPACITY);

        // Losing this one would leak the resident sector forever.
        queue.push(StreamRequest::Unload { id: home });
        assert!(
            queue.pending().contains(&StreamRequest::Unload { id: home }),
            "a resident unload must survive a full backlog"
        );
        assert_eq!(queue.dropped, 1, "a no-op unload made room instead");
        assert_stream_counters_account(&queue);

        // It is really applied: the sector leaves the mirror exactly once.
        apply_stream_queue(&mut queue, |requests| {
            requests
                .iter()
                .map(|request| match request {
                    StreamRequest::Unload { id } if *id == home => {
                        StreamApply::Unloaded { batches: 1 }
                    }
                    StreamRequest::Unload { .. } => StreamApply::UnknownSector,
                    _ => StreamApply::LodUnchanged,
                })
                .collect()
        });
        assert!(!queue.resident.contains(&home));
        assert_stream_counters_account(&queue);
    }

    #[test]
    fn the_stream_queue_drops_the_newest_request_when_nothing_can_be_evicted() {
        let mut queue = StreamQueue::default();
        for x in 0..StreamQueue::CAPACITY as i32 {
            queue.push(StreamRequest::Load {
                id: SectorId::new(x, 0),
                lod: ChunkLod::High,
            });
        }
        let newest = SectorId::new(999, 0);
        queue.push(StreamRequest::Load {
            id: newest,
            lod: ChunkLod::High,
        });
        assert_eq!(queue.dropped, 1, "the newest request is the one refused");
        assert!(
            !queue
                .pending()
                .iter()
                .any(|r| request_sector(*r) == newest),
            "a dropped request must not be queued"
        );
        assert_stream_counters_account(&queue);
    }

    /// An empty queue must not reach the renderer at all: no request, no
    /// allocation, no state touched.
    #[test]
    fn an_empty_stream_queue_is_a_no_op() {
        let mut queue = StreamQueue::default();
        let mut calls = 0;
        apply_stream_queue(&mut queue, |_| {
            calls += 1;
            Vec::new()
        });
        assert_eq!(calls, 0, "an empty queue must not call the applier");
        assert_eq!((queue.applied, queue.no_ops), (0, 0));
        assert!(queue.pending().is_empty());
    }

    /// A level swap discards requests planned against the old batch list: the
    /// renderer is reset by the same `LevelDirty`, so replaying them could
    /// mark a sector resident with no batches and make its later real Load a
    /// no-op.
    #[test]
    fn a_level_swap_discards_pending_stream_requests() {
        let mut queue = StreamQueue::default();
        let applied = SectorId::new(0, 0);
        queue.push(StreamRequest::Load {
            id: applied,
            lod: ChunkLod::High,
        });
        apply_stream_queue(&mut queue, |_| vec![StreamApply::Loaded { batches: 1 }]);
        assert!(queue.resident.contains(&applied));

        let a = SectorId::new(1, 0);
        let b = SectorId::new(2, 0);
        queue.push(StreamRequest::Load {
            id: a,
            lod: ChunkLod::High,
        });
        queue.push(StreamRequest::Unload { id: b });
        queue.discard_pending();
        assert!(queue.pending().is_empty());
        assert_eq!(queue.discarded, 2);
        assert!(
            queue.resident.is_empty(),
            "the mirror was reset by the level swap"
        );
        // The lifetime counter still records what the stream decided.
        assert_eq!(queue.total, 3);
        assert_stream_counters_account(&queue);
    }

    /// One static quad batch centred at `at`, small enough to live in one
    /// 100 m sector.
    fn static_quad(name: &str, at: Vec3) -> StaticBatch {
        let mut mesh = MeshBuf::new();
        mesh.quad(
            at + Vec3::new(-1.0, 0.0, -1.0),
            at + Vec3::new(1.0, 0.0, -1.0),
            at + Vec3::new(1.0, 0.0, 1.0),
            at + Vec3::new(-1.0, 0.0, 1.0),
            Vec3::UP,
            Vec4::ONE,
        );
        StaticBatch {
            name: name.to_string(),
            texture: TextureSlot::Bank,
            mesh,
            metallic: 0.0,
            roughness: 1.0,
            env_mode: 0,
        }
    }

    /// A stream whose only desired sector is the one containing the camera,
    /// so a camera move produces exactly one Unload followed by one Load.
    fn tight_stream(level: &Level) -> WorldStream {
        let mut stream = WorldStream::new(
            StreamingConfig {
                sector_size: 100.0,
                high_lod_radius: 80.0,
                medium_lod_radius: 80.0,
                low_lod_radius: 80.0,
                max_streaming_radius: 80.0,
                velocity_anticipation_seconds: 0.0,
            },
            StreamingBudget {
                max_memory_bytes: usize::MAX,
                current_memory_bytes: 0,
                max_loading_per_frame: 4,
            },
        );
        stream.register_level(level);
        stream
    }

    /// Headless stand-in for the renderer's static-batch mirror.
    ///
    /// The real mirror (`StreamedLevel<MeshBatch>`) is private to `render.rs`
    /// and only reachable through a GL-backed `Renderer`, which cannot be built
    /// without a window; its own tests pin buffer lifecycle and draw runs
    /// there. This one consumes the same typed requests and keeps the same two
    /// invariants observable at the app level: one owned buffer per referenced
    /// batch while any resident sector holds it (deleted exactly once on the
    /// last release), and the draw run rebuilt from the resident set only.
    #[derive(Default)]
    struct CountedBatches {
        /// Sector -> (tier, deduplicated handles captured at load).
        sectors: BTreeMap<SectorId, (ChunkLod, Vec<u32>)>,
        /// Resident sectors per batch.
        refs: Vec<u32>,
        /// Live buffer id per batch, `None` exactly while `refs == 0`.
        buffers: Vec<Option<u32>>,
        next_buffer: u32,
        created: Vec<u32>,
        deleted: Vec<u32>,
        /// The streamer's sector -> batch plan, as `SectorBatches` reports it.
        plan: BTreeMap<SectorId, Vec<u32>>,
        /// Resident batches, sorted: the draw selection a group would use.
        draw_run: Vec<u32>,
    }

    impl CountedBatches {
        fn new(
            plan: impl IntoIterator<Item = (SectorId, Vec<u32>)>,
            batch_count: usize,
        ) -> Self {
            Self {
                refs: vec![0; batch_count],
                buffers: vec![None; batch_count],
                plan: plan.into_iter().collect(),
                ..Self::default()
            }
        }

        fn apply(&mut self, requests: &[StreamRequest]) -> Vec<StreamApply> {
            requests.iter().copied().map(|r| self.apply_one(r)).collect()
        }

        fn apply_one(&mut self, request: StreamRequest) -> StreamApply {
            match request {
                StreamRequest::Load { id, lod } => self.load(id, lod),
                StreamRequest::Unload { id } => self.unload(id),
                StreamRequest::SetLod { id, lod } => self.set_lod(id, lod),
            }
        }

        fn load(&mut self, id: SectorId, lod: ChunkLod) -> StreamApply {
            if self.sectors.contains_key(&id) {
                return StreamApply::AlreadyResident;
            }
            let mut handles = self.plan.get(&id).cloned().unwrap_or_default();
            handles.sort_unstable();
            handles.dedup();
            let mut uploaded = 0;
            for handle in &handles {
                let index = *handle as usize;
                let Some(slot_refs) = self.refs.get_mut(index) else {
                    continue;
                };
                if *slot_refs == 0 {
                    let buffer = self.next_buffer;
                    self.next_buffer += 1;
                    self.created.push(buffer);
                    self.buffers[index] = Some(buffer);
                    uploaded += 1;
                }
                *slot_refs += 1;
            }
            self.sectors.insert(id, (lod, handles));
            self.rebuild_draw_run();
            StreamApply::Loaded { batches: uploaded }
        }

        fn unload(&mut self, id: SectorId) -> StreamApply {
            let Some((_, handles)) = self.sectors.remove(&id) else {
                return StreamApply::UnknownSector;
            };
            let mut released = 0;
            for handle in handles {
                let index = handle as usize;
                let Some(slot_refs) = self.refs.get_mut(index) else {
                    continue;
                };
                if *slot_refs == 0 {
                    continue;
                }
                *slot_refs -= 1;
                if *slot_refs == 0 {
                    if let Some(buffer) = self.buffers[index].take() {
                        self.deleted.push(buffer);
                        released += 1;
                    }
                }
            }
            self.rebuild_draw_run();
            StreamApply::Unloaded { batches: released }
        }

        fn set_lod(&mut self, id: SectorId, lod: ChunkLod) -> StreamApply {
            let Some((current, _)) = self.sectors.get_mut(&id) else {
                return StreamApply::UnknownSector;
            };
            if *current == lod {
                return StreamApply::LodUnchanged;
            }
            let from = *current;
            *current = lod;
            StreamApply::LodChanged { from, to: lod }
        }

        fn rebuild_draw_run(&mut self) {
            self.draw_run.clear();
            for (_, handles) in self.sectors.values() {
                self.draw_run.extend_from_slice(handles);
            }
            self.draw_run.sort_unstable();
            self.draw_run.dedup();
        }

        fn live_buffers(&self) -> usize {
            self.buffers.iter().filter(|buffer| buffer.is_some()).count()
        }
    }

    /// The app's stream drain, end to end over a real [`WorldStream`]: a
    /// far-sector unload removes the left-behind sector's draw run and its GL
    /// buffer exactly once, a Load restores it, a repeated Unload is a typed
    /// no-op and an empty queue is a no-op.
    #[test]
    fn a_far_sector_unload_removes_its_draw_run_and_buffers_exactly_once() {
        let mut level = Level::procedural();
        level.batches.clear();
        level.colliders.clear();
        level.bounds_min = Vec3::new(-500.0, -50.0, -500.0);
        level.bounds_max = Vec3::new(500.0, 50.0, 500.0);
        let near_pos = Vec3::new(50.0, 0.0, 50.0);
        let far_pos = Vec3::new(450.0, 0.0, 50.0);
        level.batches.push(static_quad("near", near_pos));
        level.batches.push(static_quad("far", far_pos));

        let mut stream = tight_stream(&level);
        let near = stream.sector_of(near_pos);
        let far = stream.sector_of(far_pos);
        assert_ne!(near, far, "the fixture needs two distinct sectors");
        // Room for exactly one sector: moving evicts the old one.
        let cost = stream
            .chunk(near)
            .expect("near sector")
            .memory_size_bytes
            .max(stream.chunk(far).expect("far sector").memory_size_bytes);
        stream.set_memory_budget(cost);

        let near_batches = stream.sector_batches(near);
        let far_batches = stream.sector_batches(far);
        assert_eq!(near_batches, vec![0], "near sector owns its batch");
        assert_eq!(far_batches, vec![1], "far sector owns its batch");
        let mut backend = CountedBatches::new(
            [(near, near_batches), (far, far_batches)],
            2,
        );
        let mut queue = StreamQueue::default();
        let mut camera = CameraRig {
            pos: near_pos,
            ..CameraRig::default()
        };

        // First step: the camera sector loads and draws.
        drive_world_stream(&mut stream, &mut queue, &camera, Vec3::ZERO, 1);
        apply_stream_queue(&mut queue, |requests| backend.apply(requests));
        assert_eq!(backend.draw_run, vec![0]);
        assert_eq!(backend.created, vec![0]);
        assert_eq!(backend.live_buffers(), 1);
        assert_eq!((queue.applied, queue.no_ops), (1, 0));
        assert!(queue.pending().is_empty(), "the drain empties the queue");

        // Moving 400 m away unloads the sector left behind and loads the far
        // one. The unload deletes the near buffer exactly once.
        camera.pos = far_pos;
        drive_world_stream(&mut stream, &mut queue, &camera, Vec3::ZERO, 2);
        apply_stream_queue(&mut queue, |requests| backend.apply(requests));
        assert_eq!(backend.draw_run, vec![1], "only the far sector draws");
        assert_eq!(backend.created, vec![0, 1]);
        assert_eq!(backend.deleted, vec![0], "the near buffer is deleted once");
        assert_eq!(backend.live_buffers(), 1);
        assert_eq!((queue.applied, queue.no_ops), (3, 0));

        // A stale Unload (the sector is already gone) is a typed no-op: it
        // must not delete anything a second time.
        queue.push(StreamRequest::Unload { id: near });
        apply_stream_queue(&mut queue, |requests| backend.apply(requests));
        assert_eq!(queue.no_ops, 1, "the stale unload is counted, not a panic");
        assert_eq!(backend.deleted, vec![0]);
        assert_eq!(backend.live_buffers(), 1);

        // A Load puts the sector back: its draw run returns and it owns a
        // fresh buffer.
        stream.set_memory_budget(usize::MAX);
        camera.pos = near_pos;
        drive_world_stream(&mut stream, &mut queue, &camera, Vec3::ZERO, 3);
        apply_stream_queue(&mut queue, |requests| backend.apply(requests));
        assert_eq!(backend.draw_run, vec![0]);
        assert_eq!(backend.created, vec![0, 1, 2]);
        assert_eq!(backend.deleted, vec![0, 1]);
        assert_eq!(backend.live_buffers(), 1);
        assert!(backend.buffers[0].is_some(), "the near batch is resident again");

        // Every buffer ever created was deleted at most once, and nothing
        // still live was already deleted.
        let mut deleted = backend.deleted.clone();
        deleted.sort_unstable();
        deleted.dedup();
        assert_eq!(deleted.len(), backend.deleted.len(), "a buffer was deleted twice");
        for buffer in backend.buffers.iter().flatten() {
            assert!(
                !backend.deleted.contains(buffer),
                "batch owns a buffer that was already deleted"
            );
        }

        // Every request the stream produced was delivered exactly once:
        // applied, answered as a no-op, or still pending (nothing was lost or
        // replayed).
        assert_eq!(
            queue.total,
            queue.applied
                + queue.no_ops
                + queue.coalesced
                + queue.dropped
                + queue.discarded
                + queue.pending().len() as u64,
        );

        // An empty queue after all that touches nothing.
        let created = backend.created.len();
        apply_stream_queue(&mut queue, |requests| backend.apply(requests));
        assert_eq!(backend.created.len(), created);
    }

    /// The order the app loop runs its modules in is the documented one. A
    /// reorder of [`SystemId::ORDER`] fails here before it can silently
    /// reorder a frame.
    #[test]
    fn the_system_order_is_the_documented_one() {
        let names: Vec<&str> = SystemId::ORDER.iter().map(|system| system.name()).collect();
        assert_eq!(
            names,
            [
                "stream",
                "ambient",
                "navigator",
                "actors",
                "wanted",
                "mission",
                "audio",
                "hud",
                "render",
                "netplay",
            ]
        );
        assert_eq!(SystemId::ORDER.len(), SystemId::COUNT);
    }

    /// Every module flag defaults on, and turning one off removes exactly that
    /// module while keeping the rest in the fixed order.
    #[test]
    fn every_module_flag_defaults_on_and_filters_without_reordering() {
        let all = SystemFlags::default();
        assert_eq!(all, SystemFlags::all());
        for system in SystemId::ORDER {
            assert!(all.enabled(system), "{system:?} must be on by default");
        }

        for off in SystemId::ORDER {
            let flags = all.with(off, false);
            assert!(!flags.enabled(off));
            let expected: Vec<SystemId> = SystemId::ORDER
                .into_iter()
                .filter(|system| *system != off)
                .collect();
            assert_eq!(flags.schedule(), expected, "{off:?} off");

            // Every remaining pair is still in the documented order.
            let schedule = flags.schedule();
            for pair in schedule.windows(2) {
                let first = SystemId::ORDER.iter().position(|s| *s == pair[0]);
                let second = SystemId::ORDER.iter().position(|s| *s == pair[1]);
                assert!(first < second, "{pair:?} is out of order");
            }
        }

        assert!(SystemFlags::none().schedule().is_empty());
    }

    /// The runner really visits the scheduled modules once each, in order -
    /// not just the list the schedule returns.
    #[test]
    fn the_schedule_runner_visits_exactly_the_scheduled_systems() {
        let mut visited = Vec::new();
        run_schedule(SystemFlags::all(), |system| visited.push(system));
        assert_eq!(visited, SystemId::ORDER);

        let flags = SystemFlags::all()
            .with(SystemId::Ambient, false)
            .with(SystemId::Render, false);
        visited.clear();
        run_schedule(flags, |system| visited.push(system));
        assert!(!visited.contains(&SystemId::Ambient));
        assert!(!visited.contains(&SystemId::Render));
        assert_eq!(visited.len(), SystemId::COUNT - 2);
        assert_eq!(
            visited,
            SystemId::ORDER
                .into_iter()
                .filter(|s| !matches!(s, SystemId::Ambient | SystemId::Render))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn system_names_round_trip_and_unknown_names_are_rejected() {
        for system in SystemId::ORDER {
            assert_eq!(SystemId::from_name(system.name()), Some(system));
            assert_eq!(
                SystemId::from_name(&system.name().to_ascii_uppercase()),
                Some(system),
                "names are matched case-insensitively"
            );
        }
        assert_eq!(SystemId::from_name("bogus"), None);
        assert_eq!(SystemId::from_name(""), None);
    }

    /// Only the HUD feed and netplay keep running behind the pause menu; the
    /// rest of the simulation freezes.
    #[test]
    fn only_hud_and_netplay_run_while_paused() {
        for system in SystemId::ORDER {
            assert_eq!(
                runs_while_paused(system),
                matches!(system, SystemId::Hud | SystemId::Netplay),
                "{system:?}"
            );
        }
    }

    /// The audio director's music state follows the stage: combat for the
    /// police response, chase for the getaway/finale and the end screens.
    #[test]
    fn music_director_follows_the_mission_stage() {
        use crate::audio::MusicState;
        for stage in [
            Stage::ColdOpen,
            Stage::FollowTrevor,
            Stage::HostageControl,
            Stage::PlantC4,
            Stage::BlowVault,
            Stage::CollectCash,
        ] {
            assert_eq!(music_state_for(stage), MusicState::Explore, "{stage:?}");
        }
        for stage in [Stage::PoliceArrival, Stage::StreetShootout] {
            assert_eq!(music_state_for(stage), MusicState::Combat, "{stage:?}");
        }
        for stage in [Stage::Getaway, Stage::TrainCrossing] {
            assert_eq!(music_state_for(stage), MusicState::Chase, "{stage:?}");
        }
        assert_eq!(music_state_for(Stage::Passed), MusicState::Pass);
        assert_eq!(music_state_for(Stage::Failed), MusicState::Fail);
    }

    /// Every stage in mission order pushes exactly one music state per real
    /// change: the director is told Explore, Combat, Chase, Pass and Fail
    /// once each, not once per stage that holds them.
    #[test]
    fn a_stage_transition_pushes_the_music_state_exactly_once() {
        let mut audio = Audio::new(Path::new("__missing_audio_assets__"), false);
        let mut sync = DirectorSync::default();
        let stages = [
            Stage::ColdOpen,
            Stage::FollowTrevor,
            Stage::HostageControl,
            Stage::PlantC4,
            Stage::BlowVault,
            Stage::CollectCash,
            Stage::PoliceArrival,
            Stage::StreetShootout,
            Stage::Getaway,
            Stage::TrainCrossing,
            Stage::Passed,
            Stage::Failed,
        ];
        let mut pushed = Vec::new();
        for stage in stages {
            if let Some(step) = sync.apply(&mut audio, director_target(stage, 0.0)) {
                pushed.extend(step.music);
            }
            assert_eq!(audio.music_state(), music_state_for(stage), "{stage:?}");
        }
        assert_eq!(
            pushed,
            vec![
                MusicState::Explore,
                MusicState::Combat,
                MusicState::Chase,
                MusicState::Pass,
                MusicState::Fail,
            ],
            "each music state is pushed on entry only"
        );
        // Holding the final stage changes nothing.
        assert!(sync
            .apply(&mut audio, director_target(Stage::Failed, 0.0))
            .is_none());
    }

    /// The bank reverb zone is the ambient authority: entering selects the
    /// interior bed once, leaving returns to the street.
    #[test]
    fn the_bank_interior_switches_the_ambient_bed_both_ways() {
        let mut audio = Audio::new(Path::new("__missing_audio_assets__"), false);
        let mut sync = DirectorSync::default();

        audio.set_listener(Vec3::new(0.0, 1.0, -30.0), Vec3::FORWARD);
        let target = director_target(Stage::ColdOpen, audio.interior_blend());
        assert!(sync.apply(&mut audio, target).is_some());
        assert_eq!(audio.ambient(), Some(Ambient::Street), "the street is outside");

        // Enter the bank: the blend crosses into the interior bed.
        audio.set_listener(
            Vec3::new(0.0, crate::level::CEILING_Y * 0.5, 20.0),
            Vec3::FORWARD,
        );
        let target = director_target(Stage::ColdOpen, audio.interior_blend());
        let step = sync.apply(&mut audio, target).expect("entering changes the bed");
        assert_eq!(step.ambient, Some(Ambient::Interior));
        assert_eq!(step.music, None, "the stage did not change");
        assert_eq!(step.stinger, None, "an ambient switch is not a stinger");
        assert_eq!(audio.ambient(), Some(Ambient::Interior));
        // Standing inside does not re-push the bed every step.
        let target = director_target(Stage::ColdOpen, audio.interior_blend());
        assert!(sync.apply(&mut audio, target).is_none());

        // Leave again: the interior selection is cleared back to the street.
        audio.set_listener(Vec3::new(0.0, 1.0, -30.0), Vec3::FORWARD);
        let target = director_target(Stage::ColdOpen, audio.interior_blend());
        let step = sync.apply(&mut audio, target).expect("leaving changes the bed");
        assert_eq!(step.ambient, Some(Ambient::Street));
        assert_eq!(audio.ambient(), Some(Ambient::Street));
    }

    /// Entering each accented music state plays its stinger once; a stage that
    /// stays in the same state fires nothing.
    #[test]
    fn each_combat_chase_pass_fail_entry_fires_its_stinger_once() {
        let mut audio = Audio::new(Path::new("__missing_audio_assets__"), true);
        let mut sync = DirectorSync::default();

        let step = sync
            .apply(&mut audio, director_target(Stage::ColdOpen, 0.0))
            .expect("the first push");
        assert_eq!(step.stinger, None, "explore has no accent");

        let mut stingers = Vec::new();
        for stage in [
            Stage::PoliceArrival,
            Stage::StreetShootout,
            Stage::Getaway,
            Stage::Passed,
            Stage::Failed,
        ] {
            if let Some(step) = sync.apply(&mut audio, director_target(stage, 0.0)) {
                stingers.extend(step.stinger);
            }
        }
        assert_eq!(
            stingers,
            vec![
                Stinger::Combat,
                Stinger::Chase,
                Stinger::Pass,
                Stinger::Fail,
            ],
            "one stinger per state entry, none for a held state"
        );
        assert!(sync
            .apply(&mut audio, director_target(Stage::Failed, 0.0))
            .is_none());
    }

    /// A spoken line owns the HUD subtitle for its lifetime. The lifetime is
    /// the director's (mixed-audio frames), so the Hide lands while the world
    /// clock is frozen - the drain runs from the HUD system, which keeps
    /// stepping behind the pause menu.
    #[test]
    fn a_dialogue_subtitle_shows_and_hides_while_the_world_is_paused() {
        assert!(
            runs_while_paused(SystemId::Hud),
            "the subtitle drain must live in a system that runs while paused"
        );
        let mut audio = Audio::new(Path::new("__missing_audio_assets__"), true);
        let mut subtitle = hud::Subtitle::default();
        audio.start_dialogue(
            crate::audio::DialogueLine::new("Get in the car.")
                .with_speaker("BRAD")
                .with_seconds(0.5),
        );
        drain_subtitles(&mut audio, &mut subtitle);
        assert_eq!(subtitle.text(), Some("BRAD: Get in the car."));

        // Only the mixer pull advances: no world clock is stepped here. A
        // 48 kHz stereo mix of 480 frames per call ends the 0.5 s line after
        // exactly 50 pulls.
        let mut buffer = vec![0.0f32; 480 * 2];
        let mut pulls = 0;
        while subtitle.text().is_some() {
            assert!(pulls < 200, "the line never hid");
            audio.mix(&mut buffer);
            drain_subtitles(&mut audio, &mut subtitle);
            pulls += 1;
        }
        assert_eq!(pulls, 50, "the hide follows the line's own lifetime");
    }

    /// With no music on disk the director still accepts every state and bed:
    /// the missing track fades to silence instead of panicking.
    #[test]
    fn a_missing_music_track_does_not_panic_and_stays_silent() {
        let mut audio = Audio::new(Path::new("__missing_audio_assets__"), true);
        load_director_tracks(&mut audio);
        let mut buffer = vec![0.0f32; 480 * 2];
        for state in MusicState::ALL {
            audio.set_music_state(state);
            assert_eq!(audio.music_state(), state);
            audio.mix(&mut buffer);
            assert!(
                buffer.iter().all(|sample| *sample == 0.0),
                "{} has no track, so it is silent",
                state.name()
            );
        }
        for ambient in Ambient::ALL {
            audio.set_ambient(ambient);
            assert_eq!(audio.ambient(), Some(ambient));
            audio.mix(&mut buffer);
            assert!(buffer.iter().all(|sample| *sample == 0.0));
        }
    }

    /// A file that exists but is not a WAV is rejected by the loader, not by a
    /// panic on the audio path.
    #[test]
    fn a_corrupt_music_track_is_rejected_without_panicking() {
        let dir = std::env::temp_dir().join(format!("ferge-director-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(music_bed_path(&dir, MusicState::Explore), b"not a wav").unwrap();

        let mut audio = Audio::new(&dir, true);
        load_director_tracks(&mut audio);
        audio.set_music_state(MusicState::Explore);
        let mut buffer = vec![0.0f32; 480 * 2];
        audio.mix(&mut buffer);
        assert!(buffer.iter().all(|sample| *sample == 0.0));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The app-level driver over the authenticated transport completes the real
    /// handshake and replicates the host's world to the join.
    #[test]
    fn the_authenticated_netplay_driver_replicates_the_host_world() {
        let (mut host, mut join) = NetplayDriver::pair_authenticated(30.0, 8).expect("pair");
        let dt = FIXED_DT as f64;
        let entity = NetplayEntity::new(1, Vec3::new(4.0, 1.0, -2.0), Vec3::ZERO, 0.0);

        for _ in 0..4000 {
            host.step(dt, Some(entity)).expect("host step");
            join.step(dt, None).expect("join step");
            if join.session().is_connected() && !join.remote_world().is_empty() {
                break;
            }
        }

        assert!(
            join.session().is_connected(),
            "the authenticated handshake never completed"
        );
        assert_eq!(join.remote_world(), std::slice::from_ref(&entity));
    }

    // -- World integration -------------------------------------------------

    /// An empty level built from the public fields, for fixtures that only
    /// need the geometry they push themselves.
    fn empty_test_level() -> Level {
        Level {
            source: crate::level::LevelSource::Procedural,
            batches: Vec::new(),
            colliders: Vec::new(),
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            terrain: None,
            terrain_revision: 0,
        }
    }

    /// One stream update, pushed through the app's chunked drain.
    fn drive_and_apply(
        stream: &mut WorldStream,
        queue: &mut StreamQueue,
        backend: &mut CountedBatches,
        camera: &CameraRig,
        frame: u64,
    ) {
        stream.update_from_camera(camera, Vec3::ZERO, frame);
        push_stream_requests(queue, stream.drain_requests(), |requests| {
            backend.apply(requests)
        });
    }

    #[test]
    fn free_roam_starts_with_the_live_wanted_and_ambient_systems() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, free_roam_config(SystemFlags::all()));
        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert!(world.wanted().is_some(), "the wanted authority is live");
        assert!(world.ambient().is_some(), "ambient life is live");
        assert_eq!(world.commit_crime(Crime::Gunfire), Ok(1));

        // Each flag removes exactly its module.
        let no_ambient = FreeRoam::new(
            &level,
            free_roam_config(SystemFlags::all().with(SystemId::Ambient, false)),
        );
        assert!(no_ambient.wanted().is_some());
        assert!(no_ambient.ambient().is_none());
        let no_wanted = FreeRoam::new(
            &level,
            free_roam_config(SystemFlags::all().with(SystemId::Wanted, false)),
        );
        assert!(no_wanted.wanted().is_none());
        assert!(no_wanted.ambient().is_some());

        // One world tick, at the first enabled owner in the fixed order.
        assert_eq!(world_tick_owner(SystemFlags::all()), Some(SystemId::Ambient));
        assert_eq!(
            world_tick_owner(SystemFlags::all().with(SystemId::Ambient, false)),
            Some(SystemId::Wanted)
        );
        assert_eq!(
            world_tick_owner(
                SystemFlags::all()
                    .with(SystemId::Ambient, false)
                    .with(SystemId::Wanted, false)
            ),
            None
        );
    }

    // -- Free-roam police response ----------------------------------------

    /// Short police timers, so a response test stays fast.
    fn response_rules() -> crate::wanted::WantedRules {
        crate::wanted::WantedRules {
            evasion_delay: 2.0,
            escape_delay: 1.0,
            decay_per_second: 0.1,
            wave_interval: 0.5,
            ..crate::wanted::WantedRules::default()
        }
    }

    fn response_world(level: &Level) -> FreeRoam {
        FreeRoam::new(
            level,
            FreeRoamConfig {
                ambient: false,
                wanted_rules: response_rules(),
                ..FreeRoamConfig::default()
            },
        )
    }

    /// One frame of world plus host, exactly like `App::step_world` wires them.
    fn step_response(
        world: &mut FreeRoam,
        host: &mut FreeRoamPolice,
        level: &Level,
        nav: &mut Navigator,
        player: Vec3,
        hidden: bool,
    ) {
        world.update(FIXED_DT, player, Vec3::FORWARD, hidden);
        let player = world.player_position();
        host.tick(
            world.wanted_mut().expect("wanted is live"),
            level,
            nav,
            player,
            FIXED_DT,
        );
    }

    fn response_bits(v: Vec3) -> [u32; 3] {
        [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
    }

    /// What a response session is compared on: slots, markers and poses.
    #[derive(Debug, PartialEq)]
    struct ResponseDigest {
        cops: Vec<(u32, u32, usize, [u32; 3])>,
        cruisers: Vec<(u32, u32, usize, [u32; 3])>,
    }

    fn response_digest(host: &FreeRoamPolice) -> ResponseDigest {
        ResponseDigest {
            cops: host
                .cops()
                .iter()
                .map(|cop| {
                    (
                        cop.slot.wave,
                        cop.slot.slot,
                        cop.marker,
                        response_bits(cop.agent.position),
                    )
                })
                .collect(),
            cruisers: host
                .cruisers()
                .iter()
                .map(|cruiser| {
                    (
                        cruiser.slot.wave,
                        cruiser.slot.slot,
                        cruiser.marker,
                        response_bits(cruiser.car.pos()),
                    )
                })
                .collect(),
        }
    }

    /// One crime, one pursuit, one escape; the busiest roster is the digest.
    fn response_session() -> ResponseDigest {
        let level = Level::procedural();
        let mut world = response_world(&level);
        let mut nav = Navigator::new(&level, NavBakeConfig::default());
        let mut host = FreeRoamPolice::new();
        let player = Vec3::ZERO;
        step_response(&mut world, &mut host, &level, &mut nav, player, false);
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        for _ in 0..90 {
            step_response(&mut world, &mut host, &level, &mut nav, player, false);
        }
        let digest = response_digest(&host);
        let away = Vec3::new(0.0, 0.0, -200.0);
        for _ in 0..300 {
            step_response(&mut world, &mut host, &level, &mut nav, away, true);
            if world.wanted().expect("wanted is live").level() == 0 {
                break;
            }
        }
        assert!(host.is_empty(), "escaping must despawn every unit");
        digest
    }

    #[test]
    fn free_roam_crime_spawns_police_and_escaping_despawns_it() {
        let level = Level::procedural();
        let cop_markers = response_markers(&level, UnitKind::FootCop).count();
        let car_markers = response_markers(&level, UnitKind::Cruiser).count();
        assert!(
            cop_markers > 0 && car_markers > 0,
            "the fixture must stage police"
        );

        let mut world = response_world(&level);
        let mut nav = Navigator::new(&level, NavBakeConfig::default());
        let mut host = FreeRoamPolice::new();
        let player = Vec3::ZERO;
        step_response(&mut world, &mut host, &level, &mut nav, player, false);
        assert!(host.is_empty(), "a calm world has no response");
        world.commit_crime(Crime::Gunfire).expect("wanted is live");

        // The first wave materialises within a couple of pursuit ticks.
        for _ in 0..30 {
            step_response(&mut world, &mut host, &level, &mut nav, player, false);
        }
        assert!(!host.cops().is_empty(), "the wave spawned no foot cop");
        assert!(!host.cruisers().is_empty(), "the wave spawned no cruiser");
        assert!(host.cops().len() <= cop_markers);
        assert!(host.cruisers().len() <= car_markers);
        let mut slots: Vec<(u32, u32, u8)> = host
            .cops()
            .iter()
            .map(|cop| (cop.slot.wave, cop.slot.slot, 1))
            .chain(
                host.cruisers()
                    .iter()
                    .map(|cruiser| (cruiser.slot.wave, cruiser.slot.slot, 0)),
            )
            .collect();
        let count = slots.len();
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), count, "a slot materialised twice");
        for cop in host.cops() {
            assert!(vec3_finite(cop.agent.position), "cop pose is hostile");
        }

        // Escape despawns every unit and releases their markers.
        let away = Vec3::new(0.0, 0.0, -200.0);
        for _ in 0..300 {
            step_response(&mut world, &mut host, &level, &mut nav, away, true);
            if world.wanted().expect("wanted is live").level() == 0 {
                break;
            }
        }
        assert_eq!(world.wanted().expect("wanted is live").level(), 0);
        assert!(host.is_empty(), "escape left units behind");

        // Back in the open, the freed markers are handed out in the same
        // order: repeating the crime reproduces the first wave's staging.
        step_response(&mut world, &mut host, &level, &mut nav, player, false);
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        for _ in 0..30 {
            step_response(&mut world, &mut host, &level, &mut nav, player, false);
        }
        assert_eq!(
            host.cops().first().map(|cop| cop.marker),
            Some(0),
            "the first freed cop marker is reused"
        );

        // Repeating the whole crime is deterministic, unit for unit.
        assert_eq!(response_session(), response_session());
    }

    #[test]
    fn the_free_roam_response_is_capped_by_the_level_staging_and_the_wave_limit() {
        let level = Level::procedural();
        let cop_markers = response_markers(&level, UnitKind::FootCop).count();
        let car_markers = response_markers(&level, UnitKind::Cruiser).count();
        let mut world = response_world(&level);
        let mut nav = Navigator::new(&level, NavBakeConfig::default());
        let mut host = FreeRoamPolice::new();
        let player = Vec3::ZERO;
        step_response(&mut world, &mut host, &level, &mut nav, player, false);
        world
            .wanted_mut()
            .expect("wanted is live")
            .force_level(5);
        // Many reinforcement intervals: the wanted cap and the staging cap
        // must both hold.
        for _ in 0..1200 {
            step_response(&mut world, &mut host, &level, &mut nav, player, false);
        }
        let wanted = world.wanted().expect("wanted is live");
        assert!(wanted.waves().len() <= wanted.rules().max_waves);
        assert_eq!(host.cops().len(), cop_markers, "every cop marker is used");
        assert_eq!(
            host.cruisers().len(),
            car_markers,
            "every police car marker is used"
        );
        assert_eq!(host.len(), cop_markers + car_markers);
        let mut cop_used: Vec<usize> = host.cops().iter().map(|cop| cop.marker).collect();
        cop_used.sort_unstable();
        cop_used.dedup();
        assert_eq!(cop_used.len(), host.cops().len(), "a cop marker is shared");
        let mut car_used: Vec<usize> = host.cruisers().iter().map(|car| car.marker).collect();
        car_used.sort_unstable();
        car_used.dedup();
        assert_eq!(
            car_used.len(),
            host.cruisers().len(),
            "a cruiser marker is shared"
        );
        assert!(host.len() <= crate::wanted::MAX_WAVES * 9);
    }

    #[test]
    fn the_free_roam_response_yields_to_the_heist_and_world_missions() {
        assert!(free_roam_police_active(WorldMode::FreeRoam, Stage::Passed));
        assert!(!free_roam_police_active(
            WorldMode::FreeRoam,
            Stage::PoliceArrival
        ));
        assert!(!free_roam_police_active(WorldMode::FreeRoam, Stage::Failed));
        assert!(!free_roam_police_active(WorldMode::Mission, Stage::Passed));
    }

    // -- Free-roam cop fallback template -----------------------------------

    /// FNV-1a over the exact bits of one mesh: every vertex field and every
    /// index. Any changed bit changes the digest.
    fn mesh_digest(mesh: &MeshBuf) -> u64 {
        fn mix(hash: &mut u64, bits: u32) {
            *hash ^= u64::from(bits);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        fn fold_vec2(hash: &mut u64, v: ow_math::Vec2) {
            mix(hash, v.x.to_bits());
            mix(hash, v.y.to_bits());
        }
        fn fold_vec3(hash: &mut u64, v: Vec3) {
            mix(hash, v.x.to_bits());
            mix(hash, v.y.to_bits());
            mix(hash, v.z.to_bits());
        }
        fn fold_vec4(hash: &mut u64, v: Vec4) {
            mix(hash, v.x.to_bits());
            mix(hash, v.y.to_bits());
            mix(hash, v.z.to_bits());
            mix(hash, v.w.to_bits());
        }
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for v in &mesh.verts {
            fold_vec3(&mut hash, v.position);
            fold_vec3(&mut hash, v.normal);
            fold_vec3(&mut hash, v.tangent);
            fold_vec3(&mut hash, v.bitangent);
            fold_vec4(&mut hash, v.color);
            fold_vec2(&mut hash, v.uv0);
            fold_vec2(&mut hash, v.uv1);
            fold_vec4(&mut hash, v.bone_weights);
            for i in v.bone_indices {
                mix(&mut hash, i);
            }
        }
        for i in &mesh.indices {
            mix(&mut hash, *i);
        }
        hash
    }

    /// Chains one frame digest into a running one.
    fn chain(hash: u64, frame: u64) -> u64 {
        (hash ^ frame).wrapping_mul(0x0000_0100_0000_01b3)
    }

    /// Three foot cops with distinct ids and poses, as the draw path sees them.
    const TEST_COPS: [(u64, Vec3, f32); 3] = [
        (7, Vec3::new(1.0, 0.0, 2.0), 0.3),
        (8, Vec3::new(-2.0, 0.0, 0.5), -1.1),
        (9, Vec3::new(0.25, 0.0, -3.0), 2.7),
    ];

    /// Running digest of 120 frames drawn through the cached cop template.
    /// Captured from the pre-cache rebuild path (a fresh humanoid per frame);
    /// the cache must return exactly the same bits every frame.
    const REFERENCE_COP_FRAMES_DIGEST: u64 = 18175482735997703565;

    /// The cop humanoid is one template for the process: 120 steady frames
    /// rebuild nothing, and every frame's draw buffer is bit-for-bit the
    /// pre-cache rebuild path.
    #[test]
    fn steady_free_roam_cop_frames_reuse_one_template_and_draw_the_same_buffer() {
        // Force the cache first so the build counter cannot move afterwards
        // because of another test running in parallel.
        let first = free_roam_cop_body();
        let builds = COP_BODY_BUILDS.load(std::sync::atomic::Ordering::Relaxed);

        let mut out = MeshBuf::new();
        let mut runs = Vec::new();
        let mut cached = 0xcbf2_9ce4_8422_2325u64;
        let mut rebuilt = 0xcbf2_9ce4_8422_2325u64;
        for _ in 0..120 {
            // The production path: the cached template, one run per cop.
            out.clear();
            runs.clear();
            for &(id, position, yaw) in &TEST_COPS {
                append_free_roam_cop_body(&mut out, &mut runs, id, position, yaw);
            }
            assert_eq!(runs.len(), TEST_COPS.len(), "one run per cop");
            cached = chain(cached, mesh_digest(&out));

            // The pre-cache code, verbatim: a fresh humanoid every frame.
            out.clear();
            runs.clear();
            let body = geom::build_fallback_humanoid(FREE_ROAM_COP_PALETTE);
            for &(id, position, yaw) in &TEST_COPS {
                let model = geom::trs(position, yaw, Vec3::ONE);
                let start = out.indices.len();
                out.append_transformed(&body, &model, Vec4::ONE);
                record_actor_run(&out, &mut runs, id, model, start);
            }
            rebuilt = chain(rebuilt, mesh_digest(&out));
        }

        assert_eq!(
            COP_BODY_BUILDS.load(std::sync::atomic::Ordering::Relaxed),
            builds,
            "120 steady free-roam frames rebuilt the cop template"
        );
        assert!(std::ptr::eq(first, free_roam_cop_body()));
        assert_eq!(
            cached, rebuilt,
            "the cached cop draw differs from the rebuild path"
        );
        assert_eq!(cached, REFERENCE_COP_FRAMES_DIGEST);
    }

    #[test]
    fn a_mission_starts_from_a_world_marker() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, free_roam_config(SystemFlags::all()));
        let mut mission = Mission::new(&level);
        let player = mission.player.position();
        world.add_mission_marker(MissionMarker::new(
            HEIST_MISSION_ID,
            "Prologue heist",
            player,
            3.0,
        ));

        assert_eq!(world.use_marker(player, &mut mission), Ok(HEIST_MISSION_ID));
        assert_eq!(world.mode(), WorldMode::Mission);
        assert_eq!(mission.director().active_id(), Some(HEIST_MISSION_ID));

        assert_eq!(world.end_mission(true), Some(HEIST_MISSION_ID.to_string()));
        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert!(world
            .completed_missions()
            .iter()
            .any(|id| id == HEIST_MISSION_ID));
    }

    #[test]
    fn an_activity_starts_and_completes_from_its_marker() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, free_roam_config(SystemFlags::all()));
        let mut side = SideActivities::new();
        side.register(&mut world);
        world
            .enter_vehicle(SUV_SPAWN)
            .expect("the SUV is parked at the marker");
        assert_eq!(side.start(&mut world, SUV_SPAWN), Ok(STREET_RACE_ID));

        // The live mission drives the race: the activity's scratch host reads
        // the player's vehicle position every step.
        let mut host = Some(Mission::new(&level));
        let mut live = Mission::new(&level);
        live.in_vehicle = true;
        let mut outcome = None;
        for checkpoint in RACE_COURSE {
            live.car = Car::suv(checkpoint, 0.0);
            outcome = step_activity(&mut side, &mut world, &mut host, &live, FIXED_DT).or(outcome);
        }
        assert_eq!(
            outcome,
            Some(ActivityOutcome::Passed {
                id: STREET_RACE_ID,
                cash: RACE_REWARD,
            })
        );
        assert!(host.is_none(), "the host is released with the run");
        assert_eq!(side.bank(), RACE_REWARD);
        assert_eq!(world.active_activity(), None);
    }

    /// Two far-apart sectors and a street portal into an enterable shop.
    fn interior_fixture() -> (District, InteriorSession, Vec3, Vec3) {
        let street_pos = Vec3::new(50.0, 0.0, 0.0);
        let shop_pos = Vec3::new(450.0, 0.0, 0.0);
        let mut level = empty_test_level();
        level.bounds_min = Vec3::new(-100.0, -50.0, -100.0);
        level.bounds_max = Vec3::new(600.0, 50.0, 100.0);
        level.batches.push(static_quad("street", street_pos));
        level.batches.push(static_quad("shop", shop_pos));

        let mut district = District::single_sector(level, "street");
        district.sectors[0].portals.push(Portal {
            name: "to_shop".to_string(),
            from: street_pos + Vec3::new(0.0, 0.0, 2.0),
            to: shop_pos,
            target: "shop".to_string(),
            radius: 1.0,
        });
        district.sectors.push(Sector {
            name: "shop".to_string(),
            bounds: None,
            batches: 0..0,
            colliders: 0..0,
            markers: 0..0,
            spawn_points: Vec::new(),
            portals: vec![Portal {
                name: "shop_out".to_string(),
                from: shop_pos,
                to: street_pos,
                target: "street".to_string(),
                radius: 1.0,
            }],
        });
        let session = InteriorSession::new(InteriorSet::from_interiors(vec![Interior {
            id: "shop".to_string(),
            name: "Corner Shop".to_string(),
            sectors: vec!["shop".to_string()],
            doors: Vec::new(),
        }]));
        (district, session, street_pos, shop_pos)
    }

    #[test]
    fn entering_an_interior_swaps_the_streamed_sectors() {
        let (district, mut session, street_pos, shop_pos) = interior_fixture();
        let mut stream = tight_stream(&district.level);
        let street = stream.sector_of(street_pos);
        let shop = stream.sector_of(shop_pos);
        assert_ne!(street, shop, "the fixture spans streaming sectors");
        let plan = [
            (street, stream.sector_batches(street)),
            (shop, stream.sector_batches(shop)),
        ];
        let mut backend = CountedBatches::new(plan, district.level.batches.len());
        let mut queue = StreamQueue::default();
        let mut camera = CameraRig {
            pos: street_pos,
            ..CameraRig::default()
        };
        // The street sector is resident and drawing before the crossing.
        drive_and_apply(&mut stream, &mut queue, &mut backend, &camera, 1);
        assert!(stream.is_resident(street));
        assert_eq!(backend.draw_run, vec![0]);

        // The player steps onto the entrance portal: the poll teleports them,
        // snaps the camera and re-centres the stream on the arrival point.
        let mut player = district.sectors[0].portals[0].from;
        let transition = step_interiors(
            &mut session,
            &district,
            &mut player,
            &mut camera,
            &mut stream,
            &mut queue,
            2,
        )
        .expect("the street portal triggers");
        assert_eq!(transition.interior.as_deref(), Some("shop"));
        assert_eq!(player, shop_pos);
        assert_eq!(camera.pos, shop_pos, "the camera crosses with the player");
        assert!(stream.is_resident(shop), "the arrived sector loads");
        assert!(!stream.is_resident(street), "the left sector unloads");

        apply_stream_queue(&mut queue, |requests| backend.apply(requests));
        let mut mirror: Vec<SectorId> = backend.sectors.keys().copied().collect();
        mirror.sort();
        assert_eq!(mirror, stream.resident_sectors());
        assert_eq!(backend.deleted, vec![0], "the street buffer is freed once");
        assert_eq!(backend.live_buffers(), 1);
        assert_eq!(backend.draw_run, vec![1]);
        assert_stream_counters_account(&queue);
    }

    /// A shop split by a wall whose only gap is a closed door at collider 3.
    fn door_fixture() -> (District, InteriorSession) {
        let mut level = empty_test_level();
        level.bounds_min = Vec3::new(-8.0, -5.0, -8.0);
        level.bounds_max = Vec3::new(8.0, 5.0, 8.0);
        level.colliders.push(BoxCollider::floor(
            Vec3::new(0.0, -0.5, 0.0),
            Vec3::new(8.0, 0.5, 8.0),
        ));
        level.colliders.push(BoxCollider::solid(
            Vec3::new(-4.5, 1.0, 0.0),
            Vec3::new(3.5, 1.0, 0.5),
        ));
        level.colliders.push(BoxCollider::solid(
            Vec3::new(4.5, 1.0, 0.0),
            Vec3::new(3.5, 1.0, 0.5),
        ));
        level.colliders.push(BoxCollider {
            center: Vec3::new(0.0, 1.0, 0.0),
            half: Vec3::new(1.0, 1.0, 0.5),
            tag: ColliderTag::Door,
            id: 0,
        });

        let mut district = District::single_sector(level, "shop");
        district.sectors[0].portals.push(Portal {
            name: "shop_in".to_string(),
            from: Vec3::new(0.0, 0.0, -6.0),
            to: Vec3::new(0.0, 0.0, -3.0),
            target: "shop".to_string(),
            radius: 1.0,
        });
        let session = InteriorSession::new(InteriorSet::from_interiors(vec![Interior {
            id: "shop".to_string(),
            name: "Shop".to_string(),
            sectors: vec!["shop".to_string()],
            doors: vec![InteriorDoor {
                name: "back".to_string(),
                sector: "shop".to_string(),
                collider: 3,
            }],
        }]));
        (district, session)
    }

    #[test]
    fn opening_an_interior_door_updates_the_nav_grid() {
        let (district, mut session) = door_fixture();
        let mut level = district.level.clone();
        let mut nav = Navigator::new(
            &level,
            NavBakeConfig {
                cell_size: 1.0,
                agent_radius: 0.35,
                ..NavBakeConfig::default()
            },
        );
        let entrance = district.sectors[0].portals[0].from;
        let transition = session.poll(entrance, &district).expect("the entrance crosses");
        assert_eq!(transition.interior.as_deref(), Some("shop"));

        let front = Vec3::new(0.0, 0.0, -4.0);
        let back = Vec3::new(0.0, 0.0, 4.0);
        assert!(
            nav.find_path(front, back).is_none(),
            "the closed door seals the back room"
        );

        let update = interact_with_interior_door(&mut session, &mut level, &mut nav, Vec3::ZERO)
            .expect("the interior declares a door")
            .expect("the door resolves");
        assert!(update.changed);
        assert!(
            matches!(update.nav, NavSync::Incremental { updated_cells } if updated_cells > 0),
            "expected an incremental update, got {:?}",
            update.nav
        );
        assert!(
            nav.find_path(front, back).is_some(),
            "the opened door connects the rooms"
        );

        let closed = interact_with_interior_door(&mut session, &mut level, &mut nav, Vec3::ZERO)
            .expect("the interior declares a door")
            .expect("the door resolves");
        assert!(closed.changed);
        assert!(
            nav.find_path(front, back).is_none(),
            "closing the door seals the room again"
        );
    }

    /// The synthetic teleport: one stream update decides more transitions
    /// than the queue holds. The chunked drain must leave the renderer mirror
    /// exactly on the stream's resident set - no leaked buffer, no draw hole -
    /// and account for every request.
    #[test]
    fn a_teleport_larger_than_the_queue_capacity_stays_in_sync() {
        let mut level = empty_test_level();
        level.bounds_min = Vec3::new(-1500.0, -50.0, -1500.0);
        level.bounds_max = Vec3::new(1500.0, 50.0, 1500.0);
        let mut plan = BTreeMap::new();
        let mut batch = 0u32;
        for x in -15..15 {
            for z in -15..15 {
                let pos = Vec3::new(x as f32 * 100.0 + 50.0, 0.0, z as f32 * 100.0 + 50.0);
                level.batches.push(static_quad(&format!("s{x}_{z}"), pos));
                plan.insert(SectorId::new(x, z), vec![batch]);
                batch += 1;
            }
        }
        let mut stream = WorldStream::new(
            StreamingConfig {
                sector_size: 100.0,
                high_lod_radius: 1000.0,
                medium_lod_radius: 1000.0,
                low_lod_radius: 1000.0,
                max_streaming_radius: 1000.0,
                velocity_anticipation_seconds: 0.0,
            },
            StreamingBudget {
                max_memory_bytes: usize::MAX,
                current_memory_bytes: 0,
                max_loading_per_frame: 64,
            },
        );
        stream.register_level(&level);
        let batch_count = level.batches.len();
        let mut backend = CountedBatches::new(plan, batch_count);
        let mut queue = StreamQueue::default();
        let mut camera = CameraRig {
            pos: Vec3::ZERO,
            ..CameraRig::default()
        };

        // Warm up the 21x21 block around the origin.
        for frame in 1..=16u64 {
            drive_and_apply(&mut stream, &mut queue, &mut backend, &camera, frame);
        }
        assert!(
            stream.resident_sectors().len() > StreamQueue::CAPACITY,
            "the fixture needs more resident sectors than the backlog holds: {}",
            stream.resident_sectors().len()
        );

        // One teleport re-decides the whole block.
        let before = queue.total;
        camera.pos = Vec3::new(1450.0, 0.0, 0.0);
        drive_and_apply(&mut stream, &mut queue, &mut backend, &camera, 100);
        assert!(
            queue.total - before > StreamQueue::CAPACITY as u64,
            "the teleport must exceed the backlog: {} requests",
            queue.total - before
        );
        assert_eq!(queue.dropped, 0, "the chunked drain loses nothing");

        // Mirror residency equals the stream's resident set.
        let mut mirror: Vec<SectorId> = backend.sectors.keys().copied().collect();
        mirror.sort();
        assert_eq!(mirror, stream.resident_sectors());

        // No draw hole: every resident batch is in the draw run, with one
        // live buffer.
        let mut expected: Vec<u32> = stream.resident_batch_ids();
        expected.sort_unstable();
        assert_eq!(backend.draw_run, expected);
        assert_eq!(backend.live_buffers(), expected.len());

        // No leak: every created buffer is live exactly once or deleted once.
        for buffer in &backend.created {
            let live = backend
                .buffers
                .iter()
                .flatten()
                .filter(|candidate| *candidate == buffer)
                .count();
            let deleted = backend
                .deleted
                .iter()
                .filter(|candidate| *candidate == buffer)
                .count();
            assert_eq!(live + deleted, 1, "buffer {buffer} leaked or was double-freed");
        }

        assert_stream_counters_account(&queue);
    }

    // -- Full map screen ----------------------------------------------------

    /// A base screen with two focusable rows: the shape a menu screen stacked
    /// below the map has.
    fn two_row_screen(name: &str) -> ui::Screen {
        let row = |label: &str| ui::Widget::Row {
            label: label.to_string(),
            value: String::new(),
            selected: false,
            enabled: true,
        };
        ui::Screen::new(
            name,
            ui::UiTree::new(ui::Widget::Panel {
                color: [0.1, 0.1, 0.1, 1.0],
                accent: None,
                size: None,
                layout: ui::StackLayout::default(),
                children: vec![row("ONE"), row("TWO")],
            }),
        )
    }

    /// The app pushes the map above the current screen and pops it on close,
    /// so the screen underneath keeps the focus it had.
    #[test]
    fn the_full_map_opens_over_the_previous_screen_and_returns_to_its_focus() {
        let viewport = Vec2::new(1280.0, 720.0);
        let mut shell = ui::UiShell::new();
        shell.push(two_row_screen("pause"));
        assert!(shell.focus_index(viewport, 1), "the second row is focused");
        let focused = shell.focused_id().cloned();
        assert_eq!(focused, Some(ui::FocusId::new("rect1")));

        let mut map = MapSession::default();
        assert!(map.toggle(&mut shell, Vec2::new(3.0, -4.0)));
        assert!(shell.map_view().is_some());
        assert_eq!(shell.depth(), 2, "the map is pushed above, not replaced");
        assert_eq!(shell.map_view().unwrap().focus, Vec2::new(3.0, -4.0));

        assert!(!map.toggle(&mut shell, Vec2::ZERO));
        assert!(shell.map_view().is_none());
        assert_eq!(shell.top_name(), Some("pause"));
        assert_eq!(shell.focused_id(), focused.as_ref(), "focus is intact");
        assert_eq!(shell.depth(), 1);
    }

    /// Opening and closing keeps the interactive view: zoom and pin are not
    /// reset, and reopening re-centres on the player.
    #[test]
    fn the_full_map_keeps_its_view_and_pin_across_open_and_close() {
        let viewport = Vec2::new(1280.0, 720.0);
        let bounds = hud::MapBounds::new(Vec2::new(-50.0, -25.0), Vec2::new(50.0, 25.0));
        let mut shell = ui::UiShell::new();
        let mut map = MapSession::default();
        assert!(map.toggle(&mut shell, Vec2::ZERO));

        zoom_visible_map(&mut shell, true);
        let view = *shell.map_view().expect("map");
        let layout = hud::MapLayout::for_viewport(viewport, bounds, view.focus, view.zoom);
        let pin =
            click_visible_map(&mut shell, &layout, Vec2::new(700.0, 300.0)).expect("inside the map");
        let zoom = shell.map_view().unwrap().zoom;

        assert!(!map.toggle(&mut shell, Vec2::ZERO));
        assert!(map.toggle(&mut shell, Vec2::new(9.0, 9.0)));
        let reopened = *shell.map_view().expect("map");
        assert_eq!(reopened.zoom, zoom, "zoom survives the round trip");
        assert_eq!(reopened.waypoint, Some(pin), "the pin survives");
        assert_eq!(
            reopened.focus,
            Vec2::new(9.0, 9.0),
            "reopening re-centres on the player"
        );
    }

    /// A covered map is left alone: toggling must not push a second map over
    /// the covering screen or pop that screen.
    #[test]
    fn toggling_a_covered_map_leaves_the_covering_screen_alone() {
        let mut shell = ui::UiShell::new();
        let mut map = MapSession::default();
        map.open(&mut shell, Vec2::ZERO);
        shell.push(two_row_screen("pause"));

        assert!(!map.toggle(&mut shell, Vec2::ZERO), "the covered map is not visible");
        assert_eq!(shell.depth(), 2);
        assert_eq!(shell.top_name(), Some("pause"));

        shell.pop();
        assert!(shell.map_view().is_some(), "the map is still there");
    }

    /// Zoom steps saturate at the layout's documented bounds instead of
    /// wrapping or growing without limit.
    #[test]
    fn full_map_zoom_stays_in_the_layout_bounds() {
        let mut shell = ui::UiShell::new();
        let mut map = MapSession::default();
        map.open(&mut shell, Vec2::ZERO);
        for _ in 0..64 {
            zoom_visible_map(&mut shell, true);
        }
        assert_eq!(shell.map_view().unwrap().zoom, hud::MapLayout::MAX_ZOOM);
        for _ in 0..64 {
            zoom_visible_map(&mut shell, false);
        }
        assert_eq!(shell.map_view().unwrap().zoom, hud::MapLayout::MIN_ZOOM);

        // No visible map is a no-op, not a panic.
        shell.close_map();
        zoom_visible_map(&mut shell, true);
    }

    /// Held pan input is clamped to the district on both axes.
    #[test]
    fn full_map_pan_stays_inside_the_district() {
        let bounds = hud::MapBounds::new(Vec2::new(-50.0, -25.0), Vec2::new(50.0, 25.0));
        let viewport = Vec2::new(1280.0, 720.0);
        let mut shell = ui::UiShell::new();
        let mut map = MapSession::default();
        map.open(&mut shell, Vec2::ZERO);
        let layout = hud::MapLayout::for_viewport(viewport, bounds, Vec2::ZERO, 1.0);

        for _ in 0..600 {
            pan_visible_map(&mut shell, &layout, Vec2::new(1.0, 1.0), 1.0 / 60.0);
        }
        let focus = shell.map_view().unwrap().focus;
        assert!(bounds.contains(focus), "{focus:?}");
        assert_eq!(focus.x, bounds.max.x, "the east edge stops the pan");
        // Screen +Y is world +Z, so dragging down moves the focus north.
        assert_eq!(focus.y, bounds.min.y, "the north edge stops the pan");

        for _ in 0..1200 {
            pan_visible_map(&mut shell, &layout, Vec2::new(-1.0, -1.0), 1.0 / 60.0);
        }
        let focus = shell.map_view().unwrap().focus;
        assert_eq!(focus.x, bounds.min.x);
        assert_eq!(focus.y, bounds.max.y);
    }

    /// Only a click inside the map rect places a pin; the header, footer and
    /// window margin do not.
    #[test]
    fn a_click_outside_the_map_rect_sets_no_waypoint() {
        let bounds = hud::MapBounds::new(Vec2::new(-10.0, -10.0), Vec2::new(10.0, 10.0));
        let viewport = Vec2::new(1280.0, 720.0);
        let mut shell = ui::UiShell::new();
        let mut map = MapSession::default();
        map.open(&mut shell, Vec2::ZERO);
        let layout = hud::MapLayout::for_viewport(viewport, bounds, Vec2::ZERO, 1.0);
        assert!(layout.rect.w > 0.0 && layout.rect.h > 0.0);

        let margin = Vec2::new(layout.rect.x * 0.5, layout.rect.y * 0.5);
        assert_eq!(click_visible_map(&mut shell, &layout, margin), None);
        assert_eq!(shell.map_view().unwrap().waypoint, None);

        let inside = Vec2::new(
            layout.rect.x + layout.rect.w * 0.5,
            layout.rect.y + layout.rect.h * 0.5,
        );
        let world = click_visible_map(&mut shell, &layout, inside).expect("inside the map");
        assert_eq!(shell.map_view().unwrap().waypoint, Some(world));
        assert!(bounds.contains(world));
    }

    /// The pin the full map sets is the pin the existing save payload carries:
    /// set -> save -> decode -> apply restores it, and clearing the map clears
    /// the save's list.
    #[test]
    fn a_full_map_waypoint_survives_a_save_round_trip() {
        let level = Level::procedural();
        let mut world = live_world(&level);
        let pin = Vec2::new(12.5, -7.25);

        mirror_map_waypoint(&mut world, Some(pin)).expect("a finite pin is stored");
        assert_eq!(world.waypoints().len(), 1);
        assert_eq!(world.waypoints()[0].position, pin);
        assert_eq!(world.waypoints()[0].kind, MAP_WAYPOINT_KIND);

        let mission = Mission::new(&level);
        let save = save_from_mission(&mission, Some(&world), GameMode::Sandbox, 3);
        let save = SaveGame::decode(&save.encode()).expect("the payload round-trips");
        let mut loaded = Mission::new(&level);
        let mut loaded_world = live_world(&level);
        apply_save_to_run(&save, &mut loaded, &mut loaded_world).expect("the save applies");
        assert_eq!(
            loaded_world.waypoints().last().map(|waypoint| waypoint.position),
            Some(pin),
            "the pin the map set is the pin a load restores"
        );

        // The map holds one pin: a second click replaces the first.
        mirror_map_waypoint(&mut world, Some(Vec2::new(-1.0, 2.0))).expect("finite");
        assert_eq!(world.waypoints().len(), 1);
        assert_eq!(world.waypoints()[0].position, Vec2::new(-1.0, 2.0));

        // Clearing the map clears the save's list.
        mirror_map_waypoint(&mut world, None).expect("clear");
        assert!(world.waypoints().is_empty());

        // A hostile point is refused without touching the list.
        world.set_waypoint(Vec2::new(1.0, 2.0), 0).expect("finite");
        let before = world.waypoints().to_vec();
        assert_eq!(
            mirror_map_waypoint(&mut world, Some(Vec2::new(f32::NAN, 0.0))),
            Err(Refusal::InvalidWaypoint)
        );
        assert_eq!(world.waypoints(), before.as_slice());
    }

    /// A held one-shot key fires once, however many fixed steps a frame runs.
    #[test]
    fn map_keys_fire_once_per_press() {
        let none = MapKeys::default();
        let pressed = MapKeys {
            toggle: true,
            zoom_in: true,
            zoom_out: false,
            clear: true,
        };
        assert_eq!(pressed.edges(none), pressed, "a fresh press fires");
        assert_eq!(
            pressed.edges(pressed),
            MapKeys::default(),
            "a held key does not repeat"
        );
        assert_eq!(pressed.edges(none), pressed, "a new press fires again");
    }

    /// The district's road graph becomes map segments on the (x, z) plane, a
    /// dangling edge is skipped and the segment cap holds.
    #[test]
    fn the_full_map_draws_the_district_roads_on_the_map_plane() {
        let level = Level::procedural();
        let bounds = map_bounds_of_level(&level);
        assert!(
            bounds.contains(Vec2::new(0.0, 0.0)),
            "the street lies inside the map"
        );

        let mut graph = NavGraph::default();
        graph.nodes.push(NavNode {
            name: "a".into(),
            pos: Vec3::new(0.0, 0.0, 0.0),
        });
        graph.nodes.push(NavNode {
            name: "b".into(),
            pos: Vec3::new(10.0, 2.0, -5.0),
        });
        graph.edges.push(NavEdge {
            from: 0,
            to: 1,
            width: 4.0,
        });
        graph.edges.push(NavEdge {
            from: 1,
            to: 9,
            width: 4.0,
        });
        let mut roads = Vec::new();
        map_roads_into(&graph, &mut roads);
        assert_eq!(
            roads,
            [hud::MapRoad::new(
                Vec2::new(0.0, 0.0),
                Vec2::new(10.0, -5.0)
            )]
        );

        // A hand-built graph cannot grow the overlay past the cap.
        graph.edges.clear();
        for index in 0..(MAP_ROAD_LIMIT + 8) {
            graph.edges.push(NavEdge {
                from: index % 2,
                to: (index + 1) % 2,
                width: 1.0,
            });
        }
        map_roads_into(&graph, &mut roads);
        assert_eq!(roads.len(), MAP_ROAD_LIMIT);
    }

    /// The map body is drawn by `hud::draw_map_screen`, whose one 2D policy
    /// skips a non-drawable viewport. The pin measures the primitives the call
    /// actually emits: zero for every degenerate viewport. A normal viewport is
    /// the positive control, so a zero is only accepted because the counter is
    /// known to observe this draw path - removing the guard makes the
    /// degenerate cases emit the backdrop rect and fails.
    #[test]
    fn a_degenerate_viewport_draws_no_map() {
        let screen = hud::MapScreen {
            bounds: hud::MapBounds::new(Vec2::new(-10.0, -10.0), Vec2::new(10.0, 10.0)),
            district: "TEST",
            roads: &[],
            markers: &[],
            blips: &[],
            anchor: Vec2::ZERO,
            player: Vec2::ZERO,
            player_yaw: 0.0,
            view: hud::MapView::new(),
        };
        for (w, h) in [
            (0.0, 720.0),
            (1280.0, 0.0),
            (-8.0, 720.0),
            (1280.0, -8.0),
            (f32::NAN, 720.0),
            (1280.0, f32::INFINITY),
        ] {
            let rect = screen.layout(Vec2::new(w, h)).rect;
            assert!(
                rect.w <= 0.0 || rect.h <= 0.0,
                "{w}x{h} must have no drawable map area: {rect:?}"
            );
            hud::reset_primitives_drawn();
            // Safe: a degenerate viewport returns before any GL call.
            unsafe { hud::draw_map_screen(w, h, &screen) };
            assert_eq!(
                hud::primitives_drawn(),
                0,
                "{w}x{h} must emit no GL primitive"
            );
        }

        // Positive control: the same screen at a real viewport does emit, so
        // the zero above is the guard's doing and not a dead counter.
        hud::reset_primitives_drawn();
        unsafe { hud::draw_map_screen(1280.0, 720.0, &screen) };
        assert!(
            hud::primitives_drawn() > 0,
            "a drawable viewport must emit map primitives"
        );
    }

    /// The INVENTORY projection reads the live mission values the HUD draws:
    /// health, cash, wanted, the carried weapon slots with their ammo, the
    /// activity and the mission state. A pure read - the mission is untouched.
    #[test]
    fn inventory_status_projects_the_live_mission_values() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.cash = 4_321;
        mission.player.health = 40.0;
        mission.player.max_health = 100.0;
        mission.objective = "COLLECT CASH".to_string();
        let pistol = mission
            .inventory
            .slot_mut(WeaponSlot::Pistol)
            .expect("the sidearm is carried");
        pistol.in_magazine = 7;
        pistol.reserve = 21;
        assert_eq!(
            mission.inventory.give_weapon(WeaponKind::Shotgun),
            Some(WeaponSlot::Pickup),
            "the shotgun fills the pickup slot"
        );

        let before = (mission.cash, mission.player.health, mission.stage);
        let status = inventory_status(&mission, 2, Some("street-race"));
        assert_eq!(status.cash, 4_321);
        assert_eq!(status.health, 40.0);
        assert_eq!(status.max_health, 100.0);
        assert_eq!(status.wanted, 2);
        assert_eq!(status.activity.as_deref(), Some("street-race"));
        assert_eq!(status.mission, "COLLECT CASH");
        assert_eq!(
            status
                .weapons
                .iter()
                .map(|weapon| weapon.slot.as_str())
                .collect::<Vec<_>>(),
            ["PISTOL", "CARBINE", "PICKUP"],
            "carried slots are listed in slot order"
        );
        assert_eq!(status.weapons[0].magazine, 7);
        assert_eq!(status.weapons[0].reserve, 21);
        assert_eq!(
            before,
            (mission.cash, mission.player.health, mission.stage),
            "the projection must not mutate the mission"
        );

        // Stage decides the mission line once the objective no longer does.
        mission.stage = Stage::Passed;
        assert_eq!(
            inventory_status(&mission, 0, None).mission,
            "MISSION PASSED"
        );
        mission.stage = Stage::Failed;
        mission.failed_reason = "BUSTED".to_string();
        assert_eq!(
            inventory_status(&mission, 0, None).mission,
            "MISSION FAILED: BUSTED"
        );
        assert_eq!(
            inventory_status(&mission, 0, None).activity,
            None,
            "no activity while none runs"
        );
    }
}
