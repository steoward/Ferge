//! Side activities: repeatable free-roam jobs built on the mission library.
//!
//! A side activity is a small mission the world offers between story beats:
//! the street race drives a checkpoint course, the courier run is a
//! delivery/robbery micro-mission. Both reuse the mission library - an
//! activity is a [`MissionDef`] executed by a [`MissionRun`] - and the
//! free-roam world's activity gating ([`Activity`], [`ActivityGate`],
//! [`FreeRoam::start_activity`]): the world decides what is in reach, whether
//! the gate is open and whether something already runs; this module only hosts
//! the mission behind a started activity and settles its reward.
//!
//! # Hostile-input policy
//!
//! One policy, documented here and pinned by the module's tests: **a request
//! the world cannot satisfy is refused, and a refusal changes no lasting
//! state**. Concretely:
//!
//! - Starting an activity while one runs is refused with
//!   [`Refusal::ActivityRunning`] and the running activity is untouched.
//! - A closed world gate refuses with [`Refusal::ActivityLocked`]; nothing is
//!   started ([`FreeRoam::start_activity`] is the authority on reach and gate).
//! - A mission the catalog does not host, or a mission definition the library
//!   rejects (a race with zero checkpoints has no objectives), refuses the
//!   start; the world activity slot opened for it is released again, so the
//!   net state is unchanged ([`ActivityError::UnknownActivity`],
//!   [`ActivityError::Invalid`]).
//! - Rewards are saturating grants: banked cash never wraps, it stops at
//!   `u32::MAX`.
//! - An activity abandoned mid-run pays nothing - the run's own banked grants
//!   are discarded with it - releases the world slot and can be started again.
//!   If the world slot is ended behind the module's back, the next
//!   [`SideActivities::update`] reports the same abandonment.

use ow_math::Vec3;

use crate::collision::dist_xz;
use crate::free_roam::{Activity, ActivityGate, FreeRoam, Refusal};
use crate::level::{PLAYER_SPAWN, SUV_SPAWN};
use crate::mission::Mission;
use crate::missions::{
    DefError, FailurePolicy, MissionDef, MissionRun, ObjectiveDef, ObjectiveHooks, Reward, Status,
    Step,
};

// ---------------------------------------------------------------------------
// Catalog ids and tunables
// ---------------------------------------------------------------------------

/// Id of the street race in the world's activity list.
pub const STREET_RACE_ID: &str = "street-race";
/// Id of the courier run in the world's activity list.
pub const DELIVERY_ID: &str = "courier-run";
/// Id of the race's mission definition.
pub const STREET_RACE_MISSION_ID: &str = "side-street-race";
/// Id of the courier run's mission definition.
pub const DELIVERY_MISSION_ID: &str = "side-courier-run";

/// Cash paid for finishing the street race.
pub const RACE_REWARD: u32 = 5_000;
/// Cash paid for finishing the courier run.
pub const DELIVERY_REWARD: u32 = 2_500;

/// Distance to a race checkpoint that counts as reaching it (m).
pub const RACE_CHECKPOINT_RADIUS: f32 = 12.0;
/// Distance to a courier stop that counts as reaching it (m).
pub const DELIVERY_RADIUS: f32 = 4.0;

/// Simulated-seconds budget for the race.
pub const RACE_TIME_LIMIT: f32 = 120.0;
/// Simulated-seconds budget for the courier run.
pub const DELIVERY_TIME_LIMIT: f32 = 180.0;

/// Wanted level the courier robbery leaves behind.
pub const DELIVERY_HEAT: u32 = 2;

/// The race course: checkpoints from the bank curb to the train crossing.
pub const RACE_COURSE: [Vec3; 5] = [
    Vec3::new(0.0, 0.0, -60.0),
    Vec3::new(0.0, 0.0, -120.0),
    Vec3::new(0.0, 0.0, -180.0),
    Vec3::new(0.0, 0.0, -240.0),
    Vec3::new(0.0, 0.0, -300.0),
];

