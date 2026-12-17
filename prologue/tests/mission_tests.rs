//! Mission state-machine tests.
//!
//! Everything here runs headless: no window, no GL. The scripted navigator in
//! `smoke` is reused as a test driver so the tests exercise exactly the same
//! path a real playthrough takes.

use ferge_prologue::actors::{Cop, Player};
use ferge_prologue::audio::Sound;
use ferge_prologue::camera::CameraRig;
use ferge_prologue::input::PlayerInput;
use ferge_prologue::level::{ColliderTag, Level, VAULT_DOOR_Z};
use ferge_prologue::mission::{
    BeatEnd, Checkpoint, DirectorError, InventorySnapshot, Mission, MissionEvent, Stage,
    WeaponSnapshot, HEIST_MISSION_ID,
};
use ferge_prologue::missions::{MissionDef, ObjectiveDef, Record, Reward, Status, Step};
use ferge_prologue::smoke::{SmokeReport, SmokeRun};
use ferge_prologue::weapons::{Inventory, WeaponKind, WeaponSlot};
use ferge_prologue::FIXED_DT;
use ow_gameplay::script::{
    Instruction, NativeRegistry, ScriptError, ScriptManager, ScriptProgramBuilder, ScriptVm,
};
use ow_math::Vec3;

fn assets_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")
}

fn level() -> Level {
    match ferge_prologue::level_data::load_from_json(&assets_root()) {
        Ok(Some(level)) => level,
        _ => Level::procedural(),
    }
}

/// Runs the mission to completion (or until `limit` frames) headlessly,
/// mirroring the app loop: one fixed mission step followed by the script beat.
fn play(limit: u64) -> (Mission, Level, u64) {
    let mut level = level();
    let mut mission = Mission::new(&level);
    let mut camera = CameraRig::new();
    let mut run = SmokeRun::new(limit, None);
    let mut events = Vec::new();
    let mut frames = 0u64;

    while !run.finished(&mission) && frames < limit {
        let input = run.input(&mission, &level, &camera);
        mission.update(FIXED_DT, &input, &mut level, &mut camera, &mut events);
        mission.tick_script(FIXED_DT, &mut events);
        events.clear();
        run.tick();
        run.observe(&mission);
        frames += 1;
    }
    (mission, level, frames)
}

#[test]
fn mission_plays_through_every_stage() {
    let (mission, _level, frames) = play(4_000);

    assert_eq!(
        mission.stage,
        Stage::Passed,
        "mission stopped at {:?} after {frames} frames",
        mission.stage
    );

    let expected = [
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
    // `stage_log` also records retries; check the canonical order survives.
    let mut it = mission.stage_log.iter();
    for stage in expected {
        assert!(
            it.any(|s| *s == stage),
            "stage {:?} never happened; log = {:?}",
            stage,
            mission.stage_log
        );
    }
}

#[test]
fn collecting_the_cash_reaches_the_required_total() {
    let (mission, _level, _frames) = play(4_000);
    assert!(
        mission.cash >= ferge_prologue::level::CASH_REQUIRED,
        "collected ${} but the objective needs ${}",
        mission.cash,
        ferge_prologue::level::CASH_REQUIRED
    );
    assert!(
        mission.cash <= ferge_prologue::level::CASH_TOTAL,
        "collected ${} — more than the ${} the vault holds",
        mission.cash,
        ferge_prologue::level::CASH_TOTAL
    );
    assert_eq!(
        mission.cash_collected.iter().filter(|c| **c).count(),
        3,
        "not every cash pile was collected"
    );
}

#[test]
fn blowing_the_vault_removes_the_door_and_its_geometry() {
    let (mission, level, _frames) = play(4_000);
    assert!(mission.vault_open, "the vault never opened");
    assert!(
        level.colliders.iter().all(|c| c.tag != ColliderTag::Door),
        "a door collider survived the detonation"
    );
    assert!(
        level.colliders.iter().any(|c| c.tag == ColliderTag::OpenDoor),
        "the vault door was not retagged as an open door"
    );
    // The doorway the door stood in no longer stops sight or fire: a shot down
    // the vault corridor must reach past the plane the closed door occupied.
    let shot = ferge_prologue::collision::raycast_level(
        &level,
        Vec3::new(0.0, 1.2, VAULT_DOOR_Z - 8.0),
        Vec3::new(0.0, 0.0, 1.0),
        16.0,
    );
    assert!(
        shot.is_none_or(|h| h.point.z > VAULT_DOOR_Z + 0.3),
        "the opened vault door still blocks a shot through its own doorway: {shot:?}"
    );
    assert!(
        !level.batches.iter().any(|b| b.name.starts_with("vault_door")),
        "the vault door is still in the static batches"
    );
    // The doorway is stance-supporting now, and that is the *only* question that
    // separates an `OpenDoor` from a closed `Door`. It is deliberately not asked
    // with `point_in_solid`: that function tests `tag == Solid` plus the terrain,
    // so a *closed* `Door` passes it too and the assertion could never fail.
    let door_top = level
        .colliders
        .iter()
        .find(|c| c.tag == ColliderTag::OpenDoor)
        .expect("the retag is asserted above")
        .max()
        .y;
    assert!(
        door_top > 3.0,
        "the vault door should be a tall box, got top {door_top}"
    );
    // The probe y and step matter: at y = 4.0 the wall above the opening (top
    // 5.7 m) is still within reach and wins, so the stance question has to be
    // asked from inside the opening. From here a *closed* door reports the floor
    // (0.0) because `Door` is not stance-supporting; only `OpenDoor` reports 3.6.
    assert_eq!(
        level.ground_height(Vec3::new(0.0, 1.0, VAULT_DOOR_Z), 3.0),
        Some(door_top),
        "the opened door must be the stance surface in its own doorway"
    );
}

#[test]
fn the_shootout_kills_the_required_number_of_police() {
    let (mission, _level, _frames) = play(4_000);
    assert!(
        mission.cops_killed >= mission.cops_required,
        "killed {} of the {} police the stage asks for",
        mission.cops_killed,
        mission.cops_required
    );
}

#[test]
fn dying_fails_the_mission_and_the_checkpoint_restores() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    let mut camera = CameraRig::new();
    let mut events = Vec::new();

    // Skip the cold open so a checkpoint exists.
    let mut run = SmokeRun::new(400, None);
    for _ in 0..300 {
        let input = run.input(&mission, &level, &camera);
        mission.update(FIXED_DT, &input, &mut level, &mut camera, &mut events);
        mission.tick_script(FIXED_DT, &mut events);
        events.clear();
        run.tick();
        if mission.stage != Stage::ColdOpen {
            break;
        }
    }
    assert_ne!(mission.stage, Stage::ColdOpen, "the cold open never ended");
    assert!(mission.checkpoint.is_some(), "no checkpoint was recorded");

    let checkpoint_stage = mission.stage;

    // Kill the player the way a bullet would.
    mission.player.health = 0.0;
    mission.player.alive = false;
    let idle = ferge_prologue::input::PlayerInput::default();
    for _ in 0..5 {
        mission.update(FIXED_DT, &idle, &mut level, &mut camera, &mut events);
        mission.tick_script(FIXED_DT, &mut events);
        events.clear();
    }
    assert_eq!(mission.stage, Stage::Failed, "death did not fail the mission");
    assert!(!mission.failed_reason.is_empty(), "no failure reason was set");

    mission.restart_from_checkpoint(&mut level);
    assert_eq!(
        mission.stage, checkpoint_stage,
        "restart did not return to the checkpoint stage"
    );
    assert!(mission.player.alive, "the player is still dead after restart");
    assert!(
        mission.player.health > 50.0,
        "restored with only {:.0} health",
        mission.player.health
    );
    assert!(mission.failed_reason.is_empty(), "the failure reason survived");
}

