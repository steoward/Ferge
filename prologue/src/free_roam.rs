//! Free roam: the world as the game, with missions started from it.
//!
//! The Prologue began as one linear heist: `app.rs` owned a single
//! [`Mission`] and every subsystem hung off it, so the world only existed
//! while a mission ran. Free roam is the other mode - the one a product
//! spends most of its time in - and this module is its state machine. It
//! composes the finished wave-24 modules instead of re-implementing them:
//!
//! - [`Wanted`] is the live police authority: crimes escalate, the response
//!   spawns waves, and leaving the search area or waiting it out clears it.
//! - [`AmbientLife`] populates the street around the player.
//! - The vehicle catalog ([`crate::vehicles::spawn_markers`]) is parked in
//!   the world; walking up to a car enters it and driving steps its
//!   simulation.
//! - Map waypoints ([`Waypoint`]) are the player's pins, stored in the save
//!   payload's own shape ([`MapWaypoint`]) and clamped to the world's map
//!   bounds.
//! - Activities ([`Activity`]) are side jobs whose availability is a gate
//!   over the world: unlocked by progression, by driving, by being calm, ...
//! - Mission markers ([`MissionMarker`]) turn a walk into a mission through
//!   a [`MissionLauncher`], so the mission is something the world starts
//!   instead of the frame the world lives inside.
//!
//! # World mode
//!
//! [`FreeRoam::mode`] is derived from one field, the active mission id: a
//! world with no mission id is [`WorldMode::FreeRoam`], one with it is
//! [`WorldMode::Mission`]. Using a mission marker sets it,
//! [`FreeRoam::end_mission`] clears it; there is no way to be in both states.
//! A saved content mission id restores as the active mission; a saved heist id
//! does not - the heist is the boot run, so the world stays in free roam (see
//! [`FreeRoam::read_save`]).
//!
//! # Hostile input policy
//!
//! One policy, documented here and pinned by the module's tests: **a request
//! the world cannot satisfy is refused**. Every entry point returns
//! `Result<_, [`Refusal`]>`; a refusal changes no state, never panics, and
//! the tick keeps running. The three canonical cases are:
//!
//! - a crime in a world built without a wanted system ->
//!   [`Refusal::NoWantedSystem`];
//! - a marker whose mission is not registered -> [`Refusal::UnknownMission`];
//! - a vehicle entry with no vehicle in reach -> [`Refusal::NoVehicle`].
//!
//! A request the world already satisfies is a successful no-op (re-entering
//! the occupied vehicle reports it, a crime in an armed world reports the
//! level it reached). Non-finite values follow the same rule: a waypoint that
//! is not a finite point is refused ([`Refusal::InvalidWaypoint`]), a
//! non-finite frame delta advances no time, and a non-finite player position
//! keeps the last finite one.
//!
//! Everything is deterministic: vehicles, markers and activities are visited
//! in registration order, a distance tie keeps the first, and ambient life
//! runs from its own seeded RNG.

use ow_gameplay::save::{AmbientSnapshot, MapWaypoint, SaveGame, WantedSnapshot};
use ow_math::{Vec2, Vec3};

use crate::ambient::{AmbientConfig, AmbientLife, AmbientRestoreError};
use crate::collision::dist_xz;
use crate::level::{District, Level};
use crate::mission::{DirectorError, Mission, MissionDirector, SavedMissionPosition};
use crate::vehicles::{Car, VehicleArchetype};
use crate::wanted::{Crime, Wanted, WantedPhase, WantedRestoreError, WantedRules};

/// Most map waypoints the world carries, matching the save payload's cap.
pub const MAX_WAYPOINTS: usize = ow_gameplay::save::MAX_MAP_WAYPOINTS;

/// Default reach of a marker whose own radius is hostile (m).
pub const DEFAULT_INTERACT_RADIUS: f32 = 3.0;

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

/// Why the world refused a request.
///
/// A refusal is the whole answer to hostile input: the caller's state is
/// unchanged and the tick keeps running (see the module policy).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The world was built without a wanted system; a crime changes nothing.
    NoWantedSystem,
    /// No vehicle is in reach.
    NoVehicle,
    /// No mission marker is in reach.
    NoMarker,
    /// The marker names a mission the launcher does not know.
    UnknownMission,
    /// The launcher rejected the mission definition.
    MissionRejected,
    /// A mission (or an activity, for starting another) is already running.
    MissionRunning,
    /// No activity is in reach.
    NoActivity,
    /// The activity's world gate is closed.
    ActivityLocked,
    /// An activity is already running.
    ActivityRunning,
    /// The map waypoint list is full.
    WaypointLimit,
    /// The waypoint is not a finite point.
    InvalidWaypoint,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoWantedSystem => f.write_str("the world has no wanted system"),
            Self::NoVehicle => f.write_str("no vehicle is in reach"),
            Self::NoMarker => f.write_str("no mission marker is in reach"),
            Self::UnknownMission => f.write_str("the marker's mission is not registered"),
            Self::MissionRejected => f.write_str("the mission was rejected"),
            Self::MissionRunning => f.write_str("a mission or activity is already running"),
            Self::NoActivity => f.write_str("no activity is in reach"),
            Self::ActivityLocked => f.write_str("the activity's world gate is closed"),
            Self::ActivityRunning => f.write_str("an activity is already running"),
            Self::WaypointLimit => f.write_str("the map waypoint list is full"),
            Self::InvalidWaypoint => f.write_str("the waypoint is not a finite point"),
        }
    }
}

impl std::error::Error for Refusal {}

// ---------------------------------------------------------------------------
// World mode
// ---------------------------------------------------------------------------

/// What the world is doing.
///
/// Derived from the active mission id ([`FreeRoam::mode`]); there is no
/// separate flag to drift out of sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldMode {
    /// No mission runs: the world is the game.
    FreeRoam,
    /// A mission started from a world marker is running.
    Mission,
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Tunables for a free-roam world.
///
/// The booleans install or omit a module (the app's per-system flags do the
/// same); the rules are handed to their own module, which sanitises them.
#[derive(Clone, Debug, PartialEq)]
pub struct FreeRoamConfig {
    /// Install the wanted authority.
    pub wanted: bool,
    /// Install ambient life.
    pub ambient: bool,
    /// Wanted tunables.
    pub wanted_rules: WantedRules,
    /// Ambient tunables (including the ambient seed).
    pub ambient_config: AmbientConfig,
    /// Reach of a marker whose own radius is non-positive or non-finite (m).
    pub interact_radius: f32,
}

impl Default for FreeRoamConfig {
    fn default() -> Self {
        Self {
            wanted: true,
            ambient: true,
            wanted_rules: WantedRules::default(),
            ambient_config: AmbientConfig::default(),
            interact_radius: DEFAULT_INTERACT_RADIUS,
        }
    }
}

impl FreeRoamConfig {
    /// The config with hostile values repaired.
    pub fn sanitized(self) -> Self {
        Self {
            wanted: self.wanted,
            ambient: self.ambient,
            wanted_rules: self.wanted_rules.sanitized(),
            ambient_config: self.ambient_config.sanitized(),
            interact_radius: positive_or(self.interact_radius, DEFAULT_INTERACT_RADIUS),
        }
    }
}

// ---------------------------------------------------------------------------
// World entries
// ---------------------------------------------------------------------------

/// One player map waypoint, stored in the save payload's shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waypoint {
    /// World point on the map plane, as `(x, z)`.
    pub position: Vec2,
    /// Marker kind; the game assigns the meaning.
    pub kind: u8,
}

impl Waypoint {
    pub fn new(position: Vec2, kind: u8) -> Self {
        Self { position, kind }
    }

    /// The save payload entry for this waypoint.
    pub fn to_save(&self) -> MapWaypoint {
        MapWaypoint {
            position: [self.position.x, self.position.y],
            kind: self.kind,
        }
    }

    /// A waypoint from a save payload entry (not yet sanitised by the world).
    pub fn from_save(waypoint: MapWaypoint) -> Self {
        Self {
            position: Vec2::new(waypoint.position[0], waypoint.position[1]),
            kind: waypoint.kind,
        }
    }
}

/// What must be true for an activity to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityGate {
    /// Always open.
    Always,
    /// The player must be on foot.
    OnFoot,
    /// The player must be in a vehicle.
    InVehicle,
    /// No wanted level (open when the world has no wanted system).
    Calm,
    /// The named mission must be completed.
    MissionCompleted(&'static str),
    /// The activity must have been unlocked (save progression).
    Unlocked,
}

/// One side job in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Activity {
    /// Stable identifier, also the save payload's activity id.
    pub id: &'static str,
    /// Line shown to the player.
    pub title: &'static str,
    /// World position of its marker.
    pub pos: Vec3,
    /// Reach of the marker (m); non-positive falls back to the world's.
    pub radius: f32,
    /// The world state that must hold to start it.
    pub gate: ActivityGate,
}

impl Activity {
    pub fn new(
        id: &'static str,
        title: &'static str,
        pos: Vec3,
        radius: f32,
        gate: ActivityGate,
    ) -> Self {
        Self {
            id,
            title,
            pos,
            radius,
            gate,
        }
    }
}

