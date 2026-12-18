//! Mission state machine for "Prologue".
//!
//! Eleven stages run in a fixed order, each owning its own objective text,
//! success condition and scripted events. The mission owns every simulated
//! entity (player, companions, hostages, police, the SUV, the train) so a
//! checkpoint restart is a matter of rebuilding that state, not rewinding the
//! whole app.
//!
//! The script never branches on whether the level came from Blender or the
//! procedural fallback: it addresses landmarks by marker name only.

use std::sync::{Arc, Mutex};

use ow_gameplay::handling::HandlingConfig;
use ow_gameplay::save::SaveGame;
use ow_gameplay::script::{
    FinishedFiber, Instruction, NativeContext, NativeRegistry, ScriptError, ScriptManager,
    ScriptProgram, ScriptProgramBuilder, ScriptVm,
};
use ow_math::{Mat4, Quat, Vec3};

use crate::actors::{self, ActorState, Companion, Cop, Hostage, Player, PLAYER_HEIGHT, PLAYER_RADIUS};
use crate::assets::AssetLibrary;
use crate::audio::Sound;
use crate::camera::{CameraMode, CameraRig, Ease};
use crate::collision::{self, dist_xz, ray_capsule};
use crate::geom::MeshBuf;
use crate::input::PlayerInput;
use crate::level::{
    CameraPath, ColliderTag, Level, Marker, MarkerKind, CASH_PILES, CASH_REQUIRED, PLAYER_SPAWN,
    PLAYER_SPAWN_YAW, SUV_SPAWN, SUV_SPAWN_YAW, TELLER_POS, TRAIN_TRIGGER, TRAIN_TRIGGER_RADIUS,
    VAULT_DOOR_Z,
};
use crate::missions::{
    DefError, FailurePolicy, Marker as MissionMarker, MarkerKind as MissionMarkerKind, MissionDef,
    MissionRun, ObjectiveDef, ObjectiveHooks, Reward, Status, Step, HEIST_STAGES,
};
use crate::navigator::Navigator;
use crate::render::{next_entity_id, ActorRun};
use crate::wanted::{SpawnSlot, UnitKind, Wanted, WantedEvent};
use crate::vehicles::{Car, PursuitCar, Train};
use crate::weapons::{
    hitscan, spread_dir, Inventory, Rng, SwitchResult, Weapon, WeaponEvent, WeaponKind,
    WeaponPickup, WeaponSlot,
};

// ---------------------------------------------------------------------------
// Stages
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    ColdOpen,
    FollowTrevor,
    HostageControl,
    PlantC4,
    BlowVault,
    CollectCash,
    PoliceArrival,
    StreetShootout,
    Getaway,
    TrainCrossing,
    Passed,
    Failed,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::ColdOpen => "ColdOpen",
            Stage::FollowTrevor => "FollowTrevor",
            Stage::HostageControl => "HostageControl",
            Stage::PlantC4 => "PlantC4",
            Stage::BlowVault => "BlowVault",
            Stage::CollectCash => "CollectCash",
            Stage::PoliceArrival => "PoliceArrival",
            Stage::StreetShootout => "StreetShootout",
            Stage::Getaway => "Getaway",
            Stage::TrainCrossing => "TrainCrossing",
            Stage::Passed => "Passed",
            Stage::Failed => "Failed",
        }
    }

    /// Checkpoint label shown on the fail screen.
    pub fn checkpoint(self) -> &'static str {
        match self {
            Stage::ColdOpen | Stage::FollowTrevor => "BANK LOBBY",
            Stage::HostageControl | Stage::PlantC4 => "TELLER COUNTER",
            Stage::BlowVault | Stage::CollectCash => "VAULT",
            Stage::PoliceArrival | Stage::StreetShootout => "STREET",
            Stage::Getaway | Stage::TrainCrossing => "GETAWAY",
            Stage::Passed | Stage::Failed => "MISSION START",
        }
    }

    pub fn is_playing(self) -> bool {
        !matches!(self, Stage::Passed | Stage::Failed)
    }

    /// Index this stage has in a save's `mission_stage` (the heist encoding).
    ///
    /// The field is one word shared with the content-mission objective index,
    /// so its meaning is decided by the mission id first; see
    /// [`SavedMissionPosition`]. Appending a stage is safe, but existing
    /// indices must never be reordered or an old save would resume on the
    /// wrong stage.
    pub fn save_index(self) -> u32 {
        SAVE_STAGES
            .iter()
            .position(|&candidate| candidate == self)
            .unwrap_or(0) as u32
    }

    /// Stage for a saved index; an unknown index starts at the cold open.
    pub fn from_save_index(index: u32) -> Self {
        SAVE_STAGES
            .get(index as usize)
            .copied()
            .unwrap_or(Stage::ColdOpen)
    }
}

/// Stage order used by the heist encoding of `SaveGame::mission_stage`.
const SAVE_STAGES: [Stage; 12] = [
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

impl std::fmt::Display for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// Side effects the app applies (audio, particles, screen shake).
#[derive(Clone, Copy, Debug)]
pub enum MissionEvent {
    Sound(Sound),
    Loop(Sound),
    StopLoop(Sound),
    Explosion(Vec3),
    CashBurst(Vec3),
    MuzzleFlash(Vec3, Vec3),
    Blood(Vec3, Vec3),
    Impact(Vec3, Vec3),
    Shake(f32),
    Flash(f32),
    /// The level changed; the renderer must re-upload static geometry.
    LevelDirty,
}

/// HUD feedback for one landed player shot.
///
/// Kept separate from [`MissionEvent`] on purpose: the FX layer matches that
/// enum exhaustively, and a headshot flag is a HUD-only detail, so folding it
/// into [`MissionEvent::Blood`] would force every FX consumer to carry it.
/// The mission queues one of these per actor hit and the app drains them into
/// the HUD's hit markers ([`Self::headshot`] picks the distinct marker).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitFeedback {
    /// The shot landed on the body.
    Body,
    /// The shot landed on the head.
    Headshot,
}

impl HitFeedback {
    /// Whether this feedback draws the headshot marker.
    pub fn headshot(self) -> bool {
        matches!(self, Self::Headshot)
    }
}

// ---------------------------------------------------------------------------
// Checkpoint
// ---------------------------------------------------------------------------

/// Restore state of one carried weapon.
///
/// This is a plain value snapshot (not a live [`Weapon`]) so a [`Checkpoint`]
/// stays `Clone + PartialEq` and can be rebuilt from a save file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponSnapshot {
    pub kind: WeaponKind,
    pub magazine: u32,
    pub reserve: u32,
}

/// Restore state of the whole [`Inventory`]: which slots carried a weapon,
/// what each held and which slot was equipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InventorySnapshot {
    pub slots: [Option<WeaponSnapshot>; WeaponSlot::COUNT],
    pub current: WeaponSlot,
}

impl Default for InventorySnapshot {
    fn default() -> Self {
        Self {
            slots: [None; WeaponSlot::COUNT],
            current: WeaponSlot::Pistol,
        }
    }
}

impl InventorySnapshot {
    /// Captures the live inventory.
    pub fn capture(inventory: &Inventory) -> Self {
        let mut slots = [None; WeaponSlot::COUNT];
        for slot in WeaponSlot::ALL {
            slots[slot.index()] = inventory.slot(slot).map(|weapon| WeaponSnapshot {
                kind: weapon.kind,
                magazine: weapon.in_magazine,
                reserve: weapon.reserve,
            });
        }
        Self {
            slots,
            current: inventory.current_slot(),
        }
    }

    /// Rebuilds an inventory from the snapshot.
    ///
    /// The inventory library has no constructor from raw slots, so the
    /// weapons are re-added through its public API in slot order (each kind
    /// once, in its home slot) and the saved slot is equipped afterwards.
    /// Hostile snapshots cannot panic: unknown duplicates are dropped, an
    /// empty snapshot falls back to a Rifle, magazines are clamped to the
    /// weapon's capacity and an empty equipped slot falls back to the first
    /// carried weapon.
    pub fn restore(self) -> Inventory {
        let mut kinds: Vec<WeaponKind> = Vec::new();
        for slot in WeaponSlot::ALL {
            let Some(snapshot) = self.slots[slot.index()] else {
                continue;
            };
            if !kinds.contains(&snapshot.kind) {
                kinds.push(snapshot.kind);
            }
        }

        let mut inventory = match kinds.first() {
            Some(first) => Inventory::with_only(*first),
            None => Inventory::with_only(WeaponKind::Rifle),
        };
        for kind in kinds.iter().skip(1) {
            inventory.give_weapon(*kind);
        }

        for slot in WeaponSlot::ALL {
            let Some(snapshot) = self.slots[slot.index()] else {
                continue;
            };
            let Some(target) = inventory.slot_of_kind(snapshot.kind) else {
                continue;
            };
            let Some(weapon) = inventory.slot_mut(target) else {
                continue;
            };
            weapon.in_magazine = snapshot.magazine.min(weapon.spec().magazine);
            weapon.reserve = snapshot.reserve;
        }

        let wanted = self
            .slots
            .get(self.current.index())
            .and_then(|slot| slot.map(|snapshot| snapshot.kind))
            .filter(|kind| inventory.has_kind(*kind))
            .or_else(|| kinds.first().copied())
            .unwrap_or(WeaponKind::Rifle);
        if let Some(target) = inventory.slot_of_kind(wanted) {
            if target != inventory.current_slot() && inventory.switch_to(target).switched() {
                // Clear the switch lockout the restore itself caused.
                inventory.tick(Inventory::SWITCH_COOLDOWN);
            }
        }
        inventory
    }
}

/// Restore state of the mission at a stage entry.
///
/// The mission library run is not stored here. For the heist its position is
/// exactly the checkpoint's [`stage`](Self::stage), and
/// [`Mission::restart_from_checkpoint`] re-aligns the run from it, so a
/// checkpoint written by the save layer or by an older build stays valid.
/// A content mission has no stage of its own: its position is saved beside
/// this checkpoint as mission id + objective index and restored with
/// [`Mission::restore_mission_position`] before the restart, which then leaves
/// the seeked run alone (a v1 save has no mission id and keeps the heist path).
#[derive(Clone, Debug, PartialEq)]
pub struct Checkpoint {
    pub stage: Stage,
    pub pos: Vec3,
    pub yaw: f32,
    pub health: f32,
    pub cash: u32,
    /// Ammo of the equipped weapon at save time. Kept (and written by the save
    /// layer) for checkpoints and saves made before the inventory existed.
    pub magazine: u32,
    pub reserve: u32,
    /// Full inventory at save time.
    ///
    /// `None` in a checkpoint built by an older build or decoded from an old
    /// save file: the mission then restores one Rifle with
    /// [`Self::magazine`]/[`Self::reserve`], exactly what older builds did.
    pub inventory: Option<InventorySnapshot>,
    pub vault_open: bool,
    pub collected: [bool; 3],
    pub cops_killed: u32,
    pub in_vehicle: bool,
    pub car_pos: Vec3,
    pub car_yaw: f32,
    /// Wanted level at save time. Checkpoints are saved on stage entry only,
    /// so a PoliceArrival checkpoint predates its beat and restarts it via
    /// `enter_stage`, while later stages restore the level the beat left.
    pub wanted: u32,
    /// Shots fired and hit across the whole inventory when this checkpoint was
    /// captured ([`Mission::inventory_shots`]).
    ///
    /// Zero for a checkpoint that predates the field: a v1 save payload has
    /// no shot statistics, and the documented default is zero.
    pub shots_fired: u32,
    pub shots_hit: u32,
    /// Reload progress (0..1) per inventory slot at capture time.
    ///
    /// Zero when no reload was running, and for a checkpoint read from a save
    /// file: the payload carries the shot statistics, not the transient
    /// reload timer, so a loaded mission starts its reloads fresh.
    pub reloads: [f32; WeaponSlot::COUNT],
}

// ---------------------------------------------------------------------------
// Mission director
// ---------------------------------------------------------------------------

/// Id of the heist on the mission director.
pub const HEIST_MISSION_ID: &str = "prologue-heist";

/// The mission progress a save slot carries in `mission_id` + `mission_stage`.
///
/// The save format has exactly one progress word and one mission name, so the
/// id decides what the word means. This is the one rule every save writer and
/// reader follows:
///
/// - `mission_id` is `None` or [`HEIST_MISSION_ID`]: `mission_stage` is the
///   heist stage index ([`Stage::save_index`]);
/// - any other `mission_id`: `mission_stage` is that content mission's
///   objective index.
///
/// A version-1 save has no mission id field at all, so it is always the first
/// case: its `mission_stage` keeps loading as a heist stage exactly as it did
/// before the content missions existed. A save that still names the heist in
/// `mission_id` is the same first case - the id is a name, not a switch to the
/// objective meaning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedMissionPosition {
    /// The heist (or a legacy save with no id): `mission_stage` is a stage.
    Heist {
        /// The id field, kept verbatim (`None` for a version-1 save).
        id: Option<String>,
        /// Heist stage index.
        stage: u32,
    },
    /// A content mission: `mission_stage` is its objective index.
    Content {
        /// Registered mission id (never the heist's).
        id: String,
        /// Objective index inside that mission's run.
        objective: u32,
    },
}

impl SavedMissionPosition {
    /// Reads a save's progress pair under the one documented rule.
    pub fn read(save: &SaveGame) -> Self {
        match save.mission_id.as_deref() {
            Some(id) if id != HEIST_MISSION_ID => Self::Content {
                id: id.to_string(),
                objective: save.mission_stage,
            },
            id => Self::Heist {
                id: id.map(str::to_string),
                stage: save.mission_stage,
            },
        }
    }

    /// Writes the pair so both fields agree under the rule.
    pub fn write(self, save: &mut SaveGame) {
        match self {
            Self::Heist { id, stage } => {
                save.mission_id = id;
                save.mission_stage = stage;
            }
            Self::Content { id, objective } => {
                save.mission_id = Some(id);
                save.mission_stage = objective;
            }
        }
    }

    /// The position to write when only the mission id is known.
    ///
    /// The free-roam world owns the mission id (its mode) but not the run's
    /// progress. It keeps the progress word already in `save` when that save
    /// names the same mission, so the mission authority's objective index is
    /// not overwritten. When the id changes the old word belonged to another
    /// mission and cannot be reused: the new mission is written at its start
    /// (objective 0, or the cold-open stage for the heist).
    pub fn adopting(save: &SaveGame, id: Option<&str>) -> Self {
        let previous = Self::read(save);
        match id {
            Some(id) if id != HEIST_MISSION_ID => {
                let objective = match previous {
                    Self::Content {
                        id: ref old,
                        objective,
                    } if old == id => objective,
                    _ => 0,
                };
                Self::Content {
                    id: id.to_string(),
                    objective,
                }
            }
            id => {
                let stage = match previous {
                    Self::Heist { stage, .. } => stage,
                    Self::Content { .. } => Stage::ColdOpen.save_index(),
                };
                Self::Heist {
                    id: id.map(str::to_string),
                    stage,
                }
            }
        }
    }
}

/// Why the director refused to register or start a mission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirectorError {
    /// No mission is registered under that id.
    UnknownMission(String),
    /// Another mission already uses the id.
    DuplicateMission(&'static str),
    /// The definition is structurally invalid ([`MissionDef::validate`]).
    Invalid(DefError),
}

impl std::fmt::Display for DirectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownMission(id) => write!(f, "mission '{id}' is not registered"),
            Self::DuplicateMission(id) => write!(f, "mission '{id}' is already registered"),
            Self::Invalid(error) => write!(f, "invalid mission definition: {error}"),
        }
    }
}

impl std::error::Error for DirectorError {}

/// Builds a fresh definition for a registered mission.
///
/// A [`MissionDef`] owns stateful hooks and is not cloneable, so the registry
/// stores factories: every start (and every restart after a save load) gets
/// new hooks instead of resuming whatever a previous run left in them.
type MissionFactory<H> = Box<dyn Fn() -> MissionDef<H>>;

/// One mission the director can run.
struct RegisteredMission<H> {
    id: &'static str,
    build: MissionFactory<H>,
    /// Whether [`MissionDirector::register`] may replace this entry once.
    ///
    /// Only the host's built-in content missions are replaceable defaults; an
    /// ordinary registration (and the heist) is never replaced.
    replaceable: bool,
}

/// The mission the director is currently running.
struct ActiveMission<H> {
    id: &'static str,
    run: MissionRun<H>,
}

/// Runs one of a set of registered missions against a host.
///
/// The director is the progress authority of a mission: it owns the ordered
/// objectives with their checkpoints and rewards, and decides when the mission
/// passes or fails. It is generic over the host `H`, so the same type runs the
/// heist against [`Mission`] and any other mission against whatever state its
/// hooks expect.
///
/// Definitions are registered as factories (see [`MissionFactory`]) and
/// validated when started, not when registered: a broken factory is reported
/// where the mission runs, with [`DirectorError::Invalid`].
pub struct MissionDirector<H> {
    missions: Vec<RegisteredMission<H>>,
    active: Option<ActiveMission<H>>,
}

impl<H> Default for MissionDirector<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H> MissionDirector<H> {
    /// An empty director with no missions registered.
    pub fn new() -> Self {
        Self {
            missions: Vec::new(),
            active: None,
        }
    }

    /// Registers `build` under `id`.
    ///
    /// Registering the same id twice is refused, with one exception: a
    /// replaceable default (see [`Self::register_default`]) is replaced by the
    /// first later registration under its id. Nothing else is checked here
    /// (see the type docs for why validation waits for [`Self::start`]).
    pub fn register(
        &mut self,
        id: &'static str,
        build: impl Fn() -> MissionDef<H> + 'static,
    ) -> Result<(), DirectorError> {
        if let Some(existing) = self.missions.iter_mut().find(|mission| mission.id == id) {
            if !existing.replaceable {
                return Err(DirectorError::DuplicateMission(id));
            }
            existing.replaceable = false;
            existing.build = Box::new(build);
            return Ok(());
        }
        self.missions.push(RegisteredMission {
            id,
            build: Box::new(build),
            replaceable: false,
        });
        Ok(())
    }

    /// Registers `build` as the default mission under `id`.
    ///
    /// A default is a normal registration except that [`Self::register`] may
    /// replace it once. The live [`Mission`] installs the authored content
    /// missions this way, so an embedding app (or an older wiring path) that
    /// registers them again keeps working instead of hitting a duplicate
    /// error. The heist is not a default: the stage machine owns it, and a
    /// second registration there is still refused.
    fn register_default(&mut self, id: &'static str, build: impl Fn() -> MissionDef<H> + 'static) {
        debug_assert!(!self.has_mission(id), "a default id must be fresh");
        self.missions.push(RegisteredMission {
            id,
            build: Box::new(build),
            replaceable: true,
        });
    }

    /// Ids of every registered mission, in registration order.
    pub fn mission_ids(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.missions.iter().map(|mission| mission.id)
    }

    /// Whether a mission is registered under `id`.
    pub fn has_mission(&self, id: &str) -> bool {
        self.missions.iter().any(|mission| mission.id == id)
    }

    /// Starts the mission registered under `id`, replacing any active run.
    ///
    /// The definition is built fresh and validated by [`MissionRun::start`];
    /// an unknown id or an invalid definition leaves the previous run active.
    pub fn start(&mut self, id: &str) -> Result<(), DirectorError> {
        let (id, def) = {
            let mission = self
                .missions
                .iter()
                .find(|mission| mission.id == id)
                .ok_or_else(|| DirectorError::UnknownMission(id.to_string()))?;
            (mission.id, (mission.build)())
        };
        let run = MissionRun::start(def).map_err(DirectorError::Invalid)?;
        self.active = Some(ActiveMission { id, run });
        Ok(())
    }

    /// Starts `id` with its run positioned at objective `objective`.
    ///
    /// Builds and positions the run before touching the active one: an
    /// unknown id, an invalid definition or an out-of-range index leaves the
    /// previous run exactly as it was and returns false. The seek is
    /// [`MissionRun::seek_to`], so no hook is replayed and no time passes.
    pub fn start_at(&mut self, id: &str, objective: usize) -> bool {
        let Some(mission) = self.missions.iter().find(|mission| mission.id == id) else {
            return false;
        };
        let active_id = mission.id;
        let Ok(mut run) = MissionRun::start((mission.build)()) else {
            return false;
        };
        if !run.seek_to(objective) {
            return false;
        }
        self.active = Some(ActiveMission { id: active_id, run });
        true
    }

    /// Seeks the active run to objective `index` without replaying hooks or
    /// time; see [`MissionRun::seek_to`] for the full contract.
    ///
    /// Returns false when there is no active run or the run refused the seek.
    pub fn seek(&mut self, index: usize) -> bool {
        self.active
            .as_mut()
            .is_some_and(|active| active.run.seek_to(index))
    }

    /// Number of objectives in the mission registered under `id`.
    ///
    /// Builds the definition once to count (factories are cheap and free of
    /// side effects by contract), so a caller can validate an index before
    /// starting or seeking anything.
    fn objective_count(&self, id: &str) -> Option<usize> {
        self.missions
            .iter()
            .find(|mission| mission.id == id)
            .map(|mission| (mission.build)().objectives.len())
    }

    /// Id of the active mission, if any.
    pub fn active_id(&self) -> Option<&'static str> {
        self.active.as_ref().map(|active| active.id)
    }

    /// The active run, if any.
    pub fn run(&self) -> Option<&MissionRun<H>> {
        self.active.as_ref().map(|active| &active.run)
    }

    /// Status of the active run, if any.
    pub fn status(&self) -> Option<&Status> {
        self.active.as_ref().map(|active| active.run.status())
    }

    /// Id of the active run's current objective, while it is running.
    pub fn current_id(&self) -> Option<&'static str> {
        self.active
            .as_ref()
            .and_then(|active| active.run.current_id())
    }

    /// Whether the active run is still running.
    pub fn is_running(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.run.is_running())
    }

    /// Ticks the active run one step; inert with no active mission or after a
    /// terminal outcome.
    pub fn update(&mut self, host: &mut H, dt: f32) -> Option<&Status> {
        self.active
            .as_mut()
            .map(|active| active.run.update(host, dt))
    }

    /// Retries the active run from its last checkpoint, keeping its history
    /// and banked rewards. Returns false unless the run failed.
    pub fn retry(&mut self) -> bool {
        self.active
            .as_mut()
            .is_some_and(|active| active.run.retry_from_checkpoint())
    }
}

// ---------------------------------------------------------------------------
// The heist as a mission definition
// ---------------------------------------------------------------------------

/// One heist objective: a stage of the existing stage machine.
///
/// The stage machine stays the mission's simulation body (the per-stage update
/// bodies in [`Mission::update`]); the objective is the mission library's view
/// of it. It is current while its stage is current, completes when the machine
/// moves past it and fails when the machine fails.
///
/// The enter hook is also the definition's scripted beat and wanted system:
/// when the director has to move the stage itself (the stage body always moves
/// first in the running game, but a restored checkpoint or a future mission
/// select can leave the run ahead), entering the stage runs the same
/// [`Mission::enter_stage`] a live transition does, starting the stage's OWSC
/// beat and seeding the wanted level.
struct HeistObjective {
    stage: Stage,
}

impl ObjectiveHooks<Mission> for HeistObjective {
    fn enter(&mut self, host: &mut Mission) -> Step {
        host.director_enter_stage(self.stage);
        Step::Continue
    }

    fn update(&mut self, host: &mut Mission, _dt: f32) -> Step {
        if host.stage == Stage::Failed {
            let reason = if host.failed_reason.is_empty() {
                "the heist failed".to_string()
            } else {
                host.failed_reason.clone()
            };
            return Step::Fail(reason);
        }
        if host.stage > self.stage {
            Step::Complete
        } else {
            Step::Continue
        }
    }
}

/// The heist as the mission library's definition, hosted by [`Mission`].
///
/// The ten playable stages are the objectives (the terminal `Passed` is the
/// mission's end, not an objective); each carries its objective line, its
/// checkpoint label and the marker the HUD points at, exactly like the
/// hard-coded stage machine. The mission reward is the pass banner.
pub fn heist_mission() -> MissionDef<Mission> {
    let objectives = HEIST_STAGES.iter().copied().map(heist_objective).collect();
    MissionDef::new(HEIST_MISSION_ID, "Prologue: Ludendorff 2004", objectives)
        .failure(FailurePolicy::FailMission)
        .reward(Reward::text("MISSION PASSED"))
}

fn heist_objective(stage: Stage) -> ObjectiveDef<Mission> {
    let mut objective = ObjectiveDef::with_hooks(stage.name(), HeistObjective { stage })
        .text(objective_text(stage))
        .checkpoint(stage.checkpoint());
    if let Some(marker) = stage_marker(stage) {
        objective = objective.marker(marker);
    }
    objective
}

/// Marker the HUD/minimap points at for `stage`.
///
/// Matches `objective_position` in `app.rs`: the teller counter, the vault,
/// the getaway truck and the train crossing.
fn stage_marker(stage: Stage) -> Option<MissionMarker> {
    match stage {
        Stage::FollowTrevor | Stage::HostageControl => {
            Some(MissionMarker::new("teller", MissionMarkerKind::Objective))
        }
        Stage::PlantC4 | Stage::BlowVault | Stage::CollectCash => {
            Some(MissionMarker::new("vault", MissionMarkerKind::Objective))
        }
        Stage::StreetShootout => Some(MissionMarker::new("suv", MissionMarkerKind::Vehicle)),
        Stage::Getaway => Some(MissionMarker::new(
            "train_trigger",
            MissionMarkerKind::Objective,
        )),
        _ => None,
    }
}

/// Index of `stage` in the canonical heist order, if it is a playable stage.
fn heist_stage_index(stage: Stage) -> Option<usize> {
    HEIST_STAGES.iter().position(|candidate| *candidate == stage)
}

/// Index of the heist stage named `name`, if it is a playable stage.
fn heist_stage_index_of_name(name: &str) -> Option<usize> {
    HEIST_STAGES
        .iter()
        .position(|candidate| candidate.name() == name)
}

/// Objective line shown for `stage`.
///
/// The one source for both the stage machine ([`Mission::enter_stage`]) and
/// the mission definition ([`heist_mission`]), so the two cannot drift.
fn objective_text(stage: Stage) -> &'static str {
    match stage {
        Stage::ColdOpen => "LUDENDORFF, NORTH YANKTON - 2004",
        Stage::FollowTrevor => "Follow Trevor to the counter",
        Stage::HostageControl => "Keep the hostages covered",
        Stage::PlantC4 => "Plant the C4 on the vault door",
        Stage::BlowVault => "Get clear and detonate the C4",
        Stage::CollectCash => "Collect the cash - at least $170,000",
        Stage::PoliceArrival => "Police are arriving",
        Stage::StreetShootout => "Fight your way to the getaway truck",
        Stage::Getaway => "Lose the police - head for the crossing",
        Stage::TrainCrossing => "Survive",
        Stage::Passed => "MISSION PASSED",
        Stage::Failed => "MISSION FAILED",
    }
}

// ---------------------------------------------------------------------------
// Mission
// ---------------------------------------------------------------------------

pub struct Mission {
    pub stage: Stage,
    pub stage_time: f32,
    pub total_time: f32,