/// Objective ids for the race's checkpoints, in course order.
///
/// Objective ids are `&'static str`, so a course is zipped with this table: a
/// course longer than the table keeps its first entries, and a shorter one
/// (including an empty course) yields fewer objectives - an empty course is
/// rejected by [`MissionDef::validate`] with [`DefError::NoObjectives`].
pub const RACE_CHECKPOINT_IDS: [&str; 8] = [
    "checkpoint-1",
    "checkpoint-2",
    "checkpoint-3",
    "checkpoint-4",
    "checkpoint-5",
    "checkpoint-6",
    "checkpoint-7",
    "checkpoint-8",
];

/// Where the courier grabs the package.
pub const DELIVERY_PICKUP: Vec3 = Vec3::new(6.0, 0.0, -40.0);
/// Where the fence takes it.
pub const DELIVERY_DROPOFF: Vec3 = Vec3::new(0.0, 0.0, -110.0);

// ---------------------------------------------------------------------------
// Mission definitions
// ---------------------------------------------------------------------------

/// The street race over `checkpoints`, paying [`RACE_REWARD`].
pub fn street_race_mission(checkpoints: Vec<Vec3>) -> MissionDef<Mission> {
    street_race_mission_with_reward(checkpoints, RACE_REWARD)
}

/// [`street_race_mission`] with an explicit reward.
///
/// One objective per checkpoint, in course order, capped by
/// [`RACE_CHECKPOINT_IDS`]. The mission time limit ([`RACE_TIME_LIMIT`])
/// contains an objective that never completes, per the library's policy.
pub fn street_race_mission_with_reward(checkpoints: Vec<Vec3>, reward: u32) -> MissionDef<Mission> {
    let total = checkpoints.len().min(RACE_CHECKPOINT_IDS.len());
    let objectives = checkpoints
        .into_iter()
        .take(RACE_CHECKPOINT_IDS.len())
        .zip(RACE_CHECKPOINT_IDS)
        .enumerate()
        .map(|(index, (checkpoint, id))| {
            ObjectiveDef::with_hooks(
                id,
                RaceCheckpoint {
                    checkpoint,
                    index,
                    total,
                },
            )
            .text("Hit the next checkpoint")
        })
        .collect();
    MissionDef::new(STREET_RACE_MISSION_ID, "Street Race", objectives)
        .failure(FailurePolicy::FailMission)
        .reward(Reward::cash(reward))
        .time_limit(RACE_TIME_LIMIT)
}

/// The courier run: a robbery at `pickup`, then a delivery to `dropoff`.
///
/// The robbery raises the heat ([`DELIVERY_HEAT`]), the fence only deals once
/// it is gone, and the mission pays `reward` on delivery.
pub fn delivery_mission(pickup: Vec3, dropoff: Vec3, reward: u32) -> MissionDef<Mission> {
    MissionDef::new(
        DELIVERY_MISSION_ID,
        "Courier Run",
        vec![
            ObjectiveDef::with_hooks(
                "grab-the-package",
                DeliveryStep::Rob {
                    counter: pickup,
                    heat: DELIVERY_HEAT,
                },
            )
            .text("Grab the package from the counter"),
            ObjectiveDef::with_hooks("lose-the-heat", DeliveryStep::LoseHeat).text("Lose the heat"),
            ObjectiveDef::with_hooks("drop-the-package", DeliveryStep::Drop { fence: dropoff })
                .text("Deliver the package to the fence")
                .reward(Reward::text("PACKAGE DELIVERED")),
        ],
    )
    .failure(FailurePolicy::FailMission)
    .reward(Reward::cash(reward))
    .time_limit(DELIVERY_TIME_LIMIT)
}

// ---------------------------------------------------------------------------
// Objective hooks
// ---------------------------------------------------------------------------

/// One race checkpoint: reached when the host gets within
/// [`RACE_CHECKPOINT_RADIUS`] of it.
struct RaceCheckpoint {
    checkpoint: Vec3,
    index: usize,
    total: usize,
}

impl ObjectiveHooks<Mission> for RaceCheckpoint {
    fn enter(&mut self, host: &mut Mission) -> Step {
        host.objective = format!("Race checkpoint {} of {}", self.index + 1, self.total);
        if self.index == 0 {
            host.subtitle = "COACH: Checkpoints are marked. Go!".to_string();
            host.subtitle_time = 3.0;
        }
        Step::Continue
    }