#[test]
fn the_mission_starts_in_the_cold_open() {
    let level = level();
    let mission = Mission::new(&level);
    assert_eq!(mission.stage, Stage::ColdOpen);
    assert!(
        mission.subtitle_time >= 0.0,
        "the cold open has no subtitle timer"
    );
    assert!(!mission.vault_open);
    assert_eq!(mission.cash, 0);
}

#[test]
fn events_are_emitted_for_audio_and_fx() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    let mut camera = CameraRig::new();
    let mut events = Vec::new();
    let mut run = SmokeRun::new(4_000, None);
    let mut sounds = 0usize;
    let mut shakes = 0usize;

    while !run.finished(&mission) {
        let input = run.input(&mission, &level, &camera);
        mission.update(FIXED_DT, &input, &mut level, &mut camera, &mut events);
        mission.tick_script(FIXED_DT, &mut events);
        for e in &events {
            match e {
                MissionEvent::Sound(_) | MissionEvent::Loop(_) => sounds += 1,
                MissionEvent::Shake(_) => shakes += 1,
                _ => {}
            }
        }
        events.clear();
        run.tick();
        run.observe(&mission);
    }

    assert!(sounds > 0, "the mission never asked for a sound");
    assert!(shakes > 0, "the mission never asked for screen shake");
}

// ---------------------------------------------------------------------------
// Full-mission integration driver
// ---------------------------------------------------------------------------

/// Headless driver that mirrors the app loop: one fixed mission step followed
/// by the OWSC police beat, per frame. `SmokeRun` supplies the input.
struct Harness {
    level: Level,
    mission: Mission,
    camera: CameraRig,
    run: SmokeRun,
    events: Vec<MissionEvent>,
    frames: u64,
    /// Wanted level after every frame that changed it.
    wanted_log: Vec<u32>,
}

impl Harness {
    fn new(limit: u64) -> Self {
        Self::with_level(level(), limit)
    }

    fn with_level(level: Level, limit: u64) -> Self {
        let mission = Mission::new(&level);
        Self {
            wanted_log: vec![mission.wanted.level()],
            level,
            mission,
            camera: CameraRig::new(),
            run: SmokeRun::new(limit, None),
            events: Vec::new(),
            frames: 0,
        }
    }

    fn step(&mut self) {
        self.advance(true);
    }

    /// One frame without the script beat: the pre-fix driver order, kept so a
    /// test can pin that the beat is driven by `tick_script`, not by `update`.
    fn step_without_script(&mut self) {
        self.advance(false);
    }

    fn advance(&mut self, tick_script: bool) {
        let input = self.run.input(&self.mission, &self.level, &self.camera);
        self.mission
            .update(FIXED_DT, &input, &mut self.level, &mut self.camera, &mut self.events);
        if tick_script {
            self.mission.tick_script(FIXED_DT, &mut self.events);
        }
        if self.wanted_log.last().copied() != Some(self.mission.wanted.level()) {
            self.wanted_log.push(self.mission.wanted.level());
        }
        self.events.clear();
        self.run.tick();
        self.run.observe(&self.mission);
        self.frames += 1;
    }

    /// Steps with the player kept alive, so stage flow can be tested without
    /// depending on the shootout's combat balance.
    fn step_immortal(&mut self) {
        self.step();
        if self.mission.stage.is_playing() {
            self.mission.player.alive = true;
            self.mission.player.health = 100.0;
            self.mission.player.actor.health = 100.0;
        }
    }

    fn run_until_immortal(&mut self, limit: u64, stop: impl FnMut(&Mission) -> bool) -> bool {
        let mut stop = stop;
        while self.frames < limit {
            if stop(&self.mission) {
                return true;
            }
            self.step_immortal();
        }
        stop(&self.mission)
    }

    /// Steps until `stop` holds (checked before each step) or `limit` frames
    /// were simulated. Returns whether `stop` was reached.
    fn run_until(&mut self, limit: u64, mut stop: impl FnMut(&Mission) -> bool) -> bool {
        while self.frames < limit {
            if stop(&self.mission) {
                return true;
            }
            self.step();
        }
        stop(&self.mission)
    }
}

#[test]
fn full_playthrough_reaches_every_stage_with_the_scripted_police_beat() {
    // The player is kept alive on purpose: this test owns stage sequencing and
    // the script beat, while combat survivability is the smoke test's job.
    let mut h = Harness::new(4_000);
    assert!(
        h.run_until_immortal(4_000, |m| m.stage == Stage::Passed),
        "mission stopped at {:?} after {} frames",
        h.mission.stage,
        h.frames
    );

    // Every canonical stage happened, in order.
    let mut it = h.mission.stage_log.iter();
    for stage in SmokeReport::EXPECTED {
        assert!(
            it.any(|s| *s == stage),
            "stage {stage:?} never happened; log = {:?}",
            h.mission.stage_log
        );
    }

    // The script-VM police beat escalates the wanted level 0 -> 3 -> 4.
    assert_eq!(h.mission.wanted.level(), 4, "the police beat left wanted at {}", h.mission.wanted.level());
    let escalations: Vec<u32> = h
        .wanted_log
        .windows(2)
        .filter(|w| w[1] > w[0])
        .map(|w| w[1])
        .collect();
    assert_eq!(escalations, vec![3, 4], "wanted changes = {:?}", h.wanted_log);
}

