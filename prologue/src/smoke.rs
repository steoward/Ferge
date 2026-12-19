//! Headless-ish verification harness used by CI and `--smoke`.
//!
//! The run drives the mission with a navigator that reads the live mission
//! state (stage, player position, objective markers, live cops) and steers
//! toward whatever the current objective asks for. Driving the game through its
//! own objective state rather than a fixed frame script means a passing run is
//! real evidence that the mission is completable, and the harness keeps working
//! when the level geometry is retuned.

use std::time::Instant;

use ow_math::{Vec2, Vec3};
use ow_world::navigation::NavBakeConfig;

use crate::activities::SideActivities;
use crate::ambient::{
    AmbientConfig, AmbientLife, DEFAULT_MAX_PEDESTRIANS, DEFAULT_MAX_VEHICLES,
};
use crate::camera::{wrap_angle, CameraRig};
use crate::collision::dist_xz;
use crate::free_roam::{
    DriveControls, FreeRoam, FreeRoamConfig, MissionMarker, Refusal, WorldMode,
};
use crate::geom::MeshBuf;
use crate::input::PlayerInput;
use crate::interiors::{Interior, InteriorDoor, InteriorSession, InteriorSet};
use crate::level::{
    BoxCollider, ColliderTag, District, Level, Portal, Sector, CASH_PILES, CASH_REQUIRED,
    CASH_TOTAL, SUV_SPAWN, TRAIN_TRIGGER, VAULT_DOOR_Z,
};
use crate::mission::{Mission, MissionDirector, Stage};
use crate::missions::{content_registry, STEALTH_MISSION_ID};
use crate::navigator::Navigator as PathNavigator;
use crate::wanted::{Crime, MAX_STARS};
use crate::weapons::has_los;

/// Result of a scripted run.
#[derive(Debug, Default)]
pub struct SmokeReport {
    /// Simulated frames: `1..=u64::MAX` for a report that can pass.
    pub frames: u64,
    /// Wall-clock seconds: `0.0..=f64::MAX` (see [`WALL_SECONDS_BOUNDS`]).
    pub wall_seconds: f64,
    pub final_stage: Option<Stage>,
    pub stages: Vec<Stage>,
    /// Collected cash: `0..=CASH_TOTAL`, and at least `CASH_REQUIRED` to pass.
    pub cash: u32,
    /// Dead cops: capped by the level's `CopSpawn` markers, so there is no
    /// static upper bound the report could check on its own.
    pub cops_killed: u32,
    /// Live ambient pedestrians on the last frame: `0..=DEFAULT_MAX_PEDESTRIANS`
    /// (see [`PEDESTRIAN_BOUNDS`]).
    pub pedestrians: u32,
    /// Live ambient vehicles on the last frame: `0..=DEFAULT_MAX_VEHICLES`
    /// (see [`VEHICLE_BOUNDS`]).
    pub vehicles: u32,
    /// Hit ratio: `0.0..=1.0` (see [`ACCURACY_BOUNDS`]).
    pub accuracy: f32,
    /// Simulated seconds: `0.0..=f32::MAX` (see [`ELAPSED_BOUNDS`]).
    pub elapsed: f32,
    /// Highest wanted level the free-roam phase reached: `0..=MAX_STARS`
    /// (see [`WANTED_PEAK_BOUNDS`]). Zero when the phase never ran or the
    /// world it hosted had no wanted system.
    pub wanted_peak: u32,
    /// Activities started from the free-roam world: `0..=1` per phase (see
    /// [`ACTIVITIES_BOUNDS`]). Zero when the phase never ran or no activity
    /// was registered.
    pub activities_started: u32,
    /// Interiors entered through a portal: `0..=1` per phase (see
    /// [`INTERIORS_BOUNDS`]). Zero when the phase never ran or the hosted
    /// interior set was empty.
    pub interiors_entered: u32,
    /// Highest world mode the free-roam phase reached, `None` when it never
    /// ran. `Mission` outranks `FreeRoam`, so a full phase reports `Mission`
    /// (it starts a mission from a marker) even though it returns to free
    /// roam afterwards. See [`WORLD_MODE_BOUNDS`].
    pub world_mode: Option<WorldMode>,
    pub screenshot: Option<String>,
    pub errors: Vec<String>,
}

/// Inclusive bounds for one [`SmokeReport`] statistic.
///
/// The bounds are the domain of the field's producer, not round numbers: each
/// constant below cites where its value comes from.
#[derive(Clone, Copy, Debug)]
struct StatBounds {
    /// Field name, used verbatim in the validation error.
    name: &'static str,
    /// Smallest value the producer can emit.
    min: f64,
    /// Largest value the producer can emit.
    max: f64,
}

impl StatBounds {
    const fn new(name: &'static str, min: f64, max: f64) -> Self {
        Self { name, min, max }
    }

    /// Pushes a named error when `value` is non-finite or outside the bounds.
    fn check(self, value: f64, errs: &mut Vec<String>) {
        if !value.is_finite() {
            errs.push(format!("non-finite statistic {}={value}", self.name));
        } else if !(self.min..=self.max).contains(&value) {
            errs.push(format!(
                "out-of-range statistic {}={value} (documented range [{}, {}])",
                self.name, self.min, self.max
            ));
        }
    }
}

/// `wall_seconds` is `Instant::elapsed().as_secs_f64()`: a monotonic-clock
/// duration, so it is never negative, and an f64 is its full domain.
const WALL_SECONDS_BOUNDS: StatBounds = StatBounds::new("wall_seconds", 0.0, f64::MAX);

/// `elapsed` is `Mission::total_time`, the sum of `FIXED_DT * time_scale`
/// over the simulated frames. The engine's `time_scale` never exceeds 1.0
/// (1.0 normally, 0.35 in the train slow-motion), so the sum cannot be
/// negative; f32 is the field's type.
const ELAPSED_BOUNDS: StatBounds = StatBounds::new("elapsed", 0.0, f32::MAX as f64);

/// `accuracy` is `Mission::accuracy()`: `shots_hit / shots_fired`. A hit is
/// only recorded for a shot that was actually fired, so the ratio cannot
/// leave `0.0..=1.0` (it is 0.0 before the first shot).
const ACCURACY_BOUNDS: StatBounds = StatBounds::new("accuracy", 0.0, 1.0);

/// `pedestrians` is `AmbientLife::pedestrian_count()` after the frame's step.
/// The population evicts the farthest pedestrian whenever the live count is
/// above `AmbientConfig::max_pedestrians`, and the smoke harness runs the
/// default config ([`DEFAULT_MAX_PEDESTRIANS`]), so a larger count means the
/// cap stopped being enforced (a runaway spawn is a real failure).
const PEDESTRIAN_BOUNDS: StatBounds =
    StatBounds::new("pedestrians", 0.0, DEFAULT_MAX_PEDESTRIANS as f64);

/// `vehicles` is `AmbientLife::vehicle_count()`, bounded by
/// `AmbientConfig::max_vehicles` ([`DEFAULT_MAX_VEHICLES`]) for the same
/// reason as [`PEDESTRIAN_BOUNDS`].
const VEHICLE_BOUNDS: StatBounds = StatBounds::new("vehicles", 0.0, DEFAULT_MAX_VEHICLES as f64);

/// Most activities one free-roam phase starts: it starts one and abandons it
/// before the mission marker ([`FreeRoamDrill`]).
const MAX_ACTIVITIES_STARTED: u32 = 1;

/// Most interiors one free-roam phase enters: its fixture owns one interior
/// ([`InteriorDrill`]).
const MAX_INTERIORS_ENTERED: u32 = 1;

/// `wanted_peak` is the highest `Wanted::level()` the free-roam phase saw.
/// Levels are whole stars capped at [`MAX_STARS`]; `0` is the calm state a
/// phase that never reported a crime (or ran without a wanted system) keeps.
const WANTED_PEAK_BOUNDS: StatBounds = StatBounds::new("wanted_peak", 0.0, MAX_STARS as f64);

/// `activities_started` counts successful world activity starts; the phase
/// starts at most one ([`MAX_ACTIVITIES_STARTED`]).
const ACTIVITIES_BOUNDS: StatBounds =
    StatBounds::new("activities_started", 0.0, MAX_ACTIVITIES_STARTED as f64);

/// `interiors_entered` counts portal crossings into an interior; the phase's
/// fixture declares one ([`MAX_INTERIORS_ENTERED`]).
const INTERIORS_BOUNDS: StatBounds =
    StatBounds::new("interiors_entered", 0.0, MAX_INTERIORS_ENTERED as f64);

/// `world_mode` is encoded by [`world_mode_code`]: `0` when the phase never
/// ran, `1` for free roam and `2` for a mission started from a marker.
const WORLD_MODE_BOUNDS: StatBounds = StatBounds::new("world_mode", 0.0, 2.0);

/// Numeric code of a reported world mode, the value [`WORLD_MODE_BOUNDS`]
/// checks: `0` = never ran, `1` = free roam, `2` = mission.
///
/// The match is exhaustive on purpose: a new [`WorldMode`] variant must be
/// given a code here (and a bound) instead of silently passing as one of the
/// existing ones.
fn world_mode_code(mode: Option<WorldMode>) -> f64 {
    match mode {
        None => 0.0,
        Some(WorldMode::FreeRoam) => 1.0,
        Some(WorldMode::Mission) => 2.0,
    }
}