    pub player: Player,
    pub trevor: Companion,
    pub brad: Companion,
    pub hostages: Vec<Hostage>,
    pub cops: Vec<Cop>,
    /// The player's carried weapons. The equipped slot owns firing, trigger
    /// input and the HUD; [`Inventory::tick`] advances the holstered ones.
    pub inventory: Inventory,
    /// Weapon pickups lying in the world, ticked and collected every frame.
    pub pickups: Vec<WeaponPickup>,

    pub cash: u32,
    pub cash_collected: [bool; 3],
    pub cops_killed: u32,
    pub cops_required: u32,

    pub car: Car,
    pub in_vehicle: bool,
    pub pursuits: Vec<PursuitCar>,
    pub police_cars: Vec<Car>,
    pub train: Train,

    pub vault_open: bool,
    pub c4_planted: bool,
    pub c4_pos: Vec3,

    pub objective: String,
    pub subtitle: String,
    pub subtitle_time: f32,
    pub interact_prompt: Option<String>,

    pub failed_reason: String,
    pub checkpoint: Option<Checkpoint>,
    pub last_checkpoint_name: &'static str,

    /// Camera yaw for camera-relative movement, refreshed each frame.
    move_basis: f32,
    /// Player locomotion state.
    vel: Vec3,
    grounded: bool,
    /// Cumulative aim time for HostageControl.
    aim_hold: f32,
    /// Recoil offset already accounted for, so each frame only the spring's
    /// change is added and the aim recovers as it settles.
    applied_recoil: (f32, f32),
    /// Part of [`Self::applied_recoil`] that actually reached the camera, so a
    /// checkpoint restart can give exactly that punch back. While a vehicle or
    /// cutscene owns the camera this is the punch still sitting in the dormant
    /// pitch/yaw fields; [`Self::recoil_gated`] marks that tracking gap.
    camera_recoil: (f32, f32),
    /// Set while a vehicle or cutscene owns the camera: `applied_recoil`
    /// tracks the spring but `camera_recoil` is out of sync with it, and the
    /// difference is given back when the aim camera regains ownership.
    recoil_gated: bool,
    /// Camera yaw queued by a checkpoint restart, applied by the next update
    /// (a restart has no camera parameter).
    camera_aim_reset: Option<f32>,
    /// Set by a checkpoint restart: the next update clears the transient
    /// camera effects (rail, look-at, shake) so nothing leaks into the new
    /// spawn. A restart has no camera parameter, so it cannot do it itself.
    camera_reset: bool,
    /// Set by a checkpoint restart: the restored inventory is rebuilt from a
    /// snapshot and carries no trigger state, so the first update re-bases the
    /// latch on the buttons held at that moment. A restart has no input, and
    /// the fail screen returns before the normal re-base, so this flag is the
    /// only place that can tell a held trigger from a fresh press.
    trigger_needs_sync: bool,
    /// Slow-motion factor applied by the train finale.
    pub time_scale: f32,
    /// Screen fade 0..1 (black).
    pub fade: f32,
    /// Set once the crash sequence has been consumed.
    crash_done: bool,
    /// Stage transition log, surfaced by the smoke test.
    pub stage_log: Vec<Stage>,

    /// Wanted level escalated by scripted beats (0..=5).
    ///
    /// The [`Wanted`] module is the authority: a scripted beat only *forces*
    /// a level, and the HUD, the checkpoint and the police response all read
    /// what it decided. See [`Self::wanted_display`] for the star fill.
    pub wanted: Wanted,
    /// The mission library run driving this mission's stage sequence.
    ///
    /// The stage machine is the simulation body; the director is the progress
    /// authority (ordered objectives, checkpoints, pass/fail). It is taken out
    /// of the mission while a hook runs (a hook receives `&mut Mission`) and
    /// re-aligned from [`Checkpoint::stage`] on every restore.
    director: MissionDirector<Mission>,
    /// How the last OWSC beat ended, if one ended since the mission started.
    ///
    /// The manager drops a finished fiber together with a faulted VM's error,
    /// so this keeps the beat's end (including the faulting fiber's name and
    /// error) readable by the app after the beat itself is gone.
    pub last_beat_end: Option<BeatEnd>,
    /// OWSC beat currently driving mission state, if any.
    script_beat: Option<ScriptBeat>,
    /// Shared navigation bake for every agent in the mission.
    ///
    /// Actors receive it through their `update_with_nav` entry point; the
    /// mission re-syncs it after it edits a collider (opening the vault), and
    /// a door tag flip is an incremental update rather than a re-bake.
    navigator: Navigator,
    /// Police units the wanted response spawned, in spawn order.
    ///
    /// Each unit remembers the wave slot that owns it, the staging marker it
    /// occupies and its index in [`Self::police_cars`] (cruisers) or
    /// [`Self::cops`] (foot cops), so a wave despawn removes exactly its own
    /// units and index shifts are repaired deterministically.
    response: Vec<ResponseUnit>,
    /// Stable render ids of the actors that are not owned by a response unit.
    actor_ids: ActorRenderIds,
    /// Scratch buffer for one frame's wanted events (reused, like the AI
    /// buffers below).
    wanted_events: Vec<WantedEvent>,
    /// Landed-shot feedback waiting for the HUD, in shot order. Drained every
    /// frame by [`Self::drain_hit_feedback`]; the weapon event queue bounds how
    /// fast it can grow.
    hit_feedback: Vec<HitFeedback>,

    /// Cached level routes, so the mission does not need the level for AI.
    getaway_path: Vec<Vec3>,
    camera_paths: Vec<CameraPath>,

    /// `handling.dat`-derived tuning for the getaway SUV, when available.
    suv_handling: Option<HandlingConfig>,

    /// Scratch buffers for the per-frame AI and combat passes.
    ///
    /// Each pass rebuilds its buffer from live state at the top of the pass and
    /// never reads it across frames, so only the allocation is worth keeping: a
    /// steady-state frame then performs none. The passes need `&mut self` for
    /// the actors they feed, so the buffer is `take`n out of the mission for the
    /// duration and put back before returning (a panic loses the capacity, not
    /// the mission).
    companion_cops: Vec<(Vec3, bool)>,
    cop_shots: Vec<(Vec3, Vec3, f32)>,
    shot_targets: Vec<(Vec3, f32, f32, bool)>,
    /// Scratch buffer for [`Self::drain_weapon_events`].
    ///
    /// The queued [`WeaponEvent`]s are moved out of the inventory into this
    /// buffer and then mapped one at a time, because [`Self::push_weapon_event`]
    /// needs `&mut self` and the events cannot be iterated inside it. Same
    /// take/put-back discipline as the buffers above, and
    /// [`Inventory::drain_events_into`] leaves the per-weapon queues' capacity
    /// intact, so a steady-state frame allocates on neither side.
    weapon_events: Vec<WeaponEvent>,

    rng: Rng,
}

/// One police unit spawned by the wanted response.
///
/// The wanted module owns *what* a wave asks for ([`SpawnSlot`]); this record
/// is the mission's half of the contract: which staging marker the unit
/// occupies and where it lives in the actor vectors, so the wave's despawn can
/// remove exactly its own units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResponseUnit {
    /// Wave slot that requested the unit.
    slot: SpawnSlot,
    /// Marker index within the cruiser (`police_car_N`) or foot (`cop_N`) list.
    marker: usize,
    /// Index into [`Mission::police_cars`] (cruisers) or [`Mission::cops`]
    /// (foot cops).
    entity: usize,
    /// Stable render id of the spawned entity, from [`next_entity_id`].
    ///
    /// It lives on the unit record because that record already follows the
    /// entity through index repairs; the id is retired with the record on
    /// despawn and never handed to another entity.
    id: u64,
}

// ---------------------------------------------------------------------------
// Wanted response staging
// ---------------------------------------------------------------------------

/// One wanted wave unit staged on a level police marker.
///
/// The wanted module decides *what* a wave asks for ([`SpawnSlot`]); staging
/// decides *where* it stands. The heist ([`Mission::spawn_slot`]) and the
/// free-roam host (`app.rs`) share this one assignment, so in either mode a
/// marker hosts at most one unit and the roster is bounded by what the level
/// authored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StagedUnit {
    /// The wave slot that requested the unit.
    pub slot: SpawnSlot,
    /// Index within the kind's marker list (`police_car_N` or `cop_N`).
    pub marker: usize,
    /// Staging marker position.
    pub pos: Vec3,
    /// Staging marker facing.
    pub yaw: f32,
}

/// The level's police staging markers for one unit kind, in level order:
/// `police_car_N` for cruisers, `cop_N` for foot cops.
pub fn response_markers<'a>(
    level: &'a Level,
    kind: UnitKind,
) -> impl Iterator<Item = &'a Marker> + 'a {
    level
        .markers_of(MarkerKind::CopSpawn)
        .filter(move |m| m.name.starts_with("police_car") == (kind == UnitKind::Cruiser))
}

/// Stages `slot` on the first free staging marker of its kind.
///
/// `used` holds the marker indices already occupied by units of the same kind,
/// in spawn order; the first free index wins, which is the deterministic order
/// [`Wanted::pending_spawns`] documents. Returns `None` when every marker is
/// taken - the level's staging is the cap on the line - or the marker position
/// is hostile (a non-finite spawn is never materialised).
pub fn stage_unit(level: &Level, slot: SpawnSlot, used: &[usize]) -> Option<StagedUnit> {
    let markers: Vec<&Marker> = response_markers(level, slot.kind).collect();
    let marker = (0..markers.len()).find(|index| !used.contains(index))?;
    let m = markers[marker];
    vec3_finite(m.pos).then_some(StagedUnit {
        slot,
        marker,
        pos: m.pos,
        yaw: m.yaw,
    })
}

/// Every component finite.
fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Stable render ids of the mission's free-standing actors.
///
/// The mission is the source of actor identity - it owns every actor list - so
/// it allocates one id per actor at creation and stamps it on the textured
/// batch before drawing ([`Mission::build_actors`]). Ids come from
/// [`next_entity_id`], which is process-unique: a checkpoint restart or a new
/// mission gets fresh ids and never inherits a previous actor's history.
///
/// Cops are not listed here: their id lives on the [`ResponseUnit`] that
/// spawned them, which already tracks the entity index across removals.
struct ActorRenderIds {
    player: u64,
    trevor: u64,
    brad: u64,
    /// Parallel to [`Mission::hostages`]; regenerated with the list.
    hostages: Vec<u64>,
}

impl ActorRenderIds {
    /// Allocates the fixed actors plus one id per spawned hostage.
    fn new(hostage_count: usize) -> Self {
        Self {
            player: next_entity_id(),
            trevor: next_entity_id(),
            brad: next_entity_id(),
            hostages: (0..hostage_count).map(|_| next_entity_id()).collect(),
        }
    }

    /// Gives a freshly spawned hostage list new ids.
    ///
    /// The old ids are simply not submitted any more; the object history drops
    /// them at the next frame start, so they are retired without reuse.
    fn respawn_hostages(&mut self, hostage_count: usize) {
        self.hostages = (0..hostage_count).map(|_| next_entity_id()).collect();
    }
}

impl Mission {
    pub fn new(level: &Level) -> Self {
        Self::with_suv_handling(level, None)
    }

    /// Same as [`Mission::new`], but the getaway SUV uses `suv_handling` when
    /// given (for example the `rancherxl` row of a local `handling.dat`).
    pub fn with_suv_handling(level: &Level, suv_handling: Option<HandlingConfig>) -> Self {
        let player = Player::new(PLAYER_SPAWN, PLAYER_SPAWN_YAW);
        let mut trevor = Companion::new(
            "TREVOR",
            "trevor",
            ow_math::Vec4::new(0.30, 0.42, 0.26, 1.0),
            crate::level::TREVOR_SPAWN,
            0.0,
        );
        let mut brad = Companion::new(
            "BRAD",
            "brad",
            ow_math::Vec4::new(0.42, 0.24, 0.18, 1.0),
            crate::level::BRAD_SPAWN,
            0.0,
        );
        trevor.follow_target = crate::level::TREVOR_SPAWN;
        brad.follow_target = crate::level::BRAD_SPAWN;

        let car = Self::build_suv(SUV_SPAWN, SUV_SPAWN_YAW, suv_handling.as_ref());
        let hostages = actors::spawn_hostages();
        // Render identity is allocated with the actors it names; see
        // [`ActorRenderIds`].
        let actor_ids = ActorRenderIds::new(hostages.len());
        // Baked once: every agent shares one navigation grid, and a later door
        // or collider change is applied by `Navigator::sync` instead.
        let navigator = Navigator::from_level(level);
        // The heist is the first mission on the director: one registered
        // definition, started before the first stage so the run is already on
        // objective 0 when the first frame ticks it.
        let mut director = MissionDirector::new();
        director
            .register(HEIST_MISSION_ID, heist_mission)
            .expect("the heist id is unique on a fresh director");
        director
            .start(HEIST_MISSION_ID)
            .expect("the heist definition is valid");
        // The authored content missions ride the same live director. They are
        // replaceable defaults (see `MissionDirector::register_default`) so
        // the library registry can still register them again.
        director.register_default(
            crate::missions::CHASE_MISSION_ID,
            crate::missions::chase_mission,
        );
        director.register_default(
            crate::missions::STEALTH_MISSION_ID,
            crate::missions::stealth_mission,
        );

        let mut m = Self {
            stage: Stage::ColdOpen,
            stage_time: 0.0,
            total_time: 0.0,
            player,
            trevor,
            brad,
            hostages,
            cops: Vec::new(),
            inventory: Self::starting_inventory(),
            pickups: Vec::new(),
            cash: 0,
            cash_collected: [false; 3],
            cops_killed: 0,
            cops_required: 6,
            car,
            in_vehicle: false,
            pursuits: Vec::new(),
            police_cars: Vec::new(),
            train: Train::new(),
            vault_open: false,
            c4_planted: false,
            c4_pos: Vec3::ZERO,
            objective: String::new(),
            subtitle: String::new(),
            subtitle_time: 0.0,
            interact_prompt: None,
            failed_reason: String::new(),
            checkpoint: None,
            last_checkpoint_name: "MISSION START",
            move_basis: 0.0,
            vel: Vec3::ZERO,
            grounded: true,
            aim_hold: 0.0,
            applied_recoil: (0.0, 0.0),
            camera_recoil: (0.0, 0.0),
            recoil_gated: false,
            camera_aim_reset: None,
            camera_reset: false,
            trigger_needs_sync: false,
            time_scale: 1.0,
            fade: 1.0,
            crash_done: false,
            stage_log: Vec::new(),
            wanted: Wanted::new(),
            director,
            last_beat_end: None,
            script_beat: None,
            navigator,
            response: Vec::new(),
            actor_ids,
            wanted_events: Vec::new(),
            hit_feedback: Vec::new(),
            getaway_path: level.getaway_path.clone(),
            camera_paths: level.camera_paths.clone(),
            suv_handling,
            // Room for the full police line and its simultaneous shots, so the
            // steady-state passes never grow (and therefore never allocate).
            companion_cops: Vec::with_capacity(16),
            cop_shots: Vec::with_capacity(16),
            shot_targets: Vec::with_capacity(16),
            // Grown by the first frame that carries events (a weapon cannot
            // queue more than its bounded cap), and never again afterwards.
            weapon_events: Vec::new(),
            rng: Rng::new(0x1BAD_B002_C0FF_EE01),
        };
        m.enter_stage(Stage::ColdOpen);
        m
    }

    /// Creates the getaway SUV, preferring `handling` over the built-in tuning.
    fn build_suv(pos: Vec3, yaw: f32, handling: Option<&HandlingConfig>) -> Car {
        match handling {
            Some(handling) => Car::suv_with_handling(pos, yaw, handling.clone()),
            None => Car::suv(pos, yaw),
        }
    }

    /// Inventory the mission starts with: the Rifle equipped (the mission's
    /// long-standing primary) and the sidearm carried in its own slot.
    fn starting_inventory() -> Inventory {
        let mut inventory = Inventory::with_only(WeaponKind::Rifle);
        inventory.give_weapon(WeaponKind::Pistol);
        inventory
    }

    /// The equipped weapon.
    pub fn weapon(&self) -> &Weapon {
        self.inventory.current()
    }