#[test]
fn wanted_resets_on_failure_and_the_checkpoint_restores_the_run() {
    let mut h = Harness::new(4_000);

    // Police arrival: the checkpoint is saved before the beat runs.
    assert!(
        h.run_until(4_000, |m| m.stage == Stage::PoliceArrival),
        "never reached the police arrival: {:?} after {} frames",
        h.mission.stage,
        h.frames
    );
    let arrival = h.mission.checkpoint.clone().expect("arrival checkpoint");
    assert_eq!(arrival.stage, Stage::PoliceArrival);
    assert_eq!(arrival.wanted, 0, "the arrival checkpoint predates the beat");

    // 4 s: the beat arms after the 3 s opening line and needs both phases,
    // and the stage ends at 5 s, so this stays inside the arrival.
    for _ in 0..240 {
        h.step();
    }
    assert_eq!(h.mission.stage, Stage::PoliceArrival);
    assert_eq!(h.mission.wanted.level(), 4, "the beat did not escalate");

    // Death drops the stars; restarting at the arrival checkpoint resets the
    // wanted level to the checkpoint's zero and re-runs the beat from the top.
    h.mission.player.alive = false;
    h.mission.player.health = 0.0;
    h.step();
    assert_eq!(h.mission.stage, Stage::Failed);
    assert_eq!(h.mission.wanted.level(), 0);
    let _ = h.mission.restart_from_checkpoint(&mut h.level);
    assert_eq!(h.mission.stage, Stage::PoliceArrival);
    assert_eq!(h.mission.wanted.level(), 0, "the checkpoint must reset the wanted level");
    for _ in 0..240 {
        h.step();
    }
    assert_eq!(h.mission.wanted.level(), 4, "the beat did not re-run after the restart");

    // Continue to the street checkpoint: it carries the beat's result.
    assert!(
        h.run_until(4_000, |m| m.stage == Stage::StreetShootout),
        "never reached the shootout: {:?} after {} frames",
        h.mission.stage,
        h.frames
    );
    let checkpoint = h.mission.checkpoint.clone().expect("street checkpoint");
    assert_eq!(checkpoint.stage, Stage::StreetShootout);
    assert_eq!(checkpoint.wanted, 4);
    assert!(checkpoint.vault_open, "the vault was already blown before the street");
    assert_eq!(h.mission.wanted.level(), 4);

    // Death zeroes the stars for the fail screen and tears the beat down.
    h.mission.player.health = 0.0;
    h.mission.player.alive = false;
    h.step();
    assert_eq!(h.mission.stage, Stage::Failed);
    assert_eq!(h.mission.wanted.level(), 0, "the fail screen must not keep the stars");
    assert!(!h.mission.failed_reason.is_empty());
    assert_eq!(h.mission.objective, "MISSION FAILED");

    // Restarting restores the checkpoint, not the fail screen's zero stars.
    let events = h.mission.restart_from_checkpoint(&mut h.level);
    assert!(events.iter().any(|e| matches!(e, MissionEvent::LevelDirty)));
    assert_eq!(h.mission.stage, Stage::StreetShootout);
    assert_eq!(h.mission.wanted.level(), checkpoint.wanted);
    assert!(h.mission.vault_open);
    assert!(h.mission.player.alive);
    assert!(h.mission.player.health >= 45.0);
    assert!(!h.mission.cops.is_empty(), "the shootout has nobody to fight after restart");
    assert!(h.mission.pursuits.is_empty(), "pursuit cars survived the restart");
    // The police line is rebuilt from the wanted response (wave slots onto the
    // level's staging markers), not left over from the failed attempt.
    let wave = h
        .mission
        .wanted
        .waves()
        .first()
        .expect("the restored level owns a response wave");
    let (cruisers, foot) = (wave.cruisers() as usize, wave.foot_cops() as usize);
    assert_eq!(h.mission.police_cars.len(), cruisers, "cruisers were not rebuilt");
    assert_eq!(h.mission.cops.len(), foot, "foot cops were not rebuilt");
    let car_slots = h
        .level
        .markers_of(ferge_prologue::level::MarkerKind::CopSpawn)
        .filter(|m| m.name.starts_with("police_car"))
        .count();
    let cover_slots = h
        .level
        .markers_of(ferge_prologue::level::MarkerKind::CopSpawn)
        .filter(|m| !m.name.starts_with("police_car"))
        .count();
    assert!(
        cruisers <= car_slots && foot <= cover_slots,
        "the response outgrew the level's staging markers"
    );
    assert_eq!(h.mission.hostages.len(), 3, "hostages were not respawned");
    assert_eq!(h.mission.train.speed, 0.0, "the train kept running after restart");
    assert_eq!(h.mission.time_scale, 1.0);
    assert!(h.mission.failed_reason.is_empty());
}

#[test]
fn checkpoint_round_trips_wanted_vault_and_weapon_state() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    let checkpoint = Checkpoint {
        stage: Stage::StreetShootout,
        pos: Vec3::new(0.0, 0.0, -10.0),
        yaw: 1.25,
        health: 63.0,
        cash: 123_456,
        magazine: 17,
        reserve: 211,
        inventory: None,
        vault_open: true,
        collected: [true, false, true],
        cops_killed: 4,
        in_vehicle: false,
        car_pos: Vec3::new(1.0, 0.4, -40.0),
        car_yaw: 0.5,
        wanted: 4,
        shots_fired: 0,
        shots_hit: 0,
        reloads: [0.0; WeaponSlot::COUNT],
    };
    mission.checkpoint = Some(checkpoint.clone());
    // Corrupt the live state: the restore must bring it back from the checkpoint.
    mission.wanted.force_level(0);
    mission.vault_open = false;
    mission.cash = 0;
    mission.cash_collected = [false; 3];

    let events = mission.restart_from_checkpoint(&mut level);

    assert_eq!(mission.stage, Stage::StreetShootout);
    assert_eq!(mission.wanted.level(), checkpoint.wanted);
    assert_eq!(mission.vault_open, checkpoint.vault_open);
    assert_eq!(mission.cash, checkpoint.cash);
    assert_eq!(mission.cash_collected, checkpoint.collected);
    assert_eq!(mission.weapon_mut().in_magazine, checkpoint.magazine);
    assert_eq!(mission.weapon_mut().reserve, checkpoint.reserve);
    assert_eq!(mission.cops_killed, checkpoint.cops_killed);
    assert_eq!(mission.player.health, checkpoint.health);
    assert!((mission.car.pos() - checkpoint.car_pos).length() < 1e-4);
    // Restoring an open-vault checkpoint re-opens the level door...
    assert!(
        level.colliders.iter().all(|c| c.tag != ColliderTag::Door),
        "the vault door is still a door after restoring an open checkpoint"
    );
    assert!(
        level.colliders.iter().any(|c| c.tag == ColliderTag::OpenDoor),
        "the restored checkpoint left the vault door closed"
    );
    // ...and a street checkpoint rebuilds the police line.
    assert!(!mission.cops.is_empty());
    assert!(events.iter().any(|e| matches!(e, MissionEvent::LevelDirty)));
}