impl SmokeReport {
    /// Stage order the mission must produce for a successful run.
    pub const EXPECTED: [Stage; 11] = [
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
    ];

    /// Checks the invariants a passing smoke run must satisfy.
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        // A pass can only be earned by simulating the mission; a report with no
        // frames is inconsistent even if its stage fields look complete.
        if self.frames == 0 {
            errs.push("smoke run recorded no simulated frames".to_string());
        }
        // Statistics feed `summary()` and CI logs; NaN/inf or an impossible
        // magnitude there would hide a broken run behind a PASS, so each one
        // is checked against the documented range of its producer.
        for (bounds, value) in [
            (WALL_SECONDS_BOUNDS, self.wall_seconds),
            (ELAPSED_BOUNDS, f64::from(self.elapsed)),
            (ACCURACY_BOUNDS, f64::from(self.accuracy)),
            (PEDESTRIAN_BOUNDS, f64::from(self.pedestrians)),
            (VEHICLE_BOUNDS, f64::from(self.vehicles)),
            (WORLD_MODE_BOUNDS, world_mode_code(self.world_mode)),
        ] {
            bounds.check(value, &mut errs);
        }
        // The three world counters are one measurement: they are only
        // meaningful when the free-roam phase ran, and the phase leaves them
        // at their documented zeros when it did not. So `world_mode` decides
        // which rule applies, and it is the same rule for both cases:
        // - the phase ran (`Some`): every counter is a real measurement and
        //   must lie inside its documented bounds;
        // - the phase never ran (`None`, e.g. a run whose heist never passed,
        //   or one that deliberately disabled the leg): every counter must be
        //   the documented zero.
        // Checking the bounds unconditionally would accept a report claiming
        // counters the phase never produced; requiring the phase would reject
        // a deliberately disabled run.
        match self.world_mode {
            Some(_) => {
                for (bounds, value) in [
                    (WANTED_PEAK_BOUNDS, f64::from(self.wanted_peak)),
                    (ACTIVITIES_BOUNDS, f64::from(self.activities_started)),
                    (INTERIORS_BOUNDS, f64::from(self.interiors_entered)),
                ] {
                    bounds.check(value, &mut errs);
                }
            }
            None => {
                for (name, value) in [
                    ("wanted_peak", self.wanted_peak),
                    ("activities_started", self.activities_started),
                    ("interiors_entered", self.interiors_entered),
                ] {
                    if value != 0 {
                        errs.push(format!(
                            "free-roam counter {name}={value} but the phase never ran (world_mode is None)"
                        ));
                    }
                }
            }
        }
        // Cash only grows from the three `CASH_PILES` in `update_collect_cash`,
        // each collected once, so no smoke run can report more than their sum.
        if self.cash > CASH_TOTAL {
            errs.push(format!(
                "cash ${} exceeds the ${CASH_TOTAL} in the level",
                self.cash
            ));
        }
        if self.final_stage != Some(Stage::Passed) {
            errs.push(format!(
                "mission did not pass (final stage: {:?}) after {} frames",
                self.final_stage, self.frames
            ));
        }
        // Every expected stage must appear, in order (extras such as Failed are
        // allowed to be absent but a reordering is a bug).
        let mut cursor = 0usize;
        for s in &self.stages {
            if cursor < Self::EXPECTED.len() && *s == Self::EXPECTED[cursor] {
                cursor += 1;
            }
        }
        if cursor < Self::EXPECTED.len() {
            errs.push(format!(
                "stage sequence incomplete: reached {} of {} (missing from {:?})",
                cursor,
                Self::EXPECTED.len(),
                Self::EXPECTED.get(cursor)
            ));
        }
        if self.final_stage == Some(Stage::Passed) && self.cash < CASH_REQUIRED {
            errs.push(format!(
                "collected ${} but the mission needs ${}",
                self.cash, CASH_REQUIRED
            ));
        }
        errs
    }

    pub fn summary(&self) -> String {
        format!(
            "frames={} wall={:.2}s sim={:.1}s stage={:?} cash=${} kills={} acc={:.0}% peds={} vehicles={} world={:?} wanted_peak={} activities={} interiors={}",
            self.frames,
            self.wall_seconds,
            self.elapsed,
            self.final_stage,
            self.cash,
            self.cops_killed,
            self.accuracy * 100.0,
            self.pedestrians,
            self.vehicles,
            self.world_mode,
            self.wanted_peak,
            self.activities_started,
            self.interiors_entered
        )
    }
}

/// Frame budget for a full run. The mission itself takes roughly 90 simulated
/// seconds when played at speed; the run stops early once the heist passes and
/// its free-roam phase has played.
pub const DEFAULT_SMOKE_FRAMES: u64 = 9000;

const STEP: f32 = crate::FIXED_DT;
/// Max camera yaw correction per frame (~7 rad/s).
const MAX_TURN: f32 = 0.12;
/// Height on a cop capsule the navigator shoots at (upper chest / head).
const AIM_HEIGHT: f32 = 1.60;
/// How close counts as "arrived" at a route waypoint.
const WAYPOINT_EPS: f32 = 0.9;

// ---------------------------------------------------------------------------
// Navigator
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Interact,
    Enter,
    Reload,
}

/// State-driven pilot for the smoke run.
pub struct Navigator {
    frame: u64,
    stage: Option<Stage>,
    waypoints: Vec<Vec3>,
    wp: usize,
    press_cool: u32,
    stuck: f32,
    last_pos: Vec3,
    detour: f32,
    detour_sign: f32,
    retried: bool,
    last_kills: u32,
    /// Seconds since the last cop died, used to give up on a cornered straggler.
    stall: f32,
}

impl Navigator {
    pub fn new(spawn: Vec3) -> Self {
        Self {
            frame: 0,
            stage: None,
            waypoints: Vec::new(),
            wp: 0,
            press_cool: 0,
            stuck: 0.0,
            last_pos: spawn,
            detour: 0.0,
            detour_sign: 1.0,
            retried: false,
            last_kills: 0,
            stall: 0.0,
        }
    }

    pub fn sample(&mut self, mission: &Mission, level: &Level, camera: &CameraRig) -> PlayerInput {
        self.frame += 1;
        if self.press_cool > 0 {
            self.press_cool -= 1;
        }
        if self.detour > 0.0 {
            self.detour = (self.detour - STEP).max(0.0);
        }
        if mission.cops_killed > self.last_kills {
            self.last_kills = mission.cops_killed;
            self.stall = 0.0;
        } else {
            self.stall += STEP;
        }
        if self.stage != Some(mission.stage) {
            self.stage = Some(mission.stage);
            self.begin_stage(mission);
        }

        match mission.stage {
            Stage::ColdOpen => {
                // Let the establishing shot breathe, then skip the cinematic.
                let mut out = PlayerInput::default();
                if mission.stage_time > 1.2 {
                    self.press(&mut out, Press::Enter);
                }
                out
            }

            Stage::FollowTrevor => {
                let p = mission.player.position();
                let goal = Vec3::new(0.0, 0.0, 12.0);
                if dist_xz(p, goal) < 0.7 {
                    PlayerInput::default()
                } else {
                    self.walk_to(p, goal, camera.yaw, true)
                }
            }

            Stage::HostageControl => {
                // Eyes on the hostages behind the counter while the timer runs.
                let eye = mission.player.eye();
                self.aim_at(eye, Vec3::new(0.0, 1.35, 18.6), camera)
            }

            Stage::PlantC4 => {
                let p = mission.player.position();
                let vault = Vec3::new(0.0, 0.0, VAULT_DOOR_Z - 2.2);
                if dist_xz(p, vault) <= 3.2 {
                    let mut out = PlayerInput::default();
                    self.press(&mut out, Press::Interact);
                    out
                } else {
                    self.follow_route(p, camera.yaw, true)
                }
            }

            Stage::BlowVault => {
                let p = mission.player.position();
                let door = Vec3::new(0.0, 0.0, VAULT_DOOR_Z);
                if dist_xz(p, door) > 5.4 {
                    let mut out = PlayerInput::default();
                    self.press(&mut out, Press::Enter);
                    out
                } else {
                    self.walk_to(p, Vec3::new(0.0, 0.0, 27.0), camera.yaw, true)
                }
            }

            Stage::CollectCash => {
                let p = mission.player.position();
                self.follow_route(p, camera.yaw, true)
            }

            Stage::PoliceArrival => PlayerInput::default(),

            Stage::StreetShootout => self.shootout(mission, level, camera),

            Stage::Getaway | Stage::TrainCrossing => {
                if mission.in_vehicle {
                    drive(mission, level)
                } else {
                    let p = mission.player.position();
                    let suv = mission.car.pos();
                    if dist_xz(p, suv) <= 3.4 {
                        let mut out = PlayerInput::default();
                        self.press(&mut out, Press::Interact);
                        out
                    } else {
                        self.walk_to(p, suv, camera.yaw, true)
                    }
                }
            }

            Stage::Passed => PlayerInput::default(),

            Stage::Failed => {
                // Exercise the checkpoint retry path once, then keep going.
                let mut out = PlayerInput::default();
                if !self.retried {
                    self.retried = true;
                    self.press(&mut out, Press::Reload);
                }
                out
            }
        }
    }

