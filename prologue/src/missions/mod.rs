//! Data-driven mission definitions and the runner that executes them.
//!
//! A [`MissionDef`] is an ordered list of objectives plus the policies that
//! apply when something goes wrong. Each objective carries the static data the
//! HUD and the save system need (objective text, an optional marker, an
//! optional checkpoint label, a reward) and three hooks: enter, update and
//! exit. [`MissionRun`] walks the objectives in order and is generic over the
//! host state `H`, so this module never needs to know what a mission drives:
//! the tests below plug in a toy host, and the heist definition ([`heist`])
//! plugs in the existing [`Stage`] machine.
//!
//! The authored content missions ([`chase_mission`], [`stealth_mission`]) are
//! hosted by the live [`Mission`] instead of a mirror host: they read and
//! write the game's player, car, wanted and HUD state directly, and
//! [`register_content_into`] puts them on the same director the heist runs on.
//!
//! # Hostile-input policy
//!
//! Definitions and hooks are untrusted input, and the runner's answer to all
//! of them is the same: **never panic, never silently change an outcome**.
//!
//! - An empty objective list, a duplicate objective id or a non-positive /
//!   non-finite time limit is a structural defect: [`MissionRun::start`]
//!   rejects it with a [`DefError`].
//! - An objective that never completes keeps the run `Running` on it forever;
//!   there is no implicit timeout. A [`MissionDef::time_limit`] is the explicit
//!   containment, and exceeding it always fails the mission.
//! - A hook that reports [`Step::Fail`] follows the objective's
//!   [`FailurePolicy`] exactly once. The exit hook still runs exactly once for
//!   every entered objective, and a later failure report never replaces the
//!   reason that ended the attempt.
//! - A non-finite or negative `dt` counts as zero.
//!
//! # Storing definitions and restoring a run
//!
//! A [`MissionDef`] is not `Clone`: its objectives own stateful hooks, so a
//! registry stores a [`MissionFactory`] and builds a fresh definition per run.
//! A saved run has no stored position either. The save layer stores the
//! mission [`Checkpoint`](crate::mission::Checkpoint), and the run position is
//! *derived* from [`Checkpoint::stage`](crate::mission::Checkpoint::stage):
//! map the stage to its objective index and call [`MissionRun::seek_to`].
//! `Checkpoint` has no director field of its own - its literal is owned by
//! `app.rs` - so the stage stays the single authority and a checkpoint written
//! by an older build remains valid.
//!
//! # Replacing the hard-coded heist stages
//!
//! [`heist`] mirrors [`crate::mission::Mission`]; it does not drive it.
//! `mission.rs` still owns the per-stage bodies. The seam is:
//!
//! 1. Move each `Mission::update_*` body into an objective's
//!    [`ObjectiveHooks::update`], with a host context that bundles
//!    `&mut Mission`, `&mut Level`, `&mut CameraRig`, `&mut Vec<MissionEvent>`
//!    and `&PlayerInput`.
//! 2. Make the stage transition reachable from this module (or have the hook
//!    return [`Step::Complete`] and let the runner call a `MissionHost`
//!    callback that performs `Mission::set_stage`).
//! 3. Replace the `match self.stage` in `Mission::update` with
//!    `MissionRun::update`, and map the fail screen's retry to
//!    [`MissionRun::retry_from_checkpoint`].
//! 4. Keep the police script beat, the actor AI passes and the camera release
//!    in `mission.rs`: they are per-frame systems, not objectives.

use std::fmt;

use crate::mission::{DirectorError, Mission, MissionDirector, Stage};

pub mod chase;
mod common;
pub mod stealth;

pub use chase::{chase_mission, CHASE_MISSION_ID};
pub use stealth::{stealth_mission, STEALTH_MISSION_ID};

// ---------------------------------------------------------------------------
// Steps and outcomes
// ---------------------------------------------------------------------------

/// What one hook reports back to the runner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing to report: keep waiting (or, from an exit hook, keep the
    /// outcome that was already decided).
    Continue,
    /// The objective is satisfied.
    Complete,
    /// The objective failed, with a human-readable reason.
    Fail(String),
}

impl Step {
    /// A [`Step::Fail`] with a formatted reason.
    pub fn fail(reason: impl Into<String>) -> Self {
        Self::Fail(reason.into())
    }
}

/// How an objective ended; handed to its exit hook.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The objective reported [`Step::Complete`].
    Completed,
    /// The objective (or the mission time limit) reported a failure.
    Failed(String),
}

/// What happens when an objective reports a failure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FailurePolicy {
    /// End the mission: no later objective runs.
    #[default]
    FailMission,
    /// Rewind to the last checkpointed objective and try again.
    RetryFromCheckpoint,
    /// Treat the objective as done and continue with the next one. On the
    /// last objective the mission passes.
    Ignore,
}

// ---------------------------------------------------------------------------
// Static data
// ---------------------------------------------------------------------------

/// A grant banked when an objective (or the mission) completes.
///
/// Rewards are grants, not transactions: once banked they are never taken
/// back, not even by a failing exit or a retry from a checkpoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reward {
    pub cash: u32,
    pub text: Option<&'static str>,
}

impl Reward {
    /// No grant at all.
    pub const NONE: Self = Self {
        cash: 0,
        text: None,
    };

    /// A cash grant.
    pub const fn cash(cash: u32) -> Self {
        Self { cash, text: None }
    }

    /// A text-only grant (for example the pass banner).
    pub const fn text(text: &'static str) -> Self {
        Self {
            cash: 0,
            text: Some(text),
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.cash == 0 && self.text.is_none()
    }
}

/// What a [`Marker`] points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerKind {
    /// The current objective's destination.
    Objective,
    /// A checkpoint the player can return to.
    Checkpoint,
    /// A vehicle the objective wants the player to reach.
    Vehicle,
}

/// A named destination the HUD or minimap can point at.
///
/// The position is deliberately not stored: it belongs to the level, so the
/// definition only names the level marker (`teller`, `vault`, ...) and lets
/// the app resolve it against `Level::marker`, exactly like the mission logic
/// already does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker {
    /// Level marker name.
    pub name: &'static str,
    pub kind: MarkerKind,
}

impl Marker {
    pub const fn new(name: &'static str, kind: MarkerKind) -> Self {
        Self { name, kind }
    }
}

// ---------------------------------------------------------------------------
// Objectives
// ---------------------------------------------------------------------------

/// Per-objective behaviour: the enter/update/exit hooks.
///
/// `enter` runs once when the objective becomes current (after any checkpoint
/// is recorded); `update` runs once per tick while it is current; `exit` runs
/// exactly once per attempt, with the outcome that ended it, before the
/// failure policy or the next objective is applied.
///
/// Any hook may report a failure. Enter and exit default to
/// [`Step::Continue`], so a plain closure only has to implement the update.
pub trait ObjectiveHooks<H> {
    fn enter(&mut self, _host: &mut H) -> Step {
        Step::Continue
    }

    fn update(&mut self, host: &mut H, dt: f32) -> Step;

    fn exit(&mut self, _host: &mut H, _outcome: &Outcome) -> Step {
        Step::Continue
    }
}

/// Adapts a plain update closure into [`ObjectiveHooks`].
impl<H, F> ObjectiveHooks<H> for F
where
    F: FnMut(&mut H, f32) -> Step,
{
    fn update(&mut self, host: &mut H, dt: f32) -> Step {
        self(host, dt)
    }
}