/// A mission the world can start, standing at `pos`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MissionMarker {
    /// Id the launcher's registry knows it by.
    pub mission_id: &'static str,
    /// Line shown to the player.
    pub title: &'static str,
    /// World position of the marker.
    pub pos: Vec3,
    /// Reach of the marker (m); non-positive falls back to the world's.
    pub radius: f32,
}

impl MissionMarker {
    pub fn new(mission_id: &'static str, title: &'static str, pos: Vec3, radius: f32) -> Self {
        Self {
            mission_id,
            title,
            pos,
            radius,
        }
    }
}

/// One drivable car parked in the world, with its catalog label.
pub struct FreeRoamVehicle {
    /// The full vehicle simulation.
    pub car: Car,
    /// Human-readable purpose, e.g. "getaway".
    pub label: &'static str,
}

/// What a vehicle entry/exit reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleEntry {
    /// Index into [`FreeRoam::vehicles`].
    pub index: usize,
    /// Catalog archetype.
    pub archetype: VehicleArchetype,
    /// Catalog label.
    pub label: &'static str,
    /// Position at the moment of the report.
    pub pos: Vec3,
}

/// One frame of driver input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DriveControls {
    pub throttle: f32,
    pub brake: f32,
    pub handbrake: bool,
    pub steer: f32,
}

// ---------------------------------------------------------------------------
// Mission launcher
// ---------------------------------------------------------------------------

/// The mission runtime a world marker starts a mission on.
///
/// The world never owns a mission host; it asks the launcher sitting beside it
/// in the app. Implemented for the mission library's [`MissionDirector`] and
/// for the live [`Mission`], so the same marker code works in a headless test
/// and in the game.
pub trait MissionLauncher {
    /// Starts the mission registered under `id`.
    fn start_mission(&mut self, id: &str) -> Result<(), Refusal>;
    /// Id of the mission currently running, if any.
    fn active_mission(&self) -> Option<&str>;
}

impl<H> MissionLauncher for MissionDirector<H> {
    fn start_mission(&mut self, id: &str) -> Result<(), Refusal> {
        MissionDirector::start(self, id).map_err(refusal_from_director)
    }

    fn active_mission(&self) -> Option<&str> {
        self.active_id()
    }
}

impl MissionLauncher for Mission {
    fn start_mission(&mut self, id: &str) -> Result<(), Refusal> {
        Mission::start_mission(self, id).map_err(refusal_from_director)
    }

    fn active_mission(&self) -> Option<&str> {
        self.director().active_id()
    }
}

/// Maps a director error onto the world's refusal vocabulary.
fn refusal_from_director(error: DirectorError) -> Refusal {
    match error {
        DirectorError::UnknownMission(_) => Refusal::UnknownMission,
        DirectorError::DuplicateMission(_) | DirectorError::Invalid(_) => {
            Refusal::MissionRejected
        }
    }
}

// ---------------------------------------------------------------------------
// Free roam
// ---------------------------------------------------------------------------

/// The world outside a mission: wanted, ambient life, vehicles, waypoints,
/// activities and the mission markers that start a mission.
pub struct FreeRoam {
    config: FreeRoamConfig,
    wanted: Option<Wanted>,
    ambient: Option<AmbientLife>,
    vehicles: Vec<FreeRoamVehicle>,
    /// Index into `vehicles` of the car the player is in.
    entered: Option<usize>,
    markers: Vec<MissionMarker>,
    activities: Vec<Activity>,
    active_activity: Option<&'static str>,
    waypoints: Vec<Waypoint>,
    /// Map plane the waypoints are clamped to, when the level has area.
    map_bounds: Option<(Vec2, Vec2)>,
    active_mission: Option<String>,
    completed_missions: Vec<String>,
    unlocked_activities: Vec<String>,
    elapsed: f32,
    last_player: Vec3,
    last_forward: Vec3,
}

// ---------------------------------------------------------------------------
// Save outcome
// ---------------------------------------------------------------------------

/// Why [`FreeRoam::read_save`] (or its non-mutating dry run,
/// [`FreeRoam::check_save`]) rejected a save payload.
///
/// A rejection is all-or-nothing: the loader validates every block this world
/// owns before adopting any of them, so the world keeps its exact state. The
/// variant names the offending block and the module error inside names the
/// offending field (`WantedRestoreError` / `AmbientRestoreError`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeRoamSaveError {
    /// The wanted snapshot is not a state a live authority can reach.
    Wanted(WantedRestoreError),
    /// The ambient clock is non-finite or negative.
    Ambient(AmbientRestoreError),
}

impl std::fmt::Display for FreeRoamSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Wanted(error) => write!(f, "wanted: {error}"),
            Self::Ambient(error) => write!(f, "ambient: {error}"),
        }
    }
}

impl std::error::Error for FreeRoamSaveError {}

/// What [`FreeRoam::read_save`] did with a save payload.
///
/// Deliberately not a [`Result`]: the app calls the loader after pre-checking
/// with [`FreeRoam::check_save`] and ignores the answer, and an ignored
/// `Result` is an `unused_must_use` warning. Ignoring this outcome is safe - a
/// rejection changes nothing - and a caller that cares can use
/// [`Self::result`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeRoamSaveOutcome {
    /// Every block was valid and is now the world's state.
    Applied,
    /// A block was rejected; the world is unchanged.
    Rejected(FreeRoamSaveError),
}

impl FreeRoamSaveOutcome {
    /// Whether the payload was adopted.
    pub fn is_ok(self) -> bool {
        matches!(self, Self::Applied)
    }

    /// Whether a block was rejected.
    pub fn is_err(self) -> bool {
        matches!(self, Self::Rejected(_))
    }

    /// The rejection, when there was one.
    pub fn error(self) -> Option<FreeRoamSaveError> {
        match self {
            Self::Applied => None,
            Self::Rejected(error) => Some(error),
        }
    }

    /// The outcome as a standard result, for callers that can propagate it.
    pub fn result(self) -> Result<(), FreeRoamSaveError> {
        match self {
            Self::Applied => Ok(()),
            Self::Rejected(error) => Err(error),
        }
    }
}

impl FreeRoam {
    /// A free-roam world over `level`.
    ///
    /// The wanted authority and ambient life are installed per `config`; the
    /// vehicle catalog is parked from [`crate::vehicles::spawn_markers`].
    pub fn new(level: &Level, config: FreeRoamConfig) -> Self {
        let config = config.sanitized();
        let wanted = config.wanted.then(|| Wanted::with_rules(config.wanted_rules));
        let ambient = config
            .ambient
            .then(|| AmbientLife::from_level(level, config.ambient_config.clone()));
        Self {
            map_bounds: map_bounds_of(level),
            config,
            wanted,
            ambient,
            vehicles: catalog_vehicles(),
            entered: None,
            markers: Vec::new(),
            activities: Vec::new(),
            active_activity: None,
            waypoints: Vec::new(),
            active_mission: None,
            completed_missions: Vec::new(),
            unlocked_activities: Vec::new(),
            elapsed: 0.0,
            last_player: Vec3::ZERO,
            last_forward: Vec3::FORWARD,
        }
    }

    /// A free-roam world over a revision-2 [`District`].
    ///
    /// Same as [`Self::new`] over the flattened level, except ambient life is
    /// authored from the district's own road and sidewalk graphs
    /// ([`AmbientLife::from_district`]) instead of the level's pursuit route:
    /// the street population follows the manifest the world was built from.
    /// A district with no graphs stays quiet, exactly like an empty street.
    pub fn from_district(district: &District, config: FreeRoamConfig) -> Self {
        let mut world = Self::new(&district.level, config);
        let ambient_config = world.config.ambient_config.clone();
        if let Some(ambient) = world.ambient.as_mut() {
            *ambient = AmbientLife::from_district(district, ambient_config);
        }
        world
    }

    // -- Readers -----------------------------------------------------------

    /// The sanitised configuration.
    pub fn config(&self) -> &FreeRoamConfig {
        &self.config
    }

    /// What the world is doing, derived from the active mission id.
    pub fn mode(&self) -> WorldMode {
        if self.active_mission.is_some() {
            WorldMode::Mission
        } else {
            WorldMode::FreeRoam
        }
    }

    /// Id of the mission started from the world, if one is running.
    pub fn active_mission(&self) -> Option<&str> {
        self.active_mission.as_deref()
    }

    /// The wanted authority, when this world was built with one.
    pub fn wanted(&self) -> Option<&Wanted> {
        self.wanted.as_ref()
    }

    /// The wanted authority, mutably, for draining its events or paying a
    /// bribe. Its state stays the module's authority either way.
    pub fn wanted_mut(&mut self) -> Option<&mut Wanted> {
        self.wanted.as_mut()
    }

    /// Ambient life, when this world was built with it.
    pub fn ambient(&self) -> Option<&AmbientLife> {
        self.ambient.as_ref()
    }

    /// The parked vehicle catalog, in spawn-marker order.
    pub fn vehicles(&self) -> &[FreeRoamVehicle] {
        &self.vehicles
    }

    /// Index of the occupied vehicle, if any.
    pub fn entered_index(&self) -> Option<usize> {
        self.entered
    }