    fn begin_stage(&mut self, mission: &Mission) {
        self.wp = 0;
        self.stuck = 0.0;
        self.detour = 0.0;
        self.last_pos = mission.player.position();
        self.waypoints.clear();
        let v = |x: f32, z: f32| Vec3::new(x, 0.0, z);
        match mission.stage {
            // Round the counter through the walk-through gap on the right.
            Stage::PlantC4 => {
                self.waypoints = vec![v(6.4, 14.5), v(6.4, 21.0), v(3.0, 29.0), v(0.0, 32.5)];
            }
            Stage::CollectCash => {
                self.waypoints = CASH_PILES.iter().map(|(p, _)| *p).collect();
            }
            // Out of the vault, back down the hall, through the entrance, then
            // down the right-hand lane to the truck — the middle of the street
            // is closed off by the police barricades.
            Stage::StreetShootout => {
                self.waypoints = vec![
                    v(0.0, 39.0),
                    v(0.0, 32.5),
                    v(6.4, 22.0),
                    v(6.4, 13.0),
                    v(0.0, 6.0),
                    v(0.0, -3.0),
                    v(7.0, -12.0),
                    v(7.0, -36.0),
                    v(0.0, -44.0),
                ];
            }
            _ => {}
        }
    }

    fn press(&mut self, out: &mut PlayerInput, p: Press) {
        if self.press_cool > 0 {
            return;
        }
        self.press_cool = 20;
        match p {
            Press::Interact => out.interact = true,
            Press::Enter => out.enter_exit = true,
            Press::Reload => out.reload = true,
        }
    }

    /// Walks toward a world-space point by steering the camera, then holding
    /// forward. Includes a stuck detector that sidesteps for a moment.
    fn walk_to(&mut self, from: Vec3, to: Vec3, camera_yaw: f32, sprint_ok: bool) -> PlayerInput {
        let mut out = PlayerInput::default();
        let dx = to.x - from.x;
        let dz = to.z - from.z;

        let mut desired = if dx * dx + dz * dz < 1e-6 {
            camera_yaw
        } else {
            dx.atan2(dz)
        };
        if self.detour > 0.0 {
            desired = wrap_angle(desired + self.detour_sign * 1.1);
        }
        let err = wrap_angle(desired - camera_yaw);
        out.look_yaw = err.clamp(-MAX_TURN, MAX_TURN);

        let facing = err.abs();
        out.forward = if facing < 1.15 { 1.0 } else { 0.0 };
        out.sprint = sprint_ok && facing < 0.7 && self.detour <= 0.0;

        if out.forward > 0.0 {
            let moved = dist_xz(from, self.last_pos);
            if moved < 0.004 {
                self.stuck += STEP;
            } else {
                self.stuck = 0.0;
            }
            self.last_pos = from;
            if self.stuck > 0.9 {
                self.stuck = 0.0;
                self.detour = 0.9;
                self.detour_sign = -self.detour_sign;
            }
        } else {
            self.last_pos = from;
            self.stuck = 0.0;
        }
        out
    }

    /// Advances through the stage route, then walks to the next waypoint.
    fn follow_route(&mut self, from: Vec3, camera_yaw: f32, sprint: bool) -> PlayerInput {
        while self.wp < self.waypoints.len() && dist_xz(from, self.waypoints[self.wp]) < WAYPOINT_EPS
        {
            self.wp += 1;
        }
        // Do not touch `last_pos`/`stuck` here: `walk_to` needs the previous
        // frame's position to notice that it is grinding against geometry.
        match self.waypoints.get(self.wp).copied() {
            Some(target) => self.walk_to(from, target, camera_yaw, sprint),
            None => PlayerInput::default(),
        }
    }

    fn aim_at(&self, eye: Vec3, target: Vec3, camera: &CameraRig) -> PlayerInput {
        let d = target - eye;
        let horiz = (d.x * d.x + d.z * d.z).sqrt().max(0.05);
        PlayerInput {
            aim: true,
            look_yaw: wrap_angle(d.x.atan2(d.z) - camera.yaw),
            look_pitch: d.y.atan2(horiz) - camera.pitch,
            ..PlayerInput::default()
        }
    }

    fn shootout(&mut self, mission: &Mission, level: &Level, camera: &CameraRig) -> PlayerInput {
        let p = mission.player.position();
        // Keep fighting until the street is clear; leaving survivors behind the
        // player's back would let them shoot him on the way to the truck. The
        // stall timer is the escape hatch if a straggler is unreachable.
        let cleared = mission.cops_remaining() == 0
            || (mission.cops_killed >= mission.cops_required && self.stall > 20.0);

        if !cleared {
            if p.z > -1.0 {
                // Still inside the bank: no line on the street yet.
                return self.follow_route(p, camera.yaw, true);
            }

            let eye = mission.player.eye();
            let mut best: Option<(Vec3, f32)> = None;
            for c in &mission.cops {
                if !c.is_alive() {
                    continue;
                }
                let head = c.actor.feet + Vec3::new(0.0, AIM_HEIGHT, 0.0);
                if !has_los(level, eye, head) {
                    continue;
                }
                let d = dist_xz(p, c.actor.feet);
                if d > 34.0 {
                    continue;
                }
                if best.is_none_or(|b| d < b.1) {
                    best = Some((head, d));
                }
            }

            if let Some((head, _)) = best {
                let mut out = self.aim_at(eye, head, camera);
                out.shoot = true;
                return out;
            }

            // Nobody visible: close the distance to the nearest survivor.
            let mut nearest: Option<Vec3> = None;
            let mut best_d = f32::MAX;
            for c in &mission.cops {
                if !c.is_alive() {
                    continue;
                }
                let d = dist_xz(p, c.actor.feet);
                if d < best_d {
                    best_d = d;
                    nearest = Some(c.actor.feet);
                }
            }
            if let Some(t) = nearest {
                return self.walk_to(p, t, camera.yaw, true);
            }
            return PlayerInput::default();
        }

        // Street cleared: get in the truck. The tail of the stage route threads
        // between the barricades, so walk it before aiming at the SUV itself.
        if self.wp < self.waypoints.len() {
            return self.follow_route(p, camera.yaw, true);
        }
        let suv = mission.car.pos();
        if dist_xz(p, suv) <= 4.0 {
            let mut out = PlayerInput::default();
            self.press(&mut out, Press::Interact);
            out
        } else {
            self.walk_to(p, suv, camera.yaw, true)
        }
    }
}

impl Default for Navigator {
    fn default() -> Self {
        Self::new(Vec3::ZERO)
    }
}

/// Chase driving along the getaway path.
fn drive(mission: &Mission, level: &Level) -> PlayerInput {
    let car = &mission.car;
    let pos = car.pos();
    let mut forward = 1.0;
    let mut right = 0.0;

    // Look ahead along the scripted route so the truck tracks the road. Anchor
    // on the nearest node first — picking the first node farther than the
    // lookahead would latch onto nodes the car has already passed and steer it
    // back up the street.
    let mut nearest = 0usize;
    let mut best = f32::MAX;
    for (i, p) in level.getaway_path.iter().enumerate() {
        let d = dist_xz(pos, *p);
        if d < best {
            best = d;
            nearest = i;
        }
    }
    let mut target = *level
        .getaway_path
        .last()
        .unwrap_or(&Vec3::new(0.0, 0.0, TRAIN_TRIGGER.z - 20.0));
    for p in level.getaway_path.iter().skip(nearest) {
        if dist_xz(pos, *p) > 18.0 {
            target = *p;
            break;
        }
    }

    let dx = target.x - pos.x;
    let dz = target.z - pos.z;
    if dx.abs() + dz.abs() > 1e-3 {
        let want = dx.atan2(dz);
        let err = wrap_angle(want - car.yaw);
        right = (err * 2.2).clamp(-1.0, 1.0);
        if err.abs() > 0.8 {
            forward = 0.35;
        }
    }
    PlayerInput {
        forward,
        right,
        ..PlayerInput::default()
    }
}

// ---------------------------------------------------------------------------
// Free-roam phase
// ---------------------------------------------------------------------------
//
// The heist is one run in a world that outlives it: the app hosts `FreeRoam`,
// `SideActivities` and `InteriorSession` beside the mission. The smoke run used
// to stop at `Stage::Passed`, so that half of the game was only covered by
// module tests. This phase plays it inside the real `--smoke` run: once the
// heist passes, the harness enters a free-roam world, commits a crime, loses
// the police, takes a car, pins a waypoint, crosses an interior portal, opens
// its door and starts a mission from a world marker, then returns to free roam.
//
// It is reported in its own fields, never as a stage: `EXPECTED` stays the
// 11-stage heist contract exactly as it was.

/// Frames the free-roam phase may take before it stops trying.
///
/// The phase is deterministic and takes a few hundred frames (the police
/// escape alone needs the wanted module's 4 s evasion delay plus the heat
/// decay); the budget only stops a phase stuck on a regression. It is
/// independent of `--frames`: the run's own frame limit still truncates it.
pub const FREE_ROAM_PHASE_FRAMES: u64 = 1200;

/// Fixed ambient seed of the phase's world, so a run replays exactly.
pub const FREE_ROAM_SEED: u64 = 0x5EED_F00D;