/// One ordered objective of a [`MissionDef`].
pub struct ObjectiveDef<H> {
    /// Stable identifier, unique inside the mission.
    pub id: &'static str,
    /// Objective line shown to the player.
    pub text: &'static str,
    /// Destination the HUD/minimap may point at.
    pub marker: Option<Marker>,
    /// Checkpoint label saved when this objective is entered. The runtime
    /// rewind target is the objective index, not the label.
    pub checkpoint: Option<&'static str>,
    /// Grant banked when this objective completes (at most once per run).
    pub reward: Reward,
    /// Overrides the mission-wide policy when set.
    pub failure: Option<FailurePolicy>,
    /// OWSC script beat this objective owns, if any.
    ///
    /// Metadata only: the runner never starts a beat itself. The hard-coded
    /// heist starts its police beat from the enter hook; declaring it here
    /// makes it readable before the hook runs (HUD, save preview, tests).
    pub beat: Option<&'static str>,
    /// Wanted level this objective's script is expected to leave behind.
    ///
    /// The police-arrival beat escalates through lower levels and ends here.
    /// The [`Wanted`](crate::wanted::Wanted) module stays the runtime
    /// authority and clamps to [`MAX_STARS`](crate::wanted::MAX_STARS), which
    /// [`MissionDef::validate`] also enforces on the definition.
    pub wanted: Option<u32>,
    hooks: Box<dyn ObjectiveHooks<H>>,
}

impl<H> ObjectiveDef<H> {
    /// An objective whose update is a closure; enter and exit are no-ops.
    pub fn new(id: &'static str, update: impl FnMut(&mut H, f32) -> Step + 'static) -> Self {
        Self::with_hooks(id, update)
    }

    /// An objective with custom hooks.
    pub fn with_hooks(id: &'static str, hooks: impl ObjectiveHooks<H> + 'static) -> Self {
        Self {
            id,
            text: "",
            marker: None,
            checkpoint: None,
            reward: Reward::NONE,
            failure: None,
            beat: None,
            wanted: None,
            hooks: Box::new(hooks),
        }
    }

    pub fn text(mut self, text: &'static str) -> Self {
        self.text = text;
        self
    }

    pub fn marker(mut self, marker: Marker) -> Self {
        self.marker = Some(marker);
        self
    }

    pub fn checkpoint(mut self, name: &'static str) -> Self {
        self.checkpoint = Some(name);
        self
    }

    pub fn reward(mut self, reward: Reward) -> Self {
        self.reward = reward;
        self
    }

    pub fn failure(mut self, policy: FailurePolicy) -> Self {
        self.failure = Some(policy);
        self
    }

    /// Declares the OWSC beat this objective owns.
    pub fn beat(mut self, name: &'static str) -> Self {
        self.beat = Some(name);
        self
    }

    /// Declares the wanted level this objective's script leaves behind.
    pub fn wanted(mut self, level: u32) -> Self {
        self.wanted = Some(level);
        self
    }
}

// ---------------------------------------------------------------------------
// Mission definitions
// ---------------------------------------------------------------------------

/// A structural defect in a [`MissionDef`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefError {
    /// A mission must have at least one objective.
    NoObjectives,
    /// Two objectives share an id.
    DuplicateObjective(&'static str),
    /// The time limit is zero, negative, NaN or infinite.
    InvalidTimeLimit,
    /// A wanted level is above [`MAX_STARS`](crate::wanted::MAX_STARS).
    InvalidWanted(u32),
}

impl fmt::Display for DefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoObjectives => f.write_str("a mission needs at least one objective"),
            Self::DuplicateObjective(id) => write!(f, "duplicate objective id '{id}'"),
            Self::InvalidTimeLimit => {
                f.write_str("a time limit must be a positive, finite number of seconds")
            }
            Self::InvalidWanted(level) => write!(
                f,
                "wanted level {level} is above the maximum of {}",
                crate::wanted::MAX_STARS
            ),
        }
    }
}

impl std::error::Error for DefError {}

/// An ordered mission: objectives plus their static metadata.
///
/// A definition is not `Clone`: its objectives own stateful hooks, so a
/// registry that starts the mission more than once stores a
/// [`MissionFactory`] instead.
pub struct MissionDef<H> {
    pub id: &'static str,
    pub title: &'static str,
    pub objectives: Vec<ObjectiveDef<H>>,
    /// Policy for objectives that do not override it.
    pub failure: FailurePolicy,
    /// Grant banked when the mission passes.
    pub reward: Reward,
    /// Optional simulated-seconds budget for the whole run. Exceeding it
    /// always fails the mission, regardless of any objective's policy.
    pub time_limit: Option<f32>,
}

impl<H> MissionDef<H> {
    pub fn new(id: &'static str, title: &'static str, objectives: Vec<ObjectiveDef<H>>) -> Self {
        Self {
            id,
            title,
            objectives,
            failure: FailurePolicy::FailMission,
            reward: Reward::NONE,
            time_limit: None,
        }
    }

    pub fn failure(mut self, policy: FailurePolicy) -> Self {
        self.failure = policy;
        self
    }

    pub fn reward(mut self, reward: Reward) -> Self {
        self.reward = reward;
        self
    }

    pub fn time_limit(mut self, seconds: f32) -> Self {
        self.time_limit = Some(seconds);
        self
    }

    /// The objective with `id`, if any.
    pub fn objective(&self, id: &str) -> Option<&ObjectiveDef<H>> {
        self.objectives.iter().find(|objective| objective.id == id)
    }

    /// Index of the objective with `id`, if any. This is the value
    /// [`MissionRun::seek_to`] takes when a saved stage is mapped back.
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.objectives
            .iter()
            .position(|objective| objective.id == id)
    }

    /// Checks the definition's structure. [`MissionRun::start`] calls this.
    pub fn validate(&self) -> Result<(), DefError> {
        if self.objectives.is_empty() {
            return Err(DefError::NoObjectives);
        }
        for (index, objective) in self.objectives.iter().enumerate() {
            if self.objectives[..index]
                .iter()
                .any(|earlier| earlier.id == objective.id)
            {
                return Err(DefError::DuplicateObjective(objective.id));
            }
            if let Some(level) = objective.wanted {
                if level > crate::wanted::MAX_STARS {
                    return Err(DefError::InvalidWanted(level));
                }
            }
        }
        if let Some(limit) = self.time_limit {
            if !limit.is_finite() || limit <= 0.0 {
                return Err(DefError::InvalidTimeLimit);
            }
        }
        Ok(())
    }
}

/// Builds a fresh definition for one run.
///
/// [`MissionDef`] owns stateful hooks and is not `Clone`, so a registry that
/// can start a mission more than once stores a factory, not a definition:
/// every start (and every restart after a save load) gets new hooks instead of
/// resuming whatever a previous run left in them.
///
/// ```compile_fail
/// use ferge_prologue::missions::heist;
/// // MissionDef is not Clone: the gap this factory type closes.
/// let copy = heist().clone();
/// ```
pub type MissionFactory<H> = Box<dyn Fn() -> MissionDef<H>>;

// ---------------------------------------------------------------------------
// Run state
// ---------------------------------------------------------------------------

/// Where a run is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Passed,
    Failed(String),
}

/// One entry of a run's history, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Entered {
        objective: &'static str,
    },
    Completed {
        objective: &'static str,
    },
    Failed {
        objective: &'static str,
        reason: String,
    },
    Checkpoint {
        objective: &'static str,
        name: &'static str,
    },
    Reward {
        objective: &'static str,
        reward: Reward,
    },
    MissionReward(Reward),
    Passed,
}