    /// The equipped weapon, mutably.
    pub fn weapon_mut(&mut self) -> &mut Weapon {
        self.inventory.current_mut()
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.stage, Stage::Passed)
    }

    pub fn is_failed(&self) -> bool {
        self.stage == Stage::Failed
    }

    /// Shots fired and hit summed over every carried weapon.
    ///
    /// Statistics belong to the inventory, not the equipped slot: shots
    /// fired with a weapon that is holstered afterwards must survive a
    /// checkpoint, and the accuracy on the result screen must cover the whole
    /// shootout instead of only whatever happens to be equipped at the end.
    pub fn inventory_shots(&self) -> (u32, u32) {
        WeaponSlot::ALL
            .into_iter()
            .filter_map(|slot| self.inventory.slot(slot))
            .fold((0u32, 0u32), |(fired, hit), weapon| {
                (
                    fired.saturating_add(weapon.shots_fired),
                    hit.saturating_add(weapon.shots_hit),
                )
            })
    }

    /// Accuracy over every carried weapon; zero before any shot was fired.
    pub fn accuracy(&self) -> f32 {
        let (fired, hit) = self.inventory_shots();
        if fired == 0 {
            0.0
        } else {
            hit as f32 / fired as f32
        }
    }

    // -- Stage plumbing ----------------------------------------------------

    fn set_stage(&mut self, stage: Stage) {
        if self.stage == stage {
            return;
        }
        self.enter_stage(stage);
    }

    /// Whether an authored content mission (any run but the heist) is active.
    ///
    /// While it is, the mission library owns the HUD objective line: content
    /// objectives write it from their enter hooks, so the heist stage machine
    /// must not overwrite it when it enters a stage or reaches a terminal one.
    /// The heist keeps the line whenever its own run is active.
    ///
    /// This is also the predicate behind [`Self::content_mission_position`]
    /// and the save rule ([`SavedMissionPosition`]): an active content mission
    /// is what makes `mission_stage` an objective index.
    pub fn content_mission_active(&self) -> bool {
        self.director
            .active_id()
            .is_some_and(|id| id != HEIST_MISSION_ID)
    }

    fn enter_stage(&mut self, stage: Stage) {
        self.stage = stage;
        self.stage_time = 0.0;
        self.stage_log.push(stage);
        println!("[MISSION] stage -> {}", stage.name());

        // A stage transition ends any beat from the previous stage: only the
        // police arrival owns one, and a stale beat could otherwise escalate
        // the wanted level after this stage's checkpoint was captured.
        if stage != Stage::PoliceArrival {
            self.script_beat = None;
        }

        // The content missions write their own HUD line from their enter
        // hooks; a heist stage entry while one is active must not replace it.
        if !self.content_mission_active() {
            self.objective = objective_text(stage).to_string();
        }
        self.interact_prompt = None;

        match stage {
            Stage::ColdOpen => {
                self.fade = 1.0;
                self.save_checkpoint(Stage::ColdOpen);
            }
            Stage::FollowTrevor => {
                self.fade = 1.0;
                self.save_checkpoint(Stage::FollowTrevor);
                self.say("TREVOR: Move up. Counter's on the left.", 3.5);
            }
            Stage::HostageControl => {
                self.save_checkpoint(Stage::HostageControl);
                self.say("MICHAEL: Everybody down! Hands where I can see them.", 3.5);
            }
            Stage::PlantC4 => {
                self.save_checkpoint(Stage::PlantC4);
                self.say("TREVOR: Vault's behind the counter. Plant it.", 3.0);
            }
            Stage::BlowVault => {
                self.save_checkpoint(Stage::BlowVault);
                self.say("MICHAEL: Get back. Blowing it.", 2.5);
            }
            Stage::CollectCash => {
                self.save_checkpoint(Stage::CollectCash);
                self.say("TREVOR: Grab everything. We need at least 170.", 3.0);
            }
            Stage::PoliceArrival => {
                self.save_checkpoint(Stage::PoliceArrival);
                self.say("BRAD: Police! They're on the street!", 3.0);
                self.start_police_beat();
            }
            Stage::StreetShootout => {
                self.save_checkpoint(Stage::StreetShootout);
                self.say("TREVOR: Light them up! Get to the truck!", 3.0);
                for c in &mut self.cops {
                    c.actor.alerted = true;
                }
                self.trevor.fighting = true;
                self.brad.fighting = true;
                // A shotgun waits by the getaway truck: reaching it after the
                // fight is the natural moment to pick it up, and it cannot
                // change the balance of the shootout itself. A restored
                // inventory that already owns it suppresses the spawn, so a
                // quick-load cannot farm its ammo reserve again.
                if !self.inventory.has_kind(WeaponKind::Shotgun)
                    && !self.pickups.iter().any(|p| p.kind == WeaponKind::Shotgun)
                {
                    self.pickups.push(WeaponPickup::new(
                        WeaponKind::Shotgun,
                        SUV_SPAWN + Vec3::new(2.0, 0.0, 0.0),
                    ));
                }
            }
            Stage::Getaway => {
                self.save_checkpoint(Stage::Getaway);
                self.say("MICHAEL: I'm driving. Get in!", 2.5);
            }
            Stage::TrainCrossing => {
                self.save_checkpoint(Stage::TrainCrossing);
                self.say("TREVOR: Train! TRAIN!", 2.0);
                self.train.start(38.0);
            }
            Stage::Passed => {
                if !self.content_mission_active() {
                    self.objective = "MISSION PASSED".into();
                }
                self.subtitle.clear();
                self.subtitle_time = 0.0;
            }
            Stage::Failed => {}
        }
    }

    fn say(&mut self, text: &str, seconds: f32) {
        self.subtitle = text.to_string();
        self.subtitle_time = seconds;
    }

    fn save_checkpoint(&mut self, stage: Stage) {
        self.last_checkpoint_name = stage.checkpoint();
        let (shots_fired, shots_hit) = self.inventory_shots();
        let mut reloads = [0.0; WeaponSlot::COUNT];
        for slot in WeaponSlot::ALL {
            if let Some(weapon) = self.inventory.slot(slot) {
                if weapon.is_reloading() {
                    reloads[slot.index()] = weapon.reload_progress();
                }
            }
        }
        self.checkpoint = Some(Checkpoint {
            stage,
            pos: self.player.position(),
            yaw: self.player.actor.yaw,
            health: self.player.health.max(45.0),
            cash: self.cash,
            magazine: self.weapon().in_magazine,
            reserve: self.weapon().reserve,
            inventory: Some(InventorySnapshot::capture(&self.inventory)),
            vault_open: self.vault_open,
            collected: self.cash_collected,
            cops_killed: self.cops_killed,
            in_vehicle: self.in_vehicle,
            car_pos: self.car.pos(),
            car_yaw: self.car.yaw,
            wanted: self.wanted.level(),
            shots_fired,
            shots_hit,
            reloads,
        });
    }

    /// Lets the definition's enter hook move the stage when the director is
    /// ahead of it.
    ///
    /// Forward only: a failed or passed mission never moves back, and a stage
    /// the machine already reached is never re-entered (that would replay its
    /// checkpoint and its scripted beat).
    fn director_enter_stage(&mut self, stage: Stage) {
        if self.stage.is_playing() && self.stage < stage {
            self.enter_stage(stage);
        }
    }

    /// Ticks the mission library run one frame.
    ///
    /// Called after the stage dispatch, so a transition a stage body made is
    /// seen by the run in the same frame. The director is taken out of the
    /// mission while a hook runs - a hook receives `&mut Mission`, which
    /// includes the director field - and put back afterwards; the heist hooks
    /// therefore only read the stage and never call back into the director.
    fn tick_director(&mut self, dt: f32) {
        let mut director = std::mem::take(&mut self.director);
        if Self::director_is_ahead(&director, self.stage) {
            Self::resync_run(&mut director, self, self.stage);
        }
        director.update(self, dt);
        self.director = director;
    }

    /// Re-aligns the director with `stage` after a checkpoint restore.
    fn resync_director(&mut self, stage: Stage) {
        let mut director = std::mem::take(&mut self.director);
        Self::resync_run(&mut director, self, stage);
        self.director = director;
    }

    /// Whether the run sits on an objective the stage machine already left.
    fn director_is_ahead(director: &MissionDirector<Mission>, stage: Stage) -> bool {
        let (Some(current), Some(rank)) = (
            director.current_id().and_then(heist_stage_index_of_name),
            heist_stage_index(stage),
        ) else {
            return false;
        };
        current > rank
    }

    /// Re-aligns `director` with `stage`.
    ///
    /// A failed run is rewound through the library's own checkpoint retry
    /// first, which keeps its history and banked rewards. It is then
    /// fast-forwarded with zero-time updates: every objective before the
    /// target sees the host already past it and completes, and the target's
    /// enter hook is a no-op because the host is already there. A run already
    /// past the target is restarted, because the retry is the library's only
    /// rewind.
    fn resync_run(director: &mut MissionDirector<Mission>, mission: &mut Mission, stage: Stage) {
        let target = match stage {
            Stage::Failed => None,
            Stage::Passed => Some(HEIST_STAGES.len()),
            playing => heist_stage_index(playing),
        };
        let Some(target) = target else {
            // A failed restore: let the run observe the failure at its
            // objective (a no-op if it already did).
            for _ in 0..=HEIST_STAGES.len() {
                if !director.is_running() {
                    break;
                }
                director.update(mission, 0.0);
            }
            return;
        };

        let _ = director.retry();
        let rank = match director.status() {
            Some(Status::Passed) => Some(HEIST_STAGES.len()),
            _ => director.current_id().and_then(heist_stage_index_of_name),
        };
        if rank.is_some_and(|rank| rank > target) || director.active_id().is_none() {
            if let Some(id) = director.active_id() {
                let _ = director.start(id);
            }
        }

        for _ in 0..=HEIST_STAGES.len() {
            let Some(current) = director.current_id().and_then(heist_stage_index_of_name) else {
                break;
            };
            if current >= target {
                break;
            }
            director.update(mission, 0.0);
        }
    }

    /// Restores the last checkpoint (R on the fail screen).
    pub fn restart_from_checkpoint(&mut self, level: &mut Level) -> Vec<MissionEvent> {
        let mut events = Vec::new();
        // Whether the run belongs to an authored content mission. Its position
        // is restored by `restore_mission_position` (mission id + objective
        // index) before this checkpoint, and the checkpoint's heist `Stage` is
        // only the save format's carrier: re-entering it would rewind the run
        // and overwrite the content objective.
        let content = self.content_mission_active();
        let cp = self.checkpoint.clone().unwrap_or(Checkpoint {
            stage: Stage::ColdOpen,
            pos: PLAYER_SPAWN,
            yaw: PLAYER_SPAWN_YAW,
            health: 100.0,
            cash: 0,
            magazine: 30,
            reserve: 240,
            inventory: None,
            vault_open: false,
            collected: [false; 3],
            cops_killed: 0,
            in_vehicle: false,
            car_pos: SUV_SPAWN,
            car_yaw: SUV_SPAWN_YAW,
            wanted: 0,
            shots_fired: 0,
            shots_hit: 0,
            reloads: [0.0; WeaponSlot::COUNT],
        });

        self.player = Player::new(cp.pos, cp.yaw);
        self.player.health = cp.health;
        self.player.actor.health = cp.health;
        self.cash = cp.cash;
        self.cash_collected = cp.collected;
        self.cops_killed = cp.cops_killed;
        // A checkpoint that carries an inventory restores every slot, its
        // ammo and the equipped one. One without (an old save, or a literal
        // built by an external caller) restores the single Rifle older builds
        // always used, with the legacy ammo pair.
        self.inventory = match cp.inventory {
            Some(snapshot) => snapshot.restore(),
            None => {
                let mut inventory = Inventory::with_only(WeaponKind::Rifle);
                let weapon = inventory.current_mut();
                weapon.in_magazine = cp.magazine;
                weapon.reserve = cp.reserve;
                inventory
            }
        };
        // The shootout statistics belong to the checkpoint too: dying in the
        // getaway must not wipe the accuracy of the shootout that preceded it,
        // and a save load restores exactly what its payload captured. A
        // checkpoint without the field (an old save, or a literal built by an
        // external caller) documents zero, so the loaded mission starts from
        // zero instead of inheriting the previous mission's accuracy.
        let weapon = self.weapon_mut();
        weapon.shots_fired = cp.shots_fired;
        weapon.shots_hit = cp.shots_hit;
        // A reload that was running when the checkpoint was saved resumes where
        // it left off, in every slot: the progress is private to the weapon, so
        // replay it through the public reload API instead of restoring a timer.
        for slot in WeaponSlot::ALL {
            let progress = cp.reloads[slot.index()];
            if progress <= 0.0 {
                continue;
            }
            let Some(weapon) = self.inventory.slot_mut(slot) else {
                continue;
            };
            weapon.begin_reload();
            if weapon.is_reloading() {
                let elapsed = weapon.spec().reload_time * progress;
                weapon.tick(elapsed);
            }
        }
        // The camera still carries the recoil applied before the restart and
        // the restored player faces `cp.yaw`. A restart has no camera, so the
        // correction is queued for the next update instead of being lost.
        self.camera_aim_reset = Some(cp.yaw);
        // A cinematic, look-at or shake from the failed attempt must not leak
        // into the restored spawn; the next update clears them on the camera.
        self.camera_reset = true;
        // The restored inventory was rebuilt from a snapshot with no trigger
        // state, so a fire button still held at the moment of death would read
        // as a fresh press on the restored spawn. The next update re-bases it
        // exactly like a stage transition does.
        self.trigger_needs_sync = true;
        self.applied_recoil = (0.0, 0.0);
        self.vel = Vec3::ZERO;
        self.grounded = true;
        self.car = Self::build_suv(cp.car_pos, cp.car_yaw, self.suv_handling.as_ref());
        self.in_vehicle = cp.in_vehicle;
        self.pursuits.clear();
        self.police_cars.clear();
        self.cops.clear();
        // The response units index into `police_cars`/`cops`: they must go
        // with them or a later despawn would remove somebody else's cop.
        self.response.clear();
        self.pickups.clear();
        self.hostages = actors::spawn_hostages();
        let hostage_count = self.hostages.len();
        self.actor_ids.respawn_hostages(hostage_count);
        self.trevor.fighting = false;
        self.brad.fighting = false;
        self.trevor.actor.health = self.trevor.actor.max_health;
        self.brad.actor.health = self.brad.actor.max_health;
        self.trevor.actor.feet = crate::level::TREVOR_SPAWN;
        self.brad.actor.feet = crate::level::BRAD_SPAWN;
        self.trevor.actor.state = ActorState::Idle;
        self.brad.actor.state = ActorState::Idle;
        self.time_scale = 1.0;
        self.crash_done = false;
        self.aim_hold = 0.0;
        // A fresh authority: a forced level re-seeds the star ladder, and no
        // wave from the failed attempt survives into the restored run.
        self.wanted = Wanted::new();
        self.wanted.force_level(cp.wanted);
        self.script_beat = None;
        self.failed_reason.clear();
        self.fade = 1.0;
        self.train = Train::new();
        self.getaway_path = level.getaway_path.clone();
        self.camera_paths = level.camera_paths.clone();

        if cp.vault_open {
            open_vault(level);
            // The vault door changed a collider tag: the shared bake must see
            // it before the rebuilt police line plans its first path.
            self.navigator.sync(level);
        }
        self.vault_open = cp.vault_open;
        // The checkpoint does not carry the C4: a BlowVault checkpoint is only
        // reachable with the charge already planted, and every later stage has
        // detonated it, so the stage decides. `vault_open` alone lost the
        // charge (and its position) when the detonation was retried.
        self.c4_planted = cp.vault_open || (!content && cp.stage == Stage::BlowVault);
        self.c4_pos = if self.c4_planted { C4_POS } else { Vec3::ZERO };

        // A street checkpoint must rebuild the police line, otherwise retrying
        // after death leaves the shootout with nothing to fight. The restored
        // level is materialised into the first response wave (a zero step: no
        // time passes, but the wave the forced level owes is spawned). Later
        // stages rebuild no line: the getaway is a pursuit, not a shootout.
        if !content && matches!(cp.stage, Stage::PoliceArrival | Stage::StreetShootout) {
            self.tick_wanted(0.0, level);
        }

        // Exactly one level re-upload per restart, whether or not the vault
        // was re-opened above.
        events.push(MissionEvent::LevelDirty);

        if content {
            // The content run was already positioned (mission id + objective
            // index) through `MissionRun::seek_to`; its next update enters the
            // restored objective. Entering a heist stage here would rewind the
            // run and replace the library's HUD line.
        } else {
            self.enter_stage(cp.stage);
            // The mission library run is re-aligned with the restored stage:
            // its progress is derived from the stage, so a fail-screen retry
            // or a loaded save cannot leave the run on another objective.
            self.resync_director(cp.stage);
        }

        // The fail screen stops the siren bed, and only the police-arrival
        // frame (or a live pursuit during the getaway) starts it again. A
        // street checkpoint restarts straight into the shootout, past that
        // frame, so the police line rebuilt above would fight in silence. The
        // loop call is idempotent: exactly one request cannot stack voices.
        if !content && self.stage == Stage::StreetShootout {
            events.push(MissionEvent::Loop(Sound::Siren));
        }

        events
    }

    /// Called by the app when the player dies or the truck is destroyed.
    fn fail(&mut self, reason: &str, events: &mut Vec<MissionEvent>) {
        if !self.stage.is_playing() {
            return;
        }
        self.failed_reason = reason.to_string();
        self.stage = Stage::Failed;
        self.script_beat = None;
        // Nothing decays on the fail screen (update returns early), so the
        // last line and prompt would stay frozen under "MISSION FAILED".
        self.subtitle.clear();
        self.subtitle_time = 0.0;
        self.interact_prompt = None;
        // The fail screen shows no wanted stars; a checkpoint restart restores
        // the level captured with the checkpoint.
        self.wanted.force_level(0);
        if !self.content_mission_active() {
            self.objective = "MISSION FAILED".into();
        }
        self.stage_log.push(Stage::Failed);
        println!("[MISSION] stage -> Failed ({})", reason);
        events.push(MissionEvent::Sound(Sound::Impact));
        events.push(MissionEvent::StopLoop(Sound::Siren));
        events.push(MissionEvent::StopLoop(Sound::Wind));
    }

    // -- Per-frame ---------------------------------------------------------

    pub fn update(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        let scaled = dt * self.time_scale;
        self.total_time += scaled;
        self.stage_time += scaled;
        self.subtitle_time = (self.subtitle_time - dt).max(0.0);
        if self.subtitle_time <= 0.0 {
            self.subtitle.clear();
        }
        self.fade = (self.fade - dt * 1.6).max(0.0);

        if self.stage == Stage::Failed {
            self.player.tick(dt);
            // The latch depends on the stage, so the fail screen must settle
            // it too: skipping it would freeze the night chase's lights on.
            self.latch_headlights();
            self.release_scripted_camera(dt, camera);
            return;
        }

        // A restart queued the effect reset (it has no camera): a cinematic,
        // look-at or shake from the failed attempt must not survive into the
        // restored spawn.
        if std::mem::take(&mut self.camera_reset) {
            camera.reset_effects();
        }
        // A restart queued the aim correction (it has no camera): return the
        // recoil the camera absorbed and face the restored player.
        self.apply_queued_aim_reset(camera);

        // Camera look is always live (cutscenes ignore it internally).
        camera.apply_look(input.look_yaw, input.look_pitch);

        self.inventory.tick(dt);
        // Outside the shootout nothing feeds the trigger latch, so re-base it
        // on the held state: a press made elsewhere (or a trigger held through
        // a stage transition) must not fire when the shootout starts.
        //
        // A checkpoint restart needs the same re-base even inside the shootout:
        // the restored inventory comes from a snapshot with no trigger state, so
        // a held button would otherwise be a fresh press on the restored spawn.
        let restored = std::mem::take(&mut self.trigger_needs_sync);
        if restored || self.stage != Stage::StreetShootout {
            self.inventory.current_mut().sync_trigger(input.shoot);
        }
        self.player.tick(dt);
        for h in &mut self.hostages {
            h.update(dt, level, self.player.position());
        }

        match self.stage {
            Stage::ColdOpen => self.update_cold_open(dt, input, level, camera, events),
            Stage::FollowTrevor => self.update_follow_trevor(dt, input, level, camera),
            Stage::HostageControl => self.update_hostage_control(dt, input, level, camera),
            Stage::PlantC4 => self.update_plant_c4(dt, input, level, camera, events),
            Stage::BlowVault => self.update_blow_vault(dt, input, level, camera, events),
            Stage::CollectCash => self.update_collect_cash(dt, input, level, camera, events),
            Stage::PoliceArrival => self.update_police_arrival(dt, level, camera, events),
            Stage::StreetShootout => self.update_shootout(dt, input, level, camera, events),
            Stage::Getaway => self.update_getaway(dt, input, level, camera, events),
            Stage::TrainCrossing => self.update_train_crossing(dt, input, level, camera, events),
            Stage::Passed | Stage::Failed => {}
        }
        // The wanted authority simulates only where the heist's police response
        // is live: in the police stages it ages waves and decides the level, in
        // the getaway the scripted pursuit owns the street instead.
        if self.wanted_response_active() {
            self.tick_wanted(scaled, level);
        }
        // A stage transition may have ended the cinematic that owned the
        // camera: release it before the rest of the frame reads the view.
        self.release_scripted_camera(dt, camera);

        self.update_pickups(dt, camera);

        // Weapon events are queued by `tick` in every stage (reload start and
        // finish, dry fire), so drain them once per frame: the bounded queue
        // must not sit stale outside the shootout until a restart discards it.
        // In the shootout `try_player_shot` already drained them with the
        // fired direction, so this only picks up leftovers (e.g. a manual
        // reload started after the shot).
        let origin = self.player.eye();
        let dir = camera.aim_dir();
        self.drain_weapon_events(origin, dir, events);

        // Apply the spring-damper recoil as a delta: the shot punches the aim,
        // and the recovery gives it back without double-counting the offset.
        self.apply_recoil(camera);

        // Companions and police always simulate while the mission is running.
        self.update_companions(scaled, level, events);
        self.update_cops(scaled, level, events);
        self.check_death(events);
        // The mission library run follows the stage machine last, so a
        // transition or a death from this frame is recorded (or failed) in the
        // same frame instead of waiting for the next one.
        self.tick_director(scaled);

        // Headlights follow the time of day: on at dusk and for the night
        // chase/finale, off in the flat daylight street scenes.
        self.latch_headlights();
    }

    /// Latches the headlight state onto every vehicle. Also runs on the fail
    /// screen, where the stage no longer selects the night lights.
    fn latch_headlights(&mut self) {
        let headlights = self.headlights_on();
        self.car.headlights_on = headlights;
        for car in &mut self.police_cars {
            car.headlights_on = headlights;
        }
        for pursuit in &mut self.pursuits {
            pursuit.car.headlights_on = headlights;
        }
    }

    /// Whether vehicles should run their headlights: dusk exterior scenes and
    /// the getaway/train finale, which play as night chases.
    fn headlights_on(&self) -> bool {
        matches!(self.env_for_player(), crate::render::Env::BlizzardDusk)
            || matches!(self.stage, Stage::Getaway | Stage::TrainCrossing)
    }

    /// Advances the active OWSC mission beat, if any.
    ///
    /// Native callbacks queue wanted-level and subtitle changes on the beat
    /// bridge; they are drained here, so every native call mutates mission
    /// state exactly once. No-op before the beat starts and after it finishes.
    pub fn tick_script(&mut self, dt: f32, events: &mut Vec<MissionEvent>) {
        let Some(mut beat) = self.script_beat.take() else {
            return;
        };
        if !self.stage.is_playing() {
            return;
        }

        // Let the stage's opening line play before the beat escalates: the
        // beat's first armed action replaces the subtitle, so the delay is the
        // line's remaining time captured when the beat started.
        if beat.manager.context.total_time >= beat.arm_after {
            beat.manager.context.set_global(BEAT_ARMED_GLOBAL, 1);
        }
        // The manager drops finished fibers at the end of this call, taking a
        // faulted VM's error with them: keep the first fault so the beat end
        // below can still name the fiber and its error.
        for fiber in beat.manager.update(dt) {
            if fiber.last_error.is_some() && beat.fault.is_none() {
                beat.fault = Some(fiber);
            }
        }

        let (wanted, subtitle) = {
            let mut state = beat.bridge.lock().expect("script beat bridge poisoned");
            (state.pending_wanted.take(), state.pending_subtitle.take())
        };
        if let Some(level) = wanted {
            // The first escalation appears at once (there is no lower star to
            // fill from); later ones ramp from the previous level so the HUD
            // shows the fractional phase instead of a pop.
            beat.wanted_ramp = if self.wanted.level() == 0 { 1.0 } else { 0.0 };
            // The script only *forces* the level; the wanted module keeps
            // owning the star ladder, the decay and the response waves.
            self.wanted.force_level(level);
            events.push(MissionEvent::Shake(0.04 * level as f32));
        }
        if let Some((text, seconds)) = subtitle {
            self.say(&text, seconds);
        }

        // Advance the star fill; a non-finite or negative step freezes it like
        // every other animation clock in the prologue.
        let step = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        beat.wanted_ramp = (beat.wanted_ramp + step / WANTED_RAMP_SECONDS).min(1.0);

        if beat.manager.active_fiber_count() > 0 {
            self.script_beat = Some(beat);
        } else {
            // The manager has already dropped the finished fibers (and their
            // VM errors), so classify from the fault kept on the beat.
            let fault: &[FinishedFiber] = match &beat.fault {
                Some(fault) => std::slice::from_ref(fault),
                None => &[],
            };
            let end = BeatEnd::classify(self.wanted.level(), fault);
            match &end {
                BeatEnd::Completed => {
                    println!(
                        "[MISSION] script beat ended (wanted {})",
                        self.wanted.level()
                    );
                }
                BeatEnd::Truncated => eprintln!(
                    "[MISSION] script beat ended before its final escalation \
                     (wanted {}, expected {}): the VM was truncated or returned \
                     early without reporting a fault",
                    self.wanted.level(),
                    POLICE_BEAT_FINAL_WANTED
                ),
                BeatEnd::Faulted { fiber, error } => eprintln!(
                    "[MISSION] script beat ended on a VM fault in fiber '{fiber}': \
                     {error} (wanted {}, expected {})",
                    self.wanted.level(),
                    POLICE_BEAT_FINAL_WANTED
                ),
            }
            self.last_beat_end = Some(end);
        }
    }

    /// Spawns the OWSC beat that scripts the police-arrival escalation.
    fn start_police_beat(&mut self) {
        let bridge = Arc::new(Mutex::new(BeatBridge::default()));
        let registry = beat_native_registry(Arc::clone(&bridge));
        let mut manager = ScriptManager::new();
        manager.spawn_vm(
            "ProloguePoliceArrival",
            ScriptVm::new(police_arrival_program(), registry),
        );
        // The beat overwrites the subtitle as soon as it arms, so hold it back
        // for exactly the time the stage's opening line still needs.
        let arm_after = self.subtitle_time.max(0.0);
        // A new beat owns the end report: a stale fault from the previous run
        // must not be attributed to it.
        self.last_beat_end = None;
        self.script_beat = Some(ScriptBeat {
            manager,
            bridge,
            arm_after,
            wanted_ramp: 1.0,
            fault: None,
        });
    }

    // -- Stage implementations --------------------------------------------

    fn update_cold_open(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        camera.set_mode(CameraMode::Cutscene);
        if self.camera_path("cold_open").is_some() {
            // Keep the gameplay pose live under the rail: the cinematic blends
            // in from it, back out to it, and a malformed path resumes on it.
            camera.update_follow(dt, level, self.player.position(), self.player.actor.yaw, 0.0);
            self.drive_camera_rail(dt, camera, "cold_open");
        }
        if self.stage_time < dt * 1.5 {
            events.push(MissionEvent::Loop(Sound::Wind));
        }
        if self.stage_time > 8.0 || input.enter_exit || input.interact {
            events.push(MissionEvent::StopLoop(Sound::Wind));
            self.set_stage(Stage::FollowTrevor);
        }
    }

    fn update_follow_trevor(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
    ) {
        self.camera_on_foot(dt, input, level, camera);

        let teller = TELLER_POS + Vec3::new(-1.8, 0.0, 0.0);
        if dist_xz(self.trevor.actor.feet, teller) > 0.8 {
            self.trevor.actor.steer_to(level, teller, 2.6, dt);
        } else {
            self.trevor.actor.vel = Vec3::ZERO;
            self.trevor.actor.state = ActorState::Idle;
            self.trevor.actor.yaw = std::f32::consts::PI;
        }
        self.trevor.follow_target = teller;
        self.brad.follow_target = teller + Vec3::new(3.0, 0.0, -0.5);

        if let Some(m) = level.marker("teller") {
            if dist_xz(self.player.position(), m.pos) <= m.radius {
                self.set_stage(Stage::HostageControl);
            }
        }
    }

    fn update_hostage_control(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
    ) {
        self.camera_on_foot(dt, input, level, camera);
        if input.aim {
            self.aim_hold += dt;
        } else {
            self.aim_hold = (self.aim_hold - dt * 0.6).max(0.0);
        }
        self.trevor.actor.yaw = std::f32::consts::PI;
        self.brad.actor.yaw = std::f32::consts::PI;

        if self.aim_hold >= 2.0 {
            self.set_stage(Stage::PlantC4);
        }
    }

    fn update_plant_c4(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        self.camera_on_foot(dt, input, level, camera);
        self.trevor.follow_target = Vec3::new(-2.0, 0.0, VAULT_DOOR_Z - 4.0);
        self.brad.follow_target = Vec3::new(2.4, 0.0, VAULT_DOOR_Z - 4.5);

        let near = level
            .marker("vault")
            .map(|m| dist_xz(self.player.position(), m.pos) <= m.radius)
            .unwrap_or(false);

        self.interact_prompt = if near {
            Some("PRESS [E] TO PLANT THE C4".into())
        } else {
            None
        };

        if near && input.interact {
            self.c4_planted = true;
            self.c4_pos = C4_POS;
            events.push(MissionEvent::Sound(Sound::Impact));
            self.set_stage(Stage::BlowVault);
        }
    }

    fn update_blow_vault(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        self.camera_on_foot(dt, input, level, camera);

        let dist = dist_xz(self.player.position(), Vec3::new(0.0, 0.0, VAULT_DOOR_Z));
        let clear = dist > 4.5;

        self.interact_prompt = Some(if clear {
            "PRESS [F] OR FIRE TO DETONATE".into()
        } else {
            "GET BACK FROM THE DOOR".into()
        });

        let fired = input.shoot && self.inventory.current().can_fire();
        if clear && (input.enter_exit || fired) {
            open_vault(level);
            // The door became walkable: bring the shared navigation bake up to
            // date before a cop plans its next path. A door tag flip is the
            // navigator's incremental case, not a re-bake.
            self.navigator.sync(level);
            events.push(MissionEvent::LevelDirty);
            self.vault_open = true;
            self.set_stage(Stage::CollectCash);
        }
    }

    fn update_collect_cash(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        self.camera_on_foot(dt, input, level, camera);
        self.trevor.follow_target = Vec3::new(-2.0, 0.0, VAULT_DOOR_Z + 4.0);
        self.brad.follow_target = Vec3::new(2.4, 0.0, VAULT_DOOR_Z + 3.6);

        let p = self.player.position();
        for (i, &(pos, value)) in CASH_PILES.iter().enumerate() {
            if self.cash_collected[i] {
                continue;
            }
            if dist_xz(p, pos) < 2.2 {
                self.cash_collected[i] = true;
                self.cash += value;
                events.push(MissionEvent::CashBurst(pos + Vec3::new(0.0, 0.4, 0.0)));
                events.push(MissionEvent::Sound(Sound::Cash));
            }
        }

        if self.cash >= CASH_REQUIRED {
            self.set_stage(Stage::PoliceArrival);
        }
    }

    fn update_police_arrival(
        &mut self,
        dt: f32,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        camera.set_mode(CameraMode::Cutscene);
        if self.camera_path("police_arrival").is_some() {
            camera.update_follow(dt, level, self.player.position(), self.player.actor.yaw, 0.0);
            self.drive_camera_rail(dt, camera, "police_arrival");
            // Keep the arriving cruisers centred: the rail frames the street,
            // and the look-at layer tracks the middle cruiser onto its spot.
            if let Some(m) = level.marker("police_car_1") {
                camera.set_look_at(m.pos + Vec3::new(0.0, 1.2, 0.0), 1.0);
            }
        }
        if self.stage_time < dt * 1.5 {
            events.push(MissionEvent::Loop(Sound::Siren));
            self.reconcile_police_response(level);
        }
        if self.stage_time > 5.0 {
            self.set_stage(Stage::StreetShootout);
        }
    }

    fn update_shootout(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        self.camera_on_foot(dt, input, level, camera);

        // Feed the trigger state every frame: try_fire latches the press for
        // semi-auto and enforces the fire rate and reload gates itself.
        self.try_player_shot(input.aim, input.shoot, level, camera, events);
        if input.reload {
            self.inventory.current_mut().begin_reload();
        }

        let suv_near = level
            .marker("suv")
            .map(|m| dist_xz(self.player.position(), m.pos) <= m.radius)
            .unwrap_or(false);
        let cleared = self.cops_killed >= self.cops_required;

        self.interact_prompt = if cleared && suv_near {
            Some("PRESS [E] TO GET IN THE TRUCK".into())
        } else if cleared {
            Some("HEAD FOR THE GETAWAY TRUCK".into())
        } else {
            None
        };

        if cleared && suv_near && input.interact {
            self.enter_vehicle(events);
            self.set_stage(Stage::Getaway);
        }
    }

    fn update_getaway(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        if self.in_vehicle {
            self.drive_vehicle(dt, input, level, camera, events);
        } else {
            self.camera_on_foot(dt, input, level, camera);
            if dist_xz(self.player.position(), self.car.pos()) < 3.0 {
                self.enter_vehicle(events);
            }
        }

        self.update_pursuits(dt, events);

        if self.pursuits.len() < 2 && self.stage_time > 3.0 {
            self.spawn_pursuit();
        }

        let p = if self.in_vehicle {
            self.car.pos()
        } else {
            self.player.position()
        };
        if dist_xz(p, TRAIN_TRIGGER) <= TRAIN_TRIGGER_RADIUS {
            self.set_stage(Stage::TrainCrossing);
        }
    }

    fn update_train_crossing(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &mut Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        let t = self.stage_time;

        if t < 1.2 {
            if self.in_vehicle {
                self.drive_vehicle(dt, input, level, camera, events);
            }
            if !self.train.horn_played {
                self.train.horn_played = true;
                events.push(MissionEvent::Sound(Sound::TrainHorn));
            }
            self.train.update(dt);
        } else if t < 3.4 {
            self.time_scale = 0.35;
            if self.in_vehicle {
                self.drive_vehicle(dt * self.time_scale, input, level, camera, events);
            }
            self.train.update(dt * self.time_scale);
            camera.add_shake(dt * 2.4);
        } else {
            if !self.crash_done {
                self.crash_done = true;
                events.push(MissionEvent::Sound(Sound::TrainCrash));
                events.push(MissionEvent::Shake(1.0));
                events.push(MissionEvent::Flash(0.9));
                self.car.damage(self.car.max_health);
                camera.add_shake(1.0);
            }
            self.time_scale = 1.0;
            self.fade = (self.fade + dt * 1.4).min(1.0);
            self.train.update(dt * 0.4);
            camera.set_mode(CameraMode::Cutscene);
            if self.camera_path("train_finale").is_some() {
                // Keep the gameplay pose live under the rail so the finale
                // blends back into gameplay instead of a stale frame.
                if self.in_vehicle {
                    camera.update_vehicle(dt, level, self.car.pos(), self.car.yaw, self.car.speed());
                } else {
                    camera.update_follow(
                        dt,
                        level,
                        self.player.position(),
                        self.player.actor.yaw,
                        0.0,
                    );
                }
                self.drive_camera_rail(dt, camera, "train_finale");
            }
            if t > 6.4 {
                self.time_scale = 1.0;
                self.set_stage(Stage::Passed);
            }
        }
    }

    // -- Player control ----------------------------------------------------

    fn camera_on_foot(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &Level,
        camera: &mut CameraRig,
    ) {
        if self.in_vehicle {
            return;
        }
        camera.set_mode(if input.aim {
            CameraMode::Aim
        } else {
            CameraMode::ThirdPerson
        });
        self.move_basis = camera.yaw;
        self.move_player(dt, input, level);

        if input.aim {
            self.player.actor.yaw = camera.yaw;
            self.player.actor.state = ActorState::Aim;
        }
        // Only the shootout can actually fire: elsewhere the Shoot pose would
        // mime a shot with no ammo, sound or FX.
        if self.stage == Stage::StreetShootout
            && input.shoot
            && self.inventory.current().can_fire()
            && !self.inventory.current().is_reloading()
        {
            self.player.actor.state = ActorState::Shoot;
        }

        let speed = self.player.actor.speed();
        camera.update_follow(dt, level, self.player.position(), self.player.actor.yaw, speed);
    }

    fn move_player(&mut self, dt: f32, input: &PlayerInput, level: &Level) {
        if !self.player.alive {
            return;
        }

        let mut wish = Vec3::ZERO;
        if input.is_moving() {
            wish = Vec3::new(input.right, 0.0, input.forward);
            if wish.length() > 1.0 {
                wish = wish.normalize();
            }
        }

        let (sy, cy) = (self.move_basis.sin(), self.move_basis.cos());
        let world = Vec3::new(sy * wish.z + cy * wish.x, 0.0, cy * wish.z - sy * wish.x);

        let target_speed = if input.aim {
            2.4
        } else if input.sprint {
            8.2
        } else {
            4.9
        };

        let accel = 34.0;
        let desired = world * target_speed;
        let delta = desired - Vec3::new(self.vel.x, 0.0, self.vel.z);
        let max_step = accel * dt;
        let dv = if delta.length() > max_step {
            delta.normalize() * max_step
        } else {
            delta
        };
        self.vel.x += dv.x;
        self.vel.z += dv.z;

        if !input.is_moving() {
            let damp = (1.0 - 12.0 * dt).clamp(0.0, 1.0);
            self.vel.x *= damp;
            self.vel.z *= damp;
        }

        self.vel.y -= 19.6 * dt;
        if self.grounded && input.jump {
            self.vel.y = 6.0;
            self.grounded = false;
        }

        let delta = self.vel * dt;
        let mut cap = self.player.actor.capsule();
        let res = collision::move_capsule(level, &mut cap, delta);
        self.player.actor.feet = cap.feet;
        self.grounded = res.grounded;
        if res.grounded && self.vel.y < 0.0 {
            self.vel.y = 0.0;
        }
        if res.hit_ceiling && self.vel.y > 0.0 {
            self.vel.y = 0.0;
        }
        if res.hit_wall {
            self.vel.x *= 0.4;
            self.vel.z *= 0.4;
        }

        if !input.aim && input.is_moving() {
            let face = world.x.atan2(world.z);
            self.player.actor.yaw = actors::approach_angle(self.player.actor.yaw, face, 12.0 * dt);
        }

        let speed = (self.vel.x * self.vel.x + self.vel.z * self.vel.z).sqrt();
        self.player.actor.vel = Vec3::new(self.vel.x, 0.0, self.vel.z);
        if !input.aim {
            self.player.actor.state = if speed > 0.3 {
                if speed > 6.0 {
                    ActorState::Run
                } else {
                    ActorState::Walk
                }
            } else {
                ActorState::Idle
            };
        }
    }

    fn drive_vehicle(
        &mut self,
        dt: f32,
        input: &PlayerInput,
        level: &Level,
        camera: &mut CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        camera.set_mode(CameraMode::Vehicle);
        let throttle = input.forward.max(0.0);
        let brake = (-input.forward).max(0.0);
        let handbrake = input.jump;
        let steer = input.right;

        self.car.drive(dt, throttle, brake, handbrake, steer, 0.0);

        let pos = self.car.pos();
        camera.update_vehicle(dt, level, pos, self.car.yaw, self.car.speed());
        self.player.actor.feet = pos;
        self.player.actor.yaw = self.car.yaw;

        if self.car.destroyed && self.stage == Stage::Getaway {
            events.push(MissionEvent::Sound(Sound::Explosion));
            events.push(MissionEvent::Explosion(pos));
            self.fail("The getaway truck was destroyed", events);
        }
    }

    fn enter_vehicle(&mut self, events: &mut Vec<MissionEvent>) {
        self.in_vehicle = true;
        self.player.actor.state = ActorState::Idle;
        self.vel = Vec3::ZERO;
        events.push(MissionEvent::Sound(Sound::Impact));
        self.spawn_pursuit();
        self.spawn_pursuit();
    }

    // -- AI ----------------------------------------------------------------

    fn update_companions(&mut self, dt: f32, level: &Level, events: &mut Vec<MissionEvent>) {
        if dt <= 0.0 {
            return;
        }
        // Combat only belongs to the street shootout: once the player leaves
        // in the truck, a companion must not keep killing cops (which would
        // inflate the final count and play rifle audio at the player's eye).
        if self.stage != Stage::StreetShootout {
            self.trevor.fighting = false;
            self.brad.fighting = false;
        }
        let mut cops = std::mem::take(&mut self.companion_cops);
        cops.clear();
        cops.extend(self.cops.iter().map(|c| (c.actor.feet, c.actor.is_alive())));

        if self.stage == Stage::StreetShootout {
            let p = self.player.position();
            let yaw = self.player.actor.yaw;
            let right = Vec3::new(yaw.cos(), 0.0, -yaw.sin());
            self.trevor.follow_target = p + right * -2.2;
            self.brad.follow_target = p + right * 2.2;
        } else if self.stage < Stage::StreetShootout {
            let p = self.player.position();
            let yaw = self.player.actor.yaw;
            let right = Vec3::new(yaw.cos(), 0.0, -yaw.sin());
            let back = Vec3::new(-yaw.sin(), 0.0, -yaw.cos());
            self.trevor.follow_target = p + right * -1.6 + back * 1.4;
            self.brad.follow_target = p + right * 1.7 + back * 1.7;
        }

        if let Some((origin, dir, dmg)) = self.trevor.update(dt, level, &cops, &mut self.rng) {
            self.resolve_companion_shot(origin, dir, dmg, events);
            events.push(MissionEvent::Sound(Sound::Rifle));
        }
        if let Some((origin, dir, dmg)) = self.brad.update(dt, level, &cops, &mut self.rng) {
            self.resolve_companion_shot(origin, dir, dmg, events);
            events.push(MissionEvent::Sound(Sound::Rifle));
        }
        self.companion_cops = cops;
    }

    fn resolve_companion_shot(
        &mut self,
        origin: Vec3,
        dir: Vec3,
        damage: f32,
        events: &mut Vec<MissionEvent>,
    ) {
        let mut best: Option<(usize, f32)> = None;
        for (i, c) in self.cops.iter().enumerate() {
            if !c.actor.is_alive() {
                continue;
            }
            if let Some(t) =
                ray_capsule(origin, dir, c.actor.feet, PLAYER_RADIUS, PLAYER_HEIGHT, 80.0)
            {
                if best.is_none_or(|b| t < b.1) {
                    best = Some((i, t));
                }
            }
        }
        if let Some((i, _)) = best {
            let killed = self.cops[i].damage(damage);
            if killed {
                self.cops_killed += 1;
                events.push(MissionEvent::Sound(Sound::Impact));
            }
        }
    }

    fn update_cops(&mut self, dt: f32, level: &Level, events: &mut Vec<MissionEvent>) {
        if dt <= 0.0 || self.cops.is_empty() {
            return;
        }
        let feet = self.player.position();
        let mut shots = std::mem::take(&mut self.cop_shots);
        shots.clear();
        // One bake is shared by the whole line: a cop plans around the bank
        // wall (and through the vault once it is open) instead of steering
        // straight at the player. Without a navigator the cop falls back to
        // the same straight-line update, so the seam is behaviour-preserving
        // for an empty level.
        let nav = &mut self.navigator;
        for c in &mut self.cops {
            if let Some(s) = c.update_with_nav(dt, level, feet, &mut self.rng, nav) {
                shots.push(s);
            }
        }
        for (origin, dir, dmg) in &shots {
            events.push(MissionEvent::Sound(Sound::Pistol));
            if ray_capsule(*origin, *dir, feet, PLAYER_RADIUS, PLAYER_HEIGHT, 70.0).is_some() {
                if self.player.damage(*dmg) {
                    self.fail("Michael was killed", events);
                } else {
                    events.push(MissionEvent::Shake(0.10));
                }
            }
        }
        self.cop_shots = shots;
    }

    fn update_pursuits(&mut self, dt: f32, events: &mut Vec<MissionEvent>) {
        let target = self.car.pos();
        // Each cruiser snapshots the escape route in [`Self::spawn_pursuit`] and
        // only advances its own cursor afterwards, and the only code that
        // replaces `getaway_path` (a checkpoint restart) clears the pursuits
        // first, so re-cloning the route into every cruiser every frame was
        // pure per-frame work with no observable effect.
        for p in &mut self.pursuits {
            p.update(dt, target, 24.0, 0.0);
        }
        if !self.pursuits.is_empty() {
            events.push(MissionEvent::Loop(Sound::Siren));
        }
    }

    // -- Combat ------------------------------------------------------------

    /// Fires the player's weapon for this frame and resolves the shot.
    ///
    /// [`Weapon::try_fire`] owns the trigger semantics (semi needs a fresh
    /// press, auto keeps firing), the fire rate and the reload gate, and
    /// returns the spread it sampled, so the mission's cone is exactly the
    /// weapon's. [`hitscan`] resolves the level and every live cop at once and
    /// returns only the nearest hit, so damage is applied exactly once.
    ///
    /// The resolved hit is handed back to the weapon with
    /// [`Weapon::record_hit`] instead of being converted here: the weapon's
    /// event stream is the one place a `Hit` becomes a [`WeaponEvent`], and the
    /// same drain that maps muzzle flashes then maps the hit.
    fn try_player_shot(
        &mut self,
        aiming: bool,
        trigger: bool,
        level: &Level,
        camera: &CameraRig,
        events: &mut Vec<MissionEvent>,
    ) {
        // Defense in depth, independent of the caller's stage: a dead player,
        // or one the vehicle camera owns, cannot fire.
        if !self.player.alive || self.in_vehicle {
            self.inventory.current_mut().sync_trigger(trigger);
            return;
        }
        let origin = self.player.eye();
        let forward = camera.aim_dir();
        let spread = self.inventory.current_mut().try_fire(aiming, trigger);
        let dir = match spread {
            Some(spread) => spread_dir(forward, spread, &mut self.rng),
            None => forward,
        };
        // Muzzle flash, dry fire and reload events are queued either way; the
        // muzzle sits on the fired ray, not on the camera axis.
        self.drain_weapon_events(origin, dir, events);
        if spread.is_none() {
            return;
        }

        let spec = self.inventory.current().spec();
        let mut targets = std::mem::take(&mut self.shot_targets);
        targets.clear();
        targets.extend(
            self.cops
                .iter()
                .map(|c| (c.actor.feet, PLAYER_RADIUS, PLAYER_HEIGHT, c.actor.is_alive())),
        );
        let hit = hitscan(level, origin, dir, &spec, &targets);
        // The buffer belongs to the mission, not to this shot: put it back
        // before resolving so the next shot reuses it.
        self.shot_targets = targets;

        if let Some(hit) = hit {
            if let Some(idx) = hit.actor {
                let killed = self.cops[idx].damage(hit.damage);
                self.inventory.current_mut().shots_hit += 1;
                if killed {
                    self.cops_killed += 1;
                    events.push(MissionEvent::Sound(Sound::Impact));
                }
            }
            // `hit` is already the nearest target, so this FX (and the damage
            // above) belongs to exactly one actor or wall. The hit joins the
            // weapon's own event stream: `record_hit` converts it once and the
            // drain maps it exactly like the trigger events above, so the
            // mission never builds a `WeaponEvent` from a `Hit` itself.
            self.inventory.current_mut().record_hit(Some(hit));
            self.drain_weapon_events(origin, dir, events);
        }
    }

    /// Moves every queued [`WeaponEvent`] into the mission's FX event stream.
    ///
    /// The buffer is `take`n out for the drain and put back before returning:
    /// [`Self::push_weapon_event`] needs `&mut self`, so the events cannot be
    /// iterated while they are mapped. Nothing allocates once the buffer has
    /// grown to its working size, and [`Inventory::drain_events_into`] keeps the
    /// weapon queues' own capacity (`Inventory::take_events` would hand every
    /// queue's allocation away, reallocating it on the next shot).
    fn drain_weapon_events(&mut self, origin: Vec3, dir: Vec3, events: &mut Vec<MissionEvent>) {
        let mut buf = std::mem::take(&mut self.weapon_events);
        buf.clear();
        self.inventory.drain_events_into(&mut buf);
        for event in buf.drain(..) {
            self.push_weapon_event(event, origin, dir, events);
        }
        self.weapon_events = buf;
    }

    /// Maps one weapon event onto the existing [`MissionEvent`] FX variants.
    fn push_weapon_event(
        &mut self,
        event: WeaponEvent,
        origin: Vec3,
        dir: Vec3,
        events: &mut Vec<MissionEvent>,
    ) {
        match event {
            WeaponEvent::MuzzleFlash => {
                events.push(MissionEvent::MuzzleFlash(origin + dir * 0.6, dir));
                events.push(MissionEvent::Sound(Sound::Rifle));
            }
            WeaponEvent::Impact { point, normal } => {
                events.push(MissionEvent::Impact(point, normal));
            }
            WeaponEvent::ActorHit {
                point,
                normal,
                headshot,
                ..
            } => {
                self.hit_feedback.push(if headshot {
                    HitFeedback::Headshot
                } else {
                    HitFeedback::Body
                });
                events.push(MissionEvent::Blood(point, normal));
                if headshot {
                    events.push(MissionEvent::Shake(0.08));
                }
            }
            // A collected pickup is felt: a click, a short confirmation line
            // and the auto-equip the pickup path already performed.
            WeaponEvent::Pickup { kind, ammo, .. } => {
                events.push(MissionEvent::Sound(Sound::Impact));
                let name = kind.spec().name;
                if ammo == 0 {
                    self.say(&format!("PICKED UP {name}"), 2.0);
                } else {
                    self.say(&format!("{name} +{ammo} AMMO"), 2.0);
                }
            }
            // No dedicated FX/audio for these yet; draining them keeps the
            // weapon's bounded event queue from going stale.
            WeaponEvent::DryFire
            | WeaponEvent::ReloadStarted
            | WeaponEvent::ReloadFinished
            | WeaponEvent::ReloadCancelled => {}
        }
    }

    /// Applies the change in the weapon's spring-damper recoil to the aim.
    ///
    /// Only the delta is added each frame: a shot kicks the offset up and the
    /// view climbs with it, while the spring's recovery lowers it again. Adding
    /// the absolute offset every shot would double-count the residual. Only the
    /// pitch the camera actually accepted is booked, so the clamp cannot turn
    /// the discarded excess into permanent drift.
    fn apply_recoil(&mut self, camera: &mut CameraRig) {
        let (pitch, yaw) = self.inventory.current().recoil_offset();
        // Vehicles and cutscenes own the camera: never move it, but keep
        // tracking the spring so returning to the aim camera cannot replay a
        // stale delta. The punch already booked in `camera_recoil` stays in
        // the dormant pitch/yaw fields, so remember that the tracking is out
        // of sync with them.
        if self.in_vehicle || camera.mode == CameraMode::Cutscene {
            self.applied_recoil = (pitch, yaw);
            self.recoil_gated = true;
            return;
        }
        if self.recoil_gated {
            // The aim camera owns the view again: re-base the tracking on the
            // punch actually in the camera, so the recovery that ran while it
            // was dormant is applied as one catch-up delta instead of being
            // lost (which would leave the aim permanently displaced).
            self.recoil_gated = false;
            self.applied_recoil = self.camera_recoil;
        }
        let (dpitch, dyaw) = (pitch - self.applied_recoil.0, yaw - self.applied_recoil.1);
        if dpitch == 0.0 && dyaw == 0.0 {
            return;
        }
        let before = camera.pitch;
        camera.pitch = (camera.pitch + dpitch).clamp(-1.15, 0.85);
        camera.yaw += dyaw;
        let applied_pitch = camera.pitch - before;
        self.applied_recoil = (
            self.applied_recoil.0 + applied_pitch,
            self.applied_recoil.1 + dyaw,
        );
        self.camera_recoil = (
            self.camera_recoil.0 + applied_pitch,
            self.camera_recoil.1 + dyaw,
        );
    }

    /// Applies the camera correction queued by a checkpoint restart.
    ///
    /// The restart itself has no camera parameter, so it hands over the
    /// restored player yaw; this first update gives back exactly the recoil
    /// the camera absorbed (returning the aim to where it was before the
    /// shots) and then faces the camera at the restored player.
    fn apply_queued_aim_reset(&mut self, camera: &mut CameraRig) {
        let Some(yaw) = self.camera_aim_reset.take() else {
            return;
        };
        camera.pitch = (camera.pitch - self.camera_recoil.0).clamp(-1.15, 0.85);
        camera.yaw = yaw;
        self.camera_recoil = (0.0, 0.0);
    }

    /// Equips `slot`, cancelling a reload on the outgoing weapon.
    ///
    /// Returns the inventory result; on success the recoil punch already in
    /// the camera is given back and the tracking re-based on the new weapon.
    pub fn switch_weapon(&mut self, slot: WeaponSlot, camera: &mut CameraRig) -> SwitchResult {
        let result = self.inventory.switch_to_cancelling_reload(slot);
        if result.switched() {
            self.rebase_recoil_after_switch(camera);
        }
        result
    }

    /// Cycles to the next (`forward`) or previous carried weapon.
    ///
    /// Like [`Self::switch_weapon`], a cycle cancels a reload on the outgoing
    /// weapon instead of silently refusing the press: Q and 1/2/3 share one
    /// switch semantic. The remaining gates (switch cooldown, a single carried
    /// weapon) are reported through the returned [`SwitchResult`].
    pub fn cycle_weapon(&mut self, forward: bool, camera: &mut CameraRig) -> SwitchResult {
        let result = match self.cycle_target(forward) {
            Some(slot) => self.inventory.switch_to_cancelling_reload(slot),
            None => SwitchResult::AlreadyCurrent,
        };
        if result.switched() {
            self.rebase_recoil_after_switch(camera);
        }
        result
    }

    /// Next occupied slot in the cycle direction, skipping the equipped one.
    fn cycle_target(&self, forward: bool) -> Option<WeaponSlot> {
        let count = WeaponSlot::COUNT;
        let start = self.inventory.current_slot().index();
        (1..=count).find_map(|step| {
            let index = if forward {
                (start + step) % count
            } else {
                (start + count - step) % count
            };
            let slot = WeaponSlot::from_index(index).expect("cycle indices stay in range");
            if index != start && self.inventory.slot(slot).is_some() {
                Some(slot)
            } else {
                None
            }
        })
    }

    /// Re-bases recoil tracking after the equipped weapon changed.
    ///
    /// The punch the camera absorbed belongs to the outgoing weapon's spring:
    /// it is given back before the incoming weapon's residual offset becomes
    /// the tracked baseline, so switching neither strands the old punch on the
    /// aim nor replays the new spring's history.
    fn rebase_recoil_after_switch(&mut self, camera: &mut CameraRig) {
        camera.pitch = (camera.pitch - self.camera_recoil.0).clamp(-1.15, 0.85);
        camera.yaw -= self.camera_recoil.1;
        self.camera_recoil = (0.0, 0.0);
        let (pitch, yaw) = self.inventory.current().recoil_offset();
        self.applied_recoil = (pitch, yaw);
        self.recoil_gated = false;
    }

    /// Ticks the world pickups and collects the ones the player stands on.
    ///
    /// Only an alive player on foot can collect. A pickup that grants a NEW
    /// weapon equips it immediately (cancelling a reload), so it is felt
    /// without a separate menu; an ammo-only pickup just tops up its slot and
    /// never switches weapons or cancels a reload. The granted event itself is
    /// drained into FX by the normal weapon-event pass later in the frame.
    fn update_pickups(&mut self, dt: f32, camera: &mut CameraRig) {
        if self.pickups.is_empty() {
            return;
        }
        let player = self.player.position();
        let can_collect = self.player.alive && !self.in_vehicle;
        let mut granted: Vec<(WeaponEvent, bool)> = Vec::new();
        for pickup in &mut self.pickups {
            pickup.tick(dt);
            if can_collect {
                // The event's `ammo` alone cannot tell a new weapon from an
                // ammo top-up (a saturated reserve grants zero), so the
                // carried state is sampled before collecting.
                let already_carried = self.inventory.has_kind(pickup.kind);
                if let Some(event) = pickup.try_collect(&mut self.inventory, player) {
                    granted.push((event, already_carried));
                }
            }
        }
        for (event, already_carried) in granted {
            let WeaponEvent::Pickup { slot, .. } = event else {
                continue;
            };
            if already_carried {
                // Ammo-only pickup: the slot was topped up in place. Switching
                // would also cancel the reload the player may be running.
                continue;
            }
            let mut result = self.inventory.switch_to_cancelling_reload(slot);
            if matches!(result, SwitchResult::CoolingDown { .. }) {
                // A pickup must not silently stay holstered because a switch
                // happened a moment before: clear the short lockout.
                self.inventory.tick(Inventory::SWITCH_COOLDOWN);
                result = self.inventory.switch_to_cancelling_reload(slot);
            }
            if result.switched() {
                self.rebase_recoil_after_switch(camera);
            }
        }
    }

    // -- Wanted response and spawning ---------------------------------------

    /// Whether the wanted authority drives the police in this stage.
    ///
    /// The heist's response lives in the police stages; the getaway is a
    /// scripted pursuit (`PursuitCar`), and the wanted level is frozen there
    /// instead of spawning new waves around the fleeing player.
    fn wanted_response_active(&self) -> bool {
        matches!(self.stage, Stage::PoliceArrival | Stage::StreetShootout)
    }

    /// Advances the wanted authority one frame and applies its wave roster.
    ///
    /// The module is the authority for the level; this only mirrors its
    /// decisions onto the mission's actors. The hidden flag is false: the
    /// heist's police always hold the player's last known position, while the
    /// search/evasion timers are for the free-roam adoption.
    fn tick_wanted(&mut self, dt: f32, level: &Level) {
        self.wanted.tick(dt, self.player.position(), false);
        let mut events = std::mem::take(&mut self.wanted_events);
        events.clear();
        events.extend(self.wanted.drain_events());
        for event in events.drain(..) {
            match event {
                WantedEvent::WaveSpawned { index, .. } => self.spawn_wave(index, level),
                WantedEvent::WaveDespawned { index } => self.despawn_wave(index),
                _ => {}
            }
        }
        self.wanted_events = events;
    }

    /// Brings the police line in line with the live wave roster.
    ///
    /// Used when the response is (re)built without an event stream: stage
    /// entry and a checkpoint restart. Every unit comes from a staging marker -
    /// `police_car_N` for cruisers, `cop_N` for foot cops - and a marker hosts
    /// at most one unit, so the line never outgrows what the level authored.
    fn reconcile_police_response(&mut self, level: &Level) {
        let cop_markers = response_markers(level, UnitKind::FootCop).count();
        self.cops_required = 6.min(cop_markers as u32);
        if self.cops_required == 0 && self.wanted.level() > 0 {
            eprintln!(
                "[MISSION] no cop spawn markers in the level: the shootout will be skipped"
            );
        }

        // Waves the authority no longer holds: their units go, newest first.
        let live: Vec<u32> = self.wanted.waves().iter().map(|wave| wave.index).collect();
        let mut stale: Vec<u32> = self
            .response
            .iter()
            .map(|unit| unit.slot.wave)
            .filter(|wave| !live.contains(wave))
            .collect();
        stale.sort_unstable();
        stale.dedup();
        for wave in stale.into_iter().rev() {
            self.despawn_wave(wave);
        }

        // Pending slots in the module's deterministic order.
        let pending: Vec<SpawnSlot> = self.wanted.pending_spawns().collect();
        for slot in pending {
            self.spawn_slot(slot, level);
        }
    }

    /// Spawns the units of one active wave, cruisers before foot cops and each
    /// by slot (the order [`Wanted::pending_spawns`] documents).
    fn spawn_wave(&mut self, index: u32, level: &Level) {
        let Some(wave) = self.wanted.wave(index) else {
            return;
        };
        let slots: Vec<SpawnSlot> = wave.slots().to_vec();
        for slot in slots {
            self.spawn_slot(slot, level);
        }
    }

    /// Spawns one wave slot on the first free staging marker of its kind.
    ///
    /// Idempotent for a slot that is already live, and a no-op once every
    /// marker is taken (the level's police staging is the cap on the line).
    fn spawn_slot(&mut self, slot: SpawnSlot, level: &Level) {
        if self.response.iter().any(|unit| unit.slot == slot) {
            return;
        }
        let used: Vec<usize> = self
            .response
            .iter()
            .filter(|unit| unit.slot.kind == slot.kind)
            .map(|unit| unit.marker)
            .collect();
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
                let entity = self.police_cars.len();
                self.police_cars.push(car);
                self.response.push(ResponseUnit {
                    slot,
                    marker: staged.marker,
                    entity,
                    id: next_entity_id(),
                });
            }
            UnitKind::FootCop => {
                if let Some(cop) = spawn_foot_cop(level, staged.pos, slot.slot as usize) {
                    let entity = self.cops.len();
                    self.cops.push(cop);
                    self.response.push(ResponseUnit {
                        slot,
                        marker: staged.marker,
                        entity,
                        id: next_entity_id(),
                    });
                }
            }
        }
    }

    /// Removes exactly the units one wave spawned and repairs the indices of
    /// the units that survive.
    fn despawn_wave(&mut self, index: u32) {
        let mut removed: Vec<(UnitKind, usize)> = self
            .response
            .iter()
            .filter(|unit| unit.slot.wave == index)
            .map(|unit| (unit.slot.kind, unit.entity))
            .collect();
        if removed.is_empty() {
            return;
        }
        // Descending index order keeps every earlier removal index valid.
        removed.sort_unstable_by_key(|unit| std::cmp::Reverse(unit.1));
        for (kind, entity) in &removed {
            match kind {
                UnitKind::Cruiser => {
                    if *entity < self.police_cars.len() {
                        self.police_cars.remove(*entity);
                    }
                }
                UnitKind::FootCop => {
                    if *entity < self.cops.len() {
                        self.cops.remove(*entity);
                    }
                }
            }
        }
        self.response.retain(|unit| unit.slot.wave != index);
        for unit in &mut self.response {
            let shift = removed
                .iter()
                .filter(|(kind, entity)| *kind == unit.slot.kind && *entity < unit.entity)
                .count();
            unit.entity = unit.entity.saturating_sub(shift);
        }
    }

    fn spawn_pursuit(&mut self) {
        if self.pursuits.len() >= 3 {
            return;
        }
        let idx = self.pursuits.len();
        let back = self.car.pos() - Vec3::new(0.0, 0.0, 20.0) * (idx as f32 + 1.0);
        let lane = if idx.is_multiple_of(2) { -3.5 } else { 3.5 };
        // The pursuer runs the same handling as the prey: when a
        // `handling.dat` row was loaded for the getaway SUV, the cruisers get
        // it too instead of silently falling back to the SUV baseline.
        let mut p = PursuitCar::with_handling(
            back + Vec3::new(lane, 0.4, 0.0),
            0.0,
            self.getaway_path.clone(),
            lane,
            self.suv_handling.clone(),
        );
        p.index = 0;
        self.pursuits.push(p);
    }

    // -- Failure -----------------------------------------------------------

    fn check_death(&mut self, events: &mut Vec<MissionEvent>) {
        if !self.player.alive && self.stage.is_playing() {
            self.fail("Michael was killed", events);
        }
    }

    // -- Accessors used by the app ----------------------------------------

    fn camera_path(&self, name: &str) -> Option<&CameraPath> {
        self.camera_paths.iter().find(|p| p.name == name)
    }

    /// Whether the current stage's camera is a scripted cinematic.
    ///
    /// The rail owns the camera during the cold-open and police-arrival
    /// cutscenes and the train finale (after the crash). Every other stage,
    /// including the end screens, keeps the gameplay camera.
    fn scripted_camera(&self) -> bool {
        matches!(self.stage, Stage::ColdOpen | Stage::PoliceArrival)
            || (self.stage == Stage::TrainCrossing && self.crash_done)
    }

    /// Releases the cinematic rail and look-at once their beat is over.
    ///
    /// The rail fades back over its blend window instead of cutting: the
    /// stage that owned the shot is gone, but the player must not see a
    /// one-frame jump from the cinematic pose to the follow camera. The
    /// gameplay camera keeps updating underneath, so the view cross-fades to
    /// the live pose; the look-at weight eases out on its own once disabled.
    fn release_scripted_camera(&self, dt: f32, camera: &mut CameraRig) {
        if self.scripted_camera() {
            return;
        }
        if camera.rail.is_some() {
            camera.release_rail(dt);
        }
        if camera.look_at.enabled {
            camera.clear_look_at();
        }
    }

    /// Plays (once) and advances the level camera rail named `path_name`.
    ///
    /// The rail is started the first time the beat asks for it and advanced on
    /// every later frame. A level without that path leaves the camera
    /// untouched, and `update_rail` itself ends playback on a malformed path,
    /// so a bad key can never freeze the camera.
    fn drive_camera_rail(&self, dt: f32, camera: &mut CameraRig, path_name: &str) {
        let Some(path) = self.camera_path(path_name) else {
            // The path vanished (level reload): do not leave its rail behind.
            camera.stop_rail();
            return;
        };
        if camera
            .rail
            .as_ref()
            .is_none_or(|rail| rail.path_name != path.name)
        {
            camera.play_rail(&path.name, 0.0, false, Ease::Linear);
        }
        camera.update_rail(dt, path);
    }

    pub fn interact_prompt(&self) -> Option<&str> {
        self.interact_prompt.as_deref()
    }

    pub fn hud_weapon(&self) -> &'static str {
        self.inventory.current().spec().name
    }

    /// Wanted level for the HUD, including the fractional phase of the running
    /// scripted beat.
    ///
    /// [`Wanted::level`] is the authoritative integer level; while a beat is
    /// escalating, this returns the previous level plus the beat's star fill so
    /// the HUD row fills instead of popping. With no beat (or once the ramp
    /// settled) it is exactly `wanted.level() as f32`.
    pub fn wanted_display(&self) -> f32 {
        let level = self.wanted.level() as f32;
        match &self.script_beat {
            Some(beat) if level > 0.0 => {
                let ramp = if beat.wanted_ramp.is_finite() {
                    beat.wanted_ramp.clamp(0.0, 1.0)
                } else {
                    1.0
                };
                (level - 1.0 + ramp).clamp(0.0, level)
            }
            _ => level,
        }
    }

    /// Drains the landed-shot feedback queued since the last call, oldest
    /// first. The HUD consumes this instead of [`MissionEvent::Blood`], which
    /// carries no headshot flag (see [`HitFeedback`]).
    pub fn drain_hit_feedback(&mut self) -> impl Iterator<Item = HitFeedback> + '_ {
        self.hit_feedback.drain(..)
    }

    pub fn cops_remaining(&self) -> u32 {
        self.cops.iter().filter(|c| c.actor.is_alive()).count() as u32
    }

    /// The shared navigation bake every agent plans on.
    pub fn navigator(&self) -> &Navigator {
        &self.navigator
    }

    /// Mutable navigation access for a caller that steers an agent or has just
    /// edited the level (call [`Navigator::sync`] after the edit).
    pub fn navigator_mut(&mut self) -> &mut Navigator {
        &mut self.navigator
    }

    /// The mission library director running this mission.
    pub fn director(&self) -> &MissionDirector<Mission> {
        &self.director
    }

    /// Mutable director access, for registering another mission.
    pub fn director_mut(&mut self) -> &mut MissionDirector<Mission> {
        &mut self.director
    }

    /// Starts the registered mission `id`, replacing the active run.
    ///
    /// The heist and the authored content missions are registered at
    /// construction; a mission registered later through [`Self::director_mut`]
    /// starts the same way. An unknown id is reported and the active run keeps
    /// running (see [`MissionDirector::start`]).
    pub fn start_mission(&mut self, id: &str) -> Result<(), DirectorError> {
        self.director.start(id)
    }

    /// Mission id and objective index of the active run, if any.
    ///
    /// This is the position a version-2 save stores for a content mission
    /// (`SaveGame::mission_id` plus the objective index); the heist keeps
    /// restoring from [`Checkpoint::stage`] instead. A finished run reports
    /// the objective a retry would re-enter.
    pub fn mission_position(&self) -> Option<(&'static str, usize)> {
        let id = self.director.active_id()?;
        let run = self.director.run()?;
        let index = match run.current_id() {
            Some(current) => run.def().index_of(current)?,
            None => run.checkpoint_index(),
        };
        Some((id, index))
    }

    /// Position of the active run when it is an authored content mission.
    ///
    /// `None` for the heist, whose restore path stays [`Checkpoint::stage`].
    /// This is the pair the save layer writes for a content mission, and the
    /// inverse of [`Self::restore_mission_position`].
    pub fn content_mission_position(&self) -> Option<(&'static str, usize)> {
        if !self.content_mission_active() {
            return None;
        }
        self.mission_position()
    }

    /// Restores a saved mission position: mission id plus objective index.
    ///
    /// This is the content-mission counterpart of the [`Checkpoint::stage`]
    /// restore. A content mission has no stage of its own, so the save layer
    /// stores its id and objective index and this seeks back through
    /// [`MissionRun::seek_to`] instead of replaying hooks or time.
    ///
    /// Returns false and leaves the active run untouched when `id` is not
    /// registered or `objective` is out of range. When `id` is already active
    /// the seek happens in place (keeping history and banked rewards), after
    /// retrying a failed run; an open attempt is replaced by a fresh run
    /// because the library refuses to abandon an attempt without its exit
    /// hook.
    pub fn restore_mission_position(&mut self, id: &str, objective: usize) -> bool {
        let Some(count) = self.director.objective_count(id) else {
            return false;
        };
        if objective >= count {
            return false;
        }
        if self.director.active_id().is_some_and(|active| active == id) {
            if self.director.seek(objective) {
                return true;
            }
            if self.director.retry() && self.director.seek(objective) {
                return true;
            }
        }
        self.director.start_at(id, objective)
    }

    /// True while the level should render the bank interior lighting.
    pub fn env_for_player(&self) -> crate::render::Env {
        let p = if self.in_vehicle {
            self.car.pos()
        } else {
            self.player.position()
        };
        if p.z > -1.0 && p.z < 52.0 && p.x.abs() < 12.0 {
            crate::render::Env::VaultInterior
        } else if self.stage == Stage::ColdOpen || self.stage == Stage::Passed {
            crate::render::Env::BlizzardDusk
        } else {
            crate::render::Env::BlizzardDay
        }
    }

    pub fn build_actors(
        &self,
        out: &mut MeshBuf,
        textured: &mut crate::render::TexturedBatch,
        mut skinned: Option<&mut AssetLibrary>,
        viewer: Vec3,
        max_skinned: usize,
    ) {
        let mut budget = max_skinned;
        // Every actor draw carries the actor's stable render id: the skinned
        // append paths copy it onto their ranges ([`RangeSkin::entity_id`]),
        // so the render history follows the actor instead of its slot.
        let mut draw =
            |actor: &crate::actors::Actor, id: Option<u64>, out: &mut MeshBuf, budget: &mut usize| {
                textured.entity_id = id;
                let near = (actor.feet - viewer).length_squared() <= 60.0 * 60.0;
                if near
                    && *budget > 0
                    && actor.try_build_animated(out, textured, &mut skinned, 1.8)
                {
                    *budget -= 1;
                    return;
                }
                // The procedural fallback ([`Actor::build_body`]) bakes feet and
                // yaw into every vertex and records nothing by itself. Localize
                // the append and record it as this actor's run, so a far,
                // budget-exhausted or down actor keeps its own TAA history
                // instead of being reprojected with camera-only vectors.
                let first_vertex = out.verts.len();
                let first_index = out.indices.len();
                actor.build_body(out, 1.8);
                record_fallback_actor_run(out, textured, actor, id, first_vertex, first_index);
            };
        draw(&self.player.actor, Some(self.actor_ids.player), out, &mut budget);
        draw(&self.trevor.actor, Some(self.actor_ids.trevor), out, &mut budget);
        draw(&self.brad.actor, Some(self.actor_ids.brad), out, &mut budget);
        for (index, hostage) in self.hostages.iter().enumerate() {
            draw(
                &hostage.actor,
                self.actor_ids.hostages.get(index).copied(),
                out,
                &mut budget,
            );
        }
        for (index, cop) in self.cops.iter().enumerate() {
            draw(&cop.actor, self.cop_render_id(index), out, &mut budget);
        }
        // Leave the shared batch unstamped for any later append.
        textured.entity_id = None;
    }

    /// Stable render id of the foot cop at `index`, when the wanted response
    /// spawned it.
    ///
    /// The id lives on the [`ResponseUnit`] that owns the cop, so it survives
    /// the entity-index repairs of a wave despawn; a cop that no unit owns (a
    /// hand-assembled list in a test) is anonymous and keeps layout history.
    fn cop_render_id(&self, index: usize) -> Option<u64> {
        self.response
            .iter()
            .find(|unit| unit.slot.kind == UnitKind::FootCop && unit.entity == index)
            .map(|unit| unit.id)
    }
}