    fn update(&mut self, host: &mut Mission, _dt: f32) -> Step {
        if player_dead(host) {
            return Step::fail("you died during the race");
        }
        if within(host_pos(host), self.checkpoint, RACE_CHECKPOINT_RADIUS) {
            Step::Complete
        } else {
            Step::Continue
        }
    }
}

/// One courier objective.
///
/// The state lives in the enum, so a definition built per run always starts
/// fresh - the repeatability the catalog's factories rely on.
enum DeliveryStep {
    /// Rob the counter, raising the heat to `heat`.
    Rob { counter: Vec3, heat: u32 },
    /// Wait until the wanted system clears the heat.
    LoseHeat,
    /// Hand the package to the fence.
    Drop { fence: Vec3 },
}

impl ObjectiveHooks<Mission> for DeliveryStep {
    fn enter(&mut self, host: &mut Mission) -> Step {
        match self {
            Self::Rob { heat, .. } => {
                host.wanted.force_level(*heat);
                host.objective = "Grab the package from the counter".to_string();
                host.subtitle = "CLERK: Take it! Just don't shoot!".to_string();
                host.subtitle_time = 3.0;
            }
            Self::LoseHeat => {
                host.objective = "Lose the heat".to_string();
            }
            Self::Drop { .. } => {
                host.objective = "Deliver the package to the fence".to_string();
            }
        }
        Step::Continue
    }