/// One execution of a [`MissionDef`].
///
/// The first [`update`](Self::update) enters the first objective; each later
/// update ticks the current one. At most one objective transition happens per
/// update, so a run takes at least one tick per objective.
pub struct MissionRun<H> {
    def: MissionDef<H>,
    current: usize,
    checkpoint: usize,
    entered: bool,
    /// Set once an objective's reward was banked, so a checkpoint retry cannot
    /// grant it twice.
    granted: Vec<bool>,
    status: Status,
    elapsed: f32,
    banked_cash: u32,
    history: Vec<Record>,
}

impl<H> MissionRun<H> {
    /// Validates `def` and prepares a run. No hook runs until the first
    /// update.
    pub fn start(def: MissionDef<H>) -> Result<Self, DefError> {
        def.validate()?;
        let objectives = def.objectives.len();
        Ok(Self {
            def,
            current: 0,
            checkpoint: 0,
            entered: false,
            granted: vec![false; objectives],
            status: Status::Running,
            elapsed: 0.0,
            banked_cash: 0,
            history: Vec::new(),
        })
    }

    /// The definition this run executes.
    pub fn def(&self) -> &MissionDef<H> {
        &self.def
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn is_running(&self) -> bool {
        self.status == Status::Running
    }

    /// Whether the run reached a terminal state (passed or failed).
    pub fn is_finished(&self) -> bool {
        !self.is_running()
    }

    /// Simulated seconds accepted so far.
    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }

    /// Cash banked from objective and mission rewards.
    pub fn banked_cash(&self) -> u32 {
        self.banked_cash
    }

    /// Every record of the run, oldest first. Retries append; nothing is
    /// rewritten, so the history of a failed attempt survives a retry.
    pub fn history(&self) -> &[Record] {
        &self.history
    }

    /// Index of the objective a retry would re-enter.
    pub fn checkpoint_index(&self) -> usize {
        self.checkpoint
    }

    /// The current objective, while the run is running.
    pub fn current(&self) -> Option<&ObjectiveDef<H>> {
        if self.is_running() {
            Some(&self.def.objectives[self.current])
        } else {
            None
        }
    }