/// Model transform of a fallback body's entity frame: feet and facing.
///
/// This is the same frame the skinned paths use (the actor's private
/// `model`), rebuilt from the public pose fields because the fallback is
/// localized here in the mission, not inside `actors.rs`.
fn fallback_actor_model(actor: &crate::actors::Actor) -> Mat4 {
    Mat4::IDENTITY
        .translate(actor.feet)
        .rotate(Quat::from_axis_angle(Vec3::UP, actor.yaw))
}

/// Re-expresses a procedural fallback body in its entity frame and records the
/// run for the merged dynamic buffer.
///
/// [`crate::actors::Actor::build_body`] bakes feet and yaw into every vertex
/// (the dead pose also bakes its fall rotation) and, unlike the skinned paths
/// in `actors.rs`, records nothing on the batch by itself. The batch is the
/// only per-entity channel the build loop hands the mission, so the appended
/// slice is localized here after the append: the inverse of the feet/yaw model
/// is applied to the new vertices and the model itself is recorded as the run.
/// The picture is unchanged - the model re-applies exactly the removed
/// transform - while the render history gets a per-entity transform to
/// reproject; its previous value comes from the object history keyed by the
/// same id, so a despawn is retired by absence.
///
/// The dead pose's fall rotation stays in local space, like any animation
/// pose: the run tracks the body's root, not each limb. An anonymous actor
/// (no stable id) or an empty append keeps the geometry world-baked and
/// records nothing, exactly like the old merged draw.
fn record_fallback_actor_run(
    out: &mut MeshBuf,
    textured: &mut crate::render::TexturedBatch,
    actor: &crate::actors::Actor,
    entity_id: Option<u64>,
    first_vertex: usize,
    first_index: usize,
) {
    let index_end = out.indices.len();
    if index_end == first_index {
        return;
    }
    let Some(entity_id) = entity_id else {
        return;
    };
    let model = fallback_actor_model(actor);
    let Some(inverse) = model.inverse() else {
        return;
    };
    for vertex in &mut out.verts[first_vertex..] {
        vertex.position = inverse.transform_point(vertex.position);
        vertex.normal = inverse.transform_vector(vertex.normal).normalize();
        vertex.tangent = inverse.transform_vector(vertex.tangent).normalize();
        vertex.bitangent = inverse.transform_vector(vertex.bitangent).normalize();
    }
    textured.actor_runs.push(ActorRun {
        entity_id,
        index_start: first_index as u32,
        index_count: (index_end - first_index) as u32,
        model,
    });
}