    fn update(&mut self, host: &mut Mission, _dt: f32) -> Step {
        if player_dead(host) {
            return Step::fail("you died during the courier run");
        }
        match self {
            Self::Rob { counter, .. } => {
                if within(host_pos(host), *counter, DELIVERY_RADIUS) {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
            Self::LoseHeat => {
                if host.wanted.level() == 0 {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
            Self::Drop { fence } => {
                if within(host_pos(host), *fence, DELIVERY_RADIUS) {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

/// The mission behind one world activity.
#[derive(Clone, Debug, PartialEq)]
pub enum ActivityKind {
    /// A checkpoint street race.
    Race { checkpoints: Vec<Vec3>, reward: u32 },
    /// A delivery/robbery micro-mission.
    Delivery {
        pickup: Vec3,
        dropoff: Vec3,
        reward: u32,
    },
}

impl ActivityKind {
    /// A race over `checkpoints` paying `reward`.
    pub fn race(checkpoints: Vec<Vec3>, reward: u32) -> Self {
        Self::Race {
            checkpoints,
            reward,
        }
    }

    /// A courier run from `pickup` to `dropoff` paying `reward`.
    pub fn delivery(pickup: Vec3, dropoff: Vec3, reward: u32) -> Self {
        Self::Delivery {
            pickup,
            dropoff,
            reward,
        }
    }

    /// A fresh mission definition for this activity.
    ///
    /// Fresh is the point: [`MissionDef`] owns stateful hooks, and every start
    /// (or repeat) must get new ones instead of resuming a previous run.
    pub fn mission(&self) -> MissionDef<Mission> {
        match self {
            Self::Race {
                checkpoints,
                reward,
            } => street_race_mission_with_reward(checkpoints.clone(), *reward),
            Self::Delivery {
                pickup,
                dropoff,
                reward,
            } => delivery_mission(*pickup, *dropoff, *reward),
        }
    }
}

/// One side activity: its world marker plus the mission it starts.
#[derive(Clone, Debug, PartialEq)]
pub struct SideActivity {
    /// The marker and gate the free-roam world sees.
    pub activity: Activity,
    /// The mission played behind it.
    pub kind: ActivityKind,
}

impl SideActivity {
    pub fn new(activity: Activity, kind: ActivityKind) -> Self {
        Self { activity, kind }
    }

    /// The activity's stable id.
    pub fn id(&self) -> &'static str {
        self.activity.id
    }

    /// A fresh mission definition for this activity.
    pub fn mission(&self) -> MissionDef<Mission> {
        self.kind.mission()
    }
}

/// The two activities this module ships, in registration order.
pub fn default_catalog() -> Vec<SideActivity> {
    vec![
        // A driving job: the marker sits at the getaway SUV's spawn.
        SideActivity::new(
            Activity::new(
                STREET_RACE_ID,
                "Street race",
                SUV_SPAWN,
                5.0,
                ActivityGate::InVehicle,
            ),
            ActivityKind::race(RACE_COURSE.to_vec(), RACE_REWARD),
        ),
        // A walking job: the courier board is at the bank corner.
        SideActivity::new(
            Activity::new(
                DELIVERY_ID,
                "Courier run",
                PLAYER_SPAWN,
                5.0,
                ActivityGate::OnFoot,
            ),
            ActivityKind::delivery(DELIVERY_PICKUP, DELIVERY_DROPOFF, DELIVERY_REWARD),
        ),
    ]
}

// ---------------------------------------------------------------------------
// Errors and outcomes
// ---------------------------------------------------------------------------

/// Why an activity request was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityError {
    /// The free-roam world refused it (gate closed, something running, ...).
    Refused(Refusal),
    /// The world started an activity this catalog does not host.
    UnknownActivity(&'static str),
    /// The mission library rejected the activity's definition.
    Invalid(DefError),
}

impl std::fmt::Display for ActivityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refusal) => write!(f, "{refusal}"),
            Self::UnknownActivity(id) => write!(f, "activity '{id}' is not in the catalog"),
            Self::Invalid(error) => write!(f, "invalid activity mission: {error}"),
        }
    }
}

impl std::error::Error for ActivityError {}

impl From<Refusal> for ActivityError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// How one activity run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityOutcome {
    /// The mission passed; the cash was banked.
    Passed { id: &'static str, cash: u32 },
    /// The mission failed; nothing was paid.
    Failed { id: &'static str, reason: String },
    /// The run was abandoned; nothing was paid.
    Abandoned { id: &'static str },
}

/// One paid completion, oldest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub id: &'static str,
    pub cash: u32,
}

// ---------------------------------------------------------------------------
// Host
// ---------------------------------------------------------------------------

/// An activity in progress: the world activity it belongs to and its run.
struct ActiveActivity {
    id: &'static str,
    run: MissionRun<Mission>,
}

/// Hosts the mission behind a started free-roam activity.
///
/// The world ([`FreeRoam`]) owns the activity slot, the markers and their
/// gates; this type owns the mission run, the banked cash and the completion
/// history. One activity runs at a time.
#[derive(Default)]
pub struct SideActivities {
    catalog: Vec<SideActivity>,
    active: Option<ActiveActivity>,
    bank: u32,
    completions: Vec<Completion>,
}

impl SideActivities {
    /// The host with the default catalog ([`default_catalog`]).
    pub fn new() -> Self {
        Self::from_catalog(default_catalog())
    }

    /// The host with an explicit catalog.
    ///
    /// Ids must be unique: for a duplicated id the first entry wins, exactly
    /// like the world's registration-order lookup.
    pub fn from_catalog(catalog: Vec<SideActivity>) -> Self {
        Self {
            catalog,
            active: None,
            bank: 0,
            completions: Vec::new(),
        }
    }

    /// The activities this host can run.
    pub fn catalog(&self) -> &[SideActivity] {
        &self.catalog
    }

    /// Adds every catalog activity's marker to `world`.
    ///
    /// Call once per world: each call registers the markers again.
    pub fn register(&self, world: &mut FreeRoam) {
        for entry in &self.catalog {
            world.add_activity(entry.activity);
        }
    }

    /// Id of the running activity, if any.
    pub fn active_id(&self) -> Option<&'static str> {
        self.active.as_ref().map(|active| active.id)
    }

    /// The running mission run, if any.
    pub fn run(&self) -> Option<&MissionRun<Mission>> {
        self.active.as_ref().map(|active| &active.run)
    }

    /// Status of the running mission run, if any.
    pub fn status(&self) -> Option<&Status> {
        self.run().map(MissionRun::status)
    }

    /// Total cash banked from passed activities.
    pub fn bank(&self) -> u32 {
        self.bank
    }

    /// Paid completions, oldest first.
    pub fn completions(&self) -> &[Completion] {
        &self.completions
    }

    /// Starts the nearest activity in reach through the world's own activity
    /// routing, then builds its mission.
    ///
    /// Refused while an activity runs ([`Refusal::ActivityRunning`]), when the
    /// world refuses ([`ActivityError::Refused`]), when the started activity is
    /// not in this catalog ([`ActivityError::UnknownActivity`]) or when its
    /// definition is invalid ([`ActivityError::Invalid`]). The last two release
    /// the world slot again, so the refusal leaves no activity running.
    pub fn start(
        &mut self,
        world: &mut FreeRoam,
        player: Vec3,
    ) -> Result<&'static str, ActivityError> {
        if self.active.is_some() {
            return Err(ActivityError::Refused(Refusal::ActivityRunning));
        }
        let id = world.start_activity(player)?;
        let Some(entry) = self.catalog.iter().find(|entry| entry.id() == id) else {
            // The world started something this host cannot run: release the
            // slot so the refusal changes no lasting state.
            world.end_activity();
            return Err(ActivityError::UnknownActivity(id));
        };
        match MissionRun::start(entry.mission()) {
            Ok(run) => {
                self.active = Some(ActiveActivity { id, run });
                Ok(id)
            }
            Err(error) => {
                world.end_activity();
                Err(ActivityError::Invalid(error))
            }
        }
    }

    /// Ticks the running activity.
    ///
    /// Returns the outcome on the tick that ends it (the world slot is
    /// released then), `None` while it runs or when nothing runs. A passed run
    /// banks its cash with saturating add, so the reward can never wrap.
    pub fn update(
        &mut self,
        world: &mut FreeRoam,
        host: &mut Mission,
        dt: f32,
    ) -> Option<ActivityOutcome> {
        let active = self.active.as_mut()?;
        if world.active_activity() != Some(active.id) {
            // The world slot was ended behind this module's back: the run is
            // abandoned and pays nothing.
            let id = active.id;
            self.active = None;
            return Some(ActivityOutcome::Abandoned { id });
        }
        let status = active.run.update(host, dt).clone();
        if let Status::Running = status {
            return None;
        }
        let id = active.id;
        let cash = active.run.banked_cash();
        self.active = None;
        world.end_activity();
        match status {
            Status::Passed => {
                self.bank = self.bank.saturating_add(cash);
                self.completions.push(Completion { id, cash });
                Some(ActivityOutcome::Passed { id, cash })
            }
            Status::Failed(reason) => Some(ActivityOutcome::Failed { id, reason }),
            // The run reported a terminal status above, so it cannot still be
            // running; kept total instead of an unreachable panic.
            Status::Running => None,
        }
    }

    /// Abandons the running activity: it pays nothing, its run (and the
    /// grants banked inside it) is dropped, and the world slot is released.
    ///
    /// Returns the abandonment, or `None` when nothing runs.
    pub fn abandon(&mut self, world: &mut FreeRoam) -> Option<ActivityOutcome> {
        let active = self.active.take()?;
        if world.active_activity() == Some(active.id) {
            world.end_activity();
        }
        Some(ActivityOutcome::Abandoned { id: active.id })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The position an activity objective measures: the car while driving, the
/// player on foot.
fn host_pos(host: &Mission) -> Vec3 {
    if host.in_vehicle {
        host.car.pos()
    } else {
        host.player.position()
    }
}

/// Whether the player died: the flag or the health resource, because callers
/// can drain one without the other.
fn player_dead(host: &Mission) -> bool {
    !host.player.alive || host.player.health <= 0.0
}

/// Whether `a` is within `radius` of `b` on the map plane. A non-finite
/// position or distance is never within anything.
fn within(a: Vec3, b: Vec3, radius: f32) -> bool {
    let distance = dist_xz(a, b);
    distance.is_finite() && distance <= radius
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::Player;
    use crate::free_roam::FreeRoamConfig;
    use crate::level::Level;
    use crate::vehicles::Car;
    use crate::FIXED_DT;

    /// A world with ambient life off: activities need only the wanted system.
    fn quiet_world() -> FreeRoam {
        FreeRoam::new(
            &Level::procedural(),
            FreeRoamConfig {
                ambient: false,
                ..FreeRoamConfig::default()
            },
        )
    }

    /// The live mission the activity hooks drive.
    fn host() -> Mission {
        Mission::new(&Level::procedural())
    }

    /// A world with the default catalog registered, plus the host.
    fn world_and_side() -> (FreeRoam, SideActivities) {
        let mut world = quiet_world();
        let side = SideActivities::new();
        side.register(&mut world);
        (world, side)
    }

    /// Drives the started street race through every checkpoint from the SUV
    /// and returns the final outcome.
    fn drive_race(
        world: &mut FreeRoam,
        side: &mut SideActivities,
        host: &mut Mission,
    ) -> ActivityOutcome {
        host.in_vehicle = true;
        let mut outcome = None;
        for checkpoint in RACE_COURSE {
            host.car = Car::suv(checkpoint, 0.0);
            outcome = side.update(world, host, FIXED_DT);
        }
        outcome.expect("the last checkpoint ends the race")
    }

    // -- The package's DoD: start, complete, reward, repeat -----------------

    #[test]
    fn the_street_race_starts_completes_rewards_and_repeats() {
        let (mut world, mut side) = world_and_side();
        let mut host = host();
        assert_eq!(side.catalog().len(), 2, "both activities are shipped");

        // A driving job: on foot its world gate is closed and nothing starts.
        assert_eq!(
            side.start(&mut world, SUV_SPAWN),
            Err(ActivityError::Refused(Refusal::ActivityLocked))
        );
        assert_eq!(world.active_activity(), None);
        assert_eq!(side.active_id(), None);

        // Enter the SUV parked at the marker and start.
        world.enter_vehicle(SUV_SPAWN).expect("the SUV is in reach");
        assert_eq!(side.start(&mut world, SUV_SPAWN), Ok(STREET_RACE_ID));
        assert_eq!(world.active_activity(), Some(STREET_RACE_ID));
        let run = side.run().expect("a run is active");
        assert_eq!(run.current_id(), Some("checkpoint-1"));
        assert_eq!(run.def().objectives.len(), RACE_COURSE.len());

        // One checkpoint per tick, in course order; the last one passes it.
        assert_eq!(
            drive_race(&mut world, &mut side, &mut host),
            ActivityOutcome::Passed {
                id: STREET_RACE_ID,
                cash: RACE_REWARD,
            }
        );
        assert_eq!(side.bank(), RACE_REWARD);
        assert_eq!(side.completions().len(), 1);
        assert_eq!(
            side.completions()[0],
            Completion {
                id: STREET_RACE_ID,
                cash: RACE_REWARD,
            }
        );
        assert_eq!(world.active_activity(), None);
        assert_eq!(side.active_id(), None);

        // Repeat: a fresh run starts at checkpoint 1 and pays again.
        assert_eq!(side.start(&mut world, SUV_SPAWN), Ok(STREET_RACE_ID));
        let run = side.run().expect("a run is active");
        assert_eq!(run.current_id(), Some("checkpoint-1"));
        assert_eq!(run.elapsed(), 0.0, "a repeat starts from zero");
        assert_eq!(
            drive_race(&mut world, &mut side, &mut host),
            ActivityOutcome::Passed {
                id: STREET_RACE_ID,
                cash: RACE_REWARD,
            }
        );
        assert_eq!(side.bank(), RACE_REWARD * 2);
        assert_eq!(side.completions().len(), 2);
    }

    #[test]
    fn the_courier_run_starts_completes_rewards_and_repeats() {
        let (mut world, mut side) = world_and_side();
        let mut host = host();

        assert_eq!(side.start(&mut world, PLAYER_SPAWN), Ok(DELIVERY_ID));
        assert_eq!(world.active_activity(), Some(DELIVERY_ID));

        // Rob the counter: reaching it grabs the package and raises the heat.
        host.player = Player::new(DELIVERY_PICKUP, 0.0);
        assert_eq!(side.update(&mut world, &mut host, FIXED_DT), None);
        assert_eq!(host.wanted.level(), DELIVERY_HEAT);
        assert_eq!(
            side.run().expect("a run").current_id(),
            Some("lose-the-heat")
        );

        // The fence does not deal while the police are on the player.
        assert_eq!(side.update(&mut world, &mut host, FIXED_DT), None);
        assert_eq!(
            side.run().expect("a run").current_id(),
            Some("lose-the-heat")
        );
        host.wanted.force_level(0);
        assert_eq!(side.update(&mut world, &mut host, FIXED_DT), None);
        assert_eq!(
            side.run().expect("a run").current_id(),
            Some("drop-the-package")
        );

        // Deliver and bank.
        host.player = Player::new(DELIVERY_DROPOFF, 0.0);
        assert_eq!(
            side.update(&mut world, &mut host, FIXED_DT),
            Some(ActivityOutcome::Passed {
                id: DELIVERY_ID,
                cash: DELIVERY_REWARD,
            })
        );
        assert_eq!(side.bank(), DELIVERY_REWARD);
        assert_eq!(world.active_activity(), None);

        // Repeat the whole run.
        assert_eq!(side.start(&mut world, PLAYER_SPAWN), Ok(DELIVERY_ID));
        host.player = Player::new(DELIVERY_PICKUP, 0.0);
        assert_eq!(side.update(&mut world, &mut host, FIXED_DT), None);
        host.wanted.force_level(0);
        assert_eq!(side.update(&mut world, &mut host, FIXED_DT), None);
        host.player = Player::new(DELIVERY_DROPOFF, 0.0);
        assert!(matches!(
            side.update(&mut world, &mut host, FIXED_DT),
            Some(ActivityOutcome::Passed {
                id: DELIVERY_ID,
                cash: DELIVERY_REWARD,
            })
        ));
        assert_eq!(side.bank(), DELIVERY_REWARD * 2);
        assert_eq!(side.completions().len(), 2);
    }

    // -- Hostile input -----------------------------------------------------

    #[test]
    fn starting_an_activity_twice_is_refused_and_keeps_the_first_running() {
        let (mut world, mut side) = world_and_side();
        let mut host = host();
        world.enter_vehicle(SUV_SPAWN).expect("the SUV is in reach");
        assert_eq!(side.start(&mut world, SUV_SPAWN), Ok(STREET_RACE_ID));

        assert_eq!(
            side.start(&mut world, SUV_SPAWN),
            Err(ActivityError::Refused(Refusal::ActivityRunning))
        );
        assert_eq!(side.active_id(), Some(STREET_RACE_ID));
        assert_eq!(world.active_activity(), Some(STREET_RACE_ID));
        assert_eq!(
            side.run().expect("a run").current_id(),
            Some("checkpoint-1"),
            "the first run is untouched"
        );

        // It still finishes normally.
        assert!(matches!(
            drive_race(&mut world, &mut side, &mut host),
            ActivityOutcome::Passed { .. }
        ));
        assert_eq!(side.bank(), RACE_REWARD);
    }

    #[test]
    fn a_race_with_no_checkpoints_is_refused_and_releases_the_world_slot() {
        // The mission library's structural policy rejects an objective-less
        // definition, and the activity start rolls the world slot back.
        assert_eq!(
            street_race_mission(Vec::new()).validate(),
            Err(DefError::NoObjectives)
        );

        let mut world = quiet_world();
        let empty = SideActivity::new(
            Activity::new(
                "empty-race",
                "Empty race",
                SUV_SPAWN,
                5.0,
                ActivityGate::Always,
            ),
            ActivityKind::race(Vec::new(), RACE_REWARD),
        );
        let mut side = SideActivities::from_catalog(vec![empty]);
        side.register(&mut world);

        assert_eq!(
            side.start(&mut world, SUV_SPAWN),
            Err(ActivityError::Invalid(DefError::NoObjectives))
        );
        assert_eq!(world.active_activity(), None, "the slot was released");
        assert_eq!(side.active_id(), None);
        assert_eq!(side.bank(), 0);
    }

    #[test]
    fn a_race_course_is_capped_by_the_objective_id_table() {
        let long = vec![Vec3::ZERO; RACE_CHECKPOINT_IDS.len() + 4];
        let def = street_race_mission(long);
        assert_eq!(def.objectives.len(), RACE_CHECKPOINT_IDS.len());
        assert_eq!(def.validate(), Ok(()));
    }

    #[test]
    fn a_reward_that_overflows_saturates_at_the_cash_ceiling() {
        let mut world = quiet_world();
        let huge = SideActivity::new(
            Activity::new(
                "huge-race",
                "Huge race",
                SUV_SPAWN,
                5.0,
                ActivityGate::InVehicle,
            ),
            ActivityKind::race(RACE_COURSE.to_vec(), u32::MAX),
        );
        let mut side = SideActivities::from_catalog(vec![huge]);
        side.register(&mut world);
        world.enter_vehicle(SUV_SPAWN).expect("the SUV is in reach");
        let mut host = host();

        for run in 0..2 {
            assert_eq!(side.start(&mut world, SUV_SPAWN), Ok("huge-race"));
            assert_eq!(
                drive_race(&mut world, &mut side, &mut host),
                ActivityOutcome::Passed {
                    id: "huge-race",
                    cash: u32::MAX,
                },
                "run {run}"
            );
        }
        // A wrapping add of MAX + MAX would be MAX - 1.
        assert_eq!(side.bank(), u32::MAX);
    }

    #[test]
    fn an_abandoned_activity_pays_nothing_and_can_be_started_again() {
        let (mut world, mut side) = world_and_side();
        let mut host = host();
        world.enter_vehicle(SUV_SPAWN).expect("the SUV is in reach");
        assert_eq!(side.start(&mut world, SUV_SPAWN), Ok(STREET_RACE_ID));

        // One checkpoint in, the run is abandoned.
        host.in_vehicle = true;
        host.car = Car::suv(RACE_COURSE[0], 0.0);
        assert_eq!(side.update(&mut world, &mut host, FIXED_DT), None);
        assert_eq!(
            side.run().expect("a run").current_id(),
            Some("checkpoint-2")
        );

        assert_eq!(
            side.abandon(&mut world),
            Some(ActivityOutcome::Abandoned { id: STREET_RACE_ID })
        );
        assert_eq!(side.bank(), 0, "an abandoned run pays nothing");
        assert!(side.completions().is_empty());
        assert_eq!(world.active_activity(), None);
        assert_eq!(side.abandon(&mut world), None, "nothing left to abandon");

        // It can be started again and pays normally.
        assert_eq!(side.start(&mut world, SUV_SPAWN), Ok(STREET_RACE_ID));
        assert!(matches!(
            drive_race(&mut world, &mut side, &mut host),
            ActivityOutcome::Passed { .. }
        ));
        assert_eq!(side.bank(), RACE_REWARD);
    }

    #[test]
    fn ending_the_world_activity_behind_the_modules_back_reports_abandonment() {
        let (mut world, mut side) = world_and_side();
        let mut host = host();
        world.enter_vehicle(SUV_SPAWN).expect("the SUV is in reach");
        side.start(&mut world, SUV_SPAWN).expect("the race starts");
        assert_eq!(world.end_activity(), Some(STREET_RACE_ID));

        assert_eq!(
            side.update(&mut world, &mut host, FIXED_DT),
            Some(ActivityOutcome::Abandoned { id: STREET_RACE_ID })
        );
        assert_eq!(side.bank(), 0);
        assert_eq!(side.active_id(), None);
        assert_eq!(
            side.update(&mut world, &mut host, FIXED_DT),
            None,
            "nothing runs any more"
        );
    }

    #[test]
    fn an_activity_the_catalog_does_not_host_is_refused_and_the_slot_released() {
        let mut world = quiet_world();
        world.add_activity(Activity::new(
            "foreign",
            "Foreign",
            PLAYER_SPAWN,
            5.0,
            ActivityGate::Always,
        ));
        let mut side = SideActivities::new();

        assert_eq!(
            side.start(&mut world, PLAYER_SPAWN),
            Err(ActivityError::UnknownActivity("foreign"))
        );
        assert_eq!(
            world.active_activity(),
            None,
            "the refusal released the slot"
        );
        assert_eq!(side.active_id(), None);
    }
}