    /// The occupied vehicle, if any.
    pub fn entered_vehicle(&self) -> Option<&FreeRoamVehicle> {
        self.entered.and_then(|index| self.vehicles.get(index))
    }

    /// Mission markers in registration order.
    pub fn markers(&self) -> &[MissionMarker] {
        &self.markers
    }

    /// Activities in registration order.
    pub fn activities(&self) -> &[Activity] {
        &self.activities
    }

    /// Id of the running activity, if any.
    pub fn active_activity(&self) -> Option<&str> {
        self.active_activity
    }

    /// Map waypoints in insertion order.
    pub fn waypoints(&self) -> &[Waypoint] {
        &self.waypoints
    }

    /// Completed mission ids, in completion order.
    pub fn completed_missions(&self) -> &[String] {
        &self.completed_missions
    }

    /// Unlocked activity ids, in unlock order.
    pub fn unlocked_activities(&self) -> &[String] {
        &self.unlocked_activities
    }

    /// Simulated seconds accepted by [`Self::update`].
    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }

    /// The position the world currently follows: the occupied vehicle while
    /// driving, the last finite on-foot position otherwise.
    pub fn player_position(&self) -> Vec3 {
        match self.entered {
            Some(index) => self.vehicles[index].car.pos(),
            None => self.last_player,
        }
    }

    /// Whether `activity`'s world gate is open right now.
    pub fn activity_available(&self, activity: &Activity) -> bool {
        match activity.gate {
            ActivityGate::Always => true,
            ActivityGate::OnFoot => self.entered.is_none(),
            ActivityGate::InVehicle => self.entered.is_some(),
            ActivityGate::Calm => self
                .wanted
                .as_ref()
                .is_none_or(|wanted| wanted.level() == 0),
            ActivityGate::MissionCompleted(id) => {
                self.completed_missions.iter().any(|done| done == id)
            }
            ActivityGate::Unlocked => self
                .unlocked_activities
                .iter()
                .any(|unlocked| unlocked == activity.id),
        }
    }

    // -- Registration ------------------------------------------------------

    /// Adds a mission marker. Markers are visited in registration order.
    pub fn add_mission_marker(&mut self, marker: MissionMarker) {
        self.markers.push(marker);
    }

    /// Adds an activity. Activities are visited in registration order.
    pub fn add_activity(&mut self, activity: Activity) {
        self.activities.push(activity);
    }

    /// Records `id` as completed; returns whether it was new.
    ///
    /// Gates that require it ([`ActivityGate::MissionCompleted`]) open
    /// immediately.
    pub fn complete_mission(&mut self, id: &str) -> bool {
        if self.completed_missions.iter().any(|done| done == id) {
            return false;
        }
        self.completed_missions.push(id.to_string());
        true
    }

    /// Unlocks an activity id; returns whether it was new.
    pub fn unlock_activity(&mut self, id: &str) -> bool {
        if self.unlocked_activities.iter().any(|unlocked| unlocked == id) {
            return false;
        }
        self.unlocked_activities.push(id.to_string());
        true
    }

    // -- Map waypoints -----------------------------------------------------

    /// Adds a waypoint, clamped to the world's map bounds.
    ///
    /// A non-finite point is refused and the list is unchanged; a finite point
    /// outside the world lands on the map edge (the world is the domain), like
    /// the HUD map's own clamped waypoints. At [`MAX_WAYPOINTS`] the request is
    /// refused with [`Refusal::WaypointLimit`].
    pub fn set_waypoint(&mut self, point: Vec2, kind: u8) -> Result<(), Refusal> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err(Refusal::InvalidWaypoint);
        }
        if self.waypoints.len() >= MAX_WAYPOINTS {
            return Err(Refusal::WaypointLimit);
        }
        let position = clamp_to_world(self.map_bounds, point);
        self.waypoints.push(Waypoint { position, kind });
        Ok(())
    }

    /// Removes the waypoint at `index`, if any.
    pub fn remove_waypoint(&mut self, index: usize) -> Option<Waypoint> {
        if index < self.waypoints.len() {
            Some(self.waypoints.remove(index))
        } else {
            None
        }
    }

    /// Clears every waypoint.
    pub fn clear_waypoints(&mut self) {
        self.waypoints.clear();
    }

    /// Replaces the waypoints with the finite entries of `saved`, up to the
    /// cap, clamped to the world. Returns how many were adopted.
    ///
    /// A batch load is not a single request, so it cannot be refused as a
    /// whole: entries the world cannot place are dropped instead.
    pub fn load_waypoints(&mut self, saved: &[MapWaypoint]) -> usize {
        self.waypoints.clear();
        for waypoint in saved.iter().take(MAX_WAYPOINTS) {
            let waypoint = Waypoint::from_save(*waypoint);
            if !waypoint.position.x.is_finite() || !waypoint.position.y.is_finite() {
                continue;
            }
            let position = clamp_to_world(self.map_bounds, waypoint.position);
            self.waypoints.push(Waypoint {
                position,
                kind: waypoint.kind,
            });
        }
        self.waypoints.len()
    }

    /// The waypoints in the save payload's shape.
    pub fn to_save_waypoints(&self) -> Vec<MapWaypoint> {
        self.waypoints.iter().map(Waypoint::to_save).collect()
    }

    // -- Wanted ------------------------------------------------------------

    /// Reports one crime to the live wanted authority and returns the level
    /// it reached.
    ///
    /// Refused with [`Refusal::NoWantedSystem`] when the world was built
    /// without one; nothing changes then.
    pub fn commit_crime(&mut self, crime: Crime) -> Result<u32, Refusal> {
        let wanted = self.wanted.as_mut().ok_or(Refusal::NoWantedSystem)?;
        wanted.report_crime(crime);
        Ok(wanted.level())
    }

    /// Tells ambient life about a gunshot; returns whether there was ambient
    /// life to tell.
    pub fn on_gunshot(&mut self, position: Vec3) -> bool {
        match self.ambient.as_mut() {
            Some(ambient) => {
                ambient.on_gunshot(position);
                true
            }
            None => false,
        }
    }

    // -- Vehicles ----------------------------------------------------------

    /// Enters the car the player is standing at, if any.
    ///
    /// The catalog is visited in spawn order and [`Car::is_player_inside`]
    /// decides what is in reach, so the result is deterministic. Refused with
    /// [`Refusal::NoVehicle`] when nothing is in reach (a non-finite position
    /// reaches nothing). Re-entering the occupied car reports it.
    pub fn enter_vehicle(&mut self, feet: Vec3) -> Result<VehicleEntry, Refusal> {
        if let Some(index) = self.entered {
            return Ok(self.vehicle_entry(index));
        }
        let index = self
            .vehicles
            .iter()
            .position(|vehicle| vehicle.car.is_player_inside(feet))
            .ok_or(Refusal::NoVehicle)?;
        self.entered = Some(index);
        Ok(self.vehicle_entry(index))
    }

    /// Leaves the occupied vehicle, reporting it.
    pub fn exit_vehicle(&mut self) -> Option<VehicleEntry> {
        let index = self.entered.take()?;
        Some(self.vehicle_entry(index))
    }

    /// Steps the occupied vehicle with driver input and returns its speed
    /// (m/s).
    ///
    /// Refused with [`Refusal::NoVehicle`] when the player is on foot. The
    /// vehicle solver already sanitises hostile pedals and frame deltas, so
    /// this adds only the ownership check.
    pub fn drive(
        &mut self,
        dt: f32,
        controls: DriveControls,
        ground_y: f32,
    ) -> Result<f32, Refusal> {
        let index = self.entered.ok_or(Refusal::NoVehicle)?;
        let car = &mut self.vehicles[index].car;
        car.drive(
            dt,
            controls.throttle,
            controls.brake,
            controls.handbrake,
            controls.steer,
            ground_y,
        );
        Ok(car.speed())
    }

    fn vehicle_entry(&self, index: usize) -> VehicleEntry {
        let vehicle = &self.vehicles[index];
        VehicleEntry {
            index,
            archetype: vehicle.car.archetype,
            label: vehicle.label,
            pos: vehicle.car.pos(),
        }
    }

    // -- Activities --------------------------------------------------------

    /// Starts the nearest activity in reach whose gate is open.
    ///
    /// The nearest activity in reach decides: a locked one refuses the
    /// request ([`Refusal::ActivityLocked`]) instead of silently picking a
    /// farther open one. Refused while an activity or a mission is running.
    pub fn start_activity(&mut self, player: Vec3) -> Result<&'static str, Refusal> {
        if self.active_activity.is_some() {
            return Err(Refusal::ActivityRunning);
        }
        if self.active_mission.is_some() {
            return Err(Refusal::MissionRunning);
        }
        let activity = self.nearest_activity(player).ok_or(Refusal::NoActivity)?;
        if !self.activity_available(&activity) {
            return Err(Refusal::ActivityLocked);
        }
        self.active_activity = Some(activity.id);
        Ok(activity.id)
    }

    /// Ends the running activity, reporting it.
    pub fn end_activity(&mut self) -> Option<&'static str> {
        self.active_activity.take()
    }

    fn nearest_activity(&self, player: Vec3) -> Option<Activity> {
        let fallback = self.config.interact_radius;
        nearest_within(
            &self.activities,
            player,
            |activity| activity.pos,
            |activity| marker_radius(activity.radius, fallback),
        )
    }

    // -- Missions ----------------------------------------------------------

    /// Uses the nearest mission marker in reach: the launcher starts its
    /// mission and the world switches to [`WorldMode::Mission`].
    ///
    /// One request, one state change. Refused with [`Refusal::NoMarker`] when
    /// nothing is in reach, [`Refusal::MissionRunning`] while a mission or an
    /// activity runs, and with the launcher's [`Refusal::UnknownMission`] /
    /// [`Refusal::MissionRejected`] when the marker names no startable
    /// mission - in every refusal the world stays in free roam.
    pub fn use_marker(
        &mut self,
        player: Vec3,
        launcher: &mut impl MissionLauncher,
    ) -> Result<&'static str, Refusal> {
        if self.active_mission.is_some() {
            return Err(Refusal::MissionRunning);
        }
        if self.active_activity.is_some() {
            return Err(Refusal::ActivityRunning);
        }
        let fallback = self.config.interact_radius;
        let marker = nearest_within(
            &self.markers,
            player,
            |marker| marker.pos,
            |marker| marker_radius(marker.radius, fallback),
        )
        .ok_or(Refusal::NoMarker)?;
        launcher.start_mission(marker.mission_id)?;
        self.active_mission = Some(marker.mission_id.to_string());
        Ok(marker.mission_id)
    }

    /// Ends the active mission: a passed one is recorded as completed, and
    /// the world returns to free roam. Returns the mission id.
    pub fn end_mission(&mut self, passed: bool) -> Option<String> {
        let id = self.active_mission.take()?;
        if passed {
            self.complete_mission(&id);
        }
        Some(id)
    }

    // -- Simulation --------------------------------------------------------

    /// Advances the world by `dt` around the player.
    ///
    /// The wanted authority ticks first (police response, evasion, clearance),
    /// then ambient life. While a vehicle is occupied the world follows it:
    /// the on-foot `player` argument is ignored and the car's position is the
    /// spawn/search focus. `hidden` says whether the police lost sight of the
    /// player this frame.
    ///
    /// Hostile input: a non-finite or negative `dt` advances no time, a
    /// non-finite player position keeps the last finite one, and a non-finite
    /// or zero forward keeps the last heading.
    pub fn update(&mut self, dt: f32, player: Vec3, forward: Vec3, hidden: bool) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let focus = match self.entered {
            Some(index) => self.vehicles[index].car.pos(),
            None => {
                if vec3_finite(player) {
                    self.last_player = player;
                }
                self.last_player
            }
        };
        if vec3_finite(forward) && forward.length_squared() > 1.0e-6 {
            self.last_forward = forward.normalize();
        }
        let heading = self.last_forward;

        if let Some(wanted) = self.wanted.as_mut() {
            wanted.tick(dt, focus, hidden);
        }
        if let Some(ambient) = self.ambient.as_mut() {
            ambient.update(dt, focus, heading);
        }
        self.elapsed = (self.elapsed + dt).min(f32::MAX);
    }

    // -- Save payload ------------------------------------------------------

    /// Writes the world state this module owns into a version-2 save payload.
    ///
    /// Every field is written from the live authority, so the payload is
    /// exact. A module that is absent writes its documented default (a calm
    /// wanted snapshot, the configured ambient seed at time zero). When
    /// ambient life is live, its snapshot carries the generator's current seed
    /// and clock, so a restore resumes the same deterministic stream.
    ///
    /// The mission id is the world's mode, so it is written through the save
    /// rule ([`SavedMissionPosition::adopting`]): the progress word keeps its
    /// documented meaning for whichever mission the id names, instead of
    /// leaving a heist stage behind a content mission id.
    pub fn write_save(&self, save: &mut SaveGame) {
        save.wanted = match &self.wanted {
            Some(wanted) => WantedSnapshot {
                level: wanted.level().min(crate::wanted::MAX_STARS) as u8,
                heat: wanted.heat(),
                search_center: [
                    wanted.search_center().x,
                    wanted.search_center().y,
                    wanted.search_center().z,
                ],
                search_time: wanted.search_time(),
                escape_time: wanted.escape_time(),
                hidden: wanted.hidden(),
                evading: wanted.phase() == WantedPhase::Evasion,
            },
            None => WantedSnapshot::default(),
        };
        save.ambient = AmbientSnapshot {
            seed: self
                .ambient
                .as_ref()
                .map_or(self.config.ambient_config.seed, AmbientLife::rng_seed),
            sim_time: self.ambient.as_ref().map_or(0.0, AmbientLife::sim_time),
        };
        SavedMissionPosition::adopting(save, self.active_mission.as_deref()).write(save);
        save.map_waypoints = self.to_save_waypoints();
        save.completed_missions = self.completed_missions.clone();
        save.unlocked_activities = self.unlocked_activities.clone();
    }

    /// Checks a save payload without adopting it.
    ///
    /// Runs exactly the validation [`Self::read_save`] runs before it applies
    /// anything, and changes nothing: the wanted snapshot must be a state the
    /// live authority can reach ([`Wanted::restore`]'s rules against the
    /// installed [`WantedRules`]) and the ambient clock must be finite and
    /// non-negative. `read_save` calls this, so the dry run and the loader
    /// cannot drift apart.
    ///
    /// A module the world was built without has nothing to adopt, so its
    /// block is not judged. Map waypoints are not judged either: the batch
    /// loader drops unplaceable entries and truncates at [`MAX_WAYPOINTS`]
    /// instead of refusing the payload, so a caller that wants whole-or-
    /// nothing waypoints applies its own policy.
    pub fn check_save(&self, save: &SaveGame) -> Result<(), FreeRoamSaveError> {
        if let Some(wanted) = self.wanted.as_ref() {
            let mut probe = Wanted::with_rules(wanted.rules());
            probe
                .restore(save.wanted)
                .map_err(FreeRoamSaveError::Wanted)?;
        }
        if self.ambient.is_some() {
            let sim_time = save.ambient.sim_time;
            if !sim_time.is_finite() || sim_time < 0.0 {
                return Err(FreeRoamSaveError::Ambient(
                    AmbientRestoreError::SimTimeOutOfRange,
                ));
            }
        }
        Ok(())
    }

    /// Adopts the version-2 save state this module owns.
    ///
    /// All-or-nothing: every block this world owns is validated by
    /// [`Self::check_save`] before any of them is adopted, so a corrupt wanted
    /// or ambient snapshot changes nothing - not the modules, not the map, the
    /// completed list or the world mode. The returned [`FreeRoamSaveOutcome`]
    /// names the offending block
    /// and its [`FreeRoamSaveError`] carries the module error that names the
    /// field. On [`FreeRoamSaveOutcome::Applied`] the wanted state (star
    /// level, heat, evasion timers, search centre, hidden/evading flags) and
    /// the ambient generator seed and clock are exactly the payload's, and
    /// the map waypoints, completed missions and unlocked activities are
    /// replaced by theirs.
    ///
    /// # Mission id mapping
    ///
    /// The progress pair is read under the one save rule
    /// ([`SavedMissionPosition`]) and then mapped onto the world:
    ///
    /// - a content mission id is a run the world itself started from a
    ///   marker, so it becomes the active mission ([`WorldMode::Mission`]);
    /// - a heist id (or no id at all) is not a world run: the heist is the
    ///   boot mission, entered through its marker path and owned by the app,
    ///   so the world stays in [`WorldMode::FreeRoam`] with no active
    ///   mission. The saved stage word stays the heist's own progress; the
    ///   world never adopts it as an objective index.
    ///
    /// `app.rs` enforces the same rule by clearing a restored heist id; doing
    /// it in the loader makes it impossible for any other caller to forget.
    pub fn read_save(&mut self, save: &SaveGame) -> FreeRoamSaveOutcome {
        // Validate first: each module restore is atomic on its own, but
        // applying one before the other is rejected would half-load the save.
        // The dry run is the very function the app pre-checks with, so a
        // caller's check and this load cannot disagree.
        if let Err(error) = self.check_save(save) {
            return FreeRoamSaveOutcome::Rejected(error);
        }

        // Everything is valid: apply. The restores cannot fail after the
        // checks above, but a failure is still reported, never discarded.
        if let Some(wanted) = self.wanted.as_mut() {
            if let Err(error) = wanted.restore(save.wanted) {
                return FreeRoamSaveOutcome::Rejected(FreeRoamSaveError::Wanted(error));
            }
        }
        if let Some(ambient) = self.ambient.as_mut() {
            if let Err(error) = ambient.restore(save.ambient) {
                return FreeRoamSaveOutcome::Rejected(FreeRoamSaveError::Ambient(error));
            }
        }
        self.load_waypoints(&save.map_waypoints);
        self.completed_missions = save.completed_missions.clone();
        self.unlocked_activities = save.unlocked_activities.clone();
        self.active_mission = match SavedMissionPosition::read(save) {
            SavedMissionPosition::Heist { .. } => None,
            SavedMissionPosition::Content { id, .. } => Some(id),
        };
        FreeRoamSaveOutcome::Applied
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Map plane of the level, when it has area to clamp to.
fn map_bounds_of(level: &Level) -> Option<(Vec2, Vec2)> {
    let min = Vec2::new(level.bounds_min.x, level.bounds_min.z);
    let max = Vec2::new(level.bounds_max.x, level.bounds_max.z);
    let finite =
        min.x.is_finite() && min.y.is_finite() && max.x.is_finite() && max.y.is_finite();
    (finite && max.x > min.x && max.y > min.y).then_some((min, max))
}

/// Clamps a point to the map plane, when there is one.
fn clamp_to_world(bounds: Option<(Vec2, Vec2)>, point: Vec2) -> Vec2 {
    match bounds {
        Some((min, max)) => Vec2::new(point.x.clamp(min.x, max.x), point.y.clamp(min.y, max.y)),
        None => point,
    }
}

/// The drivable catalog, parked at the spawn markers.
fn catalog_vehicles() -> Vec<FreeRoamVehicle> {
    crate::vehicles::spawn_markers()
        .iter()
        .filter_map(|marker| {
            let car = Car::from_archetype(marker.archetype, marker.pos, marker.yaw)?;
            Some(FreeRoamVehicle {
                car,
                label: marker.label,
            })
        })
        .collect()
}

/// Nearest item within its own radius, first wins on a tie.
fn nearest_within<T: Copy>(
    items: &[T],
    player: Vec3,
    position: impl Fn(&T) -> Vec3,
    radius: impl Fn(&T) -> f32,
) -> Option<T> {
    let mut best: Option<(f32, T)> = None;
    for item in items {
        let distance = dist_xz(player, position(item));
        if !distance.is_finite() || distance > radius(item) {
            continue;
        }
        if best.is_none_or(|(best_distance, _)| distance < best_distance) {
            best = Some((distance, *item));
        }
    }
    best.map(|(_, item)| item)
}

/// A marker's reach: its own radius when usable, the world's otherwise.
fn marker_radius(radius: f32, fallback: f32) -> f32 {
    if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        fallback
    }
}