// ---------------------------------------------------------------------------
// Scripted beats (OWSC VM)
// ---------------------------------------------------------------------------

/// Engine global the police-arrival beat waits on before it fires.
const BEAT_ARMED_GLOBAL: &str = "PROLOGUE_POLICE_BEAT_ARMED";

/// Wanted level the beat leaves behind when every phase ran: the program
/// starts at 3 and loops while its phase counter is below 2.
const POLICE_BEAT_FINAL_WANTED: u32 = 4;

/// Seconds one escalation takes to fill its star on the HUD. Matches the
/// beat's wait between escalations, so the star row settles exactly before the
/// next level lands.
const WANTED_RAMP_SECONDS: f32 = 0.5;

/// How a scripted beat ended.
///
/// A finished fiber is dropped by the manager at the end of the tick that
/// finished it, together with a faulted VM's last error, so the end is
/// classified from the [`FinishedFiber`] report [`ScriptManager::update`]
/// returns plus the last wanted level the beat queued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BeatEnd {
    /// Every escalation phase ran and no fiber reported a fault.
    Completed,
    /// The fiber ended before the last phase without a VM error: the program
    /// returned early or was truncated.
    Truncated,
    /// A fiber ended on a VM fault. Keeps the fiber's name and its error,
    /// which the manager has already dropped by the time the beat ends.
    Faulted { fiber: String, error: ScriptError },
}

impl BeatEnd {
    /// Classifies the end of a beat from its last wanted level and the fibers
    /// that finished during its final update.
    ///
    /// A reported fault wins over the wanted level: it explains the end even
    /// when the beat had already queued its last escalation.
    pub fn classify(wanted: u32, finished: &[FinishedFiber]) -> Self {
        for fiber in finished {
            if let Some(error) = &fiber.last_error {
                return Self::Faulted {
                    fiber: fiber.name.clone(),
                    error: error.clone(),
                };
            }
        }
        if wanted < POLICE_BEAT_FINAL_WANTED {
            Self::Truncated
        } else {
            Self::Completed
        }
    }
}

/// Mission state queued by the beat's natives and drained by
/// [`Mission::tick_script`].
#[derive(Default)]
struct BeatBridge {
    pending_wanted: Option<u32>,
    pending_subtitle: Option<(String, f32)>,
}

/// One running OWSC beat: the fiber scheduler plus the bridge to mission state.
struct ScriptBeat {
    manager: ScriptManager,
    bridge: Arc<Mutex<BeatBridge>>,
    /// Manager seconds before the beat may arm. The beat's first armed action
    /// replaces the subtitle, so this is the time left on the stage's opening
    /// line when the beat started - derived from the line, not a fixed delay.
    arm_after: f32,
    /// Fill (0..=1) of the star the last escalation added. The wanted level
    /// itself stays an integer ([`Wanted::level`]); this phase is folded into
    /// [`Mission::wanted_display`] so the HUD shows a fractional star while
    /// the beat moves toward the next level.
    wanted_ramp: f32,
    /// First fiber that finished with a VM fault. The manager drops the fiber
    /// and its error, so keeping this here is the only way the beat end can
    /// still name them.
    fault: Option<FinishedFiber>,
}

/// Assembles the police-arrival beat: a loop over two escalation phases.
///
/// Each pass waits for the mission to arm the beat, raises the wanted level,
/// queues a subtitle and waits half a second before the next pass. The loop
/// condition is the phase counter in global slot 0.
fn police_arrival_program() -> ScriptProgram {
    let mut builder = ScriptProgramBuilder::new().globals(1);
    let armed = builder.string(BEAT_ARMED_GLOBAL);
    let set_wanted = builder.native("set_wanted", 1);
    let show_subtitle = builder.native("show_subtitle", 1);

    // phase = 0
    builder.emit(Instruction::PushInt(0));
    builder.emit(Instruction::StoreGlobal(0));

    let head = builder.position();
    builder.emit(Instruction::PushString(armed));
    builder.emit(Instruction::WaitUntilCondition);
    // set_wanted(3 + phase)
    builder.emit(Instruction::LoadGlobal(0));
    builder.emit(Instruction::PushInt(3));
    builder.emit(Instruction::Add);
    builder.emit(Instruction::CallNative {
        index: set_wanted,
        argc: 1,
    });
    // show_subtitle(phase)
    builder.emit(Instruction::LoadGlobal(0));
    builder.emit(Instruction::CallNative {
        index: show_subtitle,
        argc: 1,
    });
    builder.emit(Instruction::PushFloat(0.5));
    builder.emit(Instruction::WaitSeconds);
    // phase += 1
    builder.emit(Instruction::LoadGlobal(0));
    builder.emit(Instruction::PushInt(1));
    builder.emit(Instruction::Add);
    builder.emit(Instruction::StoreGlobal(0));

    // Loop while phase < 2: `phase >= 2` is false -> jump back to `head`.
    builder.emit(Instruction::LoadGlobal(0));
    builder.emit(Instruction::PushInt(2));
    builder.emit(Instruction::Ge);
    let jump_position = builder.position();
    let offset = head as i64 - (jump_position + Instruction::JumpIfFalse(0).encoded_len()) as i64;
    builder.emit(Instruction::JumpIfFalse(offset as i32));
    builder.emit(Instruction::Return);

    builder.build()
}

/// Builds the native bridge from OWSC calls to mission state.
fn beat_native_registry(bridge: Arc<Mutex<BeatBridge>>) -> NativeRegistry {
    let mut registry = NativeRegistry::new();

    let wanted_bridge = Arc::clone(&bridge);
    registry.register("set_wanted", 1, move |ctx: &mut NativeContext<'_>| {
        let level = ctx.int_arg(0)?.clamp(0, 5);
        let mut state = wanted_bridge.lock().expect("script beat bridge poisoned");
        state.pending_wanted = Some(level as u32);
        Ok(())
    });

    registry.register("show_subtitle", 1, move |ctx: &mut NativeContext<'_>| {
        let phase = ctx.int_arg(0)?;
        let text = match phase {
            0 => "POLICE RADIO: All units, armed robbery in progress!",
            _ => "MICHAEL: They're stacking up outside. Stay sharp!",
        };
        let mut state = bridge.lock().expect("script beat bridge poisoned");
        state.pending_subtitle = Some((text.to_string(), 3.0));
        Ok(())
    });

    registry
}

// ---------------------------------------------------------------------------
// Level mutation
// ---------------------------------------------------------------------------

/// Where the C4 charge sits on the vault door once it is planted.
const C4_POS: Vec3 = Vec3::new(0.0, 1.0, VAULT_DOOR_Z - 0.55);

/// Detonates the vault: the door collider becomes walkable and its geometry is
/// dropped from the static batches.
///
/// The retag is `Door -> `[`ColliderTag::OpenDoor`], not `Floor`: an opened door
/// is walked through and stopped by nothing, while a `Floor` is the ground a
/// level is built on. The two meanings used to share one tag, which is why this
/// splits them — changing what a floor means from now on cannot change what an
/// opened doorway means as a side effect.
///
/// Idempotent by construction: the loop only rewrites `Door`, so a level that is
/// re-opened after a restart keeps its `OpenDoor` and gains nothing
/// (`opening_the_vault_twice_is_a_no_op`).
///
/// Does not emit [`MissionEvent::LevelDirty`]: callers own the event so a
/// restart that also re-opens the level still uploads it exactly once.
fn open_vault(level: &mut Level) {
    for c in &mut level.colliders {
        if c.tag == ColliderTag::Door {
            c.tag = ColliderTag::OpenDoor;
        }
    }
    // The Blender manifest suffixes every batch with its object index
    // (`vault_door_4`), so match the prefix rather than the exact name.
    level
        .batches
        .retain(|b| b.name != "vault_door" && !b.name.starts_with("vault_door_"));
}

