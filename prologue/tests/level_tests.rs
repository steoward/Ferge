//! Level invariants that both the procedural build and the Blender manifest
//! must satisfy. The mission script relies on these landmarks, so a change in
//! either source that breaks them is a bug in the level, not in the mission.

use ferge_prologue::level::{
    ColliderTag, Level, LevelSource, MarkerKind, CASH_PILES, CASH_TOTAL, CEILING_Y,
    INTERIOR_MAX_X, INTERIOR_MAX_Z, INTERIOR_MIN_X, INTERIOR_MIN_Z, PLAYER_SPAWN,
    ROAD_END_Z, ROAD_START_Z, SUV_SPAWN, TELLER_POS, TRAIN_CROSSING_Z, TRAIN_TRIGGER,
    TRAIN_TRIGGER_RADIUS, VAULT_DOOR_Z,
};
use ow_math::Vec3;

// Layout invariant checked at compile time: the road ends before the crossing.
const _: () = assert!(ROAD_END_Z < TRAIN_CROSSING_Z);

fn level() -> Level {
    // Prefer the Blender manifest when it has been generated, so the same
    // assertions cover both sources.
    match ferge_prologue::level_data::load_from_json(&assets_root()) {
        Ok(Some(level)) => level,
        _ => Level::procedural(),
    }
}

fn assets_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")
}

#[test]
fn level_has_geometry_and_colliders() {
    let level = level();
    assert!(!level.batches.is_empty(), "level has no draw batches");
    assert!(
        level.total_triangles() > 2_000,
        "level has only {} triangles",
        level.total_triangles()
    );
    assert!(
        level.colliders.len() >= 20,
        "level has only {} colliders",
        level.colliders.len()
    );
}

#[test]
fn player_spawn_stands_on_solid_ground() {
    let level = level();
    let ground = level.ground_height(PLAYER_SPAWN, 1.0);
    assert!(
        ground.is_some(),
        "no floor under the player spawn at {:?}",
        PLAYER_SPAWN
    );
    assert!(
        (ground.unwrap() - PLAYER_SPAWN.y).abs() < 0.3,
        "player spawn floats: floor at {:?}",
        ground
    );
    assert!(
        !ferge_prologue::collision::point_in_solid(&level, PLAYER_SPAWN + Vec3::new(0.0, 0.9, 0.0)),
        "player spawn is inside a solid collider"
    );
}

#[test]
fn bank_interior_is_enclosed() {
    let level = level();
    let cy = CEILING_Y;
    // Side walls (the colliders sit just inside the visible plane).
    for x in [INTERIOR_MIN_X + 0.15, INTERIOR_MAX_X - 0.15] {
        assert!(
            ferge_prologue::collision::point_in_solid(
                &level,
                Vec3::new(x, cy * 0.5, (INTERIOR_MIN_Z + INTERIOR_MAX_Z) * 0.5)
            ),
            "missing bank side wall at x = {x}"
        );
    }
    // Back wall of the vault.
    assert!(
        ferge_prologue::collision::point_in_solid(
            &level,
            Vec3::new(0.0, cy * 0.5, INTERIOR_MAX_Z + 0.5)
        ),
        "missing vault back wall"
    );
    // Ceiling keeps the player inside.
    assert!(
        ferge_prologue::collision::point_in_solid(&level, Vec3::new(0.0, cy + 0.3, 20.0)),
        "missing bank ceiling"
    );
}

#[test]
fn teller_counter_has_the_walk_through_gap() {
    let level = level();
    // The counter blocks the hall left of the gap...
    assert!(
        ferge_prologue::collision::point_in_solid(&level, Vec3::new(0.0, 0.6, TELLER_POS.z)),
        "teller counter is not solid"
    );
    // ...and leaves x ~= 6.3 clear, which is how the mission routes the player.
    assert!(
        !ferge_prologue::collision::point_in_solid(&level, Vec3::new(6.3, 0.6, TELLER_POS.z)),
        "the walk-through gap beside the counter is blocked"
    );
}

