//! Mission state-machine tests.
//!
//! Everything here runs headless: no window, no GL. The scripted navigator in
//! `smoke` is reused as a test driver so the tests exercise exactly the same
//! path a real playthrough takes.

use ferge_prologue::camera::CameraRig;
use ferge_prologue::level::{ColliderTag, Level, VAULT_DOOR_Z};
use ferge_prologue::mission::{Mission, MissionEvent, Stage};
use ferge_prologue::smoke::SmokeRun;
use ferge_prologue::FIXED_DT;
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

/// Runs the mission to completion (or until `limit` frames) headlessly.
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
        !level.batches.iter().any(|b| b.name.starts_with("vault_door")),
        "the vault door is still in the static batches"
    );
    // The door plane must now be walkable.
    assert!(
        !ferge_prologue::collision::point_in_solid(&level, Vec3::new(0.0, 1.0, VAULT_DOOR_Z)),
        "the vault doorway is still blocked"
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