/// A finite positive value, or `fallback`.
fn positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

/// Every component finite (the engine's `Vec3` has no predicate).
fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::PLAYER_SPAWN;
    use crate::mission::{SavedMissionPosition, Stage, HEIST_MISSION_ID};
    use crate::missions::{Status, STEALTH_MISSION_ID};
    use crate::wanted::{ClearReason, WantedEvent};
    use ow_gameplay::save::GameMode;

    const DT: f32 = crate::FIXED_DT;

    /// A world with the cheap modules only; tests that need ambient say so.
    fn quiet_config() -> FreeRoamConfig {
        FreeRoamConfig {
            ambient: false,
            ..FreeRoamConfig::default()
        }
    }

    /// Short police timers so a chase test stays fast. The escape delay is
    /// shorter than the evasion delay, so leaving the area clears the level
    /// before heat decay could clear it by waiting.
    fn fast_wanted() -> WantedRules {
        WantedRules {
            evasion_delay: 2.0,
            escape_delay: 1.0,
            decay_per_second: 0.1,
            wave_interval: 1.0,
            ..WantedRules::default()
        }
    }

    fn heist_director() -> MissionDirector<Stage> {
        let mut director: MissionDirector<Stage> = MissionDirector::new();
        director
            .register(HEIST_MISSION_ID, crate::missions::heist)
            .expect("the heist is registered once");
        director
    }

    /// A launcher that accepts any id; the save tests care about the id the
    /// world records, not about a mission definition running.
    #[derive(Default)]
    struct RecordingLauncher {
        active: Option<String>,
    }

    impl MissionLauncher for RecordingLauncher {
        fn start_mission(&mut self, id: &str) -> Result<(), Refusal> {
            self.active = Some(id.to_string());
            Ok(())
        }

        fn active_mission(&self) -> Option<&str> {
            self.active.as_deref()
        }
    }

    #[test]
    fn a_fresh_world_starts_in_free_roam_without_a_mission() {
        let level = Level::procedural();
        let world = FreeRoam::new(&level, quiet_config());

        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert!(world.active_mission().is_none());
        assert!(world.active_activity().is_none());
        assert!(world.waypoints().is_empty());
        assert_eq!(world.vehicles().len(), crate::vehicles::spawn_markers().len());
        assert_eq!(world.entered_index(), None);
    }

    /// The package's DoD, driven end to end: enter free roam, commit a crime,
    /// escape the police, enter a vehicle and start a mission from a marker.
    #[test]
    fn smoke_run_free_roam_crime_escape_vehicle_and_mission() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(
            &level,
            FreeRoamConfig {
                wanted_rules: fast_wanted(),
                ..FreeRoamConfig::default()
            },
        );

        // 1. The world enters free roam: no mission, but the world is alive.
        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert!(world.active_mission().is_none());
        assert!(world.wanted().is_some(), "the wanted system is live");
        assert!(world.ambient().is_some(), "ambient life is live");

        // 2. A crime is committed.
        let player = PLAYER_SPAWN;
        world.update(DT, player, Vec3::FORWARD, false);
        assert_eq!(world.commit_crime(Crime::Gunfire), Ok(1));
        assert_eq!(
            world.wanted().expect("wanted is live").level(),
            1,
            "the crime escalated the wanted level"
        );
        assert!(world.on_gunshot(player), "the crowd hears the shot");

        // 3. The police are escaped: hidden, the player leaves the search
        //    area (55 m by default) and stays out past the escape delay.
        let away = Vec3::new(0.0, 0.0, -120.0);
        let mut cleared = None;
        for _ in 0..300 {
            world.update(DT, away, Vec3::FORWARD, true);
            for event in world.wanted_mut().expect("wanted is live").drain_events() {
                if let WantedEvent::Cleared { reason } = event {
                    cleared = Some(reason);
                }
            }
        }
        assert_eq!(cleared, Some(ClearReason::LeftArea));
        assert_eq!(world.wanted().expect("wanted is live").level(), 0);

        // Ambient life ran through the whole chase.
        let stats = *world.ambient().expect("ambient is live").stats();
        assert!(
            stats.spawned_vehicles + stats.spawned_pedestrians > 0,
            "ambient life spawned nothing: {stats:?}"
        );

        // A waypoint is pinned on the map.
        world
            .set_waypoint(Vec2::new(12.0, -34.0), 1)
            .expect("a finite point");
        assert_eq!(world.to_save_waypoints()[0].kind, 1);

        // 4. A vehicle is entered; the race activity gated on driving opens.
        let suv = crate::vehicles::spawn_markers()[0];
        assert_eq!(suv.archetype, VehicleArchetype::Suv);
        world.add_activity(Activity::new(
            "street-race",
            "Street race",
            suv.pos,
            5.0,
            ActivityGate::InVehicle,
        ));
        assert_eq!(
            world.start_activity(suv.pos),
            Err(Refusal::ActivityLocked),
            "on foot the race is closed"
        );
        let entry = world.enter_vehicle(suv.pos).expect("the SUV is in reach");
        assert_eq!(entry.archetype, VehicleArchetype::Suv);
        assert_eq!(world.start_activity(suv.pos), Ok("street-race"));
        assert_eq!(world.end_activity(), Some("street-race"));

        // 5. A mission is started from a world marker.
        let mut director = heist_director();
        world.add_mission_marker(MissionMarker::new(
            HEIST_MISSION_ID,
            "Prologue heist",
            suv.pos,
            3.0,
        ));
        assert_eq!(
            world.use_marker(suv.pos, &mut director),
            Ok(HEIST_MISSION_ID)
        );
        assert_eq!(world.mode(), WorldMode::Mission);
        assert_eq!(world.active_mission(), Some(HEIST_MISSION_ID));
        assert_eq!(director.active_id(), Some(HEIST_MISSION_ID));
        assert!(director.is_running());

        // The mission started from the world runs in the mission library.
        let mut host = Stage::ColdOpen;
        for stage in crate::smoke::SmokeReport::EXPECTED {
            host = stage;
            let _ = director.update(&mut host, DT);
        }
        for _ in 0..(crate::missions::HEIST_STAGES.len() + 2) {
            let _ = director.update(&mut host, DT);
        }
        assert_eq!(director.status(), Some(&Status::Passed));

        // Ending it returns the world to free roam and records the pass.
        assert_eq!(
            world.end_mission(true),
            Some(HEIST_MISSION_ID.to_string())
        );
        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert!(world
            .completed_missions()
            .iter()
            .any(|id| id == HEIST_MISSION_ID));
    }

    // -- Hostile input -----------------------------------------------------

    #[test]
    fn crime_without_a_wanted_system_is_refused_and_changes_nothing() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(
            &level,
            FreeRoamConfig {
                wanted: false,
                ambient: false,
                ..FreeRoamConfig::default()
            },
        );
        assert!(world.wanted().is_none());

        assert_eq!(
            world.commit_crime(Crime::CopKilled),
            Err(Refusal::NoWantedSystem)
        );
        assert!(world.wanted().is_none());

        // The world keeps running after the refusal.
        world.update(DT, PLAYER_SPAWN, Vec3::FORWARD, false);
        assert_eq!(world.elapsed(), DT);
    }

    #[test]
    fn marker_with_no_mission_is_refused_and_keeps_free_roam() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        let mut director = heist_director();
        world.add_mission_marker(MissionMarker::new(
            "not-registered",
            "Missing",
            PLAYER_SPAWN,
            3.0,
        ));

        assert_eq!(
            world.use_marker(PLAYER_SPAWN, &mut director),
            Err(Refusal::UnknownMission)
        );
        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert!(world.active_mission().is_none());
        assert!(director.active_id().is_none(), "nothing was started");
    }

    #[test]
    fn vehicle_entry_without_a_vehicle_is_refused() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());

        assert_eq!(
            world.enter_vehicle(Vec3::new(10_000.0, 0.0, 10_000.0)),
            Err(Refusal::NoVehicle)
        );
        assert_eq!(
            world.enter_vehicle(Vec3::new(f32::NAN, 0.0, 0.0)),
            Err(Refusal::NoVehicle),
            "a non-finite position reaches nothing"
        );
        assert!(world.entered_vehicle().is_none());
    }

    #[test]
    fn a_non_finite_waypoint_is_refused_and_the_list_stays() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        world
            .set_waypoint(Vec2::new(1.0, 2.0), 0)
            .expect("a finite point");
        let before = world.waypoints().to_vec();

        assert_eq!(
            world.set_waypoint(Vec2::new(f32::NAN, 0.0), 0),
            Err(Refusal::InvalidWaypoint)
        );
        assert_eq!(
            world.set_waypoint(Vec2::new(0.0, f32::INFINITY), 0),
            Err(Refusal::InvalidWaypoint)
        );
        assert_eq!(world.waypoints(), before.as_slice());
    }

    // -- Waypoints ---------------------------------------------------------

    #[test]
    fn waypoints_round_trip_through_the_save_payload() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        world
            .set_waypoint(Vec2::new(10.0, -20.0), 1)
            .expect("a finite point");
        world
            .set_waypoint(Vec2::new(1.0e9, -1.0e9), 2)
            .expect("a finite point");

        let saved = world.to_save_waypoints();
        assert_eq!(
            saved[0],
            MapWaypoint {
                position: [10.0, -20.0],
                kind: 1
            }
        );
        // Outside the world, the point lands on the map edge.
        assert!(saved[1].position[0] <= level.bounds_max.x);
        assert!(saved[1].position[1] >= level.bounds_min.z);

        let mut restored = FreeRoam::new(&level, quiet_config());
        assert_eq!(restored.load_waypoints(&saved), 2);
        assert_eq!(restored.waypoints(), world.waypoints());

        // The non-finite entries are dropped by a batch load.
        assert_eq!(
            restored.load_waypoints(&[MapWaypoint {
                position: [f32::NAN, 0.0],
                kind: 0
            }]),
            0
        );
    }

    #[test]
    fn the_waypoint_list_is_bounded_by_the_save_cap() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        for index in 0..MAX_WAYPOINTS {
            world
                .set_waypoint(Vec2::new(index as f32, 0.0), 0)
                .expect("inside the cap");
        }
        assert_eq!(world.waypoints().len(), MAX_WAYPOINTS);
        assert_eq!(
            world.set_waypoint(Vec2::ZERO, 0),
            Err(Refusal::WaypointLimit)
        );
        assert_eq!(world.remove_waypoint(0).map(|waypoint| waypoint.kind), Some(0));
        assert_eq!(world.waypoints().len(), MAX_WAYPOINTS - 1);
    }

    // -- Activities --------------------------------------------------------

    fn world_with_gate(gate: ActivityGate) -> (FreeRoam, Activity) {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        let activity = Activity::new("gate", "Gate", PLAYER_SPAWN, 5.0, gate);
        world.add_activity(activity);
        (world, activity)
    }

    #[test]
    fn activities_open_only_when_their_world_gate_opens() {
        let suv = crate::vehicles::spawn_markers()[0];

        let (mut world, activity) = world_with_gate(ActivityGate::Always);
        assert!(world.activity_available(&activity));
        assert_eq!(world.start_activity(PLAYER_SPAWN), Ok("gate"));
        assert_eq!(
            world.start_activity(PLAYER_SPAWN),
            Err(Refusal::ActivityRunning)
        );
        assert_eq!(world.end_activity(), Some("gate"));

        let (mut world, activity) = world_with_gate(ActivityGate::OnFoot);
        assert!(world.activity_available(&activity));
        world.enter_vehicle(suv.pos).expect("the SUV is in reach");
        assert!(!world.activity_available(&activity));
        assert_eq!(
            world.start_activity(PLAYER_SPAWN),
            Err(Refusal::ActivityLocked)
        );

        let (mut world, activity) = world_with_gate(ActivityGate::InVehicle);
        assert!(!world.activity_available(&activity));
        world.enter_vehicle(suv.pos).expect("the SUV is in reach");
        assert!(world.activity_available(&activity));

        let (mut world, activity) = world_with_gate(ActivityGate::Calm);
        assert!(world.activity_available(&activity));
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        assert!(!world.activity_available(&activity));

        let (mut world, activity) =
            world_with_gate(ActivityGate::MissionCompleted("prologue-heist"));
        assert!(!world.activity_available(&activity));
        assert!(world.complete_mission("prologue-heist"));
        assert!(world.activity_available(&activity));

        let (mut world, activity) = world_with_gate(ActivityGate::Unlocked);
        assert!(!world.activity_available(&activity));
        assert!(world.unlock_activity("gate"));
        assert!(world.activity_available(&activity));
        assert!(!world.unlock_activity("gate"), "unlocking twice is a no-op");
    }

    #[test]
    fn finishing_a_mission_unlocks_its_activity_and_returns_to_free_roam() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        let mut director = heist_director();
        world.add_mission_marker(MissionMarker::new(
            HEIST_MISSION_ID,
            "Prologue heist",
            PLAYER_SPAWN,
            3.0,
        ));
        world.add_activity(Activity::new(
            "replay",
            "Replay",
            PLAYER_SPAWN,
            5.0,
            ActivityGate::MissionCompleted(HEIST_MISSION_ID),
        ));

        world
            .use_marker(PLAYER_SPAWN, &mut director)
            .expect("the marker starts the heist");
        assert_eq!(world.mode(), WorldMode::Mission);
        assert!(!world.activity_available(&world.activities()[0]));

        assert_eq!(
            world.end_mission(true),
            Some(HEIST_MISSION_ID.to_string())
        );
        assert_eq!(world.mode(), WorldMode::FreeRoam);
        assert!(world.activity_available(&world.activities()[0]));
    }

    // -- Vehicles ----------------------------------------------------------

    #[test]
    fn entering_a_vehicle_makes_the_world_follow_it() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        let suv = crate::vehicles::spawn_markers()[0];

        world.enter_vehicle(suv.pos).expect("the SUV is in reach");
        world.update(DT, Vec3::new(0.0, 0.0, 500.0), Vec3::FORWARD, false);

        let car_pos = world.entered_vehicle().expect("entered").car.pos();
        assert_eq!(world.player_position(), car_pos);
        assert_eq!(
            world.wanted().expect("wanted is live").search_center(),
            car_pos,
            "the search centre follows the car, not the ignored on-foot argument"
        );
    }

    #[test]
    fn driving_the_entered_vehicle_moves_it() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        let suv = crate::vehicles::spawn_markers()[0];
        world.enter_vehicle(suv.pos).expect("the SUV is in reach");
        let before = world.entered_vehicle().expect("entered").car.pos();

        for _ in 0..120 {
            world
                .drive(
                    DT,
                    DriveControls {
                        throttle: 1.0,
                        ..DriveControls::default()
                    },
                    0.0,
                )
                .expect("the player is in the car");
        }
        let vehicle = world.entered_vehicle().expect("entered");
        assert!(vehicle.car.speed() > 0.5, "speed {}", vehicle.car.speed());
        assert!((vehicle.car.pos() - before).length() > 0.5);
        assert!(vehicle.car.odometer > 0.0);

        assert!(world.exit_vehicle().is_some());
        assert_eq!(
            world.drive(DT, DriveControls::default(), 0.0),
            Err(Refusal::NoVehicle),
            "on foot there is nothing to drive"
        );
    }

    // -- Modules and determinism -------------------------------------------

    #[test]
    fn disabled_modules_are_absent_and_the_world_still_runs() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(
            &level,
            FreeRoamConfig {
                wanted: false,
                ambient: false,
                ..FreeRoamConfig::default()
            },
        );
        assert!(world.wanted().is_none());
        assert!(world.ambient().is_none());
        assert!(!world.on_gunshot(PLAYER_SPAWN));

        world.update(0.5, PLAYER_SPAWN, Vec3::FORWARD, false);
        world.update(f32::NAN, PLAYER_SPAWN, Vec3::FORWARD, false);
        world.update(-1.0, PLAYER_SPAWN, Vec3::FORWARD, false);
        assert_eq!(world.elapsed(), 0.5);

        // A non-finite player position keeps the last finite one.
        world.update(DT, Vec3::new(f32::NAN, 0.0, 0.0), Vec3::FORWARD, false);
        assert_eq!(world.player_position(), PLAYER_SPAWN);
    }

    fn scripted_session() -> (Vec<(u64, Vec3)>, u32, f32) {
        let level = Level::procedural();
        let mut world = FreeRoam::new(
            &level,
            FreeRoamConfig {
                wanted_rules: fast_wanted(),
                ambient_config: AmbientConfig {
                    seed: 0x1234_5678,
                    ..AmbientConfig::default()
                },
                ..FreeRoamConfig::default()
            },
        );
        for _ in 0..120 {
            world.update(DT, PLAYER_SPAWN, Vec3::FORWARD, false);
        }
        world
            .commit_crime(Crime::Assault)
            .expect("wanted is live");
        for _ in 0..120 {
            world.update(DT, PLAYER_SPAWN, Vec3::FORWARD, false);
        }
        let ambient = world.ambient().expect("ambient is live");
        let bodies = ambient
            .bodies()
            .iter()
            .map(|body| (body.id, body.position))
            .collect();
        (
            bodies,
            world.wanted().expect("wanted is live").level(),
            ambient.sim_time(),
        )
    }

    #[test]
    fn identical_sessions_are_identical() {
        assert_eq!(scripted_session(), scripted_session());
    }

    // -- Save payload ------------------------------------------------------

    #[test]
    fn the_world_state_round_trips_through_a_save_payload() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        world.commit_crime(Crime::Explosion).expect("wanted is live");
        world.commit_crime(Crime::Assault).expect("wanted is live");
        assert_eq!(world.wanted().expect("wanted").level(), 3);
        world
            .set_waypoint(Vec2::new(3.0, -4.0), 7)
            .expect("a finite point");
        world.complete_mission("done-mission");
        world.unlock_activity("open-activity");

        let mut director = heist_director();
        world.add_mission_marker(MissionMarker::new(
            HEIST_MISSION_ID,
            "Prologue heist",
            PLAYER_SPAWN,
            3.0,
        ));
        world
            .use_marker(PLAYER_SPAWN, &mut director)
            .expect("the marker starts the heist");

        let mut save = SaveGame::new(GameMode::Sandbox, 1);
        world.write_save(&mut save);
        assert_eq!(save.mission_id.as_deref(), Some(HEIST_MISSION_ID));
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Heist {
                id: Some(HEIST_MISSION_ID.to_string()),
                stage: 0,
            },
            "a heist id keeps the stage meaning"
        );
        assert_eq!(save.wanted.level, 3);
        assert_eq!(save.map_waypoints.len(), 1);

        let mut restored = FreeRoam::new(&level, quiet_config());
        assert_eq!(restored.read_save(&save), FreeRoamSaveOutcome::Applied);
        // A heist id is the boot run, not a mission the world started: the
        // world stays in free roam (app.rs used to clear it after the load;
        // the loader now never adopts it).
        assert_eq!(restored.mode(), WorldMode::FreeRoam);
        assert_eq!(restored.active_mission(), None);
        assert_eq!(restored.wanted().expect("wanted").level(), 3);
        assert_eq!(restored.waypoints(), world.waypoints());
        assert_eq!(restored.completed_missions(), world.completed_missions());
        assert_eq!(restored.unlocked_activities(), world.unlocked_activities());
    }

    #[test]
    fn a_free_roam_save_with_a_content_mission_keeps_the_objective_meaning() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        world.add_mission_marker(MissionMarker::new(
            STEALTH_MISSION_ID,
            "Bank ambush",
            PLAYER_SPAWN,
            3.0,
        ));
        let mut launcher = RecordingLauncher::default();
        assert_eq!(
            world.use_marker(PLAYER_SPAWN, &mut launcher),
            Ok(STEALTH_MISSION_ID)
        );

        // A save that already carries heist progress: the content id must
        // replace the stage word with an objective index, not leave it behind
        // to be misread as objective 8.
        let mut save = SaveGame::new(GameMode::Story, 1);
        save.mission_stage = Stage::Getaway.save_index();
        world.write_save(&mut save);

        assert_eq!(save.mission_id.as_deref(), Some(STEALTH_MISSION_ID));
        assert_eq!(
            save.mission_stage, 0,
            "a content id makes the word an objective index"
        );
        assert_eq!(
            SavedMissionPosition::read(&save),
            SavedMissionPosition::Content {
                id: STEALTH_MISSION_ID.to_string(),
                objective: 0,
            }
        );

        // The world reads its mode back from the same pair.
        let mut restored = FreeRoam::new(&level, quiet_config());
        assert_eq!(restored.read_save(&save), FreeRoamSaveOutcome::Applied);
        assert_eq!(restored.mode(), WorldMode::Mission);
        assert_eq!(restored.active_mission(), Some(STEALTH_MISSION_ID));
    }

    #[test]
    fn a_saved_heist_id_stays_free_roam_while_a_content_id_is_a_mission() {
        let level = Level::procedural();

        let mut heist = SaveGame::new(GameMode::Story, 1);
        heist.mission_id = Some(HEIST_MISSION_ID.to_string());
        heist.mission_stage = Stage::Getaway.save_index();
        let mut world = FreeRoam::new(&level, quiet_config());
        assert_eq!(world.read_save(&heist), FreeRoamSaveOutcome::Applied);
        assert_eq!(
            world.mode(),
            WorldMode::FreeRoam,
            "the heist is the boot run, not a world mission"
        );
        assert_eq!(world.active_mission(), None);

        let mut content = SaveGame::new(GameMode::Story, 1);
        content.mission_id = Some(STEALTH_MISSION_ID.to_string());
        content.mission_stage = 3;
        let mut world = FreeRoam::new(&level, quiet_config());
        assert_eq!(world.read_save(&content), FreeRoamSaveOutcome::Applied);
        assert_eq!(world.mode(), WorldMode::Mission);
        assert_eq!(world.active_mission(), Some(STEALTH_MISSION_ID));
    }

    #[test]
    fn a_corrupt_wanted_block_is_a_typed_no_op() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(&level, quiet_config());
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        world.set_waypoint(Vec2::new(3.0, -4.0), 7).expect("finite");
        world.complete_mission("kept-mission");

        let mut save = SaveGame::new(GameMode::Sandbox, 1);
        save.wanted.level = 4;
        save.wanted.heat = 0.0;
        save.map_waypoints = vec![MapWaypoint {
            position: [1.0, 2.0],
            kind: 3,
        }];
        save.completed_missions = vec!["from-the-save".to_string()];
        save.mission_id = Some(STEALTH_MISSION_ID.to_string());

        let wanted = world.wanted().expect("wanted");
        let before = [
            wanted.level(),
            wanted.heat().to_bits(),
            wanted.search_time().to_bits(),
            wanted.escape_time().to_bits(),
        ];
        let waypoints = world.waypoints().to_vec();
        let completed = world.completed_missions().to_vec();

        assert_eq!(
            world.read_save(&save),
            FreeRoamSaveOutcome::Rejected(FreeRoamSaveError::Wanted(
                WantedRestoreError::Inconsistent
            ))
        );
        let wanted = world.wanted().expect("wanted");
        assert_eq!(
            [
                wanted.level(),
                wanted.heat().to_bits(),
                wanted.search_time().to_bits(),
                wanted.escape_time().to_bits(),
            ],
            before,
            "the wanted authority keeps its state"
        );
        assert_eq!(
            world.waypoints(),
            waypoints.as_slice(),
            "the map is not half-applied"
        );
        assert_eq!(world.completed_missions(), completed.as_slice());
        assert_eq!(
            world.active_mission(),
            None,
            "the mission id is not half-applied"
        );
        assert_eq!(world.mode(), WorldMode::FreeRoam);
    }

    #[test]
    fn a_corrupt_ambient_block_is_a_typed_no_op() {
        let level = Level::procedural();
        let mut source = FreeRoam::new(
            &level,
            FreeRoamConfig {
                ambient_config: AmbientConfig {
                    seed: 0xDEAD_BEEF,
                    ..AmbientConfig::default()
                },
                ..FreeRoamConfig::default()
            },
        );
        source.commit_crime(Crime::Gunfire).expect("wanted is live");
        source
            .set_waypoint(Vec2::new(1.0, 2.0), 1)
            .expect("finite");
        let mut save = SaveGame::new(GameMode::Sandbox, 1);
        source.write_save(&mut save);
        save.ambient.sim_time = f32::NAN;

        let mut world = FreeRoam::new(&level, FreeRoamConfig::default());
        let seed = world.ambient().expect("ambient").rng_seed();
        let time = world.ambient().expect("ambient").sim_time().to_bits();

        assert_eq!(
            world.read_save(&save),
            FreeRoamSaveOutcome::Rejected(FreeRoamSaveError::Ambient(
                AmbientRestoreError::SimTimeOutOfRange
            ))
        );
        assert_eq!(
            world.wanted().expect("wanted").level(),
            0,
            "the wanted half is not applied either"
        );
        assert_eq!(world.ambient().expect("ambient").rng_seed(), seed);
        assert_eq!(
            world.ambient().expect("ambient").sim_time().to_bits(),
            time
        );
        assert!(world.waypoints().is_empty(), "the map is not half-applied");
    }

    #[test]
    fn a_valid_payload_round_trips_the_world_state_bit_exactly() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(
            &level,
            FreeRoamConfig {
                ambient_config: AmbientConfig {
                    seed: 0x1234_5678,
                    ..AmbientConfig::default()
                },
                ..FreeRoamConfig::default()
            },
        );
        let player = Vec3::new(12.5, 0.0, -8.25);
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        world.update(0.25, player, Vec3::FORWARD, false);
        world.update(0.5, player, Vec3::FORWARD, true);
        world.set_waypoint(Vec2::new(3.5, -4.25), 7).expect("finite");

        let mut save = SaveGame::new(GameMode::Sandbox, 1);
        world.write_save(&mut save);

        let mut restored = FreeRoam::new(&level, FreeRoamConfig::default());
        assert_eq!(restored.read_save(&save), FreeRoamSaveOutcome::Applied);

        let before = world.wanted().expect("wanted");
        let after = restored.wanted().expect("wanted");
        assert_eq!(after.level(), before.level());
        assert_eq!(after.heat().to_bits(), before.heat().to_bits());
        assert_eq!(
            [
                after.search_center().x.to_bits(),
                after.search_center().y.to_bits(),
                after.search_center().z.to_bits(),
            ],
            [
                before.search_center().x.to_bits(),
                before.search_center().y.to_bits(),
                before.search_center().z.to_bits(),
            ]
        );
        assert_eq!(
            after.search_time().to_bits(),
            before.search_time().to_bits()
        );
        assert_eq!(
            after.escape_time().to_bits(),
            before.escape_time().to_bits()
        );
        assert_eq!(after.hidden(), before.hidden());
        assert_eq!(after.phase(), before.phase());

        assert_eq!(
            restored.ambient().expect("ambient").rng_seed(),
            world.ambient().expect("ambient").rng_seed(),
            "the ambient stream resumes"
        );
        assert_eq!(
            restored.ambient().expect("ambient").sim_time().to_bits(),
            world.ambient().expect("ambient").sim_time().to_bits(),
            "the ambient clock round-trips bitwise"
        );
        assert_eq!(restored.waypoints(), world.waypoints());

        // Writing the restored world again reproduces the payload exactly.
        let mut again = save.clone();
        restored.write_save(&mut again);
        assert_eq!(again, save);
    }

    /// The dry run and the loader are one rule, not two: for every block
    /// shape below `check_save` returns exactly what `read_save` returns, and
    /// the table pins the expected answer so they cannot drift together.
    #[test]
    fn check_save_decides_exactly_like_read_save() {
        let level = Level::procedural();
        let config = || FreeRoamConfig {
            ambient_config: AmbientConfig {
                seed: 0x5EED_1234,
                ..AmbientConfig::default()
            },
            ..FreeRoamConfig::default()
        };
        // The dry run's world never changes; each loader case gets a fresh one
        // so an accepted payload cannot influence the next case.
        let dry_world = FreeRoam::new(&level, config());

        let mut source = FreeRoam::new(&level, config());
        source.commit_crime(Crime::Gunfire).expect("wanted is live");
        source.update(0.25, Vec3::new(3.0, 0.0, 4.0), Vec3::FORWARD, false);
        source.set_waypoint(Vec2::new(1.0, 2.0), 3).expect("finite");
        let mut base = SaveGame::new(GameMode::Sandbox, 1);
        source.write_save(&mut base);

        let mut cases: Vec<(&str, SaveGame, Result<(), FreeRoamSaveError>)> = Vec::new();
        cases.push(("valid payload", base.clone(), Ok(())));

        // -- Wanted block ---------------------------------------------------
        let mut save = base.clone();
        save.wanted.level = 4;
        save.wanted.heat = 0.0;
        cases.push((
            "wanted level disagrees with heat",
            save,
            Err(FreeRoamSaveError::Wanted(
                WantedRestoreError::Inconsistent,
            )),
        ));

        let mut save = base.clone();
        save.wanted.heat = f32::NAN;
        cases.push((
            "wanted heat is not finite",
            save,
            Err(FreeRoamSaveError::Wanted(
                WantedRestoreError::HeatOutOfRange,
            )),
        ));

        let mut save = base.clone();
        save.wanted.search_time = f32::INFINITY;
        cases.push((
            "wanted timer exceeds the escape cap",
            save,
            Err(FreeRoamSaveError::Wanted(
                WantedRestoreError::TimerOutOfRange,
            )),
        ));

        // -- Ambient block --------------------------------------------------
        let mut save = base.clone();
        save.ambient.sim_time = f32::NAN;
        cases.push((
            "ambient clock is NaN",
            save,
            Err(FreeRoamSaveError::Ambient(
                AmbientRestoreError::SimTimeOutOfRange,
            )),
        ));

        let mut save = base.clone();
        save.ambient.sim_time = -1.0;
        cases.push((
            "ambient clock is negative",
            save,
            Err(FreeRoamSaveError::Ambient(
                AmbientRestoreError::SimTimeOutOfRange,
            )),
        ));

        // -- Waypoint block -------------------------------------------------
        // Waypoints are the loader's soft block: it drops unplaceable entries
        // and truncates at the cap instead of refusing, so the dry run must
        // not be stricter than the loader.
        let mut save = base.clone();
        save.map_waypoints[0].position[0] = f32::NAN;
        cases.push(("non-finite waypoint", save, Ok(())));

        let mut save = base;
        save.map_waypoints = vec![save.map_waypoints[0]; MAX_WAYPOINTS + 1];
        cases.push(("over-cap waypoint list", save, Ok(())));

        for (name, save, expected) in cases {
            let dry = dry_world.check_save(&save);
            let mut loader = FreeRoam::new(&level, config());
            let wet = loader.read_save(&save).result();
            assert_eq!(dry, expected, "{name}: check_save");
            assert_eq!(wet, expected, "{name}: read_save");
            assert_eq!(dry, wet, "{name}: the dry run and the loader disagree");
        }

        // A module the world was built without has nothing to adopt, so both
        // accept the corrupt blocks instead of inventing a rejection.
        let bare = || {
            FreeRoam::new(
                &level,
                FreeRoamConfig {
                    wanted: false,
                    ambient: false,
                    ..config()
                },
            )
        };
        let mut corrupt = SaveGame::new(GameMode::Sandbox, 1);
        corrupt.wanted.level = 4;
        corrupt.wanted.heat = 0.0;
        corrupt.ambient.sim_time = f32::NAN;
        assert_eq!(bare().check_save(&corrupt), Ok(()));
        assert_eq!(bare().read_save(&corrupt).result(), Ok(()));
    }

    /// Every observable field of the world, gathered so two snapshots compare
    /// equal only when the state is identical bitwise: the save payload the
    /// world writes (wanted, ambient, mission position, map and lists) plus
    /// the state it does not write.
    #[derive(Debug, PartialEq)]
    struct WorldState {
        payload: Vec<u8>,
        active_mission: Option<String>,
        active_activity: Option<String>,
        elapsed: u32,
        entered: Option<usize>,
    }

    fn world_state(world: &FreeRoam) -> WorldState {
        let mut save = SaveGame::new(GameMode::Sandbox, 1);
        world.write_save(&mut save);
        WorldState {
            payload: save.encode(),
            active_mission: world.active_mission().map(str::to_string),
            active_activity: world.active_activity().map(str::to_string),
            elapsed: world.elapsed().to_bits(),
            entered: world.entered_index(),
        }
    }

    /// The dry run is read-only: after an accepted and after each rejected
    /// block, the world's state is bitwise identical.
    #[test]
    fn check_save_mutates_nothing() {
        let level = Level::procedural();
        let mut world = FreeRoam::new(
            &level,
            FreeRoamConfig {
                ambient_config: AmbientConfig {
                    seed: 0xABCD_EF01,
                    ..AmbientConfig::default()
                },
                ..FreeRoamConfig::default()
            },
        );
        let player = Vec3::new(6.0, 0.0, -3.0);
        world.commit_crime(Crime::Gunfire).expect("wanted is live");
        world.update(0.25, player, Vec3::FORWARD, false);
        world.update(0.5, player, Vec3::FORWARD, true);
        world.set_waypoint(Vec2::new(3.0, -4.0), 7).expect("finite");
        world.complete_mission("kept");
        world.unlock_activity("open");

        let mut base = SaveGame::new(GameMode::Sandbox, 1);
        world.write_save(&mut base);
        let before = world_state(&world);

        assert_eq!(world.check_save(&base), Ok(()));
        assert_eq!(
            world_state(&world),
            before,
            "an accepted check changed the world"
        );

        let mut corrupt = base.clone();
        corrupt.wanted.level = 4;
        corrupt.wanted.heat = 0.0;
        assert!(world.check_save(&corrupt).is_err());
        assert_eq!(
            world_state(&world),
            before,
            "a rejected wanted check changed the world"
        );

        let mut corrupt = base;
        corrupt.ambient.sim_time = f32::NAN;
        assert!(world.check_save(&corrupt).is_err());
        assert_eq!(
            world_state(&world),
            before,
            "a rejected ambient check changed the world"
        );
    }
}