/// Frames the drill drives the entered vehicle for.
const DRILL_DRIVE_FRAMES: u32 = 10;

/// One step of the free-roam phase, in play order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrillStep {
    /// Build the hosted world, its activities and its mission markers.
    EnterWorld,
    /// Report a crime and let the wanted system escalate.
    CommitCrime,
    /// Lose the police and let the heat decay to zero.
    EscapePolice,
    /// Get into the parked SUV and drive it one beat.
    EnterVehicle,
    /// Start a side activity (and abandon it).
    StartActivity,
    /// Pin a waypoint on the map.
    SetWaypoint,
    /// Cross an interior portal and open the door inside.
    EnterInterior,
    /// Start a mission from a world marker.
    StartMission,
    /// End that mission and return to free roam.
    ReturnToFreeRoam,
    /// Phase over.
    Done,
}

impl DrillStep {
    fn name(self) -> &'static str {
        match self {
            Self::EnterWorld => "enter-world",
            Self::CommitCrime => "commit-crime",
            Self::EscapePolice => "escape-police",
            Self::EnterVehicle => "enter-vehicle",
            Self::StartActivity => "start-activity",
            Self::SetWaypoint => "set-waypoint",
            Self::EnterInterior => "enter-interior",
            Self::StartMission => "start-mission",
            Self::ReturnToFreeRoam => "return-to-free-roam",
            Self::Done => "done",
        }
    }
}

/// The interior half of the phase: a street portal into a shop whose back
/// door is a real `Door` collider, plus the session and navigator that open it.
///
/// Built from the same pieces an app test uses ([`District`], [`Sector`],
/// [`Portal`], [`InteriorSet`], [`InteriorSession`], [`PathNavigator`]) around
/// a small deterministic room, so the phase proves the portal crossing and the
/// door retag without depending on a loaded manifest.
struct InteriorDrill {
    district: District,
    session: InteriorSession,
    nav: PathNavigator,
    /// Where the player stands to trigger the street portal.
    entrance: Vec3,
}

impl InteriorDrill {
    fn new(set: InteriorSet) -> Self {
        let mut level = Level::empty();
        level.bounds_min = Vec3::new(-10.0, -5.0, -10.0);
        level.bounds_max = Vec3::new(10.0, 5.0, 10.0);
        // A room split by a wall whose only gap is the door at collider 3.
        level.colliders.push(BoxCollider::floor(
            Vec3::new(0.0, -0.5, 0.0),
            Vec3::new(8.0, 0.5, 8.0),
        ));
        level.colliders.push(BoxCollider::solid(
            Vec3::new(-4.5, 1.0, 2.0),
            Vec3::new(3.5, 1.0, 0.5),
        ));
        level.colliders.push(BoxCollider::solid(
            Vec3::new(4.5, 1.0, 2.0),
            Vec3::new(3.5, 1.0, 0.5),
        ));
        level.colliders.push(BoxCollider {
            center: Vec3::new(0.0, 1.0, 2.0),
            half: Vec3::new(1.0, 1.0, 0.5),
            tag: ColliderTag::Door,
            id: 0,
        });

        let entrance = Vec3::new(0.0, 0.0, -6.0);
        let arrival = Vec3::new(0.0, 0.0, -3.0);
        let mut district = District::single_sector(level, "street");
        district.sectors[0].portals.push(Portal {
            name: "shop_in".to_string(),
            from: entrance,
            to: arrival,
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
                from: arrival,
                to: entrance,
                target: "street".to_string(),
                radius: 1.0,
            }],
        });
        let nav = PathNavigator::new(&district.level, NavBakeConfig::default());
        Self {
            district,
            session: InteriorSession::new(set),
            nav,
            entrance,
        }
    }

    /// Crosses the street portal and opens the shop door.
    ///
    /// Returns whether an interior was entered: an empty set still crosses
    /// the portal, but no interior owns the arrived sector, which is the
    /// documented zero.
    fn cross(&mut self) -> Result<bool, String> {
        let transition = self
            .session
            .poll(self.entrance, &self.district)
            .ok_or("the interior portal did not trigger")?;
        let entered = transition.interior.is_some();
        if entered {
            let update = self
                .session
                .set_door(
                    "shop",
                    "back",
                    true,
                    &mut self.district.level,
                    &mut self.nav,
                )
                .map_err(|error| format!("the interior door failed: {error}"))?;
            if !update.changed {
                return Err("the interior door was already open".to_string());
            }
            if self.session.door_is_open("shop", "back", &self.district.level) != Some(true) {
                return Err("the interior door did not report open".to_string());
            }
        }
        Ok(entered)
    }
}

/// The interior the phase enters: one shop sector with a back door.
fn shop_interior_set() -> InteriorSet {
    InteriorSet::from_interiors(vec![Interior {
        id: "shop".to_string(),
        name: "Corner Shop".to_string(),
        sectors: vec!["shop".to_string()],
        doors: vec![InteriorDoor {
            name: "back".to_string(),
            sector: "shop".to_string(),
            collider: 3,
        }],
    }])
}

/// The free-roam leg of a smoke run, driven one frame at a time after the
/// heist passes.
///
/// The harness hosts its own world instead of reaching into the app's: the
/// smoke input entry point only receives the mission, the level and the
/// camera, and the app's `FreeRoam` instance is not among them. The modules
/// exercised are exactly the ones the app hosts - the same `FreeRoam` tick,
/// activity host, mission launcher and interior session - so a passing phase
/// is real evidence that the world half of the game works, not a mock.
struct FreeRoamDrill {
    step: DrillStep,
    /// Frames this drill has run; bounded by [`FREE_ROAM_PHASE_FRAMES`].
    frame: u64,
    /// Configuration of the hosted world.
    config: FreeRoamConfig,
    /// The hosted world, built on the first frame.
    world: Option<FreeRoam>,
    /// Side activities registered into `world`.
    activities: SideActivities,
    /// Mission markers registered into `world`.
    markers: Vec<MissionMarker>,
    /// Interiors the fixture enters.
    interior_set: InteriorSet,
    /// The interior fixture, built when its step runs.
    interior: Option<InteriorDrill>,
    /// The launcher a mission marker starts its mission on, kept alive while
    /// the world is in `WorldMode::Mission`.
    launcher: Option<MissionDirector<Mission>>,
    /// Highest wanted level reached.
    wanted_peak: u32,
    /// Activities started successfully.
    activities_started: u32,
    /// Interiors entered through a portal.
    interiors_entered: u32,
    /// Highest world mode reached (`Mission` outranks `FreeRoam`).
    world_mode: Option<WorldMode>,
    /// Unexpected states; they fail the run through the report's errors.
    problems: Vec<String>,
}

impl FreeRoamDrill {
    /// The shipped drill: a live world with the default modules and the fixed
    /// seed, the default activity catalog, a mission marker and the shop
    /// interior.
    fn live() -> Self {
        Self::with_modules(
            FreeRoamConfig {
                ambient_config: AmbientConfig {
                    seed: FREE_ROAM_SEED,
                    ..AmbientConfig::default()
                },
                ..FreeRoamConfig::default()
            },
            SideActivities::new(),
            vec![MissionMarker::new(
                STEALTH_MISSION_ID,
                "Stealth job",
                SUV_SPAWN,
                3.0,
            )],
            shop_interior_set(),
        )
    }

    /// A drill over a world with no wanted system, no ambient life, no
    /// activities or markers and no interiors: every reported counter stays at
    /// its documented zero while the phase still runs to `Done`.
    fn quiet() -> Self {
        Self::with_modules(
            FreeRoamConfig {
                wanted: false,
                ambient: false,
                ..FreeRoamConfig::default()
            },
            SideActivities::from_catalog(Vec::new()),
            Vec::new(),
            InteriorSet::default(),
        )
    }

    fn with_modules(
        config: FreeRoamConfig,
        activities: SideActivities,
        markers: Vec<MissionMarker>,
        interior_set: InteriorSet,
    ) -> Self {
        Self {
            step: DrillStep::EnterWorld,
            frame: 0,
            config,
            world: None,
            activities,
            markers,
            interior_set,
            interior: None,
            launcher: None,
            wanted_peak: 0,
            activities_started: 0,
            interiors_entered: 0,
            world_mode: None,
            problems: Vec::new(),
        }
    }

    /// Whether the phase has played every step (or gave up on its budget).
    fn is_done(&self) -> bool {
        self.step == DrillStep::Done
    }

    /// One frame of the phase; `player` is the heist player's feet position
    /// and `forward` the camera heading, exactly like the ambient step.
    fn advance(&mut self, level: &Level, player: Vec3, forward: Vec3) {
        if self.is_done() {
            return;
        }
        self.frame += 1;
        if self.frame > FREE_ROAM_PHASE_FRAMES {
            self.problem(format!(
                "the free-roam phase did not finish in {FREE_ROAM_PHASE_FRAMES} frames (stopped at {})",
                self.step.name()
            ));
            self.step = DrillStep::Done;
            return;
        }
        match self.step {
            DrillStep::EnterWorld => self.enter_world(level),
            DrillStep::CommitCrime => self.commit_crime(player, forward),
            DrillStep::EscapePolice => self.escape_police(player, forward),
            DrillStep::EnterVehicle => self.enter_vehicle(),
            DrillStep::StartActivity => self.start_activity(),
            DrillStep::SetWaypoint => self.set_waypoint(),
            DrillStep::EnterInterior => self.enter_interior(),
            DrillStep::StartMission => self.start_mission(),
            DrillStep::ReturnToFreeRoam => self.return_to_free_roam(),
            DrillStep::Done => {}
        }
    }

