//! Native runtime tests: frame pacing, settings persistence, save slots and
//! XInput mapping. These cover the code paths a browser-hosted build cannot
//! provide, so they run headless without a window, GPU or gamepad.

use std::path::PathBuf;

use ow_gameplay::save::{list_slots, slot_path, GameMode, SaveGame, SaveError, VehicleSnapshot};
use ow_math::Vec2;
use ow_platform::pacing::{FrameCap, FramePacer, PacerConfig};
use ow_platform::settings::{EngineSettings, GameModePreference};
use ow_platform::xinput::{
    apply_radial_deadzone, normalize_thumb, normalize_trigger, GamepadButton, GamepadState,
};

fn temp_dir(tag: &str) -> PathBuf {
    let unique = format!(
        "ferge_test_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn frame_caps_map_to_expected_budgets() {
    assert_eq!(FrameCap::from_fps(24), FrameCap::Fps24);
    assert_eq!(FrameCap::from_fps(60), FrameCap::Fps60);
    assert_eq!(FrameCap::from_fps(144), FrameCap::Fps144);
    assert_eq!(FrameCap::from_fps(0), FrameCap::Unlimited);

    assert_eq!(FrameCap::parse("60"), Some(FrameCap::Fps60));
    assert_eq!(FrameCap::parse("120fps"), Some(FrameCap::Fps120));
    assert_eq!(FrameCap::parse("unlimited"), Some(FrameCap::Unlimited));
    assert_eq!(FrameCap::parse("nonsense"), None);

    let budget = FrameCap::Fps60.duration().expect("60 fps has a budget");
    assert!((budget.as_secs_f64() - 1.0 / 60.0).abs() < 1e-9);
    assert!(FrameCap::Unlimited.duration().is_none());
    assert_eq!(FrameCap::Fps60.next(), FrameCap::Fps120);
    assert_eq!(FrameCap::Unlimited.next(), FrameCap::Fps24);
}

#[test]
fn pacer_converts_wall_clock_into_fixed_steps() {
    let mut pacer = FramePacer::with_config(PacerConfig {
        cap: FrameCap::Fps60,
        simulation_hz: 60,
        ..Default::default()
    });

    // Two and a half simulation steps: two full steps plus a partial remainder.
    let timing = pacer.advance(std::time::Duration::from_secs_f64(2.5 / 60.0));
    assert_eq!(timing.steps, 2, "2.5 steps must produce 2 fixed steps");
    assert!((timing.alpha - 0.5).abs() < 1e-3, "alpha tracks the remainder");
    assert!((timing.fixed_dt - 1.0 / 60.0).abs() < 1e-5);

    // Less than one step: nothing to simulate yet.
    let partial = pacer.advance(std::time::Duration::from_micros(5_000));
    assert_eq!(partial.steps, 0);
    assert!(partial.alpha > 0.0);
}

#[test]
fn pacer_preserves_real_time_across_refresh_rates() {
    for hz in [30.0f64, 60.0, 120.0, 144.0, 240.0] {
        let mut pacer = FramePacer::new(FrameCap::Unlimited);
        let frame = std::time::Duration::from_secs_f64(1.0 / hz);
        // Ten seconds of presentation.
        for _ in 0..(hz as u32 * 10) {
            pacer.advance(frame);
        }
        let stats = pacer.stats();
        let simulated = stats.simulation_steps as f64 / 60.0;
        assert!(
            (simulated - 10.0).abs() < 0.05,
            "{hz} Hz presentation simulated {simulated:.3}s of game time instead of 10s"
        );
    }
}

#[test]
fn pacer_drops_backlog_instead_of_spiralling() {
    let mut pacer = FramePacer::with_config(PacerConfig {
        cap: FrameCap::Unlimited,
        simulation_hz: 60,
        max_steps_per_frame: 4,
        ..Default::default()
    });

    let timing = pacer.advance(std::time::Duration::from_secs(1));
    assert_eq!(timing.steps, 4, "step budget caps catch-up work");
    assert!(timing.dropped_time > 0.5, "excess backlog is discarded");

    // The next frame starts clean instead of inheriting a full second of lag.
    let next = pacer.advance(std::time::Duration::from_secs_f64(1.0 / 60.0));
    assert_eq!(next.steps, 1);
    assert_eq!(next.dropped_time, 0.0);
}

#[test]
fn pacer_reports_rolling_statistics() {
    let mut pacer = FramePacer::new(FrameCap::Fps60);
    for _ in 0..120 {
        pacer.advance(std::time::Duration::from_secs_f64(1.0 / 60.0));
    }
    let stats = pacer.stats();
    assert_eq!(stats.frames, 120);
    assert!((stats.average_fps - 60.0).abs() < 1.0, "average fps {}", stats.average_fps);
    assert!(stats.one_percent_low_fps <= stats.average_fps + 1.0);
    assert!(stats.worst_frame_ms > 15.0);
}

#[test]
fn settings_round_trip_through_ini() {
    let mut settings = EngineSettings::default();
    settings.video.width = 1600;
    settings.video.height = 900;
    settings.video.vsync = false;
    settings.video.frame_cap = FrameCap::Fps144;
    settings.video.render_scale = 0.75;
    settings.audio.master_volume = 0.35;
    settings.input.gamepad_dead_zone = 0.25;
    settings.last_mode = GameModePreference::Sandbox;
    settings.last_slot = 4;

    let text = settings.to_ini();
    let parsed = EngineSettings::from_ini(&text);
    assert_eq!(parsed, settings.clone().sanitized());
    assert_eq!(parsed.video.frame_cap, FrameCap::Fps144);
    assert_eq!(parsed.last_mode, GameModePreference::Sandbox);
}

#[test]
fn settings_clamp_hostile_values() {
    let text = "
        [video]
        width = 10
        height = 999999
        frame_cap = nonsense
        render_scale = NaN
        [audio]
        master_volume = 42.0
        [engine]
        last_slot = 200
        [input]
        gamepad_dead_zone = -4.0
    ";
    let settings = EngineSettings::from_ini(text);
    assert_eq!(settings.video.width, 320);
    assert_eq!(settings.video.height, 4320);
    assert_eq!(settings.video.frame_cap, FrameCap::Fps60);
    assert_eq!(settings.video.render_scale, 1.0);
    assert_eq!(settings.audio.master_volume, 1.0);
    assert_eq!(settings.input.gamepad_dead_zone, 0.0);
    assert_eq!(settings.last_slot, 9);
}

#[test]
fn settings_save_and_load_from_disk() {
    let dir = temp_dir("settings");
    let path = dir.join("nested").join("settings.ini");

    let mut settings = EngineSettings::default();
    settings.video.frame_cap = FrameCap::Fps30;
    settings.audio.muted = true;
    settings.save(&path).expect("save settings");

    let loaded = EngineSettings::load(&path).expect("load settings");
    assert_eq!(loaded.video.frame_cap, FrameCap::Fps30);
    assert!(loaded.audio.muted);
    assert!(!path.with_extension("tmp").exists(), "temp file is renamed away");

    // A missing file falls back to defaults instead of failing startup.
    let missing = EngineSettings::load_or_default(&dir.join("absent.ini"));
    assert_eq!(missing, EngineSettings::default());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn save_slots_round_trip_including_vehicle() {
    let dir = temp_dir("save_roundtrip");
    let mut save = SaveGame::new(GameMode::Story, 2);
    save.playtime_secs = 3725.5;
    save.mission_stage = 3;
    save.player_health = 72.5;
    save.cash = 179_000;
    save.time_hours = 18.25;
    save.weather = 4;
    save.drift_score = 12_345;
    save.vehicle = Some(VehicleSnapshot {
        position: [10.0, 0.5, -42.0],
        rotation: [0.0, 0.38, 0.0, 0.92],
        linear_velocity: [0.0, 0.0, 22.0],
        angular_velocity: [0.0, 0.2, 0.0],
        gear: 4,
        engine_rpm: 5200.0,
        engine_running: true,
    });

    let path = save.write_slot(&dir).expect("write save");
    assert_eq!(path, slot_path(&dir, GameMode::Story, 2));
    assert!(path.exists());

    let loaded = SaveGame::read_slot(&dir, GameMode::Story, 2).expect("read save");
    assert_eq!(loaded.mission_stage, 3);
    assert_eq!(loaded.cash, 179_000);
    assert!((loaded.time_hours - 18.25).abs() < 1e-5);
    assert_eq!(loaded.drift_score, 12_345);
    let vehicle = loaded.vehicle.expect("vehicle persisted");
    assert_eq!(vehicle.gear, 4);
    assert!((vehicle.engine_rpm - 5200.0).abs() < 1e-3);
    assert!(vehicle.engine_running);
    assert_eq!(loaded.mode, GameMode::Story);
    assert_eq!(loaded.slot, 2);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn save_rejects_corruption_and_foreign_files() {
    let mut save = SaveGame::new(GameMode::Sandbox, 1);
    save.player_position = [1.0, 2.0, 3.0];
    let mut bytes = save.encode();

    // Flip one payload byte: the CRC must catch it.
    bytes[12] ^= 0xFF;
    match SaveGame::decode(&bytes) {
        Err(SaveError::Corrupt(_)) => {}
        other => panic!("tampered save decoded as {other:?}"),
    }

    let mut wrong_magic = save.encode();
    wrong_magic[0] = b'X';
    assert!(matches!(SaveGame::decode(&wrong_magic), Err(SaveError::BadMagic)));

    let mut wrong_version = save.encode();
    wrong_version[4] = 0xFE;
    assert!(matches!(
        SaveGame::decode(&wrong_version),
        Err(SaveError::UnsupportedVersion(_))
    ));

    assert!(matches!(
        SaveGame::decode(&save.encode()[..8]),
        Err(SaveError::Corrupt(_))
    ));
}

#[test]
fn save_slots_are_isolated_per_mode() {
    let dir = temp_dir("save_modes");

    let mut story = SaveGame::new(GameMode::Story, 1);
    story.mission_stage = 7;
    story.write_slot(&dir).expect("story save");

    let mut sandbox = SaveGame::new(GameMode::Sandbox, 1);
    sandbox.mission_stage = 2;
    sandbox.write_slot(&dir).expect("sandbox save");

    assert_eq!(
        SaveGame::read_slot(&dir, GameMode::Story, 1).unwrap().mission_stage,
        7
    );
    assert_eq!(
        SaveGame::read_slot(&dir, GameMode::Sandbox, 1).unwrap().mission_stage,
        2
    );
    assert_eq!(list_slots(&dir, GameMode::Story).len(), 1);
    assert_eq!(list_slots(&dir, GameMode::Sandbox).len(), 1);

    // Loading an empty slot is an I/O error, not a panic.
    assert!(SaveGame::read_slot(&dir, GameMode::Story, 9).is_err());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn save_sanitizes_non_finite_state() {
    let dir = temp_dir("save_sanitize");
    let mut save = SaveGame::new(GameMode::Story, 1);
    save.player_position = [f32::NAN, 1.0, f32::INFINITY];
    save.player_health = f32::NAN;
    save.time_hours = 91.0;
    save.write_slot(&dir).expect("write save");

    let loaded = SaveGame::read_slot(&dir, GameMode::Story, 1).expect("read save");
    assert!(loaded.player_position.iter().all(|v| v.is_finite()));
    assert!(loaded.player_health.is_finite());
    assert!((0.0..24.0).contains(&loaded.time_hours));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn xinput_mapping_is_radial_and_thresholded() {
    assert!((normalize_thumb(32767) - 1.0).abs() < 1e-6);
    assert!((normalize_thumb(-32768) + 1.0).abs() < 1e-6);
    assert_eq!(normalize_thumb(0), 0.0);

    assert_eq!(normalize_trigger(0), 0.0);
    assert_eq!(normalize_trigger(30), 0.0);
    assert_eq!(normalize_trigger(255), 1.0);
    assert!(normalize_trigger(140) > 0.4 && normalize_trigger(140) < 0.6);

    // Inside the dead zone: exactly zero.
    assert_eq!(apply_radial_deadzone(Vec2::new(0.1, 0.1), 0.18, 1.0), Vec2::ZERO);
    // Outside it: radial re-scale to a full diagonal.
    let diagonal = apply_radial_deadzone(Vec2::new(0.8, 0.8), 0.18, 1.0);
    assert!((diagonal.length() - 1.0).abs() < 1e-5);
    assert!((diagonal.x - diagonal.y).abs() < 1e-6);
    // A response curve keeps small inputs finer than large ones.
    let linear = apply_radial_deadzone(Vec2::new(0.5, 0.0), 0.1, 1.0).x;
    let curved = apply_radial_deadzone(Vec2::new(0.5, 0.0), 0.1, 2.0).x;
    assert!(curved < linear);

    let state = GamepadState {
        raw_buttons: GamepadButton::A.bit() | GamepadButton::DPadUp.bit(),
        ..GamepadState::default()
    };
    assert!(state.button(GamepadButton::A));
    assert!(state.button(GamepadButton::DPadUp));
    assert!(!state.button(GamepadButton::B));

    let previous = GamepadState::default();
    assert!(state.just_pressed(&previous, GamepadButton::A));
    assert!(!state.just_pressed(&previous, GamepadButton::B));
}

#[test]
fn gamepad_without_runtime_reports_disconnected() {
    // On CI or a machine without a pad this must stay inert, not panic.
    let mut pad = ow_platform::xinput::Gamepad::new(0);
    let state = pad.poll();
    if !state.connected {
        assert_eq!(state.left_stick, Vec2::ZERO);
        assert_eq!(state.right_trigger, 0.0);
        assert!(!pad.rumble(1.0, 1.0));
    }
    assert_eq!(pad.index(), 0);
}