/// Places one foot cop on a `cop_N` staging marker.
///
/// Mirrors `actors::spawn_cops` (finite guard, collision resolve, terrain
/// grounding, second resolve) for a single marker instead of the whole line.
/// The response already knows where the player is, so the cop starts alerted.
/// A hostile marker or an unresolved placement returns `None`: no inert cop is
/// ever spawned.
fn spawn_foot_cop(level: &Level, marker_pos: Vec3, index: usize) -> Option<Cop> {
    let finite = |p: Vec3| p.x.is_finite() && p.y.is_finite() && p.z.is_finite();
    if !finite(marker_pos) {
        return None;
    }
    let yaw = actors::angle_to(marker_pos, Vec3::ZERO);
    let mut cop = Cop::new(marker_pos + Vec3::new(0.0, 0.02, 0.0), yaw, marker_pos);
    // Slight per-cop jitter so the line is not perfectly regular (same shape
    // as `spawn_cops`, indexed by the response slot).
    cop.actor.feet.x += ((index as f32) * 1.7).sin() * 0.35;
    cop.actor.feet.z += ((index as f32) * 2.3).cos() * 0.35;
    cop.actor.feet = collision::resolve_spawn(level, cop.actor.feet);
    let feet = cop.actor.feet;
    if let Some(ground) = level.terrain_height(feet.x, feet.z).filter(|h| h.is_finite()) {
        cop.actor.feet.y = ground;
        cop.actor.feet = collision::resolve_spawn(level, cop.actor.feet);
    }
    cop.actor.alerted = true;
    finite(cop.actor.feet).then_some(cop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::missions::{CHASE_MISSION_ID, STEALTH_MISSION_ID};

    const DT: f32 = 1.0 / 60.0;

    fn spawn_police_beat(budget: Option<u32>) -> (ScriptManager, Arc<Mutex<BeatBridge>>) {
        let bridge = Arc::new(Mutex::new(BeatBridge::default()));
        let registry = beat_native_registry(Arc::clone(&bridge));
        let mut vm = ScriptVm::new(police_arrival_program(), registry);
        if let Some(budget) = budget {
            vm = vm.with_instruction_budget(budget);
        }
        let mut manager = ScriptManager::new();
        manager.spawn_vm("PoliceArrivalBeat", vm);
        (manager, bridge)
    }

    fn drain(bridge: &Arc<Mutex<BeatBridge>>) -> (Option<u32>, Option<String>) {
        let mut state = bridge.lock().expect("script beat bridge poisoned");
        (
            state.pending_wanted.take(),
            state.pending_subtitle.take().map(|(text, _)| text),
        )
    }

    fn collect_updates(
        manager: &mut ScriptManager,
        bridge: &Arc<Mutex<BeatBridge>>,
        ticks: usize,
    ) -> (Vec<u32>, Vec<String>) {
        let mut wanted = Vec::new();
        let mut subtitles = Vec::new();
        for _ in 0..ticks {
            manager.update(DT);
            let (w, s) = drain(bridge);
            wanted.extend(w);
            subtitles.extend(s);
        }
        (wanted, subtitles)
    }

    #[test]
    fn police_beat_runs_to_completion_and_applies_each_native_once() {
        let (mut manager, bridge) = spawn_police_beat(None);
        manager.context.set_global(BEAT_ARMED_GLOBAL, 1);

        let (wanted, subtitles) = collect_updates(&mut manager, &bridge, 600);
        assert_eq!(wanted, vec![3, 4]);
        assert_eq!(subtitles.len(), 2);
        assert!(subtitles[0].starts_with("POLICE RADIO"));
        assert!(subtitles[1].starts_with("MICHAEL"));
        assert_eq!(manager.active_fiber_count(), 0);

        // A finished beat never re-applies its natives.
        let (wanted, subtitles) = collect_updates(&mut manager, &bridge, 120);
        assert!(wanted.is_empty());
        assert!(subtitles.is_empty());
    }

    #[test]
    fn police_beat_waits_for_the_armed_global() {
        let (mut manager, bridge) = spawn_police_beat(None);

        let (wanted, subtitles) = collect_updates(&mut manager, &bridge, 120);
        assert!(wanted.is_empty());
        assert!(subtitles.is_empty());
        assert_eq!(manager.active_fiber_count(), 1);

        manager.context.set_global(BEAT_ARMED_GLOBAL, 1);
        let (wanted, subtitles) = collect_updates(&mut manager, &bridge, 2);
        assert_eq!(wanted, vec![3]);
        assert_eq!(subtitles.len(), 1);
    }

    #[test]
    fn police_beat_wait_seconds_suspends_between_escalations() {
        let (mut manager, bridge) = spawn_police_beat(None);
        manager.context.set_global(BEAT_ARMED_GLOBAL, 1);
        manager.update(DT); // enters wait_until
        manager.update(DT); // fires phase 0, then waits 0.5 s
        assert_eq!(drain(&bridge).0, Some(3));

        // Half of the wait: still suspended.
        let (wanted, _) = collect_updates(&mut manager, &bridge, 15);
        assert!(wanted.is_empty());

        // Crossing the wait resumes at phase 1.
        let (wanted, subtitles) = collect_updates(&mut manager, &bridge, 20);
        assert_eq!(wanted, vec![4]);
        assert_eq!(subtitles.len(), 1);
    }

    #[test]
    fn police_beat_resumes_across_budget_slices() {
        let (mut manager, bridge) = spawn_police_beat(Some(4));
        manager.context.set_global(BEAT_ARMED_GLOBAL, 1);

        let mut ticks = 0;
        let mut wanted = Vec::new();
        while manager.active_fiber_count() > 0 && ticks < 10_000 {
            manager.update(DT);
            if let Some(level) = drain(&bridge).0 {
                wanted.push(level);
            }
            ticks += 1;
        }
        assert_eq!(wanted, vec![3, 4]);
        assert!(ticks > 4, "a budget of 4 instructions must slice the beat");
    }

    #[test]
    fn tick_script_is_noop_until_police_arrival_then_runs_the_beat() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut events = Vec::new();

        for _ in 0..120 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 0);
        assert!(mission.script_beat.is_none());
        assert!(events.is_empty());

        mission.enter_stage(Stage::PoliceArrival);
        assert!(mission.script_beat.is_some());

        // The beat waits out the 3 s opening line before it arms, then runs
        // both escalation phases.
        for _ in 0..300 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 4);
        assert!(mission.subtitle.contains("MICHAEL"));
        assert!(mission.script_beat.is_none());
        let shakes = events
            .iter()
            .filter(|e| matches!(e, MissionEvent::Shake(_)))
            .count();
        assert_eq!(shakes, 2, "one shake per wanted escalation");

        // After the beat, ticking is a no-op: nothing re-applies the natives.
        mission.subtitle_time = 0.25;
        let events_before = events.len();
        for _ in 0..30 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 4);
        assert_eq!(mission.subtitle_time, 0.25);
        assert_eq!(events.len(), events_before);
    }

    #[test]
    fn wanted_display_fills_the_star_between_beat_escalations() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut events = Vec::new();
        assert_eq!(mission.wanted_display(), 0.0);

        mission.enter_stage(Stage::PoliceArrival);
        let mut ticks = 0;
        while mission.wanted.level() < 4 && ticks < 600 {
            mission.tick_script(DT, &mut events);
            ticks += 1;
        }
        assert_eq!(mission.wanted.level(), 4);
        assert!(mission.script_beat.is_some());

        // The fourth star starts filling from the third while the public level
        // is already the integer one.
        let start = mission.wanted_display();
        assert!((3.0..3.1).contains(&start), "starts just above 3: {start}");
        for _ in 0..14 {
            mission.tick_script(DT, &mut events);
        }
        let mid = mission.wanted_display();
        assert!((mid - 3.5).abs() < 0.05, "half filled: {mid}");
        assert_eq!(mission.wanted.level(), 4, "the public API stays integral");

        // Once the phase is over the display is exactly the integer level.
        for _ in 0..40 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted_display(), 4.0);
    }

    #[test]
    fn failing_the_mission_tears_down_the_beat_and_clears_wanted() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.enter_stage(Stage::PoliceArrival);

        let mut events = Vec::new();
        let mut ticks = 0;
        while mission.wanted.level() == 0 && ticks < 600 {
            mission.tick_script(DT, &mut events);
            ticks += 1;
        }
        assert_eq!(mission.wanted.level(), 3, "the beat must escalate before failing");
        assert!(mission.script_beat.is_some());

        // Real failure path: a dead player detected by check_death.
        mission.player.alive = false;
        mission.check_death(&mut events);
        assert_eq!(mission.stage, Stage::Failed);
        assert!(mission.script_beat.is_none());
        assert_eq!(mission.wanted.level(), 0);

        // Further ticks cannot bring the beat or the wanted level back.
        for _ in 0..60 {
            mission.tick_script(DT, &mut events);
        }
        assert!(mission.script_beat.is_none());
        assert_eq!(mission.wanted.level(), 0);
    }

    #[test]
    fn checkpoint_restores_the_scripted_wanted_level() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut events = Vec::new();

        mission.enter_stage(Stage::PoliceArrival);
        // Long enough for the 3 s opening line plus both escalation phases.
        for _ in 0..300 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 4);

        // Entering the shootout saves a checkpoint that carries the level.
        mission.enter_stage(Stage::StreetShootout);
        assert_eq!(mission.wanted.level(), 4);

        // Dying must not silently drop the restored mission back to zero stars.
        mission.player.alive = false;
        mission.check_death(&mut events);
        assert_eq!(mission.stage, Stage::Failed);
        assert_eq!(mission.wanted.level(), 0);

        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(mission.stage, Stage::StreetShootout);
        assert_eq!(mission.wanted.level(), 4);
        assert!(
            mission.script_beat.is_none(),
            "a post-beat checkpoint must not respawn the beat"
        );
    }

    #[test]
    fn police_arrival_checkpoint_restarts_the_beat() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut events = Vec::new();

        mission.enter_stage(Stage::PoliceArrival);
        // The checkpoint is saved before the beat runs, so it carries no stars.
        let cp = mission.checkpoint.clone().expect("checkpoint");
        assert_eq!(cp.stage, Stage::PoliceArrival);
        assert_eq!(cp.wanted, 0);

        for _ in 0..300 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 4);

        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(mission.stage, Stage::PoliceArrival);
        assert!(mission.script_beat.is_some());

        for _ in 0..300 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 4);
    }

    #[test]
    fn wanted_level_round_trips_a_checkpoint() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.wanted.force_level(4);
        mission.save_checkpoint(Stage::Getaway);
        assert_eq!(mission.checkpoint.as_ref().expect("checkpoint").wanted, 4);

        // Dying drops the stars; the checkpoint is the only surviving record.
        mission.wanted.force_level(0);
        assert_eq!(mission.wanted.level(), 0);

        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(
            mission.wanted.level(),
            4,
            "the restored authority must re-seed the checkpoint's level"
        );
        assert!(
            mission.wanted.heat() > 0.0,
            "a restored level must sit in its star band, not at zero heat"
        );
    }

    #[test]
    fn blowing_the_vault_updates_the_navigator_bake() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let lobby = Vec3::new(0.0, 0.0, 10.0);
        let vault = Vec3::new(0.0, 0.0, 40.0);
        assert!(
            mission.navigator.find_path(lobby, vault).is_none(),
            "the vault must be shut to navigation before the detonation"
        );
        let generation = mission.navigator.generation();

        mission.stage = Stage::BlowVault;
        mission.player = Player::new(Vec3::new(0.0, 0.0, VAULT_DOOR_Z - 8.0), 0.0);
        let mut camera = test_camera();
        let mut events = Vec::new();
        let detonate = PlayerInput {
            enter_exit: true,
            ..PlayerInput::default()
        };
        mission.update(DT, &detonate, &mut level, &mut camera, &mut events);

        assert!(mission.vault_open, "the C4 did not open the vault");
        assert!(
            mission.navigator.generation() > generation,
            "the bake did not see the opened door"
        );
        assert!(
            mission.navigator.find_path(lobby, vault).is_some(),
            "the opened vault must be walkable for the agents"
        );
    }

    #[test]
    fn wanted_waves_spawn_and_despawn_a_deterministic_police_line() {
        let level = Level::procedural();

        // One tick after the forced level spawns the first wave; `extra` more
        // ticks let the next reinforcement interval pass.
        fn run(level: &Level, extra: usize) -> Mission {
            let mut mission = Mission::new(level);
            mission.reconcile_police_response(level);
            assert_eq!(mission.cops_required, 6, "the objective stays the authored six");
            mission.wanted.force_level(3);
            mission.tick_wanted(DT, level);
            for _ in 0..extra {
                mission.tick_wanted(DT, level);
            }
            mission
        }

        let first = run(&level, 0);
        assert_eq!(first.police_cars.len(), 2, "a level-3 wave fields two cruisers");
        assert_eq!(first.cops.len(), 4, "a level-3 wave fields four foot cops");

        // A second wave fills the remaining staging markers; the marker pool is
        // the cap on the line.
        let interval = (9.0 / DT) as usize + 2;
        let mut full = run(&level, interval);
        assert_eq!(full.police_cars.len(), 3, "every police car marker is used");
        assert_eq!(full.cops.len(), 8, "every cop cover is used");

        // Deterministic: an identical session lands on identical positions.
        let twin = run(&level, interval);
        let cars = |m: &Mission| -> Vec<Vec3> { m.police_cars.iter().map(|c| c.pos()).collect() };
        let feet = |m: &Mission| -> Vec<Vec3> {
            m.cops.iter().map(|c| c.actor.feet).collect()
        };
        assert_eq!(cars(&twin), cars(&full));
        assert_eq!(feet(&twin), feet(&full));

        // Clearing the level withdraws every wave and its units.
        full.wanted.force_level(0);
        full.tick_wanted(DT, &level);
        assert!(full.police_cars.is_empty(), "cruisers survived the clear");
        assert!(full.cops.is_empty(), "foot cops survived the clear");
    }

    /// The shared staging (used by the heist and free roam alike) walks the
    /// level's markers first-free, never shares one, and stops at the cap.
    #[test]
    fn staging_assigns_the_first_free_marker_and_stops_at_the_staging_cap() {
        let level = Level::procedural();
        let cop_markers = response_markers(&level, UnitKind::FootCop).count();
        let slot = |slot: u32| SpawnSlot {
            wave: 0,
            kind: UnitKind::FootCop,
            slot,
        };
        let mut used = Vec::new();
        for index in 0..cop_markers {
            let staged = stage_unit(&level, slot(index as u32), &used).expect("a free marker");
            assert_eq!(staged.marker, index, "the first free marker wins");
            assert_eq!(staged.slot, slot(index as u32));
            used.push(staged.marker);
        }
        assert_eq!(
            stage_unit(&level, slot(99), &used),
            None,
            "the level's staging is the cap on the line"
        );
        // Releasing one marker makes exactly it available again.
        assert_eq!(
            stage_unit(&level, slot(99), &used[1..]).map(|staged| staged.marker),
            Some(0)
        );
    }

    /// A wanted wave's render ids belong to its entities, not to their list
    /// indices: despawning one wave leaves every surviving unit with the id it
    /// already had, even though its index shifted, and retires the removed ids.
    #[test]
    fn a_wave_despawn_retires_only_its_own_render_ids() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.reconcile_police_response(&level);
        mission.wanted.force_level(3);
        mission.tick_wanted(DT, &level);
        assert!(!mission.cops.is_empty());

        // A second wave joins so a despawn has survivors to repair.
        let interval = (9.0 / DT) as usize + 2;
        for _ in 0..interval {
            mission.tick_wanted(DT, &level);
        }

        let cop_ids = |m: &Mission| -> Vec<u64> {
            (0..m.cops.len()).filter_map(|i| m.cop_render_id(i)).collect()
        };
        assert_eq!(
            cop_ids(&mission).len(),
            mission.cops.len(),
            "every spawned cop has an id"
        );
        let all = cop_ids(&mission);
        let first_wave = mission.response[0].slot.wave;
        let retired: Vec<u64> = mission
            .response
            .iter()
            .filter(|unit| unit.slot.kind == UnitKind::FootCop && unit.slot.wave == first_wave)
            .map(|unit| unit.id)
            .collect();
        let survivors: Vec<u64> = mission
            .response
            .iter()
            .filter(|unit| unit.slot.kind == UnitKind::FootCop && unit.slot.wave != first_wave)
            .map(|unit| unit.id)
            .collect();
        assert!(!retired.is_empty() && !survivors.is_empty());

        mission.despawn_wave(first_wave);
        assert_eq!(
            cop_ids(&mission),
            survivors,
            "survivors keep their ids across the index repair"
        );
        for id in &retired {
            assert!(
                !cop_ids(&mission).contains(id),
                "a despawned id is not drawn again"
            );
        }

        // Retirement is final: the allocator never hands an old id out again.
        let fresh = next_entity_id();
        assert!(!all.contains(&fresh) && !retired.contains(&fresh));
    }
    #[test]
    fn the_beat_does_not_cut_off_the_stage_opening_line() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut events = Vec::new();

        mission.enter_stage(Stage::PoliceArrival);
        assert!(
            mission.subtitle.starts_with("BRAD"),
            "opening line: {:?}",
            mission.subtitle
        );

        // 2.5 s: the 3 s opening line is still playing, so the beat must stay
        // parked instead of overwriting it with its POLICE RADIO line.
        for _ in 0..150 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 0, "the beat armed before the line ended");
        assert!(
            mission.subtitle.starts_with("BRAD"),
            "opening line was cut: {:?}",
            mission.subtitle
        );

        // Past 3 s the beat arms and runs both escalation phases.
        for _ in 0..150 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 4);
    }

    #[test]
    fn a_beat_that_stops_before_its_last_phase_is_classified_as_truncated() {
        assert_eq!(
            BeatEnd::classify(POLICE_BEAT_FINAL_WANTED, &[]),
            BeatEnd::Completed
        );
        assert_eq!(
            BeatEnd::classify(POLICE_BEAT_FINAL_WANTED - 1, &[]),
            BeatEnd::Truncated
        );
        assert_eq!(BeatEnd::classify(0, &[]), BeatEnd::Truncated);
    }

    /// A beat manager whose single fiber divides by zero on its first tick.
    fn faulting_beat_manager() -> ScriptManager {
        let mut builder = ScriptProgramBuilder::new();
        builder
            .emit(Instruction::PushInt(1))
            .emit(Instruction::PushInt(0))
            .emit(Instruction::Div)
            .emit(Instruction::Return);
        let mut manager = ScriptManager::new();
        manager.spawn_vm(
            "FaultingBeat",
            ScriptVm::new(builder.build(), NativeRegistry::new()),
        );
        manager
    }

    #[test]
    fn a_faulted_beat_names_its_fiber_and_error_instead_of_only_truncating() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut events = Vec::new();

        mission.script_beat = Some(ScriptBeat {
            manager: faulting_beat_manager(),
            bridge: Arc::new(Mutex::new(BeatBridge::default())),
            arm_after: 0.0,
            wanted_ramp: 1.0,
            fault: None,
        });
        mission.tick_script(DT, &mut events);

        assert!(mission.script_beat.is_none(), "the faulted beat must be dropped");
        assert_eq!(
            mission.last_beat_end,
            Some(BeatEnd::Faulted {
                fiber: "FaultingBeat".to_string(),
                error: ScriptError::DivisionByZero,
            }),
            "a faulted fiber must be named, not just classified as truncated"
        );
        assert_eq!(mission.wanted.level(), 0);

        // Control: the real police beat ends cleanly and is still Completed.
        mission.enter_stage(Stage::PoliceArrival);
        assert_eq!(mission.last_beat_end, None, "a new beat clears the old report");
        for _ in 0..300 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), 4);
        assert_eq!(mission.last_beat_end, Some(BeatEnd::Completed));
    }

    // -- Weapon integration ------------------------------------------------

    use crate::level::{BoxCollider, LevelSource};

    /// Minimal flat level with only the colliders a test needs.
    fn test_level(colliders: Vec<BoxCollider>) -> Level {
        Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders,
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::new(-200.0, -20.0, -200.0),
            bounds_max: Vec3::new(200.0, 40.0, 200.0),
            terrain: None,
            terrain_revision: 0,
        }
    }

    /// Mission with the player at the origin, ready to shoot.
    fn shooting_mission(level: &Level) -> Mission {
        let mut mission = Mission::new(level);
        mission.player = Player::new(Vec3::ZERO, 0.0);
        mission
    }

    /// Camera looking down +Z at torso height a few metres out.
    fn test_camera() -> CameraRig {
        let mut camera = CameraRig::new();
        camera.yaw = 0.0;
        camera.pitch = -0.2;
        camera
    }

    fn test_cop(z: f32) -> Cop {
        let pos = Vec3::new(0.0, 0.0, z);
        Cop::new(pos, 0.0, pos)
    }

    #[test]
    fn player_shot_hits_the_nearest_actor_once() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(6.0), test_cop(3.0)];
        let camera = test_camera();
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);

        assert_eq!(mission.weapon_mut().shots_fired, 1);
        assert_eq!(mission.weapon_mut().shots_hit, 1);
        assert!(
            mission.cops[1].actor.health < 100.0,
            "the nearest cop must take the hit"
        );
        assert_eq!(
            mission.cops[0].actor.health, 100.0,
            "the farther cop must stay untouched"
        );
        let blood = events
            .iter()
            .filter(|e| matches!(e, MissionEvent::Blood(..)))
            .count();
        assert_eq!(blood, 1, "damage FX must fire exactly once");
    }

    #[test]
    fn wall_blocks_the_actor_behind_it() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 2.0),
            Vec3::new(3.0, 2.0, 0.5),
        )]);
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(4.0)];
        let camera = test_camera();
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);

        assert_eq!(
            mission.cops[0].actor.health, 100.0,
            "the wall must stop the bullet"
        );
        assert_eq!(mission.weapon_mut().shots_hit, 0);
        assert!(events
            .iter()
            .any(|e| matches!(e, MissionEvent::Impact(..))));
        assert!(!events.iter().any(|e| matches!(e, MissionEvent::Blood(..))));
    }

    #[test]
    fn reloading_blocks_player_fire() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(3.0)];
        let camera = test_camera();
        let mut events = Vec::new();

        // Spend one round so the reload actually starts.
        let magazine = mission.weapon().spec().magazine;
        mission.weapon_mut().in_magazine = magazine - 1;
        mission.weapon_mut().begin_reload();
        assert!(mission.weapon_mut().is_reloading());

        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert_eq!(mission.weapon_mut().shots_fired, 0, "no shot while reloading");
        assert_eq!(mission.cops[0].actor.health, 100.0);
        assert!(!events
            .iter()
            .any(|e| matches!(e, MissionEvent::MuzzleFlash(..))));

        // Once the reload completes the weapon fires again.
        let reload = mission.weapon_mut().spec().reload_time;
        mission.weapon_mut().tick(reload + 0.01);
        assert!(!mission.weapon_mut().is_reloading());
        mission.try_player_shot(false, false, &level, &camera, &mut events);
        let interval = mission.weapon().fire_interval();
        mission.weapon_mut().tick(interval + 0.01);
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert_eq!(mission.weapon_mut().shots_fired, 1);
    }

    #[test]
    fn weapon_events_become_mission_fx_events() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(3.0)];
        let camera = test_camera();
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);

        assert!(events
            .iter()
            .any(|e| matches!(e, MissionEvent::MuzzleFlash(..))));
        assert!(events
            .iter()
            .any(|e| matches!(e, MissionEvent::Sound(Sound::Rifle))));
        assert!(events.iter().any(|e| matches!(e, MissionEvent::Blood(..))));

        // The same mapping turns a wall hit into impact sparks, not blood.
        let level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 2.0),
            Vec3::new(3.0, 2.0, 0.5),
        )]);
        let mut mission = shooting_mission(&level);
        let mut events = Vec::new();
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert!(events
            .iter()
            .any(|e| matches!(e, MissionEvent::Impact(..))));
        assert!(!events.iter().any(|e| matches!(e, MissionEvent::Blood(..))));
    }

    #[test]
    fn landed_shots_report_their_headshot_flag() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut events = Vec::new();
        let point = Vec3::new(0.0, 1.7, 3.0);
        let normal = Vec3::new(0.0, 0.0, -1.0);

        mission.push_weapon_event(
            WeaponEvent::ActorHit {
                actor: 0,
                point,
                normal,
                headshot: true,
            },
            Vec3::ZERO,
            Vec3::FORWARD,
            &mut events,
        );
        mission.push_weapon_event(
            WeaponEvent::ActorHit {
                actor: 0,
                point,
                normal,
                headshot: false,
            },
            Vec3::ZERO,
            Vec3::FORWARD,
            &mut events,
        );

        assert_eq!(
            mission.drain_hit_feedback().collect::<Vec<_>>(),
            vec![HitFeedback::Headshot, HitFeedback::Body],
            "the headshot flag survives the mission event mapping"
        );
        assert!(
            mission.drain_hit_feedback().next().is_none(),
            "the queue is drained"
        );
        // The blood FX is unchanged: one per actor hit, headshot or not.
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::Blood(..)))
                .count(),
            2
        );
    }

    #[test]
    fn a_lethal_player_shot_counts_the_kill_once() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(3.0)];
        mission.cops[0].actor.health = 0.5;
        let camera = test_camera();
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);

        assert_eq!(mission.cops_killed, 1, "a kill increments the count exactly once");
        assert_eq!(
            mission.weapon_mut().shots_hit,
            1,
            "a killing shot still counts as a hit"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::Sound(Sound::Impact)))
                .count(),
            1,
            "the kill report fires exactly once"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::Blood(..)))
                .count(),
            1
        );

        // The dead cop is skipped: a second shot cannot count the same kill
        // again (the stale target snapshot must be neutralized by the alive
        // flag, not by luck).
        mission.inventory.current_mut().tick(1.0);
        mission.try_player_shot(false, false, &level, &camera, &mut events);
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert_eq!(mission.cops_killed, 1, "one cop was counted twice");
        assert_eq!(mission.weapon_mut().shots_hit, 1, "a dead cop cannot be hit again");
    }

    #[test]
    fn a_lethal_companion_shot_counts_the_kill_once() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(3.0)];
        mission.cops[0].actor.health = 0.5;
        let mut events = Vec::new();
        let dir = Vec3::new(0.0, 0.0, 1.0);

        mission.resolve_companion_shot(Vec3::ZERO, dir, 50.0, &mut events);
        assert_eq!(mission.cops_killed, 1);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::Sound(Sound::Impact)))
                .count(),
            1
        );

        mission.resolve_companion_shot(Vec3::ZERO, dir, 50.0, &mut events);
        assert_eq!(mission.cops_killed, 1, "the dead cop cannot be killed twice");
    }

    #[test]
    fn a_headshot_shakes_once_and_a_body_shot_does_not() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut events = Vec::new();
        let point = Vec3::new(0.0, 1.7, 3.0);
        let normal = Vec3::new(0.0, 0.0, -1.0);

        mission.push_weapon_event(
            WeaponEvent::ActorHit {
                actor: 0,
                point,
                normal,
                headshot: true,
            },
            Vec3::ZERO,
            Vec3::FORWARD,
            &mut events,
        );
        let shakes: Vec<f32> = events
            .iter()
            .filter_map(|e| match e {
                MissionEvent::Shake(s) => Some(*s),
                _ => None,
            })
            .collect();
        assert_eq!(shakes, vec![0.08], "a headshot shakes exactly once");

        events.clear();
        mission.push_weapon_event(
            WeaponEvent::ActorHit {
                actor: 0,
                point,
                normal,
                headshot: false,
            },
            Vec3::ZERO,
            Vec3::FORWARD,
            &mut events,
        );
        assert!(
            !events.iter().any(|e| matches!(e, MissionEvent::Shake(_))),
            "a body shot must not shake"
        );
    }

    #[test]
    fn a_dry_fire_emits_no_shot_fx_and_reports_once_per_hold() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.weapon_mut().in_magazine = 0;
        mission.weapon_mut().reserve = 0;
        let camera = test_camera();
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert_eq!(mission.weapon_mut().shots_fired, 0);
        assert!(events.is_empty(), "a dry fire has no shot FX: {events:?}");
        assert!(
            mission.weapon_mut().events().is_empty(),
            "the dry event must be drained"
        );

        // Holding the trigger does not repeat the dry report...
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert!(events.is_empty());
        // ...and a fresh press after release is a new hold, still with no FX
        // beyond the (unmapped) dry click.
        mission.try_player_shot(false, false, &level, &camera, &mut events);
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert!(events.is_empty());
        assert_eq!(mission.weapon_mut().shots_fired, 0);
    }

    #[test]
    fn an_empty_magazine_reloads_through_the_mission_then_fires() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(3.0)];
        mission.weapon_mut().in_magazine = 0;
        mission.weapon_mut().reserve = 60;
        let camera = test_camera();
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert!(
            mission.weapon_mut().is_reloading(),
            "an empty magazine with reserve must auto-reload"
        );
        assert_eq!(mission.weapon_mut().shots_fired, 0, "an empty gun cannot fire");
        assert!(!events
            .iter()
            .any(|e| matches!(e, MissionEvent::MuzzleFlash(..))));

        let reload = mission.weapon().spec().reload_time;
        mission.weapon_mut().tick(reload + 0.01);
        assert!(!mission.weapon_mut().is_reloading());
        let capacity = mission.weapon().spec().magazine;
        assert_eq!(mission.weapon_mut().in_magazine, capacity);

        // The trigger was kept held across the reload: it now fires the round.
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert_eq!(mission.weapon_mut().shots_fired, 1);
        assert!(events
            .iter()
            .any(|e| matches!(e, MissionEvent::MuzzleFlash(..))));
    }

    #[test]
    fn one_shot_emits_exactly_one_muzzle_one_report_and_one_blood() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.cops = vec![test_cop(3.0)];
        let camera = test_camera();
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);

        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::MuzzleFlash(..)))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::Sound(Sound::Rifle)))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::Blood(..)))
                .count(),
            1
        );
        assert!(!events
            .iter()
            .any(|e| matches!(e, MissionEvent::Impact(..))));
        assert_eq!(events.len(), 3, "no duplicate FX per shot: {events:?}");
    }

    // -- Review regressions (qa-mission-weapons / qa-prologue-v2) ------------

    #[test]
    fn a_restart_at_the_vault_keeps_the_planted_charge() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        // The charge is planted before the detonation stage starts, so the
        // BlowVault checkpoint is only ever saved with it in place.
        mission.enter_stage(Stage::PlantC4);
        mission.c4_planted = true;
        mission.c4_pos = Vec3::new(0.0, 1.0, VAULT_DOOR_Z - 0.55);
        mission.enter_stage(Stage::BlowVault);
        assert!(
            !mission.checkpoint.as_ref().expect("checkpoint").vault_open,
            "the detonation checkpoint predates the open vault"
        );

        let mut events = Vec::new();
        mission.player.alive = false;
        mission.check_death(&mut events);
        assert_eq!(mission.stage, Stage::Failed);
        let _ = mission.restart_from_checkpoint(&mut level);

        assert_eq!(mission.stage, Stage::BlowVault);
        assert!(
            mission.c4_planted,
            "the planted charge vanished when the detonation retried"
        );
        assert!(
            (mission.c4_pos - Vec3::new(0.0, 1.0, VAULT_DOOR_Z - 0.55)).length() < 1e-6,
            "the charge position was lost: {:?}",
            mission.c4_pos
        );
    }

    #[test]
    fn checkpoint_restart_gives_back_applied_recoil_and_resets_aim() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.player.actor.yaw = 1.25;
        mission.enter_stage(Stage::StreetShootout);
        let cp_yaw = mission.checkpoint.as_ref().expect("checkpoint").yaw;
        assert!((cp_yaw - 1.25).abs() < 1e-6);

        let mut camera = test_camera();
        camera.yaw = 0.4;
        let start_pitch = camera.pitch;
        let mut events = Vec::new();

        // Fire and let the spring punch reach the camera.
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        for _ in 0..4 {
            mission.apply_recoil(&mut camera);
            mission.weapon_mut().tick(DT);
        }
        assert!(
            camera.pitch > start_pitch + 1e-4,
            "the shot must punch the aim: {} vs {}",
            camera.pitch,
            start_pitch
        );

        // Death + restart: the restart has no camera, so the correction is
        // applied by the next update.
        mission.player.alive = false;
        mission.check_death(&mut events);
        assert_eq!(mission.stage, Stage::Failed);
        let _ = mission.restart_from_checkpoint(&mut level);

        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        assert!(
            (camera.pitch - start_pitch).abs() < 1e-4,
            "recoil was not returned: {} vs {}",
            camera.pitch,
            start_pitch
        );
        assert!(
            (camera.yaw - cp_yaw).abs() < 1e-4,
            "the camera was not reset to the checkpoint yaw: {} vs {}",
            camera.yaw,
            cp_yaw
        );
    }

    #[test]
    fn recoil_at_the_pitch_clamp_does_not_drift_the_aim() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        camera.pitch = 0.85; // pitch ceiling
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);
        for _ in 0..240 {
            mission.weapon_mut().tick(DT);
            mission.apply_recoil(&mut camera);
        }
        assert!(
            (camera.pitch - 0.85).abs() < 1e-4,
            "clamped recoil drifted the aim to {}",
            camera.pitch
        );
    }

    #[test]
    fn checkpoint_restart_keeps_shooting_statistics() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::Getaway;
        mission.weapon_mut().shots_fired = 12;
        mission.weapon_mut().shots_hit = 9;
        mission.save_checkpoint(Stage::Getaway);
        assert!((mission.accuracy() - 0.75).abs() < 1e-6);

        let mut events = Vec::new();
        mission.player.alive = false;
        mission.check_death(&mut events);
        let _ = mission.restart_from_checkpoint(&mut level);

        assert_eq!(mission.stage, Stage::Getaway);
        assert_eq!(mission.weapon_mut().shots_fired, 12, "accuracy must survive a restart");
        assert_eq!(mission.weapon_mut().shots_hit, 9);
        assert!((mission.accuracy() - 0.75).abs() < 1e-6);
    }

    #[test]
    fn checkpoint_restart_resumes_an_in_progress_reload() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::Getaway;
        mission.weapon_mut().in_magazine = 0;
        mission.weapon_mut().begin_reload();
        let reload = mission.weapon().spec().reload_time;
        mission.weapon_mut().tick(reload * 0.5);
        assert!(mission.weapon_mut().is_reloading());
        let progress = mission.weapon_mut().reload_progress();
        assert!(progress > 0.4 && progress < 0.6, "progress {progress}");
        mission.save_checkpoint(Stage::Getaway);

        let mut events = Vec::new();
        mission.player.alive = false;
        mission.check_death(&mut events);
        let _ = mission.restart_from_checkpoint(&mut level);

        assert!(
            mission.weapon_mut().is_reloading(),
            "the checkpoint's reload must resume, not vanish"
        );
        assert!(
            (mission.weapon_mut().reload_progress() - progress).abs() < 1e-3,
            "progress {} vs {}",
            mission.weapon_mut().reload_progress(),
            progress
        );

        // Finishing it refills the magazine from the reserve.
        let reload = mission.weapon().spec().reload_time;
        mission.weapon_mut().tick(reload);
        assert!(!mission.weapon_mut().is_reloading());
        let capacity = mission.weapon().spec().magazine;
        assert_eq!(mission.weapon_mut().in_magazine, capacity);
    }

    #[test]
    fn checkpoint_restart_resumes_holstered_reloads_too() {
        // Reloads keep running on holstered weapons (`the_mission_ticks_every_inventory_weapon`),
        // so a checkpoint taken mid-reload must restore every slot's progress,
        // not only the equipped weapon's.
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::Getaway;
        let reload = {
            let pistol = mission.inventory.slot_mut(WeaponSlot::Pistol).expect("pistol");
            pistol.in_magazine = 1;
            pistol.begin_reload();
            assert!(pistol.is_reloading());
            let reload = pistol.spec().reload_time;
            pistol.tick(reload * 0.5);
            reload
        };
        let progress = mission
            .inventory
            .slot(WeaponSlot::Pistol)
            .expect("pistol")
            .reload_progress();
        assert!(progress > 0.4 && progress < 0.6, "progress {progress}");
        mission.save_checkpoint(Stage::Getaway);

        let mut events = Vec::new();
        mission.player.alive = false;
        mission.check_death(&mut events);
        let _ = mission.restart_from_checkpoint(&mut level);

        let pistol = mission.inventory.slot(WeaponSlot::Pistol).expect("pistol");
        assert!(
            pistol.is_reloading(),
            "the holstered reload did not resume after the restart"
        );
        assert!(
            (pistol.reload_progress() - progress).abs() < 1e-3,
            "progress {} vs {progress}",
            pistol.reload_progress()
        );

        // Finishing it refills that slot from its own reserve.
        let _ = reload; // the reload time is the same API used above
        mission.inventory.slot_mut(WeaponSlot::Pistol).expect("pistol").tick(reload);
        let pistol = mission.inventory.slot(WeaponSlot::Pistol).expect("pistol");
        assert!(!pistol.is_reloading());
        assert_eq!(pistol.in_magazine, pistol.spec().magazine);
    }

    #[test]
    fn a_checkpoint_round_trips_shot_statistics_exactly() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::Getaway;
        mission.weapon_mut().shots_fired = 12;
        mission.weapon_mut().shots_hit = 9;
        let accuracy = mission.accuracy();
        mission.save_checkpoint(Stage::Getaway);

        let checkpoint = mission.checkpoint.clone().expect("checkpoint");
        assert_eq!((checkpoint.shots_fired, checkpoint.shots_hit), (12, 9));

        // Wreck the live statistics: the restart must restore the checkpoint's.
        mission.weapon_mut().shots_fired = 0;
        mission.weapon_mut().shots_hit = 0;
        mission.player.alive = false;
        let mut events = Vec::new();
        mission.check_death(&mut events);
        let _ = mission.restart_from_checkpoint(&mut level);

        assert_eq!(mission.weapon_mut().shots_fired, 12);
        assert_eq!(mission.weapon_mut().shots_hit, 9);
        assert_eq!(
            mission.accuracy(),
            accuracy,
            "accuracy must be restored exactly, not just approximately"
        );
    }

    #[test]
    fn a_checkpoint_without_shot_statistics_loads_as_zero() {
        // Quick-loading replaces the checkpoint from outside
        // (app::apply_save -> checkpoint_from_save). A v1 payload has no
        // statistics field, so the checkpoint documents the zero default.
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.weapon_mut().shots_fired = 12;
        mission.weapon_mut().shots_hit = 9;
        mission.checkpoint = Some(Checkpoint {
            stage: Stage::Getaway,
            pos: Vec3::new(4.0, 0.0, -20.0),
            yaw: 0.5,
            health: 80.0,
            cash: 1_000,
            magazine: 7,
            reserve: 30,
            inventory: None,
            vault_open: true,
            collected: [true; 3],
            cops_killed: 2,
            in_vehicle: true,
            car_pos: Vec3::new(4.0, 0.4, -24.0),
            car_yaw: 0.5,
            wanted: 2,
            shots_fired: 0,
            shots_hit: 0,
            reloads: [0.0; WeaponSlot::COUNT],
        });
        let _ = mission.restart_from_checkpoint(&mut level);

        assert_eq!(
            mission.weapon_mut().shots_fired, 0,
            "a loaded mission must not inherit the previous mission's shots"
        );
        assert_eq!(mission.weapon_mut().shots_hit, 0);
        assert_eq!(mission.accuracy(), 0.0);

        // The zero must not return to the old statistics through the
        // checkpoint the restart re-captured.
        mission.weapon_mut().shots_fired = 5;
        mission.weapon_mut().shots_hit = 5;
        let mut events = Vec::new();
        mission.player.alive = false;
        mission.check_death(&mut events);
        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(
            mission.weapon_mut().shots_fired, 0,
            "the inherited stats were re-captured permanently"
        );
    }

    #[test]
    fn recoil_accounting_survives_a_vehicle_interval() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        let baseline = camera.pitch;
        let baseline_yaw = camera.yaw;
        let mut events = Vec::new();

        mission.try_player_shot(false, true, &level, &camera, &mut events);
        for _ in 0..4 {
            mission.apply_recoil(&mut camera);
            mission.weapon_mut().tick(DT);
        }
        let punched = camera.pitch;
        assert!(punched > baseline + 1e-4, "the shot must punch the aim");

        // Driving owns the camera while the spring fully recovers.
        mission.in_vehicle = true;
        for _ in 0..240 {
            mission.weapon_mut().tick(DT);
            mission.apply_recoil(&mut camera);
        }
        assert_eq!(camera.pitch, punched, "a vehicle must not move the aim");
        assert!(mission.weapon_mut().recoil_settled(), "the spring should have recovered");

        // Back on foot, the punch that recovered meanwhile is given back.
        mission.in_vehicle = false;
        mission.apply_recoil(&mut camera);
        assert!(
            (camera.pitch - baseline).abs() < 1e-4,
            "the aim did not return: {} vs {}",
            camera.pitch,
            baseline
        );
        assert!(
            (camera.yaw - baseline_yaw).abs() < 1e-4,
            "the yaw punch did not return: {} vs {}",
            camera.yaw,
            baseline_yaw
        );
    }

    #[test]
    fn held_trigger_outside_the_shootout_does_not_fire_on_entry() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.inventory = Inventory::with_only(WeaponKind::Pistol); // semi: latch matters
        mission.stage = Stage::CollectCash;
        let mut camera = test_camera();
        let mut events = Vec::new();
        let held = PlayerInput {
            shoot: true,
            ..PlayerInput::default()
        };

        // Holding the trigger through a non-shootout stage (e.g. the C4
        // detonation) must not turn into a shot when the shootout starts.
        mission.update(DT, &held, &mut level, &mut camera, &mut events);
        mission.stage = Stage::StreetShootout;
        mission.update(DT, &held, &mut level, &mut camera, &mut events);
        assert_eq!(
            mission.weapon_mut().shots_fired, 0,
            "a held trigger must not fire without a fresh press"
        );
    }

    #[test]
    fn held_trigger_through_a_death_restart_does_not_fire_on_spawn() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.inventory = Inventory::with_only(WeaponKind::Pistol); // semi: the latch decides
        mission.enter_stage(Stage::StreetShootout);
        mission.save_checkpoint(Stage::StreetShootout);
        let mut camera = test_camera();
        let mut events = Vec::new();
        let held = PlayerInput {
            shoot: true,
            ..PlayerInput::default()
        };

        // Die with the trigger held. The fail screen returns before the stage
        // re-base, so nothing settles the latch before the restart replaces the
        // inventory with one that has no trigger state at all.
        mission.player.alive = false;
        mission.check_death(&mut events);
        assert_eq!(mission.stage, Stage::Failed);
        mission.update(DT, &held, &mut level, &mut camera, &mut events);
        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(
            mission.stage,
            Stage::StreetShootout,
            "the restart must restore the street checkpoint"
        );

        // Holding the button through the death and the restart must not read as
        // a fresh press on the restored spawn.
        mission.update(DT, &held, &mut level, &mut camera, &mut events);
        assert_eq!(
            mission.weapon_mut().shots_fired, 0,
            "a trigger held through the death and the restart must not fire on the restored spawn"
        );

        // The same test must not pass by disabling the trigger: released and
        // pressed again, the restored pistol still fires the first round.
        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        mission.update(DT, &held, &mut level, &mut camera, &mut events);
        assert_eq!(
            mission.weapon_mut().shots_fired, 1,
            "a fresh press after the restart must still fire"
        );
    }

    #[test]
    fn companions_stop_fighting_after_the_shootout() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.enter_stage(Stage::StreetShootout);
        assert!(mission.trevor.fighting && mission.brad.fighting);
        mission.trevor.actor.feet = Vec3::ZERO;
        mission.brad.actor.feet = Vec3::new(1.0, 0.0, 0.0);
        let mut events = Vec::new();

        // Control: in the shootout the companions do engage the cop.
        mission.cops = vec![test_cop(2.0)];
        for _ in 0..600 {
            mission.update_companions(DT, &level, &mut events);
        }
        assert!(
            mission.cops[0].actor.health < 100.0,
            "the control run must show companion fire in the shootout"
        );

        // Once the stage is over the same cop must be safe.
        mission.stage = Stage::Getaway;
        mission.cops = vec![test_cop(2.0)];
        for _ in 0..600 {
            mission.update_companions(DT, &level, &mut events);
        }
        assert!(!mission.trevor.fighting && !mission.brad.fighting);
        assert_eq!(
            mission.cops[0].actor.health, 100.0,
            "companions must not keep killing cops in the getaway"
        );
    }

    #[test]
    fn dead_or_driving_player_cannot_fire() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let camera = test_camera();
        let mut events = Vec::new();

        mission.player.alive = false;
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert_eq!(mission.weapon_mut().shots_fired, 0, "a dead player cannot shoot");

        mission.player.alive = true;
        mission.in_vehicle = true;
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert_eq!(
            mission.weapon_mut().shots_fired, 0,
            "the vehicle camera owns the aim: no shot"
        );
    }

    #[test]
    fn weapon_events_are_drained_outside_the_shootout() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::Getaway;
        mission.in_vehicle = true;
        mission.weapon_mut().in_magazine = 1;
        mission.weapon_mut().begin_reload();
        let _ = mission.weapon_mut().take_events();

        let mut camera = test_camera();
        let mut events = Vec::new();
        // Long enough for the reload to finish during the getaway.
        for frame in 0..140 {
            mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
            assert!(
                mission.weapon_mut().events().is_empty(),
                "queued weapon events must be drained every frame (frame {frame})"
            );
        }
        assert!(!mission.weapon_mut().is_reloading());
    }

    #[test]
    fn muzzle_flash_follows_the_fired_direction() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let camera = test_camera();
        let origin = mission.player.eye();
        let mut events = Vec::new();
        let mut worst = 1.0f32;

        // Several shots: the random cone guarantees at least one measurable
        // deviation from the camera axis if the flash uses it instead.
        for _ in 0..10 {
            mission.cops = vec![test_cop(3.0)];
            mission.weapon_mut().bloom = 1.0;
            let interval = mission.weapon().fire_interval();
            mission.weapon_mut().tick(interval);
            events.clear();
            mission.try_player_shot(false, true, &level, &camera, &mut events);

            let flash_dir = events
                .iter()
                .find_map(|e| match e {
                    MissionEvent::MuzzleFlash(_, dir) => Some(*dir),
                    _ => None,
                })
                .expect("muzzle flash");
            let hit_point = events
                .iter()
                .find_map(|e| match e {
                    MissionEvent::Blood(point, _) => Some(*point),
                    _ => None,
                })
                .expect("blood");
            let hit_dir = (hit_point - origin).normalize();
            worst = worst.min(flash_dir.dot(&hit_dir));
        }
        assert!(
            worst > 0.9999,
            "the muzzle flash must sit on the fired ray, worst dot {worst}"
        );
    }

    #[test]
    fn vault_checkpoint_restart_uploads_the_level_once() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.vault_open = true;
        mission.save_checkpoint(Stage::CollectCash);

        let events = mission.restart_from_checkpoint(&mut level);
        let dirty = events
            .iter()
            .filter(|e| matches!(e, MissionEvent::LevelDirty))
            .count();
        assert_eq!(dirty, 1, "the level must be uploaded exactly once per restart");
    }

    #[test]
    fn shoot_pose_only_plays_in_the_shootout() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        let mut events = Vec::new();
        let shoot = PlayerInput {
            shoot: true,
            ..PlayerInput::default()
        };

        mission.stage = Stage::CollectCash;
        mission.update(DT, &shoot, &mut level, &mut camera, &mut events);
        assert_ne!(
            mission.player.actor.state,
            ActorState::Shoot,
            "no mime shooting outside the shootout"
        );

        mission.stage = Stage::StreetShootout;
        mission.update(DT, &shoot, &mut level, &mut camera, &mut events);
        assert_eq!(
            mission.player.actor.state,
            ActorState::Shoot,
            "the shootout plays the shoot pose"
        );
    }

    #[test]
    fn blow_vault_prompt_advertises_the_shoot_detonator() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::BlowVault;
        let mut camera = test_camera();
        let mut events = Vec::new();

        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        let prompt = mission.interact_prompt().unwrap_or_default();
        assert!(
            prompt.contains("[F]") && prompt.contains("FIRE"),
            "the prompt must mention both detonators, got {prompt:?}"
        );
    }

    #[test]
    fn empty_police_line_degrades_gracefully() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.reconcile_police_response(&level);
        assert!(mission.cops.is_empty());
        assert_eq!(mission.cops_required, 0);

        mission.stage = Stage::StreetShootout;
        let mut camera = test_camera();
        let mut events = Vec::new();
        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        assert_eq!(mission.interact_prompt(), Some("HEAD FOR THE GETAWAY TRUCK"));
    }

    #[test]
    fn entering_the_shootout_drops_a_live_beat_before_the_checkpoint() {
        let level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut events = Vec::new();

        mission.enter_stage(Stage::PoliceArrival);
        let mut ticks = 0;
        while mission.wanted.level() == 0 && ticks < 600 {
            mission.tick_script(DT, &mut events);
            ticks += 1;
        }
        assert_eq!(mission.wanted.level(), 3);
        assert!(mission.script_beat.is_some());

        mission.enter_stage(Stage::StreetShootout);
        assert!(
            mission.script_beat.is_none(),
            "a stale beat must not outlive its stage"
        );
        let cp = mission.checkpoint.clone().expect("checkpoint");
        assert_eq!(cp.stage, Stage::StreetShootout);
        assert_eq!(cp.wanted, mission.wanted.level());

        // The beat is gone, so it cannot escalate past the checkpoint.
        for _ in 0..180 {
            mission.tick_script(DT, &mut events);
        }
        assert_eq!(mission.wanted.level(), cp.wanted);
    }

    #[test]
    fn failing_clears_the_frozen_subtitle_and_prompt() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::CollectCash;
        mission.say("HOLD THE LINE", 3.0);
        mission.interact_prompt = Some("PROMPT".into());

        let mut camera = test_camera();
        let mut events = Vec::new();
        mission.player.alive = false;
        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);

        assert_eq!(mission.stage, Stage::Failed);
        assert!(mission.subtitle.is_empty(), "subtitle = {:?}", mission.subtitle);
        assert_eq!(mission.subtitle_time, 0.0);
        assert!(mission.interact_prompt.is_none());
    }

    #[test]
    fn the_fail_screen_still_latches_the_headlights() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        let mut events = Vec::new();

        // Night chase: the latch turns the lights on.
        mission.enter_stage(Stage::Getaway);
        mission.update(
            DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert!(mission.car.headlights_on, "the night chase runs its lights");

        // Fail (as the death and destroyed-truck paths do) and run one more
        // failed frame: the early return must still settle the latch.
        mission.fail("test failure", &mut events);
        mission.car.headlights_on = true; // stale chase state
        mission.update(
            DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert_eq!(mission.stage, Stage::Failed);
        assert!(
            !mission.car.headlights_on,
            "the fail screen kept the night chase's headlights"
        );
    }

    // -- Inventory wiring (qa-inventory F9) --------------------------------

    #[test]
    fn switching_weapons_gives_back_the_outgoing_recoil() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        let baseline = camera.pitch;
        let mut events = Vec::new();

        // Fire the carbine and let its spring punch reach the camera.
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        for _ in 0..4 {
            mission.apply_recoil(&mut camera);
            mission.weapon_mut().tick(DT);
        }
        assert!(camera.pitch > baseline + 1e-4, "the shot must punch the aim");

        // Switching gives the punch back and tracks the pistol's spring.
        let result = mission.switch_weapon(WeaponSlot::Pistol, &mut camera);
        assert!(result.switched());
        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Pistol);
        assert_eq!(mission.weapon().kind, WeaponKind::Pistol);
        assert!(
            (camera.pitch - baseline).abs() < 1e-4,
            "the outgoing recoil was left on the aim: {} vs {baseline}",
            camera.pitch
        );

        // The next frame must not replay the carbine's recovery.
        mission.apply_recoil(&mut camera);
        assert!((camera.pitch - baseline).abs() < 1e-4);
    }

    #[test]
    fn cycling_walks_the_carried_slots_and_skips_empty_ones() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();

        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Carbine);
        mission.inventory.tick(Inventory::SWITCH_COOLDOWN);
        assert!(mission.cycle_weapon(true, &mut camera).switched());
        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Pistol);

        // The pickup slot is empty: the cycle wraps back to the carbine.
        mission.inventory.tick(Inventory::SWITCH_COOLDOWN);
        assert!(mission.cycle_weapon(true, &mut camera).switched());
        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Carbine);
    }

    #[test]
    fn cycling_cancels_a_reload_like_the_slot_keys() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        mission.weapon_mut().in_magazine = 1;
        mission.weapon_mut().begin_reload();
        assert!(mission.weapon().is_reloading());

        let result = mission.cycle_weapon(true, &mut camera);

        assert!(result.switched(), "Q must switch while reloading: {result:?}");
        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Pistol);
        let outgoing = mission
            .inventory
            .slot(WeaponSlot::Carbine)
            .expect("the carbine stays carried");
        assert!(
            !outgoing.is_reloading(),
            "the cycle must cancel the outgoing reload, not leave it running"
        );
    }

    #[test]
    fn a_cycle_refused_by_the_cooldown_keeps_the_reload_running() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        // A successful switch starts the cooldown, then a reload on the new gun.
        assert!(mission.switch_weapon(WeaponSlot::Pistol, &mut camera).switched());
        mission.weapon_mut().in_magazine = 1;
        mission.weapon_mut().begin_reload();

        let result = mission.cycle_weapon(true, &mut camera);

        assert!(
            matches!(result, SwitchResult::CoolingDown { .. }),
            "the cooldown must be reported, got {result:?}"
        );
        assert!(mission.weapon().is_reloading(), "a refused cycle cancels nothing");
    }

    #[test]
    fn checkpoint_restores_every_inventory_slot_and_the_equipped_one() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::Getaway;
        mission.inventory.give_weapon(WeaponKind::Shotgun);
        {
            let pistol = mission.inventory.slot_mut(WeaponSlot::Pistol).expect("pistol");
            pistol.in_magazine = 3;
            pistol.reserve = 44;
        }
        let mut camera = test_camera();
        assert!(mission.switch_weapon(WeaponSlot::Pickup, &mut camera).switched());
        mission.save_checkpoint(Stage::Getaway);

        // Wreck the live inventory: the restart must rebuild it.
        mission.inventory = Inventory::with_only(WeaponKind::Pistol);
        mission.player.alive = false;
        let mut events = Vec::new();
        mission.check_death(&mut events);
        let _ = mission.restart_from_checkpoint(&mut level);

        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Pickup);
        assert_eq!(mission.weapon().kind, WeaponKind::Shotgun);
        let pistol = mission
            .inventory
            .slot(WeaponSlot::Pistol)
            .expect("the pistol slot was restored");
        assert_eq!(pistol.in_magazine, 3);
        assert_eq!(pistol.reserve, 44);
        assert!(mission.inventory.slot(WeaponSlot::Carbine).is_some());
    }

    #[test]
    fn a_checkpoint_without_inventory_restores_the_legacy_rifle() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.checkpoint = Some(Checkpoint {
            stage: Stage::Getaway,
            pos: Vec3::new(1.0, 0.0, -10.0),
            yaw: 0.5,
            health: 80.0,
            cash: 500,
            magazine: 17,
            reserve: 90,
            inventory: None,
            vault_open: false,
            collected: [false; 3],
            cops_killed: 1,
            in_vehicle: true,
            car_pos: Vec3::new(1.0, 0.4, -14.0),
            car_yaw: 0.5,
            wanted: 2,
            shots_fired: 0,
            shots_hit: 0,
            reloads: [0.0; WeaponSlot::COUNT],
        });
        let _ = mission.restart_from_checkpoint(&mut level);

        // Exactly what pre-inventory builds restored: one Rifle with the
        // legacy ammo pair.
        assert_eq!(mission.weapon().kind, WeaponKind::Rifle);
        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Carbine);
        assert_eq!(mission.weapon().in_magazine, 17);
        assert_eq!(mission.weapon().reserve, 90);
    }

    #[test]
    fn pickups_grant_and_auto_equip_on_foot_only() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();

        // A new weapon is granted and equipped.
        mission
            .pickups
            .push(WeaponPickup::new(WeaponKind::Shotgun, Vec3::new(0.5, 0.0, 0.0)));
        mission.update_pickups(DT, &mut camera);
        assert!(mission.inventory.has_kind(WeaponKind::Shotgun));
        assert_eq!(mission.inventory.current_slot(), WeaponSlot::Pickup);
        assert!(!mission.pickups[0].is_available(), "the pickup must respawn later");

        // The pickup event is drained with feedback by the mission.
        let mut events = Vec::new();
        mission.drain_weapon_events(
            mission.player.eye(),
            Vec3::new(0.0, 0.0, 1.0),
            &mut events,
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, MissionEvent::Sound(Sound::Impact))));
        assert!(mission.subtitle.contains("SHOTGUN"), "subtitle = {:?}", mission.subtitle);

        // In a vehicle nothing is collected, even inside the radius.
        mission.in_vehicle = true;
        mission
            .pickups
            .push(WeaponPickup::new(WeaponKind::Shotgun, Vec3::new(0.5, 0.0, 0.0)));
        let reserve = mission
            .inventory
            .slot(WeaponSlot::Pickup)
            .expect("shotgun")
            .reserve;
        mission.update_pickups(DT, &mut camera);
        assert_eq!(
            mission.inventory.slot(WeaponSlot::Pickup).unwrap().reserve,
            reserve,
            "a driving player must not collect pickups"
        );
        assert!(mission.pickups[1].is_available());
    }

    #[test]
    fn the_mission_ticks_every_inventory_weapon() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::CollectCash;
        let reload = {
            let pistol = mission.inventory.slot_mut(WeaponSlot::Pistol).expect("pistol");
            pistol.in_magazine = 1;
            pistol.begin_reload();
            assert!(pistol.is_reloading());
            pistol.spec().reload_time
        };

        let mut camera = test_camera();
        let mut events = Vec::new();
        // One frame longer than the reload: the holstered pistol must finish it.
        mission.update(
            reload + 0.1,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert!(
            !mission
                .inventory
                .slot(WeaponSlot::Pistol)
                .expect("pistol")
                .is_reloading(),
            "holstered weapons must keep ticking"
        );
    }

    // -- Wave-11 QA regressions (M1/M2/M3) --------------------------------

    #[test]
    fn the_street_pickup_respawns_only_when_the_inventory_lacks_it() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);

        mission.enter_stage(Stage::StreetShootout);
        assert!(
            mission.pickups.iter().any(|p| p.kind == WeaponKind::Shotgun),
            "a fresh mission gets the street pickup"
        );

        // A quick-load restored an inventory that already owns the weapon:
        // the spawn is suppressed, so it cannot be farmed for reserve ammo.
        mission.pickups.clear();
        mission.inventory.give_weapon(WeaponKind::Shotgun);
        mission.enter_stage(Stage::StreetShootout);
        assert!(mission.pickups.is_empty(), "pickups = {:?}", mission.pickups);
    }

    #[test]
    fn ammo_pickups_do_not_switch_or_cancel_a_reload() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let mut camera = test_camera();
        mission.inventory.give_weapon(WeaponKind::Shotgun);
        {
            let rifle = mission.inventory.current_mut();
            rifle.in_magazine = 5;
            rifle.begin_reload();
            assert!(rifle.is_reloading());
        }
        let reserve = mission
            .inventory
            .slot(WeaponSlot::Pickup)
            .expect("shotgun")
            .reserve;
        mission
            .pickups
            .push(WeaponPickup::new(WeaponKind::Shotgun, Vec3::new(0.5, 0.0, 0.0)));

        mission.update_pickups(DT, &mut camera);

        assert_eq!(
            mission.inventory.current_slot(),
            WeaponSlot::Carbine,
            "an ammo pickup must not equip its slot"
        );
        assert!(
            mission.weapon().is_reloading(),
            "an ammo pickup must not cancel the equipped reload"
        );
        assert_eq!(
            mission
                .inventory
                .slot(WeaponSlot::Pickup)
                .expect("shotgun")
                .reserve,
            reserve + WeaponPickup::DEFAULT_AMMO,
            "the ammo still lands in the slot"
        );
    }

    #[test]
    fn checkpoint_keeps_holstered_shot_statistics() {
        let mut level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.stage = Stage::Getaway;
        mission.weapon_mut().shots_fired = 12;
        mission.weapon_mut().shots_hit = 9;
        let mut camera = test_camera();
        assert!(mission.switch_weapon(WeaponSlot::Pistol, &mut camera).switched());
        mission.weapon_mut().shots_fired = 3;
        mission.weapon_mut().shots_hit = 1;
        mission.save_checkpoint(Stage::Getaway);

        // Wreck the live state and restart: the aggregate must come back.
        mission.inventory = Inventory::with_only(WeaponKind::Rifle);
        mission.player.alive = false;
        let mut events = Vec::new();
        mission.check_death(&mut events);
        let _ = mission.restart_from_checkpoint(&mut level);

        assert_eq!(
            mission.inventory_shots(),
            (15, 10),
            "the holstered rifle's shots were lost"
        );
        assert!((mission.accuracy() - 10.0 / 15.0).abs() < 1e-6);
    }

    #[test]
    fn accuracy_aggregates_every_carried_weapon() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.weapon_mut().shots_fired = 10;
        mission.weapon_mut().shots_hit = 5;
        let mut camera = test_camera();
        assert!(mission.switch_weapon(WeaponSlot::Pistol, &mut camera).switched());
        mission.weapon_mut().shots_fired = 2;
        mission.weapon_mut().shots_hit = 2;

        assert_eq!(mission.inventory_shots(), (12, 7));
        assert!((mission.accuracy() - 7.0 / 12.0).abs() < 1e-6);
    }

    // -- Cinematic camera rail ---------------------------------------------

    fn cold_open_path() -> CameraPath {
        use crate::level::CameraKey;
        let keys = vec![
            (0.0, Vec3::new(-8.5, 3.6, -12.0), Vec3::new(0.0, 2.5, 4.0), 42.0),
            (8.0, Vec3::new(3.0, 1.9, 7.5), Vec3::new(0.0, 1.6, 16.0), 36.0),
        ];
        CameraPath {
            name: "cold_open".into(),
            keys: keys
                .into_iter()
                .map(|(t, pos, look, fov)| CameraKey { t, pos, look, fov })
                .collect(),
        }
    }

    #[test]
    fn cold_open_enters_and_exits_the_camera_rail_and_restores_gameplay() {
        let mut level = test_level(Vec::new());
        level.camera_paths = vec![cold_open_path()];
        let mut mission = Mission::new(&level);
        let mut camera = test_camera();
        let mut events = Vec::new();

        // Two seconds of cold open: the rail starts and takes over the view.
        for _ in 0..120 {
            mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        }
        let rail = camera.rail.as_ref().expect("the cold open must play a rail");
        assert_eq!(rail.path_name, "cold_open");
        assert!(rail.active, "the 8 s cold-open rail is still playing at 2 s");
        assert!(rail.weight > 0.99, "weight {}", rail.weight);
        assert!(
            (camera.view().pos - camera.pos).length() > 0.5,
            "the rail must own the view while it plays"
        );

        // Leaving the stage releases it: the rail fades out over its blend
        // window instead of cutting, while gameplay keeps running underneath.
        mission.stage_time = 8.05;
        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        assert_eq!(mission.stage, Stage::FollowTrevor);
        let rail = camera
            .rail
            .as_ref()
            .expect("the rail must fade, not cut, on release");
        assert!(
            rail.weight > 0.0 && rail.weight < 1.0,
            "fading weight {}",
            rail.weight
        );

        // After the blend window the rail is gone and gameplay owns the view.
        for _ in 0..60 {
            mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        }
        assert!(camera.rail.is_none(), "the rail must not leak past its stage");
        let view = camera.view();
        assert!((view.pos - camera.pos).length() < 1e-5);
        assert!((view.look - camera.look).length() < 1e-5);
    }

    #[test]
    fn train_finale_plays_its_rail_and_releases_it() {
        use crate::level::CameraKey;

        let mut level = test_level(Vec::new());
        level.camera_paths = vec![CameraPath {
            name: "train_finale".into(),
            keys: vec![
                CameraKey {
                    t: 0.0,
                    pos: Vec3::new(-9.0, 3.2, -336.0),
                    look: Vec3::new(0.0, 1.2, -352.0),
                    fov: 46.0,
                },
                CameraKey {
                    t: 3.6,
                    pos: Vec3::new(6.0, 6.5, -356.0),
                    look: Vec3::new(0.0, 0.8, -360.0),
                    fov: 36.0,
                },
            ],
        }];
        let mut mission = Mission::new(&level);
        mission.stage = Stage::TrainCrossing;
        mission.stage_time = 3.5;
        let mut camera = test_camera();
        let mut events = Vec::new();

        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        let rail = camera.rail.as_ref().expect("the finale must play its rail");
        assert_eq!(rail.path_name, "train_finale");

        // The end screen releases it with a fade, so nothing survives the
        // finale once the blend window has elapsed.
        mission.stage = Stage::Passed;
        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        assert!(
            camera.rail.as_ref().is_some_and(|rail| rail.weight > 0.0),
            "the release must start a fade, not a cut"
        );
        for _ in 0..60 {
            mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        }
        assert!(camera.rail.is_none());
    }

    #[test]
    fn police_arrival_plays_the_rail_with_look_at_and_releases_both() {
        use crate::level::{CameraKey, Marker, MarkerKind};

        let mut level = test_level(Vec::new());
        level.camera_paths = vec![CameraPath {
            name: "police_arrival".into(),
            keys: vec![
                CameraKey {
                    t: 0.0,
                    pos: Vec3::new(4.0, 2.2, -4.0),
                    look: Vec3::new(-2.0, 1.4, -18.0),
                    fov: 44.0,
                },
                CameraKey {
                    t: 5.0,
                    pos: Vec3::new(-3.0, 2.4, -12.0),
                    look: Vec3::new(2.0, 1.4, -24.0),
                    fov: 40.0,
                },
            ],
        }];
        level.markers = vec![Marker::new(
            "police_car_1",
            MarkerKind::CopSpawn,
            Vec3::new(0.0, 0.0, -18.0),
            2.0,
        )];
        let mut mission = Mission::new(&level);
        mission.enter_stage(Stage::PoliceArrival);
        let mut camera = test_camera();
        let mut events = Vec::new();

        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        let rail = camera.rail.as_ref().expect("police arrival must play its rail");
        assert_eq!(rail.path_name, "police_arrival");
        assert!(camera.look_at.enabled, "the cruisers must be tracked");

        // The shootout takes over: the rail fades out and the look-at is
        // released immediately.
        mission.stage_time = 5.05;
        mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        assert_eq!(mission.stage, Stage::StreetShootout);
        assert!(
            camera.rail.as_ref().is_some_and(|rail| rail.weight > 0.0),
            "the release must start a fade, not a cut"
        );
        assert!(!camera.look_at.enabled);
        for _ in 0..60 {
            mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        }
        assert!(camera.rail.is_none(), "the rail must finish fading");
    }

    // -- Steady-state allocation -------------------------------------------

    /// A mission in the street shootout with a live police line.
    fn shootout_with_cops(count: usize) -> (Mission, Level) {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.enter_stage(Stage::StreetShootout);
        mission.cops = (0..count).map(|i| test_cop(4.0 + i as f32)).collect();
        (mission, level)
    }

    #[test]
    fn the_companion_lookup_buffer_is_reused_across_frames() {
        let (mut mission, level) = shootout_with_cops(6);
        let mut events = Vec::new();

        // Warm up: the first pass fills the scratch buffer from the police line.
        mission.update_companions(DT, &level, &mut events);
        let capacity = mission.companion_cops.capacity();
        let start = mission.companion_cops.as_ptr();
        assert_eq!(
            mission.companion_cops.len(),
            mission.cops.len(),
            "the pass must expose the whole police line"
        );

        // The workload shrinks as the line dies: a per-frame `collect` would
        // hand back a smaller, freshly allocated buffer every frame.
        for cop in &mut mission.cops {
            cop.actor.health = 0.0;
        }
        for _ in 0..30 {
            mission.update_companions(DT, &level, &mut events);
        }
        assert_eq!(
            mission.companion_cops.len(),
            mission.cops.len(),
            "a dead cop stays in the lookup, flagged as dead"
        );
        assert!(
            mission.companion_cops.iter().all(|(_, alive)| !alive),
            "the dead line must be re-flagged every frame, not left stale"
        );
        assert_eq!(
            mission.companion_cops.capacity(),
            capacity,
            "the companion lookup must reuse its buffer instead of reallocating"
        );
        assert_eq!(
            mission.companion_cops.as_ptr(),
            start,
            "the companion lookup must not replace its buffer between frames"
        );
    }

    #[test]
    fn the_cop_shot_buffer_is_reused_across_frames() {
        let (mut mission, level) = shootout_with_cops(4);
        let mut events = Vec::new();

        // Cops fire on their own cadence, so drive real passes until one has
        // actually held a shot; the pin below is meaningless on an idle buffer.
        let mut fired = 0;
        let mut start: Option<*const (Vec3, Vec3, f32)> = None;
        for _ in 0..2_000 {
            mission.update_cops(DT, &level, &mut events);
            if !mission.cop_shots.is_empty() {
                fired += 1;
                if start.is_none() {
                    start = Some(mission.cop_shots.as_ptr());
                }
            }
        }
        assert!(fired > 1, "the shootout must produce cop shots repeatedly");
        assert_eq!(
            Some(mission.cop_shots.as_ptr()),
            start,
            "the cop shot list must reuse its buffer instead of reallocating"
        );
    }

    #[test]
    fn the_shot_target_buffer_is_reused_across_shots() {
        let (mut mission, level) = shootout_with_cops(6);
        let camera = test_camera();
        let mut events = Vec::new();

        // Warm up on a full police line, then thin it out: a per-shot `collect`
        // would allocate a smaller buffer for every later shot.
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        let capacity = mission.shot_targets.capacity();
        let start = mission.shot_targets.as_ptr();
        assert_eq!(
            mission.shot_targets.len(),
            6,
            "the shot must see the whole police line"
        );

        for cop in &mut mission.cops[1..] {
            cop.actor.health = 0.0;
        }
        for _ in 0..12 {
            // Semi-auto needs a fresh press for every shot, and the fire-rate
            // gate needs time to pass.
            mission.inventory.current_mut().tick(1.0);
            mission.try_player_shot(false, false, &level, &camera, &mut events);
            mission.try_player_shot(false, true, &level, &camera, &mut events);
        }
        assert_eq!(
            mission.shot_targets.capacity(),
            capacity,
            "the shot target list must reuse its buffer instead of reallocating"
        );
        assert_eq!(
            mission.shot_targets.as_ptr(),
            start,
            "the shot target list must not replace its buffer between shots"
        );
    }

    #[test]
    fn the_weapon_event_buffer_is_reused_across_frames() {
        let (mut mission, mut level) = shootout_with_cops(6);
        let mut camera = test_camera();
        let mut events = Vec::new();

        // Warm up on one shot: its muzzle flash travels through the drain, so
        // the buffer is proven to carry events before its identity is pinned.
        mission.try_player_shot(false, true, &level, &camera, &mut events);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, MissionEvent::MuzzleFlash(..))),
            "the drain must map the queued weapon event onto the FX stream"
        );
        assert!(
            mission.weapon_events.is_empty(),
            "the drain must hand the events on instead of keeping them"
        );
        // The growth is the proof that the events travelled through this buffer
        // rather than through a list built for the frame: an unused buffer would
        // still have no allocation at all.
        assert!(
            mission.weapon_events.capacity() > 0,
            "the drain must route the weapon events through the mission-owned buffer"
        );
        let capacity = mission.weapon_events.capacity();
        let start = mission.weapon_events.as_ptr();

        // Frames with a queued event must keep both the buffer and the weapon
        // queue's allocation: `take_events` would hand one fresh list per frame
        // and drop the queue's capacity on every shot.
        for _ in 0..8 {
            mission.inventory.current_mut().tick(1.0);
            mission.try_player_shot(false, false, &level, &camera, &mut events);
            mission.try_player_shot(false, true, &level, &camera, &mut events);
            assert_eq!(
                mission.weapon_events.capacity(),
                capacity,
                "the weapon event drain must reuse its buffer instead of reallocating"
            );
            assert_eq!(
                mission.weapon_events.as_ptr(),
                start,
                "the weapon event drain must not replace its buffer between frames"
            );
        }

        // An empty frame takes the buffer out and puts it back untouched, so its
        // identity must survive that path too.
        for frame in 0..4 {
            mission.update(DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
            assert!(
                mission.weapon_events.is_empty(),
                "an idle frame must not leave events behind (frame {frame})"
            );
            assert_eq!(
                mission.weapon_events.capacity(),
                capacity,
                "an empty frame must not shrink or replace the buffer (frame {frame})"
            );
            assert_eq!(
                mission.weapon_events.as_ptr(),
                start,
                "an empty frame must not replace the buffer (frame {frame})"
            );
        }
    }

    #[test]
    fn pursuit_routes_are_not_recloned_every_frame() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        mission.getaway_path = (0..40).map(|i| Vec3::new(0.0, 0.0, i as f32 * 5.0)).collect();
        mission.enter_stage(Stage::Getaway);
        mission.enter_vehicle(&mut Vec::new());
        assert!(!mission.pursuits.is_empty(), "entering the SUV spawns cruisers");
        let mut events = Vec::new();

        mission.update_pursuits(DT, &mut events);
        let starts: Vec<*const Vec3> = mission.pursuits.iter().map(|p| p.path.as_ptr()).collect();
        let lengths: Vec<usize> = mission.pursuits.iter().map(|p| p.path.len()).collect();

        for _ in 0..30 {
            mission.update_pursuits(DT, &mut events);
        }
        assert_eq!(mission.pursuits.len(), starts.len(), "no cruiser may vanish");
        for (i, p) in mission.pursuits.iter().enumerate() {
            assert_eq!(
                p.path.as_ptr(),
                starts[i],
                "cruiser {i} must not re-clone the escape route every frame"
            );
            assert_eq!(
                p.path.len(),
                lengths[i],
                "cruiser {i} must keep the route it spawned with"
            );
        }
    }

    #[test]
    fn a_restart_still_hands_cruisers_the_current_route() {
        // The route is snapshotted at spawn, so the one thing that must survive
        // the dropped per-frame clone is a restart: the cruisers are cleared
        // and any cruiser spawned afterwards takes the new route.
        let mut level = test_level(Vec::new());
        level.getaway_path = (0..10).map(|i| Vec3::new(0.0, 0.0, i as f32)).collect();
        let mut mission = Mission::new(&level);
        mission.enter_stage(Stage::Getaway);
        mission.enter_vehicle(&mut Vec::new());
        mission.update_pursuits(DT, &mut Vec::new());

        let _ = mission.restart_from_checkpoint(&mut level);
        assert!(mission.pursuits.is_empty(), "a restart clears the cruisers");
        level.getaway_path = (0..12).map(|i| Vec3::new(1.0, 0.0, i as f32)).collect();
        mission.getaway_path = level.getaway_path.clone();
        mission.spawn_pursuit();
        let spawned = mission.pursuits.first().expect("a fresh cruiser");
        assert_eq!(
            spawned.path.len(),
            level.getaway_path.len(),
            "a cruiser spawned after a route change must take the current route"
        );
        assert_eq!(spawned.path.last().copied(), level.getaway_path.last().copied());
    }

    // -- Mission selection and content restore ------------------------------

    #[test]
    fn the_live_director_registers_the_content_missions_at_start() {
        let mission = Mission::new(&Level::procedural());
        assert_eq!(
            mission.director().mission_ids().collect::<Vec<_>>(),
            [HEIST_MISSION_ID, CHASE_MISSION_ID, STEALTH_MISSION_ID],
            "the live director must expose the heist and both content missions"
        );
        assert_eq!(mission.director().active_id(), Some(HEIST_MISSION_ID));
    }

    #[test]
    fn a_content_default_is_replaced_once_by_an_explicit_registration() {
        // The live Mission installs the content missions itself; the library
        // registry (or an older wiring path) registering them again must not be
        // a duplicate error, but a second explicit registration still is.
        let mut mission = Mission::new(&Level::procedural());
        assert_eq!(
            mission
                .director_mut()
                .register(CHASE_MISSION_ID, crate::missions::chase_mission),
            Ok(())
        );
        assert_eq!(
            mission
                .director_mut()
                .register(CHASE_MISSION_ID, crate::missions::chase_mission),
            Err(DirectorError::DuplicateMission(CHASE_MISSION_ID))
        );
    }

    #[test]
    fn a_content_mission_started_by_id_owns_the_objective_line() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut camera = test_camera();
        let mut events = Vec::new();

        mission
            .start_mission(CHASE_MISSION_ID)
            .expect("the chase is registered at start");
        assert_eq!(mission.director().active_id(), Some(CHASE_MISSION_ID));

        mission.update(
            DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert_eq!(mission.objective, "Get in the getaway SUV");

        // The heist stage machine entering stages - including its pass screen
        // - and failing must not rewrite the line the content mission owns.
        mission.enter_stage(Stage::FollowTrevor);
        assert_eq!(mission.objective, "Get in the getaway SUV");
        mission.enter_stage(Stage::Passed);
        assert_eq!(mission.objective, "Get in the getaway SUV");
        mission.stage = Stage::FollowTrevor;
        mission.fail("the heist lost", &mut events);
        assert_eq!(mission.objective, "Get in the getaway SUV");

        // With the heist active again, stage entry owns the line.
        mission
            .start_mission(HEIST_MISSION_ID)
            .expect("the heist is registered");
        mission.enter_stage(Stage::HostageControl);
        assert_eq!(mission.objective, "Keep the hostages covered");
    }

    #[test]
    fn a_content_mission_restores_by_id_and_objective_through_seek() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut camera = test_camera();
        let mut events = Vec::new();

        mission
            .start_mission(STEALTH_MISSION_ID)
            .expect("the stealth mission is registered at start");
        mission.update(
            DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert_eq!(mission.director().current_id(), Some("sneak-past-teller"));
        assert_eq!(mission.mission_position(), Some((STEALTH_MISSION_ID, 1)));
        assert_eq!(mission.content_mission_position(), Some((STEALTH_MISSION_ID, 1)));

        // The save names the mission and the objective index; the restore
        // seeks there instead of replaying every hook.
        assert!(mission.restore_mission_position(STEALTH_MISSION_ID, 4));
        assert_eq!(mission.director().current_id(), Some("survive-ambush"));

        // Restoring the checkpoint keeps that position: it belongs to the run,
        // not to the heist stage the checkpoint format carries.
        let checkpoint = mission.checkpoint.clone().expect("a checkpoint exists");
        mission.checkpoint = Some(checkpoint);
        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(mission.director().active_id(), Some(STEALTH_MISSION_ID));
        assert_eq!(mission.director().current_id(), Some("survive-ambush"));

        // The next update enters it and writes its HUD line.
        mission.update(
            DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert_eq!(mission.objective, "Survive the police ambush");

        // Unknown ids and out-of-range indices are refused without touching
        // the active run.
        let active = mission.director().active_id();
        let current = mission.director().current_id();
        assert_eq!(
            mission.start_mission("not-a-mission"),
            Err(DirectorError::UnknownMission("not-a-mission".to_string()))
        );
        assert!(!mission.restore_mission_position("not-a-mission", 0));
        assert!(!mission.restore_mission_position(STEALTH_MISSION_ID, 99));
        assert_eq!(mission.director().active_id(), active);
        assert_eq!(mission.director().current_id(), current);
    }

    // -- Save encoding -----------------------------------------------------

    #[test]
    fn stage_indices_round_trip_through_the_save_encoding() {
        for (index, stage) in SAVE_STAGES.iter().enumerate() {
            assert_eq!(stage.save_index(), index as u32, "{stage:?}");
            assert_eq!(Stage::from_save_index(index as u32), *stage, "{stage:?}");
        }
        assert_eq!(Stage::from_save_index(u32::MAX), Stage::ColdOpen);
    }

    #[test]
    fn the_save_progress_word_is_read_by_the_mission_id_rule() {
        let mut save = SaveGame {
            mission_stage: Stage::Getaway.save_index(),
            ..Default::default()
        };

        // A version-1 save has no id: the word is a heist stage.
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Heist {
                id: None,
                stage: Stage::Getaway.save_index(),
            }
        );

        // Naming the heist keeps the stage meaning: the id is a name, not a
        // switch to the objective meaning.
        save.mission_id = Some(HEIST_MISSION_ID.to_string());
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Heist {
                id: Some(HEIST_MISSION_ID.to_string()),
                stage: Stage::Getaway.save_index(),
            }
        );

        // Any other id makes the same word an objective index.
        save.mission_id = Some(STEALTH_MISSION_ID.to_string());
        save.mission_stage = 3;
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Content {
                id: STEALTH_MISSION_ID.to_string(),
                objective: 3,
            }
        );

        // Writing is the inverse and keeps both fields agreeing.
        for position in [
            SavedMissionPosition::Heist {
                id: None,
                stage: 7,
            },
            SavedMissionPosition::Heist {
                id: Some(HEIST_MISSION_ID.to_string()),
                stage: 8,
            },
            SavedMissionPosition::Content {
                id: STEALTH_MISSION_ID.to_string(),
                objective: 2,
            },
        ] {
            position.clone().write(&mut save);
            assert_eq!(SavedMissionPosition::read(&save), position);
        }
    }

    #[test]
    fn a_world_writer_adopts_the_mission_authoritys_progress() {
        let mut save = SaveGame::default();

        // The mission authority wrote a content objective; the world knows
        // only the id and must not reinterpret the word.
        SavedMissionPosition::Content {
            id: STEALTH_MISSION_ID.to_string(),
            objective: 3,
        }
        .write(&mut save);
        SavedMissionPosition::adopting(&save, Some(STEALTH_MISSION_ID)).write(&mut save);
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Content {
                id: STEALTH_MISSION_ID.to_string(),
                objective: 3,
            }
        );

        // A different content mission cannot reuse that objective: the world
        // writes the new mission at its start instead.
        SavedMissionPosition::adopting(&save, Some(CHASE_MISSION_ID)).write(&mut save);
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Content {
                id: CHASE_MISSION_ID.to_string(),
                objective: 0,
            }
        );

        // Switching back to the heist: the old word was an objective index,
        // not a stage, so it starts at the cold open.
        SavedMissionPosition::adopting(&save, Some(HEIST_MISSION_ID)).write(&mut save);
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Heist {
                id: Some(HEIST_MISSION_ID.to_string()),
                stage: Stage::ColdOpen.save_index(),
            }
        );

        // A heist stage already in the save survives a world write unchanged.
        save.mission_stage = Stage::Getaway.save_index();
        SavedMissionPosition::adopting(&save, Some(HEIST_MISSION_ID)).write(&mut save);
        assert_eq!(save.mission_stage, Stage::Getaway.save_index());

        // Leaving the mission clears the id but keeps the heist stage.
        SavedMissionPosition::adopting(&save, None).write(&mut save);
        assert_eq!(save.mission_id, None);
        assert_eq!(save.mission_stage, Stage::Getaway.save_index());
    }

    #[test]
    fn content_mission_active_is_the_shared_predicate() {
        let mut mission = Mission::new(&Level::procedural());
        assert!(!mission.content_mission_active(), "the heist is not content");
        mission
            .start_mission(STEALTH_MISSION_ID)
            .expect("the stealth mission is registered at start");
        assert!(mission.content_mission_active());
        assert_eq!(mission.content_mission_position(), mission.mission_position());
        mission
            .start_mission(HEIST_MISSION_ID)
            .expect("the heist is registered");
        assert!(!mission.content_mission_active());
        assert_eq!(mission.content_mission_position(), None);
    }

    #[test]
    fn a_heist_checkpoint_still_restores_its_stage_and_run() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        mission.stage = Stage::CollectCash;
        mission.save_checkpoint(Stage::CollectCash);
        mission.player.alive = false;
        let mut events = Vec::new();
        mission.check_death(&mut events);
        assert_eq!(mission.stage, Stage::Failed);

        let _ = mission.restart_from_checkpoint(&mut level);

        assert_eq!(mission.stage, Stage::CollectCash);
        assert_eq!(mission.director().active_id(), Some(HEIST_MISSION_ID));
        assert_eq!(
            mission.director().current_id(),
            Some(Stage::CollectCash.name())
        );
        assert_eq!(mission.objective, "Collect the cash - at least $170,000");
        assert_eq!(mission.content_mission_position(), None);
    }

    // -- Dynamic actor runs ------------------------------------------------

    /// World-space body of one actor, exactly as the fallback path draws it.
    fn world_body(actor: &crate::actors::Actor) -> MeshBuf {
        let mut out = MeshBuf::new();
        actor.build_body(&mut out, 1.8);
        out
    }

    /// A far viewer refuses the skinned path, and no asset library is even
    /// needed: every actor takes the procedural fallback this package targets.
    fn fallback_viewer(mission: &Mission) -> Vec3 {
        mission.player.actor.feet + Vec3::new(0.0, 0.0, 500.0)
    }

    #[test]
    fn a_fallback_actor_is_recorded_as_its_own_localized_run() {
        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);

        // Every fallback actor is tracked, not just the skinned ones: the
        // player, both companions and each hostage.
        let (out, batch) = fallback_frame(&mission);
        assert_eq!(
            batch.actor_runs.len(),
            3 + mission.hostages.len(),
            "every fallback body must be recorded as a run"
        );
        assert_player_run_matches_world(&mission, &out, &batch);

        // A down actor always falls back (the clips have no death pose), and
        // its baked fall rotation is still exactly undone by the run.
        mission.player.actor.state = ActorState::Dead;
        mission.player.actor.fall = 0.7;
        let (out, batch) = fallback_frame(&mission);
        assert_player_run_matches_world(&mission, &out, &batch);
    }

    /// Draws the fallback actors of `mission` into a fresh buffer and batch.
    fn fallback_frame(mission: &Mission) -> (MeshBuf, crate::render::TexturedBatch) {
        let mut out = MeshBuf::new();
        let mut batch = crate::render::TexturedBatch::default();
        mission.build_actors(&mut out, &mut batch, None, fallback_viewer(mission), 4);
        (out, batch)
    }

    /// Checks the player's recorded run against the world-baked body it came
    /// from.
    ///
    /// Localizing then re-applying the model must be the identity: every
    /// vertex of the run lands exactly where the world-baked body drew it.
    /// This is what keeps the picture unchanged while the run gains a model.
    /// The player is the first draw, so its run starts at vertex and index 0.
    fn assert_player_run_matches_world(
        mission: &Mission,
        out: &MeshBuf,
        batch: &crate::render::TexturedBatch,
    ) {
        let reference = world_body(&mission.player.actor);
        let run = batch
            .actor_runs
            .iter()
            .find(|run| run.entity_id == mission.actor_ids.player)
            .expect("the fallback player must be recorded as a tracked run");

        assert_eq!(run.index_start, 0, "the player is the first draw");
        assert_eq!(run.index_count as usize, reference.indices.len());
        assert_eq!(
            run.model,
            Mat4::IDENTITY
                .translate(mission.player.actor.feet)
                .rotate(Quat::from_axis_angle(Vec3::UP, mission.player.actor.yaw))
        );

        let range = run.index_start as usize..(run.index_start + run.index_count) as usize;
        for &vertex in &out.indices[range] {
            let local = out.verts[vertex as usize];
            let world = run.model.transform_point(local.position);
            let expected = reference.verts[vertex as usize];
            assert!(
                (world - expected.position).length() < 1e-4,
                "vertex {vertex}: localized {world:?} + model != world-baked {:?}",
                expected.position
            );
            assert!(
                (run.model.transform_vector(local.normal) - expected.normal).length() < 1e-3,
                "vertex {vertex}: the normal must be re-expressed with the run"
            );
        }
    }

    #[test]
    fn a_fallback_actor_keeps_its_model_history_and_a_despawn_retires_it() {
        use ow_render::gpu_deferred::{GpuMaterial, GpuObject};
        use ow_render::mesh::Vertex;
        use ow_render::renderer::ObjectBatch;

        let level = test_level(Vec::new());
        let mut mission = shooting_mission(&level);
        let id = mission.actor_ids.player;
        let hostage_id = mission.actor_ids.hostages[0];

        // Two frames of a moving actor: the run model is its feet/yaw frame,
        // so it changes with the actor instead of staying camera-only.
        let first_runs = fallback_frame(&mission).1.actor_runs;
        let first = first_runs
            .iter()
            .find(|run| run.entity_id == id)
            .expect("the player is tracked on the first frame")
            .model;
        let hostage = first_runs
            .iter()
            .find(|run| run.entity_id == hostage_id)
            .expect("a hostage is tracked on the first frame")
            .model;
        mission.player.actor.feet += Vec3::new(1.0, 0.0, 0.0);
        mission.player.actor.yaw += 0.3;
        let second = fallback_frame(&mission)
            .1
            .actor_runs
            .iter()
            .find(|run| run.entity_id == id)
            .expect("the player stays tracked while it lives")
            .model;
        assert_ne!(first, second, "the run model must follow the actor");

        // The object history keys the previous model by the run's entity id:
        // the second frame reprojects from the first, which is exactly the
        // history a fallback actor did not have before.
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let mut objects = ObjectBatch::new();
        let submit = |objects: &mut ObjectBatch, id: u64, model: Mat4| {
            let mut submission = objects.begin();
            submission.push_tracked(
                id,
                GpuObject {
                    vertices: &vertices,
                    indices: &indices,
                    model,
                    material: GpuMaterial::flat(0.5, 0.0),
                    bones: None,
                    bone_count: 0,
                },
            );
            submission.as_history()[0].previous_model
        };
        assert_eq!(submit(&mut objects, id, first), None);
        assert_eq!(submit(&mut objects, id, second), Some(first));
        assert_eq!(submit(&mut objects, hostage_id, hostage), None);
        // An unchanged transform is no motion: the history answers `None`
        // (the exact-cycle TAA accumulation keeps its old model) but still
        // records the transform for the next comparison.
        assert_eq!(submit(&mut objects, hostage_id, hostage), None);
        let hostage_moved = Mat4::translation(Vec3::new(0.5, 0.0, 0.0));
        assert_eq!(
            submit(&mut objects, hostage_id, hostage_moved),
            Some(hostage),
            "a moved transform still reports the previous frame"
        );

        // Despawn: the emptied hostage list stops submitting the id...
        mission.hostages.clear();
        assert!(
            fallback_frame(&mission)
                .1
                .actor_runs
                .iter()
                .all(|run| run.entity_id != hostage_id),
            "a despawned actor must not leave a run behind"
        );
        // ...and the object history retires an absent id, so even a later
        // submission of the same number starts fresh instead of inheriting.
        objects.begin();
        assert_eq!(submit(&mut objects, hostage_id, hostage), None);
    }
}