#[test]
fn opening_the_vault_twice_is_a_no_op() {
    // The retag looks idempotent — `open_vault` only rewrites `Door` — but nothing
    // pinned it, and a second pass runs on every restart from an open checkpoint.
    // What would break silently: a level that gained a second `OpenDoor`, lost the
    // first one, resurrected the door geometry or emitted `LevelDirty` twice.
    let mut level = level();
    let mut mission = Mission::new(&level);
    mission.checkpoint = Some(Checkpoint {
        stage: Stage::StreetShootout,
        pos: Vec3::new(0.0, 0.0, -10.0),
        yaw: 1.25,
        health: 63.0,
        cash: 123_456,
        magazine: 17,
        reserve: 211,
        inventory: None,
        vault_open: true,
        collected: [true, false, true],
        cops_killed: 4,
        in_vehicle: false,
        car_pos: Vec3::new(1.0, 0.4, -40.0),
        car_yaw: 0.5,
        wanted: 4,
        shots_fired: 0,
        shots_hit: 0,
        reloads: [0.0; WeaponSlot::COUNT],
    });

    for pass in 1..=2 {
        let events = mission.restart_from_checkpoint(&mut level);
        assert_eq!(
            level
                .colliders
                .iter()
                .filter(|c| c.tag == ColliderTag::OpenDoor)
                .count(),
            1,
            "pass {pass}: the vault door must be exactly one open door"
        );
        assert!(
            level.colliders.iter().all(|c| c.tag != ColliderTag::Door),
            "pass {pass}: a closed door survived the restart"
        );
        assert!(
            !level.batches.iter().any(|b| b.name.starts_with("vault_door")),
            "pass {pass}: the door geometry came back"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, MissionEvent::LevelDirty))
                .count(),
            1,
            "pass {pass}: exactly one upload per restart"
        );
        assert!(mission.vault_open, "pass {pass}: the vault closed itself");
    }
}

#[test]
fn checkpoint_restores_a_switched_inventory() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    mission.checkpoint = Some(Checkpoint {
        stage: Stage::StreetShootout,
        pos: Vec3::new(0.0, 0.0, -10.0),
        yaw: 1.25,
        health: 63.0,
        cash: 123_456,
        magazine: 6,
        reserve: 36,
        inventory: Some(InventorySnapshot {
            slots: [
                Some(WeaponSnapshot {
                    kind: WeaponKind::Pistol,
                    magazine: 4,
                    reserve: 55,
                }),
                Some(WeaponSnapshot {
                    kind: WeaponKind::Rifle,
                    magazine: 29,
                    reserve: 180,
                }),
                Some(WeaponSnapshot {
                    kind: WeaponKind::Shotgun,
                    magazine: 6,
                    reserve: 36,
                }),
            ],
            current: WeaponSlot::Pickup,
        }),
        vault_open: true,
        collected: [true, false, true],
        cops_killed: 4,
        in_vehicle: false,
        car_pos: Vec3::new(1.0, 0.4, -40.0),
        car_yaw: 0.5,
        wanted: 4,
        shots_fired: 0,
        shots_hit: 0,
        reloads: [0.0; WeaponSlot::COUNT],
    });

    // Wreck the live inventory: the restart must rebuild every slot.
    mission.inventory = Inventory::with_only(WeaponKind::Pistol);
    let _ = mission.restart_from_checkpoint(&mut level);

    assert_eq!(mission.inventory.current_slot(), WeaponSlot::Pickup);
    assert_eq!(mission.weapon().kind, WeaponKind::Shotgun);
    let pistol = mission.inventory.slot(WeaponSlot::Pistol).expect("pistol");
    assert_eq!(pistol.in_magazine, 4);
    assert_eq!(pistol.reserve, 55);
    let rifle = mission.inventory.slot(WeaponSlot::Carbine).expect("rifle");
    assert_eq!(rifle.in_magazine, 29);
    assert_eq!(rifle.reserve, 180);
}