    fn problem(&mut self, message: impl Into<String>) {
        self.problems.push(message.into());
    }

    /// Records the highest world mode seen: entering a mission must not be
    /// hidden by the later return to free roam.
    fn record_mode(&mut self, mode: WorldMode) {
        let rank = |mode| match mode {
            WorldMode::FreeRoam => 1,
            WorldMode::Mission => 2,
        };
        if self.world_mode.is_none_or(|seen| rank(mode) > rank(seen)) {
            self.world_mode = Some(mode);
        }
    }

    fn enter_world(&mut self, level: &Level) {
        let mut world = FreeRoam::new(level, self.config.clone());
        self.activities.register(&mut world);
        for marker in &self.markers {
            world.add_mission_marker(*marker);
        }
        self.record_mode(world.mode());
        self.world = Some(world);
        self.step = DrillStep::CommitCrime;
    }

    fn commit_crime(&mut self, player: Vec3, forward: Vec3) {
        let Some(world) = self.world.as_mut() else {
            return;
        };
        world.update(STEP, player, forward, false);
        let crime = world.commit_crime(Crime::Gunfire);
        world.on_gunshot(player);
        match crime {
            Ok(level) => {
                self.wanted_peak = self.wanted_peak.max(level);
                self.step = DrillStep::EscapePolice;
            }
            // A world built without a wanted system: the documented zero.
            Err(Refusal::NoWantedSystem) => self.step = DrillStep::EscapePolice,
            Err(refusal) => {
                self.problem(format!("the free-roam crime was refused: {refusal}"));
                self.step = DrillStep::Done;
            }
        }
    }

    fn escape_police(&mut self, player: Vec3, forward: Vec3) {
        let Some(world) = self.world.as_mut() else {
            return;
        };
        // The police lose sight of the player: the search centre stays where
        // the crime was reported and the heat decays from here.
        world.update(STEP, player, forward, true);
        let cleared = world.wanted().is_none_or(|wanted| wanted.level() == 0);
        if cleared {
            self.step = DrillStep::EnterVehicle;
        }
    }

    fn enter_vehicle(&mut self) {
        let Some(world) = self.world.as_mut() else {
            return;
        };
        let marker = crate::vehicles::spawn_markers()[0];
        let entry = world.enter_vehicle(marker.pos);
        let empty_catalog = world.vehicles().is_empty();
        match entry {
            Ok(_) => {
                for _ in 0..DRILL_DRIVE_FRAMES {
                    let controls = DriveControls {
                        throttle: 0.5,
                        ..DriveControls::default()
                    };
                    if world.drive(STEP, controls, 0.0).is_err() {
                        self.problem("the entered vehicle refused to drive".to_string());
                        self.step = DrillStep::Done;
                        return;
                    }
                }
                self.step = DrillStep::StartActivity;
            }
            Err(Refusal::NoVehicle) if empty_catalog => self.step = DrillStep::StartActivity,
            Err(refusal) => {
                self.problem(format!("the free-roam vehicle was refused: {refusal}"));
                self.step = DrillStep::Done;
            }
        }
    }

    fn start_activity(&mut self) {
        let Some(world) = self.world.as_mut() else {
            return;
        };
        let registered = !world.activities().is_empty();
        let player = world.player_position();
        match self.activities.start(world, player) {
            Ok(_id) => {
                if self.activities.abandon(world).is_none() {
                    self.problem("the started activity was not abandoned".to_string());
                }
                self.activities_started = self.activities_started.saturating_add(1);
                self.step = DrillStep::SetWaypoint;
            }
            // No activity registered: the documented zero.
            Err(_) if !registered => self.step = DrillStep::SetWaypoint,
            Err(error) => {
                self.problem(format!("the free-roam activity was refused: {error}"));
                self.step = DrillStep::Done;
            }
        }
    }

    fn set_waypoint(&mut self) {
        let Some(world) = self.world.as_mut() else {
            return;
        };
        match world.set_waypoint(Vec2::new(SUV_SPAWN.x, SUV_SPAWN.z), 1) {
            Ok(()) => self.step = DrillStep::EnterInterior,
            Err(refusal) => {
                self.problem(format!("the free-roam waypoint was refused: {refusal}"));
                self.step = DrillStep::Done;
            }
        }
    }

    fn enter_interior(&mut self) {
        let set = self.interior_set.clone();
        match self
            .interior
            .get_or_insert_with(|| InteriorDrill::new(set))
            .cross()
        {
            Ok(true) => {
                self.interiors_entered = self.interiors_entered.saturating_add(1);
                self.step = DrillStep::StartMission;
            }
            // Empty interior set: the portal crosses, no interior is entered.
            Ok(false) => self.step = DrillStep::StartMission,
            Err(error) => {
                self.problem(error);
                self.step = DrillStep::Done;
            }
        }
    }

    fn start_mission(&mut self) {
        let Some(world) = self.world.as_mut() else {
            return;
        };
        let registered = !world.markers().is_empty();
        let player = world.player_position();
        let mut launcher = content_registry();
        let started = world.use_marker(player, &mut launcher);
        let mode = world.mode();
        match started {
            Ok(_id) => {
                self.launcher = Some(launcher);
                self.record_mode(mode);
                if mode != WorldMode::Mission {
                    self.problem("the world did not enter its mission mode".to_string());
                }
                self.step = DrillStep::ReturnToFreeRoam;
            }
            // No mission marker registered: the documented zero.
            Err(_) if !registered => self.step = DrillStep::ReturnToFreeRoam,
            Err(refusal) => {
                self.problem(format!(
                    "the free-roam mission marker was refused: {refusal}"
                ));
                self.step = DrillStep::Done;
            }
        }
    }

    fn return_to_free_roam(&mut self) {
        let Some(world) = self.world.as_mut() else {
            return;
        };
        let ended = world.end_mission(true);
        let mode = world.mode();
        if self.launcher.is_some() && ended.is_none() {
            self.problem("the started mission did not end".to_string());
        }
        if mode != WorldMode::FreeRoam {
            self.problem("the world did not return to free roam".to_string());
        }
        self.record_mode(mode);
        self.step = DrillStep::Done;
    }
}

// ---------------------------------------------------------------------------
// Run bookkeeping
// ---------------------------------------------------------------------------

/// Ambient draw cadence in frames (1 Hz at the fixed step). The harness's
/// ambient actor buffer is diagnostic: the app's renderer buffer is outside
/// this module, so nothing consumes it per frame and rebuilding 18 fallback
/// meshes every frame would dominate a headless run. Counts still update every
/// frame; the mesh is refreshed once per simulated second.
const AMBIENT_DRAW_INTERVAL: u64 = 60;

/// Tracks a smoke run in progress.
pub struct SmokeRun {
    pub nav: Navigator,
    pub report: SmokeReport,
    pub frames: u64,
    pub limit: u64,
    pub screenshot_path: Option<String>,
    started: Instant,
    shot_taken: bool,
    /// Ambient crowd and traffic stepped with the run, built from the level on
    /// the first [`input`](Self::input) unless one was attached.
    ambient: Option<AmbientLife>,
    /// Dynamic actor geometry of the most recent ambient draw.
    ambient_mesh: MeshBuf,
    /// Free-roam leg played once the heist passes; `None` until then.
    free_roam: Option<FreeRoamDrill>,
    /// Whether a passed heist plays the free-roam leg before the run ends.
    free_roam_enabled: bool,
}

impl SmokeRun {
    pub fn new(limit: u64, screenshot: Option<String>) -> Self {
        let mut report = SmokeReport::default();
        if let Some(p) = &screenshot {
            report.screenshot = Some(p.clone());
        }
        Self {
            nav: Navigator::new(crate::level::PLAYER_SPAWN),
            report,
            frames: 0,
            limit: limit.max(1),
            screenshot_path: screenshot,
            started: Instant::now(),
            shot_taken: false,
            ambient: None,
            ambient_mesh: MeshBuf::new(),
            free_roam: None,
            free_roam_enabled: true,
        }
    }

    /// Attaches ambient life instead of the level-derived street.
    ///
    /// The run always uses the same fixed step and player-facing direction;
    /// the attached instance keeps its own seed and capacities. Counts are
    /// validated against the harness's documented ranges
    /// ([`PEDESTRIAN_BOUNDS`], [`VEHICLE_BOUNDS`]), which are the default
    /// `AmbientConfig` caps, so an instance configured above them would be
    /// reported as out of range.
    pub fn with_ambient(mut self, ambient: AmbientLife) -> Self {
        self.ambient = Some(ambient);
        self
    }

    /// Disables the post-heist free-roam leg.
    ///
    /// The run then ends at `Stage::Passed` exactly as it did before the leg
    /// existed, and its report carries the all-zero world block
    /// (`world_mode: None`), which [`SmokeReport::validate`] accepts.
    pub fn without_free_roam(mut self) -> Self {
        self.free_roam_enabled = false;
        self
    }