    /// Id of the current objective, while the run is running.
    pub fn current_id(&self) -> Option<&'static str> {
        self.current().map(|objective| objective.id)
    }

    /// Ticks the current objective.
    ///
    /// `dt` is clamped: a non-finite or negative step counts as zero, so a
    /// hostile caller can neither rewind the clock nor poison the time limit.
    /// Once the run is finished this is inert and returns the final status.
    pub fn update(&mut self, host: &mut H, dt: f32) -> &Status {
        if !self.is_running() {
            return &self.status;
        }

        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.elapsed += dt;

        // The time limit is the documented containment for an objective that
        // never completes. It is a mission budget, not an objective failure,
        // so it always ends the mission even under RetryFromCheckpoint.
        if let Some(limit) = self.def.time_limit {
            if self.elapsed > limit {
                let reason = format!(
                    "time limit of {limit}s exceeded on objective '{}'",
                    self.def.objectives[self.current].id
                );
                self.fail(host, reason);
                return &self.status;
            }
        }

        if !self.entered {
            self.enter_current(host);
            // Enter may have completed or failed the objective, which moves
            // the run on; the new objective is entered on the next update.
            if !self.entered || !self.is_running() {
                return &self.status;
            }
        }

        let step = self.def.objectives[self.current].hooks.update(host, dt);
        self.apply(host, step);
        &self.status
    }

    /// Moves the run to the objective at `index` without replaying time.
    ///
    /// This is the deterministic restore path for a saved position: a loader
    /// maps the checkpoint's stage to an objective index and seeks, instead of
    /// fast-forwarding the run with zero-time updates. The objective becomes
    /// current immediately and is entered by the next [`update`](Self::update)
    /// - its enter hook runs then, exactly as after a normal transition.
    ///
    /// What it preserves: elapsed time, banked cash, the per-objective grant
    /// flags and the whole history. A seek never rewinds the clock and can
    /// never pay a reward twice, even when it moves backwards. What it does
    /// not do: it does not run a hook, record history, or move the checkpoint
    /// (only entering an objective with a checkpoint label does that), and it
    /// refuses while an attempt is open, because abandoning that attempt
    /// without its exit hook would break the exactly-once enter/exit pairing.
    ///
    /// Hostile input follows one rule - nothing is clamped or silently
    /// changed: returns `false` and leaves the run untouched when `index` is
    /// out of range, when the run is finished (passed or failed; a failed run
    /// moves through [`retry_from_checkpoint`](Self::retry_from_checkpoint)),
    /// or while an attempt is open. A backwards seek between attempts is
    /// allowed: it is the checkpoint-rewind case, and the monotonic state
    /// above keeps it safe.
    pub fn seek_to(&mut self, index: usize) -> bool {
        if !self.is_running() || self.entered || index >= self.def.objectives.len() {
            return false;
        }
        self.current = index;
        true
    }

    /// Restarts a finished (failed) run at its last checkpoint.
    ///
    /// This is the external counterpart of [`FailurePolicy::RetryFromCheckpoint`]:
    /// the host calls it when the player chooses to retry, as the fail screen
    /// does. Returns false while the run is still running or already passed.
    /// The elapsed time and banked rewards are kept: the time limit is a
    /// budget for the whole run and rewards are permanent grants.
    pub fn retry_from_checkpoint(&mut self) -> bool {
        if !matches!(self.status, Status::Failed(_)) {
            return false;
        }
        self.current = self.checkpoint;
        self.entered = false;
        self.status = Status::Running;
        true
    }

    fn enter_current(&mut self, host: &mut H) {
        self.entered = true;
        let index = self.current;
        let (id, checkpoint) = {
            let objective = &self.def.objectives[index];
            (objective.id, objective.checkpoint)
        };
        self.history.push(Record::Entered { objective: id });
        if let Some(name) = checkpoint {
            self.checkpoint = index;
            self.history.push(Record::Checkpoint {
                objective: id,
                name,
            });
        }
        let step = self.def.objectives[index].hooks.enter(host);
        self.apply(host, step);
    }

    /// Runs the current objective's exit hook for an open attempt.
    ///
    /// Enter opens an attempt and this closes it, so a failure that arrives
    /// before the objective was entered (the time limit on the first update,
    /// or right after a transition) runs no exit hook at all. Returns the
    /// hook's step, or [`Step::Continue`] when there is no open attempt.
    fn exit_current(&mut self, host: &mut H, outcome: &Outcome) -> Step {
        if !self.entered {
            return Step::Continue;
        }
        self.entered = false;
        self.def.objectives[self.current].hooks.exit(host, outcome)
    }

    fn apply(&mut self, host: &mut H, step: Step) {
        match step {
            Step::Continue => {}
            Step::Complete => self.complete(host),
            Step::Fail(reason) => self.fail(host, reason),
        }
    }

    fn complete(&mut self, host: &mut H) {
        let index = self.current;
        let id = self.def.objectives[index].id;
        let reward = self.def.objectives[index].reward;
        self.history.push(Record::Completed { objective: id });
        if !self.granted[index] && !reward.is_empty() {
            self.granted[index] = true;
            self.banked_cash = self.banked_cash.saturating_add(reward.cash);
            self.history.push(Record::Reward {
                objective: id,
                reward,
            });
        }

        let exit = self.exit_current(host, &Outcome::Completed);
        match exit {
            // A failing exit is a failure of the mission, reported through the
            // same policy as an update failure.
            Step::Fail(reason) => self.fail_after_exit(reason),
            // The objective is already complete; exit cannot complete it twice.
            Step::Continue | Step::Complete => {
                if index + 1 == self.def.objectives.len() {
                    self.finish();
                } else {
                    self.current = index + 1;
                    self.entered = false;
                }
            }
        }
    }

    fn finish(&mut self) {
        let reward = self.def.reward;
        if !reward.is_empty() {
            self.banked_cash = self.banked_cash.saturating_add(reward.cash);
            self.history.push(Record::MissionReward(reward));
        }
        self.history.push(Record::Passed);
        self.status = Status::Passed;
    }

    fn fail(&mut self, host: &mut H, reason: String) {
        if !self.is_running() {
            return;
        }
        let index = self.current;
        let id = self.def.objectives[index].id;
        self.history.push(Record::Failed {
            objective: id,
            reason: reason.clone(),
        });

        // Exit runs exactly once per attempt, and only when the attempt was
        // entered: a pre-enter failure (the time limit) has no exit to run.
        let exit = self.exit_current(host, &Outcome::Failed(reason.clone()));
        if let Step::Fail(exit_reason) = exit {
            // Recorded, but the attempt already ended with the first reason.
            self.history.push(Record::Failed {
                objective: id,
                reason: exit_reason,
            });
        }
        self.apply_failure_policy(index, reason);
    }

    /// Failure reported by an exit hook that ran after a completion. Exit must
    /// not run again, so this goes straight to the policy.
    fn fail_after_exit(&mut self, reason: String) {
        if !self.is_running() {
            return;
        }
        let index = self.current;
        self.history.push(Record::Failed {
            objective: self.def.objectives[index].id,
            reason: reason.clone(),
        });
        self.apply_failure_policy(index, reason);
    }

    fn apply_failure_policy(&mut self, index: usize, reason: String) {
        let policy = self.def.objectives[index]
            .failure
            .unwrap_or(self.def.failure);
        match policy {
            FailurePolicy::FailMission => self.status = Status::Failed(reason),
            FailurePolicy::RetryFromCheckpoint => {
                self.current = self.checkpoint.min(self.def.objectives.len() - 1);
                self.entered = false;
            }
            FailurePolicy::Ignore => {
                if index + 1 == self.def.objectives.len() {
                    self.finish();
                } else {
                    self.current = index + 1;
                    self.entered = false;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The heist: the first definition
// ---------------------------------------------------------------------------

/// The playable stages of the heist, in the canonical order, without the
/// terminal `Passed`. `Stage::Passed` is the mission's end, not an objective.
pub const HEIST_STAGES: [Stage; 10] = [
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
];

/// The existing heist as the first [`MissionDef`], hosted by the live
/// [`Stage`] machine.
///
/// This is a mirror, not a driver: `mission.rs` still runs the stages, and
/// each objective completes when the stage machine moves past it (failing
/// when the stage machine fails). Every objective carries what the hard-coded
/// mission carries for that stage - its objective line, checkpoint label,
/// HUD marker - and the mission reward is the pass banner. The smoke run is
/// untouched because nothing calls this definition from the app yet; wiring
/// it up is the seam described in the module docs.
pub fn heist() -> MissionDef<Stage> {
    let objectives = HEIST_STAGES.iter().copied().map(heist_objective).collect();
    MissionDef::new("prologue-heist", "Prologue: Ludendorff 2004", objectives)
        .failure(FailurePolicy::FailMission)
        .reward(Reward::text("MISSION PASSED"))
}

fn heist_objective(stage: Stage) -> ObjectiveDef<Stage> {
    let mut objective = ObjectiveDef::new(stage.name(), move |host: &mut Stage, _dt: f32| {
        mirror_stage(*host, stage)
    })
    .text(heist_objective_text(stage))
    .checkpoint(stage.checkpoint());
    if let Some(marker) = heist_marker(stage) {
        objective = objective.marker(marker);
    }
    if let Some(beat) = heist_beat(stage) {
        objective = objective.beat(beat);
    }
    if let Some(wanted) = heist_wanted(stage) {
        objective = objective.wanted(wanted);
    }
    objective
}

/// The OWSC beat `stage` owns, mirroring `Mission::enter_stage`: only the
/// police arrival starts one (`ProloguePoliceArrival`).
fn heist_beat(stage: Stage) -> Option<&'static str> {
    match stage {
        Stage::PoliceArrival => Some("ProloguePoliceArrival"),
        _ => None,
    }
}

/// The wanted level `stage`'s beat leaves behind, mirroring
/// `POLICE_BEAT_FINAL_WANTED` in `mission.rs`. The mirror test below drives the
/// real beat and fails if the two drift.
fn heist_wanted(stage: Stage) -> Option<u32> {
    match stage {
        Stage::PoliceArrival => Some(4),
        _ => None,
    }
}

/// One mirror step: complete once the stage machine is past the objective,
/// fail with it when it failed.
fn mirror_stage(current: Stage, objective: Stage) -> Step {
    if current == Stage::Failed {
        return Step::fail("the heist stage machine failed");
    }
    if current > objective {
        Step::Complete
    } else {
        // Equal: still playing. Less: a checkpoint restart moved the mission
        // backwards, so wait for the stage to come around again.
        Step::Continue
    }
}

/// The objective line for `stage`, matching `Mission::objective_for`.
fn heist_objective_text(stage: Stage) -> &'static str {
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

/// The marker the HUD points at for `stage`, matching `objective_position` in
/// `app.rs` (the SUV is the shootout target).
fn heist_marker(stage: Stage) -> Option<Marker> {
    match stage {
        Stage::FollowTrevor | Stage::HostageControl => {
            Some(Marker::new("teller", MarkerKind::Objective))
        }
        Stage::PlantC4 | Stage::BlowVault | Stage::CollectCash => {
            Some(Marker::new("vault", MarkerKind::Objective))
        }
        Stage::StreetShootout => Some(Marker::new("suv", MarkerKind::Vehicle)),
        Stage::Getaway => Some(Marker::new("train_trigger", MarkerKind::Objective)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Content registry
// ---------------------------------------------------------------------------

/// Registers the authored content missions on `director`.
///
/// The app's director is the one inside [`Mission`]
/// ([`Mission::director_mut`]); calling this from the app loop is the
/// remaining wiring seam, owned outside this package.
pub fn register_content_into(director: &mut MissionDirector<Mission>) -> Result<(), DirectorError> {
    director.register(CHASE_MISSION_ID, chase_mission)?;
    director.register(STEALTH_MISSION_ID, stealth_mission)
}

/// A director with both content missions registered, in authoring order.
pub fn content_registry() -> MissionDirector<Mission> {
    let mut director = MissionDirector::new();
    register_content_into(&mut director).expect("the content mission ids are distinct");
    director
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::CameraRig;
    use crate::input::PlayerInput;
    use crate::level::Level;
    use crate::mission::Mission;
    use crate::smoke::SmokeReport;
    use crate::FIXED_DT;

    // -- Synthetic missions -------------------------------------------------

    /// Host state for the synthetic missions: records the hook calls so the
    /// runner's contract can be asserted without a game.
    #[derive(Default)]
    struct Toy {
        entered: Vec<&'static str>,
        exited: Vec<(&'static str, Outcome)>,
        /// Every hook call in order, as (hook, objective): pairing is asserted
        /// on one sequence rather than on two independent lists.
        calls: Vec<(&'static str, &'static str)>,
        ticks: u32,
    }

    /// One scripted objective: completes after `complete_after` ticks, reports
    /// `failures` failures first (one per attempt), and returns `exit` from its
    /// exit hook.
    struct Scripted {
        id: &'static str,
        complete_after: u32,
        failures: u32,
        exit: Step,
        ticks: u32,
    }

    impl Scripted {
        fn new(id: &'static str, complete_after: u32) -> Self {
            Self {
                id,
                complete_after,
                failures: 0,
                exit: Step::Continue,
                ticks: 0,
            }
        }

        fn failures(mut self, failures: u32) -> Self {
            self.failures = failures;
            self
        }

        fn on_exit(mut self, exit: Step) -> Self {
            self.exit = exit;
            self
        }
    }

    impl ObjectiveHooks<Toy> for Scripted {
        fn enter(&mut self, host: &mut Toy) -> Step {
            self.ticks = 0;
            host.entered.push(self.id);
            host.calls.push(("enter", self.id));
            Step::Continue
        }

        fn update(&mut self, host: &mut Toy, _dt: f32) -> Step {
            self.ticks += 1;
            host.ticks += 1;
            if self.failures > 0 {
                self.failures -= 1;
                return Step::fail(format!("{} broke", self.id));
            }
            if self.ticks >= self.complete_after {
                Step::Complete
            } else {
                Step::Continue
            }
        }

        fn exit(&mut self, host: &mut Toy, outcome: &Outcome) -> Step {
            host.exited.push((self.id, outcome.clone()));
            host.calls.push(("exit", self.id));
            self.exit.clone()
        }
    }

    fn completing_mission() -> MissionDef<Toy> {
        MissionDef::new(
            "synthetic",
            "Synthetic",
            vec![
                ObjectiveDef::with_hooks("a", Scripted::new("a", 2))
                    .text("first")
                    .checkpoint("A")
                    .reward(Reward::cash(100)),
                ObjectiveDef::with_hooks("b", Scripted::new("b", 1))
                    .text("second")
                    .reward(Reward::text("DONE")),
            ],
        )
        .reward(Reward::cash(7))
    }

    fn failing_mission(policy: FailurePolicy) -> MissionDef<Toy> {
        MissionDef::new(
            "failing",
            "Failing",
            vec![
                ObjectiveDef::with_hooks("a", Scripted::new("a", 1))
                    .checkpoint("START")
                    .reward(Reward::cash(5)),
                ObjectiveDef::with_hooks("b", Scripted::new("b", 1).failures(1)).failure(policy),
                ObjectiveDef::with_hooks("c", Scripted::new("c", 1)),
            ],
        )
    }

    /// Three objectives with distinct durations, so a seek can be observed
    /// before the sought objective completes.
    fn seeking_mission() -> MissionDef<Toy> {
        MissionDef::new(
            "seeking",
            "Seeking",
            vec![
                ObjectiveDef::with_hooks("a", Scripted::new("a", 2))
                    .checkpoint("A")
                    .reward(Reward::cash(10)),
                ObjectiveDef::with_hooks("b", Scripted::new("b", 5))
                    .checkpoint("B")
                    .reward(Reward::cash(20)),
                ObjectiveDef::with_hooks("c", Scripted::new("c", 1)),
            ],
        )
    }

    #[test]
    fn a_two_objective_mission_runs_to_completion() {
        let mut host = Toy::default();
        let mut run = MissionRun::start(completing_mission()).expect("the definition is valid");

        assert_eq!(run.update(&mut host, FIXED_DT), &Status::Running);
        assert_eq!(run.current_id(), Some("a"));
        assert_eq!(run.update(&mut host, FIXED_DT), &Status::Running);
        assert_eq!(run.current_id(), Some("b"), "a completed after two ticks");
        assert_eq!(run.banked_cash(), 100);

        assert_eq!(run.update(&mut host, FIXED_DT), &Status::Passed);
        assert_eq!(
            run.banked_cash(),
            107,
            "the mission reward is banked on passing"
        );
        assert_eq!(host.entered, ["a", "b"]);
        assert_eq!(
            host.exited,
            [("a", Outcome::Completed), ("b", Outcome::Completed)]
        );
        assert!(run.history().iter().any(|record| record == &Record::Passed));

        // A finished run is inert: no hook runs again.
        let ticks = host.ticks;
        assert_eq!(run.update(&mut host, FIXED_DT), &Status::Passed);
        assert_eq!(host.ticks, ticks);
        assert_eq!(host.entered.len(), 2);
    }

    #[test]
    fn an_attempt_runs_enter_then_exit_exactly_once() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "one",
            "One",
            vec![ObjectiveDef::with_hooks("a", Scripted::new("a", 1))],
        );
        let mut run = MissionRun::start(def).expect("valid");

        assert_eq!(run.update(&mut host, FIXED_DT), &Status::Passed);
        assert_eq!(host.calls, [("enter", "a"), ("exit", "a")]);

        // A finished run is inert: the attempt is not exited a second time.
        run.update(&mut host, FIXED_DT);
        assert_eq!(host.calls, [("enter", "a"), ("exit", "a")]);
    }

    #[test]
    fn a_two_objective_mission_runs_to_failure() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "failing",
            "Failing",
            vec![
                ObjectiveDef::with_hooks("a", Scripted::new("a", 1)),
                ObjectiveDef::with_hooks("b", Scripted::new("b", 1).failures(1)),
            ],
        );
        let mut run = MissionRun::start(def).expect("valid");

        run.update(&mut host, FIXED_DT); // a completes
        run.update(&mut host, FIXED_DT); // b enters and fails
        assert_eq!(run.status(), &Status::Failed("b broke".to_string()));
        assert_eq!(host.entered, ["a", "b"]);
        assert_eq!(
            host.exited,
            [
                ("a", Outcome::Completed),
                ("b", Outcome::Failed("b broke".to_string()))
            ],
            "the failed objective still exits exactly once"
        );
        assert!(run
            .history()
            .iter()
            .any(|record| matches!(record, Record::Failed { objective: "b", .. })));
    }

    #[test]
    fn a_retry_reruns_from_the_checkpoint_without_regranting_rewards() {
        let mut host = Toy::default();
        let mut run =
            MissionRun::start(failing_mission(FailurePolicy::RetryFromCheckpoint)).expect("valid");

        run.update(&mut host, FIXED_DT); // a completes
        run.update(&mut host, FIXED_DT); // b fails once, rewinds to a
        assert_eq!(run.status(), &Status::Running);
        assert_eq!(run.current_id(), Some("a"));
        assert_eq!(run.banked_cash(), 5);

        // Re-running a and b must not pay a's reward a second time.
        for _ in 0..4 {
            run.update(&mut host, FIXED_DT);
        }
        assert_eq!(run.status(), &Status::Passed);
        assert_eq!(run.banked_cash(), 5);
        assert_eq!(host.entered, ["a", "b", "a", "b", "c"]);
    }

    #[test]
    fn a_checkpoint_retry_pairs_enter_and_exit_per_attempt() {
        let mut host = Toy::default();
        let mut run =
            MissionRun::start(failing_mission(FailurePolicy::RetryFromCheckpoint)).expect("valid");
        for _ in 0..5 {
            run.update(&mut host, FIXED_DT);
        }

        assert_eq!(run.status(), &Status::Passed);
        assert_eq!(
            host.calls,
            [
                ("enter", "a"),
                ("exit", "a"),
                ("enter", "b"),
                ("exit", "b"),
                ("enter", "a"),
                ("exit", "a"),
                ("enter", "b"),
                ("exit", "b"),
                ("enter", "c"),
                ("exit", "c"),
            ],
            "every attempt enters once and exits once"
        );
        assert_eq!(
            host.exited,
            [
                ("a", Outcome::Completed),
                ("b", Outcome::Failed("b broke".to_string())),
                ("a", Outcome::Completed),
                ("b", Outcome::Completed),
                ("c", Outcome::Completed),
            ]
        );
    }

    #[test]
    fn ignoring_a_failure_continues_with_the_next_objective() {
        let mut host = Toy::default();
        let mut run = MissionRun::start(failing_mission(FailurePolicy::Ignore)).expect("valid");
        for _ in 0..3 {
            run.update(&mut host, FIXED_DT);
        }
        assert_eq!(run.status(), &Status::Passed);
        assert_eq!(host.entered, ["a", "b", "c"]);
    }

    #[test]
    fn an_empty_objective_list_is_rejected() {
        let def: MissionDef<Toy> = MissionDef::new("empty", "Empty", Vec::new());
        assert_eq!(def.validate(), Err(DefError::NoObjectives));
        assert!(matches!(
            MissionRun::start(def),
            Err(DefError::NoObjectives)
        ));
    }

    #[test]
    fn duplicate_objective_ids_are_rejected() {
        let def = MissionDef::new(
            "duplicate",
            "Duplicate",
            vec![
                ObjectiveDef::new("same", |_: &mut Toy, _| Step::Continue),
                ObjectiveDef::new("same", |_: &mut Toy, _| Step::Continue),
            ],
        );
        assert_eq!(def.validate(), Err(DefError::DuplicateObjective("same")));
    }

    #[test]
    fn a_non_positive_time_limit_is_rejected() {
        for limit in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let def = MissionDef::new(
                "limit",
                "Limit",
                vec![ObjectiveDef::new("a", |_: &mut Toy, _| Step::Continue)],
            )
            .time_limit(limit);
            assert_eq!(
                def.validate(),
                Err(DefError::InvalidTimeLimit),
                "limit {limit}"
            );
        }
    }

    #[test]
    fn a_wanted_level_above_the_maximum_is_rejected() {
        let max = crate::wanted::MAX_STARS;
        let def = MissionDef::new(
            "wanted",
            "Wanted",
            vec![ObjectiveDef::new("a", |_: &mut Toy, _| Step::Continue).wanted(max + 1)],
        );
        assert_eq!(def.validate(), Err(DefError::InvalidWanted(max + 1)));

        // The maximum itself is valid: the boundary is inclusive.
        let def = MissionDef::new(
            "wanted",
            "Wanted",
            vec![ObjectiveDef::new("a", |_: &mut Toy, _| Step::Continue).wanted(max)],
        );
        assert_eq!(def.validate(), Ok(()));
    }

    #[test]
    fn a_mission_definition_is_stored_in_a_registry_as_a_factory() {
        // A MissionDef owns stateful hooks and is not Clone (pinned by the
        // compile-fail doctest on MissionFactory), so a registry stores
        // factories and builds a fresh definition per run.
        let registry: Vec<(&str, MissionFactory<Toy>)> = vec![
            ("synthetic", Box::new(completing_mission)),
            (
                "ignoring",
                Box::new(|| failing_mission(FailurePolicy::Ignore)),
            ),
        ];

        // Every entry builds a valid definition.
        for (id, factory) in &registry {
            assert_eq!(factory().validate(), Ok(()), "registry entry {id}");
        }

        // Running one build does not move the next: no hook state is shared.
        let build = &registry[0].1;
        let mut host = Toy::default();
        let mut first = MissionRun::start(build()).expect("valid");
        for _ in 0..3 {
            first.update(&mut host, FIXED_DT);
        }
        assert_eq!(first.status(), &Status::Passed);

        let second = MissionRun::start(build()).expect("valid");
        assert_eq!(second.status(), &Status::Running);
        assert_eq!(second.current_id(), Some("a"));
    }

    #[test]
    fn an_objective_that_never_completes_stays_running_without_a_limit() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "stuck",
            "Stuck",
            vec![ObjectiveDef::with_hooks(
                "wait",
                Scripted::new("wait", u32::MAX),
            )],
        );
        let mut run = MissionRun::start(def).expect("valid");
        for _ in 0..10_000 {
            run.update(&mut host, FIXED_DT);
        }
        assert_eq!(run.status(), &Status::Running);
        assert_eq!(run.current_id(), Some("wait"));
        assert_eq!(host.ticks, 10_000, "the stuck objective kept ticking");
    }

    #[test]
    fn the_time_limit_contains_an_objective_that_never_completes() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "stuck",
            "Stuck",
            vec![ObjectiveDef::new("wait", |_: &mut Toy, _| Step::Continue)],
        )
        .time_limit(1.0);
        let mut run = MissionRun::start(def).expect("valid");
        let mut updates = 0;
        while run.is_running() && updates < 1_000 {
            run.update(&mut host, FIXED_DT);
            updates += 1;
        }
        assert!(
            (60..=62).contains(&updates),
            "failed after {updates} updates"
        );
        match run.status() {
            Status::Failed(reason) => {
                assert!(reason.contains("time limit"), "{reason}");
                assert!(reason.contains("wait"), "{reason}");
            }
            other => panic!("expected a time-limit failure, got {other:?}"),
        }
    }

    #[test]
    fn a_time_limit_before_enter_runs_no_exit_hook() {
        // The first update is already over budget, so the objective never
        // enters; its exit must not run either.
        let mut host = Toy::default();
        let def = MissionDef::new(
            "limit",
            "Limit",
            vec![ObjectiveDef::with_hooks(
                "wait",
                Scripted::new("wait", u32::MAX),
            )],
        )
        .time_limit(0.5);
        let mut run = MissionRun::start(def).expect("valid");

        assert!(matches!(run.update(&mut host, 1.0), Status::Failed(_)));
        assert!(
            host.calls.is_empty(),
            "exited without entering: {:?}",
            host.calls
        );
        assert_eq!(host.ticks, 0, "the objective never updated");
    }

    #[test]
    fn a_time_limit_right_after_a_transition_runs_no_exit_for_the_next_objective() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "limit",
            "Limit",
            vec![
                ObjectiveDef::with_hooks("a", Scripted::new("a", 1)),
                ObjectiveDef::with_hooks("b", Scripted::new("b", u32::MAX)),
            ],
        )
        .time_limit(1.0);
        let mut run = MissionRun::start(def).expect("valid");

        run.update(&mut host, 0.25); // a enters and completes
        assert_eq!(host.calls, [("enter", "a"), ("exit", "a")]);

        // b is current but was never entered when the budget expires.
        assert!(matches!(run.update(&mut host, 2.0), Status::Failed(_)));
        assert_eq!(host.calls, [("enter", "a"), ("exit", "a")]);
    }

    #[test]
    fn a_failing_exit_fails_the_mission_before_the_next_objective_enters() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "exit",
            "Exit",
            vec![
                ObjectiveDef::with_hooks(
                    "a",
                    Scripted::new("a", 1).on_exit(Step::fail("cleanup broke")),
                ),
                ObjectiveDef::with_hooks("b", Scripted::new("b", 1)),
            ],
        );
        let mut run = MissionRun::start(def).expect("valid");
        run.update(&mut host, FIXED_DT);
        assert_eq!(run.status(), &Status::Failed("cleanup broke".to_string()));
        assert_eq!(host.entered, ["a"]);
        assert_eq!(host.exited, [("a", Outcome::Completed)]);
    }

    #[test]
    fn a_second_failure_report_cannot_replace_the_first_reason() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "exit",
            "Exit",
            vec![ObjectiveDef::with_hooks(
                "a",
                Scripted::new("a", 1)
                    .failures(1)
                    .on_exit(Step::fail("cleanup broke")),
            )],
        );
        let mut run = MissionRun::start(def).expect("valid");
        run.update(&mut host, FIXED_DT);
        assert_eq!(run.status(), &Status::Failed("a broke".to_string()));
        // Both reports are recorded, but the attempt ended with the first one.
        let failures: Vec<&str> = run
            .history()
            .iter()
            .filter_map(|record| match record {
                Record::Failed { reason, .. } => Some(reason.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(failures, ["a broke", "cleanup broke"]);
    }

    #[test]
    fn non_finite_or_negative_time_counts_as_zero() {
        let mut host = Toy::default();
        let def = MissionDef::new(
            "dt",
            "Dt",
            vec![ObjectiveDef::new("wait", |_: &mut Toy, _| Step::Continue)],
        );
        let mut run = MissionRun::start(def).expect("valid");
        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            run.update(&mut host, dt);
        }
        assert_eq!(run.elapsed(), 0.0);
        run.update(&mut host, FIXED_DT);
        assert_eq!(run.elapsed(), FIXED_DT);
    }

    // -- Seeking a run position ---------------------------------------------

    #[test]
    fn seek_to_restores_a_position_without_replaying_hooks_or_time() {
        let mut host = Toy::default();
        let mut run = MissionRun::start(seeking_mission()).expect("valid");

        assert!(run.seek_to(1));
        assert!(run.seek_to(1), "seeking to the same position is idempotent");
        assert_eq!(run.current_id(), Some("b"));
        assert!(host.calls.is_empty(), "seek runs no hook: {:?}", host.calls);
        assert!(run.history().is_empty(), "seek records nothing");
        assert_eq!(run.elapsed(), 0.0, "seek takes no time");
        assert_eq!(run.checkpoint_index(), 0, "seek moves no checkpoint");

        // The next update enters exactly the sought objective: no earlier
        // objective is replayed to get there.
        assert_eq!(run.update(&mut host, FIXED_DT), &Status::Running);
        assert_eq!(host.calls, [("enter", "b")]);
        assert_eq!(run.current_id(), Some("b"), "b needs five ticks");
        assert_eq!(run.elapsed(), FIXED_DT, "time resumes, it does not restart");
        assert_eq!(
            run.checkpoint_index(),
            1,
            "entering b records its checkpoint label"
        );
    }

    #[test]
    fn a_backwards_seek_keeps_time_rewards_and_history() {
        let mut host = Toy::default();
        let mut run = MissionRun::start(seeking_mission()).expect("valid");

        // a completes after two ticks and banks its reward; b is current but
        // was never entered.
        run.update(&mut host, FIXED_DT);
        run.update(&mut host, FIXED_DT);
        assert_eq!(run.current_id(), Some("b"));
        assert_eq!(run.banked_cash(), 10);
        let elapsed = run.elapsed();
        let history = run.history().to_vec();

        assert!(
            run.seek_to(0),
            "a backwards seek between attempts is allowed"
        );
        assert_eq!(run.elapsed(), elapsed, "the clock is never rewound");
        assert_eq!(
            run.banked_cash(),
            10,
            "a granted reward is never taken back"
        );
        assert_eq!(
            run.history(),
            history.as_slice(),
            "the history is append-only"
        );

        // Re-running a cannot pay it twice.
        run.update(&mut host, FIXED_DT);
        run.update(&mut host, FIXED_DT);
        assert_eq!(run.current_id(), Some("b"));
        assert_eq!(run.banked_cash(), 10, "a's reward was granted twice");
        assert_eq!(
            run.history()
                .iter()
                .filter(|record| matches!(record, Record::Reward { objective: "a", .. }))
                .count(),
            1,
            "a's reward was recorded twice"
        );

        for _ in 0..6 {
            run.update(&mut host, FIXED_DT);
        }
        assert_eq!(run.status(), &Status::Passed);
        assert_eq!(run.banked_cash(), 30, "both rewards, exactly once each");
    }

    #[test]
    fn seek_to_refuses_out_of_range_open_attempt_and_finished_runs() {
        let mut host = Toy::default();
        let mut run = MissionRun::start(seeking_mission()).expect("valid");

        // Out of range: nothing is clamped.
        assert!(!run.seek_to(3));
        assert!(!run.seek_to(usize::MAX));
        assert_eq!(run.current_id(), Some("a"));

        // While an attempt is open: abandoning it would skip its exit hook.
        run.update(&mut host, FIXED_DT);
        assert_eq!(host.calls, [("enter", "a")]);
        assert!(!run.seek_to(2));
        assert_eq!(run.current_id(), Some("a"));

        // A finished run is terminal: it moves through retry_from_checkpoint.
        while run.is_running() {
            run.update(&mut host, FIXED_DT);
        }
        assert_eq!(run.status(), &Status::Passed);
        assert!(!run.seek_to(0));
    }

    #[test]
    fn a_failed_run_seeks_only_after_its_checkpoint_retry() {
        let mut host = Toy::default();
        let mut run =
            MissionRun::start(failing_mission(FailurePolicy::FailMission)).expect("valid");
        run.update(&mut host, FIXED_DT); // a completes
        run.update(&mut host, FIXED_DT); // b fails
        assert!(matches!(run.status(), Status::Failed(_)));
        assert!(!run.seek_to(0), "a failed run is not repositioned directly");
        assert!(run.retry_from_checkpoint());
        assert!(run.seek_to(2), "after the retry the run is running again");
        assert_eq!(run.current_id(), Some("c"));
    }

    // -- The heist definition ----------------------------------------------

    #[test]
    fn the_heist_definition_matches_the_hard_coded_stage_machine() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let def = heist();

        assert_eq!(def.validate(), Ok(()));
        let expected: Vec<&str> = SmokeReport::EXPECTED[..HEIST_STAGES.len()]
            .iter()
            .map(|stage| stage.name())
            .collect();
        let actual: Vec<&str> = def
            .objectives
            .iter()
            .map(|objective| objective.id)
            .collect();
        assert_eq!(
            actual, expected,
            "the definition must mirror the canonical stage order"
        );

        // Every declared marker must resolve in the level the mission runs on.
        for objective in &def.objectives {
            if let Some(marker) = objective.marker {
                assert!(
                    level.marker(marker.name).is_some(),
                    "marker '{}' does not exist in the level",
                    marker.name
                );
            }
        }

        // The text and checkpoint label are the mission's own, for every stage
        // including the terminal ones (duplicated data must not drift).
        for stage in HEIST_STAGES
            .into_iter()
            .chain([Stage::Passed, Stage::Failed])
        {
            let mut checkpoint = mission.checkpoint.clone().expect("a checkpoint exists");
            checkpoint.stage = stage;
            mission.checkpoint = Some(checkpoint);
            let _ = mission.restart_from_checkpoint(&mut level);
            assert_eq!(mission.stage, stage);
            assert_eq!(
                heist_objective_text(stage),
                mission.objective,
                "objective text drifted from mission.rs at {stage:?}"
            );
            if stage.is_playing() {
                let objective = def.objective(stage.name()).expect("every stage is defined");
                assert_eq!(
                    objective.checkpoint,
                    Some(mission.last_checkpoint_name),
                    "checkpoint label drifted at {stage:?}"
                );
            }
        }
    }

    #[test]
    fn the_heist_definition_tracks_a_full_run_to_a_pass() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut run = MissionRun::start(heist()).expect("the heist definition is valid");
        let mut host = mission.stage;

        // The cold open is the first objective and is active while the mission
        // is there.
        assert_eq!(run.update(&mut host, FIXED_DT), &Status::Running);
        assert_eq!(run.current_id(), Some(Stage::ColdOpen.name()));

        // Walk the real stage machine forward through its public checkpoint
        // path; the mirror advances one objective per transition.
        for stage in &SmokeReport::EXPECTED[1..HEIST_STAGES.len()] {
            let mut checkpoint = mission.checkpoint.clone().expect("a checkpoint exists");
            checkpoint.stage = *stage;
            mission.checkpoint = Some(checkpoint);
            let _ = mission.restart_from_checkpoint(&mut level);
            host = mission.stage;
            for _ in 0..4 {
                run.update(&mut host, FIXED_DT);
            }
            assert_eq!(
                run.current_id(),
                Some(stage.name()),
                "the mirror stopped before {stage:?}"
            );
        }

        // The finale: the stage machine reaches Passed and the mirror passes.
        let mut checkpoint = mission.checkpoint.clone().expect("a checkpoint exists");
        checkpoint.stage = Stage::Passed;
        mission.checkpoint = Some(checkpoint);
        let _ = mission.restart_from_checkpoint(&mut level);
        host = mission.stage;
        for _ in 0..4 {
            run.update(&mut host, FIXED_DT);
        }
        assert_eq!(run.status(), &Status::Passed);
        assert!(
            run.history()
                .iter()
                .any(|record| matches!(record, Record::MissionReward(_))),
            "the pass banner is the mission reward"
        );
    }

    #[test]
    fn the_heist_definition_reports_a_failed_run_and_retries_from_its_checkpoint() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut run = MissionRun::start(heist()).expect("the heist definition is valid");
        let mut host = mission.stage;
        run.update(&mut host, FIXED_DT);

        // Die in the cold open: the stage machine fails and the mirror follows.
        mission.player.alive = false;
        mission.player.health = 0.0;
        let mut camera = CameraRig::new();
        let mut events = Vec::new();
        mission.update(
            FIXED_DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert_eq!(mission.stage, Stage::Failed);
        host = mission.stage;
        run.update(&mut host, FIXED_DT);
        assert!(matches!(run.status(), Status::Failed(_)));

        // The player chooses the fail screen's retry: back to the checkpoint.
        assert!(run.retry_from_checkpoint());
        assert_eq!(run.status(), &Status::Running);
        assert_eq!(run.current_id(), Some(Stage::ColdOpen.name()));

        // And a retry of a passed run is refused.
        let mut def_run = MissionRun::start(MissionDef::new(
            "one",
            "One",
            vec![ObjectiveDef::new("only", |_: &mut Toy, _| Step::Complete)],
        ))
        .expect("valid");
        let mut toy = Toy::default();
        def_run.update(&mut toy, FIXED_DT);
        assert_eq!(def_run.status(), &Status::Passed);
        assert!(!def_run.retry_from_checkpoint());
    }

    #[test]
    fn the_heist_objective_metadata_matches_the_police_beat() {
        let def = heist();

        // Only the police arrival owns script metadata.
        let police = def.objective(Stage::PoliceArrival.name()).expect("defined");
        assert_eq!(police.beat, Some("ProloguePoliceArrival"));
        assert_eq!(police.wanted, Some(4));
        for objective in &def.objectives {
            if objective.id != Stage::PoliceArrival.name() {
                assert_eq!(objective.beat, None, "{} declares a beat", objective.id);
                assert_eq!(objective.wanted, None, "{} declares wanted", objective.id);
            }
        }

        // The declared level is what the real beat leaves behind: restore at
        // the police arrival and run the OWSC beat to its end.
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        let mut checkpoint = mission.checkpoint.clone().expect("a checkpoint exists");
        checkpoint.stage = Stage::PoliceArrival;
        mission.checkpoint = Some(checkpoint);
        let _ = mission.restart_from_checkpoint(&mut level);
        assert_eq!(mission.stage, Stage::PoliceArrival);

        let mut events = Vec::new();
        let mut ticks = 0;
        while mission.last_beat_end.is_none() && ticks < 10_000 {
            mission.tick_script(FIXED_DT, &mut events);
            ticks += 1;
        }
        assert_eq!(
            mission.last_beat_end,
            Some(crate::mission::BeatEnd::Completed),
            "the police beat did not run to completion"
        );
        assert_eq!(
            mission.wanted.level(),
            police.wanted.expect("declared"),
            "the objective's declared wanted level drifted from the beat"
        );
    }

    // -- The content registry ----------------------------------------------

    #[test]
    fn the_content_registry_exposes_both_missions_by_id() {
        let registry = content_registry();
        assert_eq!(
            registry.mission_ids().collect::<Vec<_>>(),
            [CHASE_MISSION_ID, STEALTH_MISSION_ID]
        );
        assert!(registry.has_mission(CHASE_MISSION_ID));
        assert!(registry.has_mission(STEALTH_MISSION_ID));
        assert!(!registry.has_mission("not-a-mission"));

        // Both definitions are valid exactly as registered.
        assert_eq!(chase_mission().validate(), Ok(()));
        assert_eq!(stealth_mission().validate(), Ok(()));

        // A second registration of the same id is refused.
        let mut registry = content_registry();
        assert_eq!(
            registry.register(CHASE_MISSION_ID, chase_mission),
            Err(DirectorError::DuplicateMission(CHASE_MISSION_ID))
        );

        // Starting by id switches the active mission; an unknown id is
        // reported and changes nothing.
        registry.start(STEALTH_MISSION_ID).expect("registered");
        assert_eq!(registry.active_id(), Some(STEALTH_MISSION_ID));
        assert_eq!(
            registry.start("not-a-mission"),
            Err(DirectorError::UnknownMission("not-a-mission".to_string()))
        );
        assert_eq!(registry.active_id(), Some(STEALTH_MISSION_ID));
    }

    #[test]
    fn the_content_registry_runs_on_the_live_director() {
        let mut level = Level::procedural();
        let mut mission = Mission::new(&level);
        register_content_into(mission.director_mut()).expect("ids are distinct");
        mission
            .start_mission(CHASE_MISSION_ID)
            .expect("the chase starts");
        assert_eq!(mission.director().active_id(), Some(CHASE_MISSION_ID));

        // One frame on the real update path enters the first objective.
        let mut camera = CameraRig::new();
        let mut events = Vec::new();
        mission.update(
            FIXED_DT,
            &PlayerInput::default(),
            &mut level,
            &mut camera,
            &mut events,
        );
        assert_eq!(mission.director().current_id(), Some("take-the-wheel"));
        assert_eq!(mission.objective, "Get in the getaway SUV");
    }
}