#[test]
fn a_street_quick_load_does_not_respawn_an_owned_pickup() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    let owned = Checkpoint {
        stage: Stage::StreetShootout,
        pos: Vec3::new(0.0, 0.0, -10.0),
        yaw: 1.25,
        health: 63.0,
        cash: 123_456,
        magazine: 6,
        reserve: 36,
        inventory: Some(InventorySnapshot {
            slots: [
                Some(WeaponSnapshot {
                    kind: WeaponKind::Pistol,
                    magazine: 12,
                    reserve: 120,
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
        }),
        vault_open: true,
        collected: [true, false, true],
        cops_killed: 4,
        in_vehicle: false,
        car_pos: Vec3::new(1.0, 0.4, -40.0),
        car_yaw: 0.5,
        wanted: 4,
        shots_fired: 0,
        shots_hit: 0,
        reloads: [0.0; WeaponSlot::COUNT],
    };
    mission.checkpoint = Some(owned.clone());
    let _ = mission.restart_from_checkpoint(&mut level);
    assert!(
        mission.pickups.is_empty(),
        "a restored inventory that owns the shotgun must not respawn the pickup: {:?}",
        mission.pickups
    );

    // A legacy checkpoint (no inventory) keeps the old behaviour: the
    // pickup spawns again.
    let mut legacy = owned;
    legacy.inventory = None;
    mission.checkpoint = Some(legacy);
    let _ = mission.restart_from_checkpoint(&mut level);
    assert!(
        mission
            .pickups
            .iter()
            .any(|p| p.kind == WeaponKind::Shotgun),
        "a legacy checkpoint must keep the old spawn"
    );
}

#[test]
fn destroyed_getaway_truck_fails_with_an_explosion_and_restart_rebuilds_it() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    mission.checkpoint = Some(Checkpoint {
        stage: Stage::Getaway,
        pos: Vec3::new(0.0, 0.0, -45.0),
        yaw: std::f32::consts::PI,
        health: 88.0,
        cash: 179_000,
        magazine: 12,
        reserve: 180,
        inventory: None,
        vault_open: true,
        collected: [true; 3],
        cops_killed: 6,
        in_vehicle: true,
        car_pos: Vec3::new(0.0, 0.4, -50.0),
        car_yaw: std::f32::consts::PI,
        wanted: 4,
        shots_fired: 0,
        shots_hit: 0,
        reloads: [0.0; WeaponSlot::COUNT],
    });
    mission.stage = Stage::Getaway;
    mission.in_vehicle = true;
    mission.wanted.force_level(4);
    mission.car.destroyed = true;

    let mut camera = CameraRig::new();
    let mut events = Vec::new();
    mission.update(FIXED_DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);

    assert_eq!(mission.stage, Stage::Failed);
    assert!(mission.failed_reason.contains("truck"), "reason = {}", mission.failed_reason);
    assert_eq!(mission.wanted.level(), 0);
    assert!(events.iter().any(|e| matches!(e, MissionEvent::Explosion(_))));

    mission.restart_from_checkpoint(&mut level);
    assert_eq!(mission.stage, Stage::Getaway);
    assert!(!mission.car.destroyed, "the restarted SUV is still wrecked");
    assert!(mission.car.health > 0.0);
    assert!(mission.in_vehicle);
    assert_eq!(mission.wanted.level(), 4);
    assert!(mission.player.alive);
}

#[test]
fn a_player_shot_hits_the_nearest_cop_once() {
    let mut level = Level::procedural();
    let mut mission = Mission::new(&level);
    mission.stage = Stage::StreetShootout;
    mission.cops = vec![
        Cop::new(Vec3::new(0.0, 0.0, 14.0), 0.0, Vec3::ZERO),
        Cop::new(Vec3::new(0.0, 0.0, 10.0), 0.0, Vec3::ZERO),
    ];
    let mut camera = CameraRig::new();
    camera.yaw = 0.0;
    camera.pitch = 0.0;
    let mut events = Vec::new();
    let input = PlayerInput {
        aim: true,
        shoot: true,
        ..PlayerInput::default()
    };

    mission.update(FIXED_DT, &input, &mut level, &mut camera, &mut events);

    assert_eq!(mission.weapon_mut().shots_fired, 1, "one trigger frame must fire once");
    assert_eq!(mission.weapon_mut().shots_hit, 1, "the shot must land");
    assert_eq!(mission.cops[1].actor.hits, 1, "the nearest cop takes exactly one hit");
    assert_eq!(mission.cops[0].actor.hits, 0, "the cop behind must stay untouched");
    let blood = events
        .iter()
        .filter(|e| matches!(e, MissionEvent::Blood(..)))
        .count();
    assert_eq!(blood, 1, "damage FX must fire exactly once");
}

#[test]
fn a_double_death_and_restart_cycle_keeps_the_checkpoint_state() {
    // Restart is an Option replacement, not a rewind: a second death/restart
    // cycle must restore exactly the same checkpoint, not a half-torn-down
    // one (the beat, inventory and wanted are all rebuilt per restart).
    let mut h = Harness::new(4_000);
    assert!(
        h.run_until(4_000, |m| m.stage == Stage::StreetShootout),
        "never reached the shootout: {:?} after {} frames",
        h.mission.stage,
        h.frames
    );
    let checkpoint = h.mission.checkpoint.clone().expect("street checkpoint");
    let shots = h.mission.inventory_shots();

    for cycle in 1..=2 {
        h.mission.player.alive = false;
        h.mission.player.health = 0.0;
        h.step();
        assert_eq!(h.mission.stage, Stage::Failed, "cycle {cycle}");
        assert_eq!(h.mission.wanted.level(), 0, "cycle {cycle}: fail must drop the stars");

        let _ = h.mission.restart_from_checkpoint(&mut h.level);

        assert_eq!(h.mission.stage, Stage::StreetShootout, "cycle {cycle}");
        assert!(h.mission.player.alive, "cycle {cycle}: player still dead");
        assert!(h.mission.player.health > 0.0, "cycle {cycle}: no health");
        assert_eq!(h.mission.wanted.level(), checkpoint.wanted, "cycle {cycle}: wanted");
        assert_eq!(h.mission.vault_open, checkpoint.vault_open, "cycle {cycle}: vault");
        assert!(!h.mission.cops.is_empty(), "cycle {cycle}: no police line");
        assert_eq!(
            h.mission.inventory_shots(),
            shots,
            "cycle {cycle}: the shootout statistics were lost"
        );
    }
}

// ---------------------------------------------------------------------------
// Script-beat driving (qa-prologue-v2 F5)
// ---------------------------------------------------------------------------

#[test]
fn the_driver_ticks_the_police_beat_after_update() {
    // Two identical runs parked at the police arrival: only the script tick
    // can distinguish them, since the stage lasts five seconds and this test
    // simulates four.
    let mut ticking = Harness::new(4_000);
    assert!(
        ticking.run_until(4_000, |m| m.stage == Stage::PoliceArrival),
        "never reached the police arrival: {:?} after {} frames",
        ticking.mission.stage,
        ticking.frames
    );
    let mut silent = Harness::new(4_000);
    assert!(
        silent.run_until(4_000, |m| m.stage == Stage::PoliceArrival),
        "never reached the police arrival: {:?} after {} frames",
        silent.mission.stage,
        silent.frames
    );
    assert_eq!(ticking.wanted_log, vec![0]);
    assert_eq!(silent.wanted_log, vec![0]);

    for _ in 0..240 {
        ticking.step();
        silent.step_without_script();
    }
    assert_eq!(ticking.mission.stage, Stage::PoliceArrival);
    assert_eq!(silent.mission.stage, Stage::PoliceArrival);
    assert_eq!(
        ticking.wanted_log,
        vec![0, 3, 4],
        "the app-ordered driver must run both beat phases"
    );
    assert_eq!(
        silent.wanted_log,
        vec![0],
        "update() alone must not drive the script beat"
    );
    assert_eq!(ticking.mission.wanted.level(), 4);
    assert_eq!(silent.mission.wanted.level(), 0);
}

// ---------------------------------------------------------------------------
// Beat VM faults (qa-prologue-v2 F6)
// ---------------------------------------------------------------------------

#[test]
fn a_faulted_beat_fiber_is_named_in_the_beat_end_not_just_truncated() {
    // Drive a real beat: a VM that divides by zero on its first tick. The
    // manager reports the fiber before dropping it, exactly as it does for the
    // mission's police beat.
    let mut faulting = ScriptProgramBuilder::new();
    faulting
        .emit(Instruction::PushInt(1))
        .emit(Instruction::PushInt(0))
        .emit(Instruction::Div)
        .emit(Instruction::Return);
    let mut manager = ScriptManager::new();
    manager.spawn_vm(
        "ProloguePoliceArrival",
        ScriptVm::new(faulting.build(), NativeRegistry::new()),
    );

    let finished = manager.update(FIXED_DT);
    assert_eq!(manager.active_fiber_count(), 0, "the fault ends the fiber");
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0].name, "ProloguePoliceArrival");
    assert_eq!(finished[0].last_error, Some(ScriptError::DivisionByZero));

    let end = BeatEnd::classify(0, &finished);
    assert_eq!(
        end,
        BeatEnd::Faulted {
            fiber: "ProloguePoliceArrival".to_string(),
            error: ScriptError::DivisionByZero,
        },
        "a faulted fiber must be named, not reported as a bare truncation"
    );
    assert_ne!(end, BeatEnd::Truncated);

    // Control: the same beat without a fault, after both escalation phases,
    // is Completed - the fault branch must not swallow the clean path.
    let mut clean = ScriptProgramBuilder::new();
    clean.emit(Instruction::PushInt(4)).emit(Instruction::Return);
    let mut manager = ScriptManager::new();
    manager.spawn_vm(
        "ProloguePoliceArrival",
        ScriptVm::new(clean.build(), NativeRegistry::new()),
    );
    let finished = manager.update(FIXED_DT);
    assert_eq!(manager.active_fiber_count(), 0);
    assert_eq!(finished[0].last_error, None);
    assert_eq!(BeatEnd::classify(4, &finished), BeatEnd::Completed);

    // A beat that ended early with no reported fault is still Truncated:
    // absence of a fault is not invented into one.
    assert_eq!(BeatEnd::classify(0, &[]), BeatEnd::Truncated);
}