    pub fn input(&mut self, mission: &Mission, level: &Level, camera: &CameraRig) -> PlayerInput {
        self.step_ambient(mission, level, camera);
        // Once the heist passes, the world it leaves behind is played too. The
        // phase is bounded by `FREE_ROAM_PHASE_FRAMES` and reported separately.
        if self.free_roam_enabled && mission.stage == Stage::Passed {
            let forward = Vec3::new(camera.yaw.sin(), 0.0, camera.yaw.cos());
            let player = mission.player.position();
            self.free_roam
                .get_or_insert_with(FreeRoamDrill::live)
                .advance(level, player, forward);
        }
        self.nav.sample(mission, level, camera)
    }

    /// Steps ambient life one frame around the player and refreshes the
    /// ambient actor mesh at the documented cadence.
    fn step_ambient(&mut self, mission: &Mission, level: &Level, camera: &CameraRig) {
        let life = self
            .ambient
            .get_or_insert_with(|| AmbientLife::from_level(level, AmbientConfig::default()));
        let player = mission.player.position();
        // The same yaw -> forward convention as the player's movement basis.
        let forward = Vec3::new(camera.yaw.sin(), 0.0, camera.yaw.cos());
        life.update(STEP, player, forward);
        if self.frames.is_multiple_of(AMBIENT_DRAW_INTERVAL) {
            self.ambient_mesh.clear();
            life.draw(&mut self.ambient_mesh);
        }
    }

    /// Ambient actor geometry built by the most recent draw.
    pub fn ambient_mesh(&self) -> &MeshBuf {
        &self.ambient_mesh
    }

    /// True when the frame's screenshot should be written after rendering. The
    /// shot is taken on the street fight so the frame shows the bank, the
    /// blizzard, the police and the HUD together.
    pub fn wants_screenshot(&mut self, mission: &Mission) -> Option<String> {
        if self.shot_taken {
            return None;
        }
        let in_fight = mission.stage == Stage::StreetShootout && mission.stage_time > 1.0;
        // Saturating: `--frames` accepts u64::MAX, so `frames + 1` can overflow.
        let fallback = self.frames.saturating_add(1) >= self.limit;
        if in_fight || fallback {
            self.shot_taken = true;
            return self.screenshot_path.clone();
        }
        None
    }

    pub fn tick(&mut self) {
        self.frames += 1;
    }

    /// True when the run is over: the frame limit was reached, or the heist
    /// passed and the free-roam leg has played out.
    ///
    /// The contract, in order:
    /// - the frame limit always ends the run, even mid-phase;
    /// - before `Stage::Passed` the run is not over;
    /// - a run with the leg disabled ([`without_free_roam`](Self::without_free_roam))
    ///   ends at the pass, exactly the pre-phase behaviour;
    /// - otherwise the pass alone is not enough: the leg starts on the next
    ///   `input` and must reach its end first.
    pub fn finished(&self, mission: &Mission) -> bool {
        if self.frames >= self.limit {
            return true;
        }
        if mission.stage != Stage::Passed {
            return false;
        }
        if !self.free_roam_enabled {
            return true;
        }
        // On the frame the stage turns `Passed` the drill does not exist yet -
        // it is built by the next `input` - so `None` means "not played yet",
        // not "nothing to wait for".
        self.free_roam.as_ref().is_some_and(FreeRoamDrill::is_done)
    }

    /// Records the post-frame mission state.
    pub fn observe(&mut self, mission: &Mission) {
        self.report.frames = self.frames;
        self.report.wall_seconds = self.started.elapsed().as_secs_f64();
        self.report.final_stage = Some(mission.stage);
        self.report.stages = mission.stage_log.clone();
        self.report.cash = mission.cash;
        self.report.cops_killed = mission.cops_killed;
        self.report.accuracy = mission.accuracy();
        self.report.elapsed = mission.total_time;
        self.record_ambient_counts();
        self.record_free_roam();

        if std::env::var_os("FERGE_SMOKE_TRACE").is_some()
            && (self.frames.is_multiple_of(60) || mission.stage == Stage::Passed)
        {
            let p = mission.player.position();
            println!(
                "[SMOKE-TRACE] f={} t={:.1} stage={:?} st={:.1} player=({:.2},{:.2},{:.2}) car=({:.1},{:.1}) kmh={:.0} veh={} hp={:.0} carhp={:.0} cash={} kills={}/{}{}",
                self.frames,
                mission.total_time,
                mission.stage,
                mission.stage_time,
                p.x,
                p.y,
                p.z,
                mission.car.pos().x,
                mission.car.pos().z,
                mission.car.speed_kmh(),
                mission.in_vehicle,
                mission.player.health,
                mission.car.health,
                mission.cash,
                mission.cops_killed,
                mission.cops_required,
                mission
                    .interact_prompt()
                    .map(|s| format!(" prompt={}", s))
                    .unwrap_or_default()
            );
        }
    }

    pub fn finish(mut self) -> SmokeReport {
        self.report.frames = self.frames;
        self.report.wall_seconds = self.started.elapsed().as_secs_f64();
        self.record_ambient_counts();
        self.record_free_roam();
        self.report.errors = self.report.validate();
        if let Some(drill) = &self.free_roam {
            self.report.errors.extend(drill.problems.iter().cloned());
        }
        self.report
    }

    /// Copies the live ambient body counts into the report (zero when ambient
    /// life never stepped, e.g. a run that only ticked).
    fn record_ambient_counts(&mut self) {
        let Some(ambient) = &self.ambient else {
            return;
        };
        self.report.pedestrians = count_u32(ambient.pedestrian_count());
        self.report.vehicles = count_u32(ambient.vehicle_count());
    }

    /// Copies the free-roam phase's counters into the report (all zero when
    /// the phase never ran, e.g. a run that never passed the heist).
    fn record_free_roam(&mut self) {
        let Some(drill) = &self.free_roam else {
            return;
        };
        self.report.wanted_peak = drill.wanted_peak;
        self.report.activities_started = drill.activities_started;
        self.report.interiors_entered = drill.interiors_entered;
        self.report.world_mode = drill.world_mode;
    }
}

