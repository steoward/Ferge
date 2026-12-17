//! Headless-ish verification harness used by CI and `--smoke`.
//!
//! The run drives the mission with a navigator that reads the live mission
//! state (stage, player position, objective markers, live cops) and steers
//! toward whatever the current objective asks for. Driving the game through its
//! own objective state rather than a fixed frame script means a passing run is
//! real evidence that the mission is completable, and the harness keeps working
//! when the level geometry is retuned.

use std::time::Instant;

use ow_math::Vec3;

use crate::ambient::{
    AmbientConfig, AmbientLife, DEFAULT_MAX_PEDESTRIANS, DEFAULT_MAX_VEHICLES,
};
use crate::camera::{wrap_angle, CameraRig};
use crate::collision::dist_xz;
use crate::geom::MeshBuf;
use crate::input::PlayerInput;
use crate::level::{Level, CASH_PILES, CASH_REQUIRED, CASH_TOTAL, TRAIN_TRIGGER, VAULT_DOOR_Z};
use crate::mission::{Mission, Stage};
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
        ] {
            bounds.check(value, &mut errs);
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
            "frames={} wall={:.2}s sim={:.1}s stage={:?} cash=${} kills={} acc={:.0}% peds={} vehicles={}",
            self.frames,
            self.wall_seconds,
            self.elapsed,
            self.final_stage,
            self.cash,
            self.cops_killed,
            self.accuracy * 100.0,
            self.pedestrians,
            self.vehicles
        )
    }
}

/// Frame budget for a full run. The mission itself takes roughly 90 simulated
/// seconds when played at speed; the run stops early once it passes.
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

    pub fn input(&mut self, mission: &Mission, level: &Level, camera: &CameraRig) -> PlayerInput {
        self.step_ambient(mission, level, camera);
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

    pub fn finished(&self, mission: &Mission) -> bool {
        self.frames >= self.limit || mission.stage == Stage::Passed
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
        self.report.errors = self.report.validate();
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
}

/// Population count as the report's `u32`; a count past `u32::MAX` saturates
/// and is then rejected by the documented bounds.
fn count_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            screenshot: None,
            errors: Vec::new(),
        }
    }

    fn mission() -> Mission {
        Mission::new(&Level::procedural())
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
        assert_eq!(report.validate(), Vec::<String>::new());

        let mut report = complete_report();
        report.frames = u64::MAX;
        report.wall_seconds = f64::MAX;
        report.elapsed = f32::MAX;
        report.accuracy = 1.0;
        report.cash = CASH_TOTAL;
        report.pedestrians = DEFAULT_MAX_PEDESTRIANS as u32;
        report.vehicles = DEFAULT_MAX_VEHICLES as u32;
        assert_eq!(report.validate(), Vec::<String>::new());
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
}