// ---------------------------------------------------------------------------
// Mission <-> weapon seams (qa-mission-weapons F1/F2/F4/F5/F9)
// ---------------------------------------------------------------------------

#[test]
fn checkpoint_restart_keeps_the_shootout_statistics() {
    let mut h = Harness::new(4_000);
    assert!(
        h.run_until_immortal(4_000, |m| m.stage == Stage::Getaway),
        "never reached the getaway: {:?} after {} frames",
        h.mission.stage,
        h.frames
    );
    let checkpoint = h.mission.checkpoint.clone().expect("getaway checkpoint");
    assert_eq!(checkpoint.stage, Stage::Getaway);
    let fired = h.mission.weapon_mut().shots_fired;
    let hit = h.mission.weapon_mut().shots_hit;
    let accuracy = h.mission.accuracy();
    assert!(fired > 0, "the shootout before the getaway never fired");
    assert!(hit > 0, "the smoke navigator never landed a shot");

    // Die in the getaway: the restart must keep the shootout's accuracy.
    h.mission.player.alive = false;
    h.mission.player.health = 0.0;
    h.step();
    assert_eq!(h.mission.stage, Stage::Failed);
    assert_eq!(h.mission.wanted.level(), 0);

    let _ = h.mission.restart_from_checkpoint(&mut h.level);
    assert_eq!(h.mission.stage, Stage::Getaway);
    assert_eq!(h.mission.weapon_mut().shots_fired, fired, "restart lost shots fired");
    assert_eq!(h.mission.weapon_mut().shots_hit, hit, "restart lost shots hit");
    assert!(
        (h.mission.accuracy() - accuracy).abs() < 1e-6,
        "accuracy {} instead of {accuracy}",
        h.mission.accuracy()
    );
}

#[test]
fn checkpoint_restart_returns_recoil_and_restores_the_aim() {
    let mut h = Harness::new(4_000);
    assert!(
        h.run_until_immortal(4_000, |m| m.stage == Stage::StreetShootout),
        "never reached the shootout: {:?} after {} frames",
        h.mission.stage,
        h.frames
    );
    let checkpoint = h.mission.checkpoint.clone().expect("street checkpoint");
    assert_eq!(checkpoint.stage, Stage::StreetShootout);
    // No shot has fired yet, so the camera carries no recoil at this point.
    let baseline_pitch = h.camera.pitch;
    let mut events = Vec::new();

    // One trigger frame with no look input: only recoil may move the aim.
    let fire = PlayerInput {
        shoot: true,
        ..PlayerInput::default()
    };
    let fired = h.mission.weapon_mut().shots_fired;
    h.mission
        .update(FIXED_DT, &fire, &mut h.level, &mut h.camera, &mut events);
    assert_eq!(h.mission.weapon_mut().shots_fired, fired + 1, "the trigger frame must fire");
    // The kick is angular velocity; the next tick turns it into an offset the
    // mission applies to the camera.
    h.mission
        .update(FIXED_DT, &PlayerInput::default(), &mut h.level, &mut h.camera, &mut events);
    let punched = h.camera.pitch;
    assert!(
        punched > baseline_pitch + 1e-6,
        "the shot must punch the aim: {punched} vs {baseline_pitch}"
    );

    // Death, then the app's restart frame followed by one idle update.
    h.mission.player.alive = false;
    h.mission.player.health = 0.0;
    h.mission
        .update(FIXED_DT, &PlayerInput::default(), &mut h.level, &mut h.camera, &mut events);
    assert_eq!(h.mission.stage, Stage::Failed);
    let _ = h.mission.restart_from_checkpoint(&mut h.level);
    h.mission
        .update(FIXED_DT, &PlayerInput::default(), &mut h.level, &mut h.camera, &mut events);

    assert!(
        (h.camera.pitch - baseline_pitch).abs() < 1e-4,
        "the applied recoil was not given back: {} vs {baseline_pitch}",
        h.camera.pitch
    );
    assert!(
        (h.camera.yaw - checkpoint.yaw).abs() < 1e-4,
        "the aim was not reset to the checkpoint yaw: {} vs {}",
        h.camera.yaw,
        checkpoint.yaw
    );
}