/// Population count as the report's `u32`; a count past `u32::MAX` saturates
/// and is then rejected by the documented bounds.
fn count_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::PLAYER_SPAWN;

    /// Minimal report for a run that passed every invariant.
    fn complete_report() -> SmokeReport {
        SmokeReport {
            frames: 120,
            wall_seconds: 2.0,
            final_stage: Some(Stage::Passed),
            stages: SmokeReport::EXPECTED.to_vec(),
            cash: CASH_REQUIRED,
            cops_killed: 6,
            pedestrians: 2,
            vehicles: 1,
            accuracy: 0.5,
            elapsed: 90.0,
            wanted_peak: 1,
            activities_started: 1,
            interiors_entered: 1,
            world_mode: Some(WorldMode::Mission),
            screenshot: None,
            errors: Vec::new(),
        }
    }

    fn mission() -> Mission {
        Mission::new(&Level::procedural())
    }

    /// A mission already in its passed state, with the stage log and cash a
    /// pass leaves behind, so a `SmokeRun` over it validates.
    fn passed_mission() -> Mission {
        let mut mission = mission();
        mission.stage = Stage::Passed;
        mission.stage_log = SmokeReport::EXPECTED.to_vec();
        mission.cash = CASH_REQUIRED;
        mission
    }

    #[test]
    fn a_complete_run_validates_clean() {
        assert_eq!(complete_report().validate(), Vec::<String>::new());
    }

    #[test]
    fn a_pass_requires_at_least_one_frame() {
        let mut report = complete_report();
        report.frames = 0;
        let errs = report.validate();
        assert!(
            errs.iter().any(|e| e.contains("no simulated frames")),
            "{errs:?}"
        );
    }

    #[test]
    fn non_finite_statistics_fail_validation() {
        fn assert_rejected(name: &str, corrupt: impl FnOnce(&mut SmokeReport)) {
            let mut report = complete_report();
            corrupt(&mut report);
            let errs = report.validate();
            assert!(
                errs.iter()
                    .any(|e| e.contains("non-finite statistic") && e.contains(name)),
                "{name}: {errs:?}"
            );
        }
        assert_rejected("wall_seconds", |r| r.wall_seconds = f64::NAN);
        assert_rejected("elapsed", |r| r.elapsed = f32::INFINITY);
        assert_rejected("accuracy", |r| r.accuracy = f32::NAN);
    }

    #[test]
    fn statistics_respect_duration_and_accuracy_bounds() {
        let mut report = complete_report();
        report.wall_seconds = -0.1;
        report.elapsed = -1.0;
        report.accuracy = 1.01;
        assert_eq!(report.validate().len(), 3);
        report.wall_seconds = 0.0;
        report.elapsed = 0.0;
        report.accuracy = -0.01;
        assert_eq!(report.validate().len(), 1);
        for accuracy in [0.0, 1.0] {
            report.accuracy = accuracy;
            assert!(report.validate().is_empty());
        }
    }

    /// Corrupts a valid report and asserts whether validation passes. A
    /// rejection must name the corrupted field.
    fn assert_range(field: &str, corrupt: impl FnOnce(&mut SmokeReport), valid: bool) {
        let mut report = complete_report();
        corrupt(&mut report);
        let errs = report.validate();
        assert_eq!(errs.is_empty(), valid, "{field}: {errs:?}");
        if !valid {
            assert!(
                errs.iter().any(|e| e.contains(field)),
                "{field} must be named in {errs:?}"
            );
        }
    }

    #[test]
    fn accuracy_range_boundaries_are_pinned() {
        // min - 1, min, min + 1 (min + 1 is already the max).
        for (value, valid) in [(-1.0, false), (0.0, true), (1.0, true)] {
            assert_range("accuracy", |r| r.accuracy = value, valid);
        }
        // max - 1, max, max + 1.
        for (value, valid) in [(0.0, true), (1.0, true), (2.0, false)] {
            assert_range("accuracy", |r| r.accuracy = value, valid);
        }
        // Interior value stays valid.
        assert_range("accuracy", |r| r.accuracy = 0.5, true);
    }

    #[test]
    fn elapsed_range_boundaries_are_pinned() {
        // min - 1, min, min + 1.
        for (value, valid) in [(-1.0, false), (0.0, true), (1.0, true)] {
            assert_range("elapsed", |r| r.elapsed = value, valid);
        }
        // At the top of the f32 range the ulp is far larger than 1.0, so
        // "max - 1" rounds to max; one step past max is the next float, inf.
        for (value, valid) in [
            (f32::MAX.next_down(), true),
            (f32::MAX, true),
            (f32::MAX.next_up(), false),
        ] {
            assert_range("elapsed", |r| r.elapsed = value, valid);
        }
    }

    #[test]
    fn wall_seconds_range_boundaries_are_pinned() {
        // min - 1, min, min + 1.
        for (value, valid) in [(-1.0, false), (0.0, true), (1.0, true)] {
            assert_range("wall_seconds", |r| r.wall_seconds = value, valid);
        }
        // As above: max - 1 ulp, max, one step past max (inf).
        for (value, valid) in [
            (f64::MAX.next_down(), true),
            (f64::MAX, true),
            (f64::MAX.next_up(), false),
        ] {
            assert_range("wall_seconds", |r| r.wall_seconds = value, valid);
        }
    }

    #[test]
    fn cash_is_bounded_by_the_money_in_the_level() {
        let mut report = complete_report();
        // Every pile is the ceiling; one more than the level holds is a bug.
        for value in [CASH_TOTAL - 1, CASH_TOTAL] {
            report.cash = value;
            assert!(
                !report.validate().iter().any(|e| e.contains("exceeds")),
                "cash={value} must be accepted"
            );
        }
        for value in [CASH_TOTAL + 1, u32::MAX] {
            report.cash = value;
            let errs = report.validate();
            assert!(
                errs.iter().any(|e| e.contains("cash") && e.contains("exceeds")),
                "cash={value}: {errs:?}"
            );
        }
        // The required-cash floor is pinned by
        // `a_pass_without_the_required_cash_fails_validation`.
    }

    #[test]
    fn ambient_count_range_boundaries_are_pinned() {
        // min, max and one past the cap for both ambient counts.
        let peds = DEFAULT_MAX_PEDESTRIANS as u32;
        for (value, valid) in [(0, true), (peds, true), (peds + 1, false)] {
            assert_range("pedestrians", |r| r.pedestrians = value, valid);
        }
        let vehicles = DEFAULT_MAX_VEHICLES as u32;
        for (value, valid) in [(0, true), (vehicles, true), (vehicles + 1, false)] {
            assert_range("vehicles", |r| r.vehicles = value, valid);
        }
        // A runaway count far past the cap is still rejected, not wrapped.
        assert_range("pedestrians", |r| r.pedestrians = u32::MAX, false);
        assert_range("vehicles", |r| r.vehicles = u32::MAX, false);
    }

    #[test]
    fn reports_at_the_range_extremes_still_validate() {
        let mut report = complete_report();
        report.frames = 1;
        report.wall_seconds = 0.0;
        report.elapsed = 0.0;
        report.accuracy = 0.0;
        report.cash = CASH_REQUIRED;
        report.pedestrians = 0;
        report.vehicles = 0;
        report.wanted_peak = 0;
        report.activities_started = 0;
        report.interiors_entered = 0;
        report.world_mode = None;
        assert_eq!(report.validate(), Vec::<String>::new());

        let mut report = complete_report();
        report.frames = u64::MAX;
        report.wall_seconds = f64::MAX;
        report.elapsed = f32::MAX;
        report.accuracy = 1.0;
        report.cash = CASH_TOTAL;
        report.pedestrians = DEFAULT_MAX_PEDESTRIANS as u32;
        report.vehicles = DEFAULT_MAX_VEHICLES as u32;
        report.wanted_peak = MAX_STARS;
        report.activities_started = MAX_ACTIVITIES_STARTED;
        report.interiors_entered = MAX_INTERIORS_ENTERED;
        report.world_mode = Some(WorldMode::Mission);
        assert_eq!(report.validate(), Vec::<String>::new());
    }

    #[test]
    fn free_roam_counters_respect_their_bounds() {
        // max and one past it for every numeric counter.
        for (value, valid) in [
            (MAX_STARS, true),
            (MAX_STARS + 1, false),
            (u32::MAX, false),
        ] {
            assert_range("wanted_peak", |r| r.wanted_peak = value, valid);
        }
        for (value, valid) in [
            (MAX_ACTIVITIES_STARTED, true),
            (MAX_ACTIVITIES_STARTED + 1, false),
        ] {
            assert_range("activities_started", |r| r.activities_started = value, valid);
        }
        for (value, valid) in [
            (MAX_INTERIORS_ENTERED, true),
            (MAX_INTERIORS_ENTERED + 1, false),
        ] {
            assert_range("interiors_entered", |r| r.interiors_entered = value, valid);
        }
        // Every mode the enum can hold has a code inside the documented range;
        // the encoding maps `None` to the minimum and `Mission` to the maximum.
        assert_eq!(world_mode_code(None), WORLD_MODE_BOUNDS.min);
        assert_eq!(world_mode_code(Some(WorldMode::Mission)), WORLD_MODE_BOUNDS.max);
        for mode in [None, Some(WorldMode::FreeRoam), Some(WorldMode::Mission)] {
            let mut errs = Vec::new();
            WORLD_MODE_BOUNDS.check(world_mode_code(mode), &mut errs);
            assert!(errs.is_empty(), "{mode:?}: {errs:?}");
        }
    }

    #[test]
    fn an_incomplete_stage_sequence_fails_validation() {
        let mut report = complete_report();
        report.final_stage = Some(Stage::StreetShootout);
        report.stages = vec![Stage::ColdOpen, Stage::FollowTrevor, Stage::Failed];
        let errs = report.validate();
        assert!(
            errs.iter().any(|e| e.contains("stage sequence incomplete")),
            "{errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("mission did not pass")),
            "{errs:?}"
        );
    }

    #[test]
    fn a_pass_without_the_required_cash_fails_validation() {
        let mut report = complete_report();
        report.cash = CASH_REQUIRED - 1;
        let errs = report.validate();
        assert!(errs.iter().any(|e| e.contains("mission needs")), "{errs:?}");
    }

    #[test]
    fn frame_accounting_follows_the_ticks() {
        let mission = mission();
        let mut run = SmokeRun::new(10, None);
        for _ in 0..3 {
            run.tick();
        }
        run.observe(&mission);
        assert_eq!(run.report.frames, 3);
        assert_eq!(run.finish().frames, 3);
    }

    #[test]
    fn screenshot_fallback_saturates_at_the_frame_limit() {
        let mission = mission();
        let mut run = SmokeRun::new(u64::MAX, Some("shot.bmp".to_string()));
        run.frames = u64::MAX;
        // Without saturating arithmetic `frames + 1` panics here in debug.
        assert_eq!(
            run.wants_screenshot(&mission).as_deref(),
            Some("shot.bmp")
        );
        assert!(run.shot_taken);
    }

    /// Drives `frames` harness frames against a static mission, mirroring the
    /// app loop: input, tick, observe.
    fn drive_frames(
        run: &mut SmokeRun,
        mission: &Mission,
        level: &Level,
        camera: &CameraRig,
        frames: usize,
    ) {
        for _ in 0..frames {
            run.input(mission, level, camera);
            run.tick();
            run.observe(mission);
        }
    }

    /// Camera looking down the street (-Z) instead of at the bank front: the
    /// ambient population spawns in the player's forward annulus, so the pin
    /// needs the road ahead, the way the getaway drive has it.
    fn street_camera() -> CameraRig {
        let mut camera = CameraRig::new();
        camera.yaw = std::f32::consts::PI;
        camera
    }

    #[test]
    fn a_smoke_style_run_reports_and_draws_ambient_bodies() {
        let level = Level::procedural();
        let mission = mission();
        let camera = street_camera();
        let mut run = SmokeRun::new(900, None);
        drive_frames(&mut run, &mission, &level, &camera, 900);

        let mesh = run.ambient_mesh();
        assert!(
            !mesh.is_empty(),
            "ambient bodies produced no actor geometry"
        );
        assert!(
            mesh.verts.iter().all(|v| {
                v.position.x.is_finite() && v.position.y.is_finite() && v.position.z.is_finite()
            }),
            "drawn ambient geometry must stay finite"
        );

        let report = run.finish();
        assert!(report.pedestrians > 0, "no pedestrians: {}", report.summary());
        assert!(report.vehicles > 0, "no vehicles: {}", report.summary());
    }

    #[test]
    fn an_empty_graph_reports_no_ambient_bodies() {
        let level = Level::procedural();
        let mission = mission();
        let ambient = AmbientLife::from_graphs(
            &level,
            &crate::level::NavGraph::default(),
            &crate::level::NavGraph::default(),
            AmbientConfig::default(),
        );
        let mut run = SmokeRun::new(600, None).with_ambient(ambient);
        drive_frames(&mut run, &mission, &level, &street_camera(), 600);
        assert!(
            run.ambient_mesh().is_empty(),
            "an empty graph must draw nothing"
        );
        let report = run.finish();
        assert_eq!(report.pedestrians, 0, "{}", report.summary());
        assert_eq!(report.vehicles, 0, "{}", report.summary());
    }

    #[test]
    fn the_same_seed_reports_the_same_ambient_counts() {
        let level = Level::procedural();
        let mission = mission();
        let counts = |seed: u64| {
            let ambient = AmbientLife::from_level(
                &level,
                AmbientConfig {
                    seed,
                    ..Default::default()
                },
            );
            let mut run = SmokeRun::new(900, None).with_ambient(ambient);
            drive_frames(&mut run, &mission, &level, &street_camera(), 900);
            let report = run.finish();
            (report.pedestrians, report.vehicles)
        };
        let seed = AmbientConfig::default().seed;
        let first = counts(seed);
        assert!(
            first.0 > 0 && first.1 > 0,
            "the pin needs a populated street: {first:?}"
        );
        assert_eq!(
            first,
            counts(seed),
            "the same seed must replay the same counts"
        );
    }

    // -- Free-roam phase ---------------------------------------------------

    /// Plays the drill to its end against a procedural level.
    fn play(drill: &mut FreeRoamDrill) {
        let level = level_fixture();
        for _ in 0..FREE_ROAM_PHASE_FRAMES {
            if drill.is_done() {
                break;
            }
            drill.advance(&level, PLAYER_SPAWN, Vec3::FORWARD);
        }
    }

    fn level_fixture() -> Level {
        Level::procedural()
    }

    #[test]
    fn a_passed_heist_plays_the_free_roam_phase() {
        let level = level_fixture();
        let mut mission = mission();
        // The run is over: the report must still validate, and the world leg
        // runs after it.
        mission.stage = Stage::Passed;
        mission.stage_log = SmokeReport::EXPECTED.to_vec();
        mission.cash = CASH_REQUIRED;
        let mut run = SmokeRun::new(2000, None);
        drive_frames(&mut run, &mission, &level, &street_camera(), 800);

        let report = run.finish();
        assert_eq!(report.errors, Vec::<String>::new(), "{}", report.summary());
        assert_eq!(report.wanted_peak, 1, "{}", report.summary());
        assert_eq!(report.activities_started, 1, "{}", report.summary());
        assert_eq!(report.interiors_entered, 1, "{}", report.summary());
        assert_eq!(report.world_mode, Some(WorldMode::Mission));
        // The 11-stage contract is untouched: the phase is not a stage.
        assert_eq!(report.stages, SmokeReport::EXPECTED);
    }

    #[test]
    fn the_free_roam_phase_replays_exactly() {
        let replay = || {
            let mut drill = FreeRoamDrill::live();
            play(&mut drill);
            (
                drill.wanted_peak,
                drill.activities_started,
                drill.interiors_entered,
                drill.world_mode,
                drill.problems.clone(),
            )
        };
        let first = replay();
        assert_eq!(
            first.3,
            Some(WorldMode::Mission),
            "the phase must start a mission from a marker"
        );
        for counter in [first.0, first.1, first.2] {
            assert!(counter > 0, "a live phase leaves no counter at zero: {first:?}");
        }
        assert!(first.4.is_empty(), "{:?}", first.4);
        assert_eq!(first, replay(), "the fixed seed must replay exactly");
    }

    #[test]
    fn an_empty_world_reports_the_documented_zeros() {
        let mut drill = FreeRoamDrill::quiet();
        play(&mut drill);
        assert!(drill.is_done(), "the quiet phase still finishes");
        assert!(drill.problems.is_empty(), "{:?}", drill.problems);
        assert_eq!(drill.wanted_peak, 0);
        assert_eq!(drill.activities_started, 0);
        assert_eq!(drill.interiors_entered, 0);
        assert_eq!(drill.world_mode, Some(WorldMode::FreeRoam));
    }

    #[test]
    fn the_free_roam_phase_waits_for_the_heist_to_pass() {
        let level = level_fixture();
        let mission = mission();
        let mut run = SmokeRun::new(300, None);
        drive_frames(&mut run, &mission, &level, &street_camera(), 300);
        assert!(run.free_roam.is_none(), "the phase started before the pass");
        assert_eq!(run.report.wanted_peak, 0);
        assert_eq!(run.report.activities_started, 0);
        assert_eq!(run.report.interiors_entered, 0);
        assert_eq!(run.report.world_mode, None);
    }

    #[test]
    fn world_counters_without_a_phase_must_stay_zero() {
        // A run with the phase deliberately disabled (or one whose heist never
        // passed) reports the all-zero world block, and it validates.
        let mut report = complete_report();
        report.world_mode = None;
        report.wanted_peak = 0;
        report.activities_started = 0;
        report.interiors_entered = 0;
        assert_eq!(report.validate(), Vec::<String>::new());

        // Claiming any world counter without a phase is inconsistent: the
        // counters are only produced by the phase, and it reports `None` when
        // it never ran. Each one is rejected and named.
        fn rejected_without_phase(field: &str, corrupt: impl FnOnce(&mut SmokeReport)) {
            let mut report = complete_report();
            report.world_mode = None;
            corrupt(&mut report);
            let errs = report.validate();
            assert!(
                errs.iter()
                    .any(|e| e.contains(field) && e.contains("never ran")),
                "{field}: {errs:?}"
            );
        }
        rejected_without_phase("wanted_peak", |r| r.wanted_peak = 1);
        rejected_without_phase("activities_started", |r| r.activities_started = 1);
        rejected_without_phase("interiors_entered", |r| r.interiors_entered = 1);

        // The phase can run in a world with no wanted system, activities or
        // interiors: its documented zeros are still valid when `world_mode`
        // says it ran.
        let mut report = complete_report();
        report.wanted_peak = 0;
        report.activities_started = 0;
        report.interiors_entered = 0;
        assert_eq!(report.validate(), Vec::<String>::new());
    }

    #[test]
    fn a_passed_heist_does_not_finish_until_the_free_roam_phase_completes() {
        let level = level_fixture();
        let mission = passed_mission();
        let camera = street_camera();
        let mut run = SmokeRun::new(5000, None);

        // The frame the heist turns `Passed`: the leg has not run yet, so the
        // run is not over (a pass-through would end it here).
        assert!(
            !run.finished(&mission),
            "a passed heist ended the run before the free-roam leg"
        );

        let mut frames = 0u64;
        while !run.finished(&mission) {
            run.input(&mission, &level, &camera);
            run.tick();
            run.observe(&mission);
            frames += 1;
            assert!(
                frames <= FREE_ROAM_PHASE_FRAMES + 1,
                "the run did not end after the phase's own frame budget"
            );
        }

        assert!(frames > 1, "the run ended on its first frame");
        let drill = run.free_roam.as_ref().expect("the leg ran after the pass");
        assert!(drill.is_done(), "the run ended before the leg completed");

        let report = run.finish();
        assert_eq!(report.errors, Vec::<String>::new(), "{}", report.summary());
        assert_eq!(report.world_mode, Some(WorldMode::Mission));
    }

    #[test]
    fn a_passed_run_still_finishes_at_the_frame_limit() {
        let level = level_fixture();
        let mission = passed_mission();
        let camera = street_camera();
        let mut run = SmokeRun::new(30, None);
        for _ in 0..29 {
            assert!(!run.finished(&mission));
            run.input(&mission, &level, &camera);
            run.tick();
            run.observe(&mission);
        }
        // 29 frames: the leg cannot be done yet and the limit is not reached.
        assert!(!run.finished(&mission));
        run.tick();
        assert!(
            run.finished(&mission),
            "the frame limit must end a run stuck in the free-roam leg"
        );
    }

    #[test]
    fn a_run_with_the_free_roam_phase_disabled_finishes_at_the_pass() {
        let level = level_fixture();
        let mission = passed_mission();
        let camera = street_camera();
        let mut run = SmokeRun::new(5000, None).without_free_roam();

        // Disabled: the pass ends the run exactly as before the leg existed.
        assert!(run.finished(&mission));
        // And the app entry point does not build the leg.
        run.input(&mission, &level, &camera);
        run.tick();
        run.observe(&mission);
        assert!(run.free_roam.is_none(), "a disabled leg must not start");

        let report = run.finish();
        assert_eq!(report.world_mode, None);
        assert_eq!(report.wanted_peak, 0);
        assert_eq!(report.activities_started, 0);
        assert_eq!(report.interiors_entered, 0);
        // The all-zero world block of a deliberately disabled run is valid.
        assert_eq!(report.errors, Vec::<String>::new(), "{}", report.summary());
    }
}