#[test]
fn vault_door_is_a_door_collider_at_the_right_plane() {
    let level = level();
    let door = level
        .colliders
        .iter()
        .find(|c| c.tag == ColliderTag::Door)
        .expect("no door collider");
    assert_eq!(door.id, 1, "vault door must carry id 1");
    assert!(
        (door.center.z - VAULT_DOOR_Z).abs() < 0.5,
        "vault door at z = {} instead of {VAULT_DOOR_Z}",
        door.center.z
    );
    assert!(door.half.x > 1.0, "vault door is too narrow to block");
}

#[test]
fn street_runs_from_the_sidewalk_to_the_train_crossing() {
    let level = level();
    for z in [ROAD_START_Z - 20.0, -120.0, -260.0, TRAIN_TRIGGER.z] {
        assert!(
            !ferge_prologue::collision::point_in_solid(&level, Vec3::new(0.0, 1.0, z)),
            "the road is blocked at z = {z}"
        );
        assert!(
            level.ground_height(Vec3::new(0.0, 0.0, z), 1.0).is_some(),
            "no ground on the road at z = {z}"
        );
    }
}

#[test]
fn suv_sits_on_the_road() {
    let level = level();
    let ground = level
        .ground_height(SUV_SPAWN, 1.0)
        .expect("no ground under the SUV");
    assert!(
        ground <= SUV_SPAWN.y + 0.05,
        "SUV spawn floats {:.2} m above the road",
        SUV_SPAWN.y - ground
    );
}

#[test]
fn markers_cover_every_mission_landmark() {
    let level = level();
    let find = |name: &str| level.markers.iter().find(|m| m.name == name);
    assert!(find("teller").is_some(), "missing teller marker");
    assert!(find("vault").is_some(), "missing vault marker");
    assert!(find("suv").is_some(), "missing suv marker");
    assert!(find("train_trigger").is_some(), "missing train trigger");
    assert!(find("exit").is_some(), "missing exit trigger");

    let pickups: Vec<_> = level
        .markers
        .iter()
        .filter(|m| m.kind == MarkerKind::Pickup)
        .collect();
    assert_eq!(pickups.len(), CASH_PILES.len(), "wrong number of cash pickups");
    let total: f32 = pickups.iter().map(|m| m.value).sum();
    assert!(
        (total - CASH_TOTAL as f32).abs() < 1.0,
        "cash markers total ${total} instead of ${CASH_TOTAL}"
    );

    let cops = level
        .markers
        .iter()
        .filter(|m| m.kind == MarkerKind::CopSpawn)
        .count();
    assert!(cops >= 8, "only {cops} police spawn markers");

    let trigger = find("train_trigger").unwrap();
    assert!((trigger.radius - TRAIN_TRIGGER_RADIUS).abs() < 0.01);
    assert!((trigger.pos - TRAIN_TRIGGER).length() < 0.01);
}

#[test]
fn camera_paths_are_sorted_and_named() {
    let level = level();
    for name in ["cold_open", "police_arrival", "train_finale"] {
        let path = level
            .camera_path(name)
            .unwrap_or_else(|| panic!("missing camera path {name}"));
        assert!(path.keys.len() >= 2, "{name} has fewer than two keys");
        for pair in path.keys.windows(2) {
            assert!(
                pair[1].t >= pair[0].t,
                "{name} keys are out of order ({} then {})",
                pair[0].t,
                pair[1].t
            );
        }
        for key in &path.keys {
            assert!(key.fov > 5.0 && key.fov < 170.0, "{name} has a bad fov");
        }
    }
}

#[test]
fn getaway_path_leads_to_the_train_trigger() {
    let level = level();
    assert!(level.getaway_path.len() >= 4, "getaway path is too short");
    let first = level.getaway_path.first().unwrap();
    let last = level.getaway_path.last().unwrap();
    assert!(
        (first.z - SUV_SPAWN.z).abs() < 20.0,
        "getaway path does not start near the SUV (z = {})",
        first.z
    );
    assert!(
        last.z < TRAIN_TRIGGER.z,
        "getaway path ends at z = {} before the train trigger",
        last.z
    );
    // The path must stay on the tarmac so the pursuit controller can follow it.
    for p in &level.getaway_path {
        assert!(p.x.abs() < 6.0, "getaway node {p:?} leaves the road");
    }
}

#[test]
fn procedural_level_reports_its_source() {
    let level = Level::procedural();
    assert_eq!(level.source, LevelSource::Procedural);
    assert!(!level.batches.is_empty());
}