#[test]
fn a_trigger_held_across_a_stage_transition_does_not_buffer_a_shot() {
    let mut level = Level::procedural();
    let mut mission = Mission::new(&level);
    mission.stage = Stage::CollectCash;
    mission.inventory = Inventory::with_only(WeaponKind::Pistol); // semi-auto: the latch decides
    let mut camera = CameraRig::new();
    let mut events = Vec::new();
    let held = PlayerInput {
        shoot: true,
        ..PlayerInput::default()
    };

    // Held outside the shootout: the latch is re-based, nothing is buffered.
    mission.update(FIXED_DT, &held, &mut level, &mut camera, &mut events);
    assert_eq!(mission.weapon_mut().shots_fired, 0);

    // Enter the shootout still holding: no shot without a fresh press.
    mission.stage = Stage::StreetShootout;
    mission.update(FIXED_DT, &held, &mut level, &mut camera, &mut events);
    assert_eq!(
        mission.weapon_mut().shots_fired, 0,
        "a trigger held through the transition must not fire on entry"
    );

    // Releasing drops the press made outside the shootout.
    mission.update(FIXED_DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
    assert_eq!(mission.weapon_mut().shots_fired, 0);

    // A fresh press fires exactly once; holding does not refire a semi.
    mission.update(FIXED_DT, &held, &mut level, &mut camera, &mut events);
    assert_eq!(mission.weapon_mut().shots_fired, 1);
    mission.update(FIXED_DT, &held, &mut level, &mut camera, &mut events);
    assert_eq!(mission.weapon_mut().shots_fired, 1, "holding refired a semi-auto");
}

#[test]
fn companion_fire_stops_when_the_shootout_ends() {
    let mut level = Level::procedural();
    let mut mission = Mission::new(&level);
    mission.player = Player::new(Vec3::new(0.0, 0.0, -100.0), 0.0);
    let place = |m: &mut Mission| {
        m.trevor.actor.feet = Vec3::new(-1.0, 0.0, -101.0);
        m.brad.actor.feet = Vec3::new(1.0, 0.0, -101.0);
        m.cops = vec![Cop::new(
            Vec3::new(0.0, 0.0, -98.0),
            0.0,
            Vec3::new(0.0, 0.0, -98.0),
        )];
    };
    let mut camera = CameraRig::new();
    let mut events = Vec::new();

    // Control: in the shootout the companions do engage the cop.
    mission.stage = Stage::StreetShootout;
    place(&mut mission);
    mission.trevor.fighting = true;
    mission.brad.fighting = true;
    for _ in 0..240 {
        mission.player.health = 100.0;
        mission.player.actor.health = 100.0;
        mission
            .update(FIXED_DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        events.clear();
    }
    assert!(
        mission.cops[0].actor.health < 100.0,
        "control: companions never engaged in the shootout"
    );

    // The same setup after the shootout must not keep killing cops.
    let kills = mission.cops_killed;
    mission.stage = Stage::Getaway;
    place(&mut mission);
    mission.trevor.fighting = true;
    mission.brad.fighting = true;
    for _ in 0..240 {
        mission.player.health = 100.0;
        mission.player.actor.health = 100.0;
        mission
            .update(FIXED_DT, &PlayerInput::default(), &mut level, &mut camera, &mut events);
        events.clear();
    }
    assert!(!mission.trevor.fighting && !mission.brad.fighting);
    assert_eq!(
        mission.cops[0].actor.health, 100.0,
        "companions kept fighting after the shootout"
    );
    assert_eq!(mission.cops_killed, kills, "a post-shootout kill inflated the count");
}

#[test]
fn weapon_events_are_drained_outside_the_shootout() {
    let mut h = Harness::new(4_000);
    assert!(
        h.run_until_immortal(4_000, |m| m.stage == Stage::Getaway),
        "never reached the getaway: {:?} after {} frames",
        h.mission.stage,
        h.frames
    );

    // Start a reload in the getaway: weapon.tick queues its events in every
    // stage, so they must be drained every frame instead of sitting in the
    // bounded queue until a restart replaces the weapon.
    h.mission.weapon_mut().in_magazine = 1;
    h.mission.weapon_mut().reserve = 90;
    h.mission.weapon_mut().begin_reload();
    assert!(h.mission.weapon_mut().is_reloading());

    for frame in 0..140 {
        h.step_immortal();
        assert!(
            h.mission.weapon_mut().events().is_empty(),
            "queued weapon events survived frame {frame}"
        );
    }
    assert!(!h.mission.weapon_mut().is_reloading(), "the reload never finished");
}

// ---------------------------------------------------------------------------
// Siren bed across a checkpoint restart (mission audit)
// ---------------------------------------------------------------------------

/// A checkpoint shaped like the ones the mission saves on stage entry.
fn restore_point(stage: Stage, wanted: u32) -> Checkpoint {
    Checkpoint {
        stage,
        pos: Vec3::new(0.0, 0.0, -10.0),
        yaw: 1.25,
        health: 63.0,
        cash: 123_456,
        magazine: 17,
        reserve: 211,
        inventory: None,
        vault_open: true,
        collected: [true, false, true],
        cops_killed: 4,
        in_vehicle: false,
        car_pos: Vec3::new(1.0, 0.4, -40.0),
        car_yaw: 0.5,
        wanted,
        shots_fired: 0,
        shots_hit: 0,
        reloads: [0.0; WeaponSlot::COUNT],
    }
}

fn siren_loops(events: &[MissionEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, MissionEvent::Loop(Sound::Siren)))
        .count()
}

fn siren_stops(events: &[MissionEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, MissionEvent::StopLoop(Sound::Siren)))
        .count()
}

#[test]
fn a_street_restart_restarts_the_siren_exactly_once() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    mission.checkpoint = Some(restore_point(Stage::StreetShootout, 4));

    // Dying in the street fight stops the siren for the fail screen.
    mission.stage = Stage::StreetShootout;
    mission.wanted.force_level(4);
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
    assert_eq!(
        siren_stops(&events),
        1,
        "the fail screen must stop the siren: {events:?}"
    );

    // The shootout has no police-arrival frame to restart the siren, so the
    // restart itself must. Exactly one request: the audio loop call is
    // idempotent, so a second one would not stack - but the count is the pin.
    let events = mission.restart_from_checkpoint(&mut level);
    assert_eq!(mission.stage, Stage::StreetShootout);
    assert_eq!(
        siren_loops(&events),
        1,
        "a street restart must restart the siren exactly once: {events:?}"
    );
    assert_eq!(
        siren_stops(&events),
        0,
        "a restart must not stop a siren it did not start: {events:?}"
    );
}

#[test]
fn a_non_police_restart_does_not_restart_the_siren() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    mission.checkpoint = Some(restore_point(Stage::CollectCash, 0));

    let events = mission.restart_from_checkpoint(&mut level);

    assert_eq!(mission.stage, Stage::CollectCash);
    assert_eq!(
        siren_loops(&events),
        0,
        "a non-police restart must not start the siren: {events:?}"
    );
    assert_eq!(
        siren_stops(&events),
        0,
        "a non-police restart must not touch the siren: {events:?}"
    );
}

// ---------------------------------------------------------------------------
// Pursuit cruisers share the getaway SUV's handling
// ---------------------------------------------------------------------------

/// Enters the getaway SUV through the real update path and returns the
/// cruisers it spawned.
fn spawn_getaway_pursuits(
    handling: Option<ow_gameplay::handling::HandlingConfig>,
) -> Vec<ferge_prologue::vehicles::PursuitCar> {
    let mut level = Level::procedural();
    let mut mission = Mission::with_suv_handling(&level, handling);
    mission.stage = Stage::Getaway;
    // Next to the SUV, so the on-foot branch enters it and spawns the cruisers.
    mission.player = Player::new(mission.car.pos(), 0.0);
    let mut camera = CameraRig::new();
    let mut events = Vec::new();
    mission.update(
        FIXED_DT,
        &PlayerInput::default(),
        &mut level,
        &mut camera,
        &mut events,
    );
    mission.pursuits
}

#[test]
fn pursuit_cruisers_spawn_with_the_missions_configured_handling() {
    use ferge_prologue::vehicles::Car;
    use ow_gameplay::handling::{ChassisGeometry, HandlingConfig};

    // Distinct from the SUV baseline in every pinned dimension, so a cruiser
    // built with `PursuitCar::new` (None) cannot pass by accident.
    let configured = HandlingConfig {
        mass: 2600.0,
        gear_ratios: [-2.5, 3.1, 2.0, 1.4, 1.05, 0.85, 0.7],
        chassis: ChassisGeometry {
            track: 1.92,
            wheelbase: 3.05,
            wheel_radius: 0.41,
            mount_height: 0.42,
        },
        ..HandlingConfig::default()
    };
    let baseline = Car::suv_handling();
    assert_ne!(configured.mass, baseline.mass);
    assert_ne!(configured.gear_ratios, baseline.gear_ratios);
    assert_ne!(configured.chassis, baseline.chassis);

    let pursuits = spawn_getaway_pursuits(Some(configured.clone()));
    assert!(!pursuits.is_empty(), "entering the SUV must spawn cruisers");
    for (i, p) in pursuits.iter().enumerate() {
        let handling = &p.car.vehicle.handling;
        assert_eq!(handling.mass, configured.mass, "cruiser {i} mass");
        assert_eq!(
            handling.gear_ratios, configured.gear_ratios,
            "cruiser {i} gear ratios"
        );
        assert_eq!(handling.chassis, configured.chassis, "cruiser {i} chassis");
    }

    // Control: a default mission keeps the SUV baseline exactly as before.
    let pursuits = spawn_getaway_pursuits(None);
    assert!(!pursuits.is_empty(), "entering the SUV must spawn cruisers");
    for (i, p) in pursuits.iter().enumerate() {
        let handling = &p.car.vehicle.handling;
        assert_eq!(handling.mass, baseline.mass, "default cruiser {i} mass");
        assert_eq!(
            handling.gear_ratios, baseline.gear_ratios,
            "default cruiser {i} gear ratios"
        );
        assert_eq!(
            handling.chassis, baseline.chassis,
            "default cruiser {i} chassis"
        );
    }
}

// ---------------------------------------------------------------------------
// Mission director
// ---------------------------------------------------------------------------

#[test]
fn the_smoke_run_drives_every_heist_objective() {
    let (mission, _level, _frames) = play(4_000);
    assert_eq!(mission.stage, Stage::Passed);

    let director = mission.director();
    assert_eq!(director.active_id(), Some(HEIST_MISSION_ID));
    assert_eq!(director.status(), Some(&Status::Passed));

    // The run entered each playable stage in the canonical order. A death and
    // its checkpoint retry re-enters the checkpoint objective, so consecutive
    // repeats are collapsed before comparing.
    let mut entered: Vec<&str> = director
        .run()
        .expect("the heist run is active")
        .history()
        .iter()
        .filter_map(|record| match record {
            Record::Entered { objective } => Some(*objective),
            _ => None,
        })
        .collect();
    entered.dedup();
    let expected: Vec<&str> = SmokeReport::EXPECTED[..SmokeReport::EXPECTED.len() - 1]
        .iter()
        .map(|stage| stage.name())
        .collect();
    assert_eq!(entered, expected, "the director skipped or reordered a stage");
}

#[test]
fn a_second_registered_mission_runs_through_the_mission_director() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    mission
        .director_mut()
        .register("synthetic-two-step", || {
            MissionDef::new(
                "synthetic-two-step",
                "Synthetic two-step",
                vec![
                    ObjectiveDef::new("reach-the-vault", |mission: &mut Mission, _dt| {
                        if mission.vault_open {
                            Step::Complete
                        } else {
                            Step::Continue
                        }
                    })
                    .checkpoint("VAULT"),
                    ObjectiveDef::new("collect-the-cash", |mission: &mut Mission, _dt| {
                        if mission.cash >= ferge_prologue::level::CASH_REQUIRED {
                            Step::Complete
                        } else {
                            Step::Continue
                        }
                    })
                    .reward(Reward::cash(250)),
                ],
            )
            .reward(Reward::cash(500))
        })
        .expect("the synthetic mission registers once");
    mission
        .start_mission("synthetic-two-step")
        .expect("the synthetic mission starts");

    let mut camera = CameraRig::new();
    let mut events = Vec::new();
    let input = PlayerInput::default();

    mission.update(FIXED_DT, &input, &mut level, &mut camera, &mut events);
    assert_eq!(mission.director().current_id(), Some("reach-the-vault"));

    mission.vault_open = true;
    mission.update(FIXED_DT, &input, &mut level, &mut camera, &mut events);
    assert_eq!(mission.director().current_id(), Some("collect-the-cash"));

    mission.cash = ferge_prologue::level::CASH_REQUIRED;
    mission.update(FIXED_DT, &input, &mut level, &mut camera, &mut events);
    assert_eq!(mission.director().status(), Some(&Status::Passed));
    assert_eq!(
        mission
            .director()
            .run()
            .expect("the synthetic run is active")
            .banked_cash(),
        750,
        "the objective and mission rewards are both banked"
    );
}

#[test]
fn a_checkpoint_restore_re_aligns_the_director_with_the_stage() {
    let mut level = level();
    let mut mission = Mission::new(&level);
    mission.checkpoint = Some(restore_point(Stage::Getaway, 4));
    let _ = mission.restart_from_checkpoint(&mut level);

    assert_eq!(mission.stage, Stage::Getaway);
    assert_eq!(mission.wanted.level(), 4, "the checkpoint carries the stars");
    let director = mission.director();
    assert_eq!(
        director.current_id(),
        Some(Stage::Getaway.name()),
        "the loaded run must sit on the restored stage"
    );
    assert_eq!(director.status(), Some(&Status::Running));

    // One frame enters the restored objective; a retry from here returns to
    // exactly the restored stage instead of the one before it.
    let mut camera = CameraRig::new();
    let mut events = Vec::new();
    mission.update(
        FIXED_DT,
        &PlayerInput::default(),
        &mut level,
        &mut camera,
        &mut events,
    );
    assert_eq!(
        mission
            .director()
            .run()
            .expect("the heist run is active")
            .checkpoint_index(),
        8,
        "the Getaway objective is the eighth playable stage"
    );
}

#[test]
fn the_director_reports_unknown_and_duplicate_missions() {
    let level = level();
    let mut mission = Mission::new(&level);

    assert_eq!(
        mission.start_mission("not-a-mission"),
        Err(DirectorError::UnknownMission("not-a-mission".to_string()))
    );
    assert_eq!(
        mission
            .director_mut()
            .register(HEIST_MISSION_ID, || unreachable!("never built")),
        Err(DirectorError::DuplicateMission(HEIST_MISSION_ID))
    );
    // The refused start left the heist active.
    assert_eq!(mission.director().active_id(), Some(HEIST_MISSION_ID));
}
