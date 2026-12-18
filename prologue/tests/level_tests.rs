//! Level invariants that both the procedural build and the Blender manifest
//! must satisfy. The mission script relies on these landmarks, so a change in
//! either source that breaks them is a bug in the level, not in the mission.

use ferge_prologue::ambient::{AmbientConfig, AmbientKind, AmbientStats};
use ferge_prologue::camera::{CameraRig, Ease};
use ferge_prologue::collision::{
    self, ground_below, invalidate_collision_index, level_collision_revision, raycast_level,
    resolve_spawn,
};
use ferge_prologue::free_roam::{FreeRoam, FreeRoamConfig, MissionMarker, WorldMode};
use ferge_prologue::interiors::{InteriorSession, InteriorSet};
use ferge_prologue::level::{
    BoxCollider, ColliderTag, District, GroundField, Level, LevelSource, MarkerKind, NavGraph,
    Portal, SpawnKind, CASH_PILES,
    CASH_TOTAL,
    CEILING_Y, INTERIOR_MAX_X, INTERIOR_MAX_Z, INTERIOR_MIN_X, INTERIOR_MIN_Z, PLAYER_SPAWN,
    ROAD_END_Z, ROAD_HALF_WIDTH, ROAD_START_Z, SUV_SPAWN, TELLER_POS, TRAIN_CROSSING_Z,
    TRAIN_TRIGGER, TRAIN_TRIGGER_RADIUS, VAULT_DOOR_Z,
};
use ferge_prologue::missions::{content_registry, STEALTH_MISSION_ID};
use ferge_prologue::navigator::{NavAgent, Navigator, Path, PathCursor};
use ferge_prologue::wanted::{
    ClearReason, Crime, SpawnSlot, UnitKind, WantedEvent, WantedRules, MAX_WAVES,
};
use ferge_prologue::world_stream::WorldStream;
use ferge_prologue::FIXED_DT;
use ow_asset::json::{parse_json, JsonValue};
use ow_math::Vec3;
use ow_physics::Heightfield;
use ow_world::navigation::NavBakeConfig;
use ow_world::streaming::{SectorId, StreamingBudget, StreamingConfig};
use ow_world::water::{ShoreZone, WaterBody};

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

/// The environment variable that opts a test into skipping when the generated
/// assets are absent.
const ALLOW_MISSING_ASSETS: &str = "FERGE_ALLOW_MISSING_ASSETS";

/// Handles a test that needs `prologue/assets/generated/`, which is gitignored.
///
/// Returning silently would make the pin pass without testing anything, so the
/// default is a failure naming the missing input. `FERGE_ALLOW_MISSING_ASSETS=1`
/// opts into the skip and prints why.
fn missing_assets(test: &str, what: &str) {
    let opted_out = std::env::var(ALLOW_MISSING_ASSETS)
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if opted_out {
        println!("SKIP: {test}: {what} is absent and {ALLOW_MISSING_ASSETS} is set");
        return;
    }
    panic!(
        "{test}: {what} is absent. Generate prologue/assets/generated, or set \
         {ALLOW_MISSING_ASSETS}=1 to skip (a skip proves nothing)"
    );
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

// ---------------------------------------------------------------------------
// Terrain, spawns, water, door mutation and camera rails
// ---------------------------------------------------------------------------

/// Minimal level with only the colliders a test needs.
fn bare_level(colliders: Vec<BoxCollider>) -> Level {
    Level {
        source: LevelSource::Procedural,
        batches: Vec::new(),
        colliders,
        markers: Vec::new(),
        camera_paths: Vec::new(),
        getaway_path: Vec::new(),
        enemy_path: Vec::new(),
        companion_route: Vec::new(),
        bounds_min: Vec3::new(-100.0, -10.0, -100.0),
        bounds_max: Vec3::new(100.0, 30.0, 100.0),
        terrain: None,
        terrain_revision: 0,
    }
}

#[test]
fn terrain_heightfield_matches_floor_colliders_on_flat_regions() {
    let level = level();
    assert!(level.terrain.is_some(), "the level has no terrain heightfield");

    // Open flat spots: bank hall, vault, sidewalk and street.
    let spots = [
        Vec3::new(0.0, 0.0, 8.0),
        Vec3::new(0.0, 0.0, 20.0),
        Vec3::new(0.0, 0.0, 42.0),
        Vec3::new(0.0, 0.0, -30.0),
        Vec3::new(-5.0, 0.0, -100.0),
        Vec3::new(5.0, 0.0, -260.0),
    ];
    for spot in spots {
        let terrain = level
            .terrain_height(spot.x, spot.z)
            .unwrap_or_else(|| panic!("no terrain at {spot:?}"));

        // The heightfield stores the lowest floor top covering the sample.
        let lowest_floor = level
            .colliders
            .iter()
            .filter(|c| {
                c.tag == ColliderTag::Floor && c.contains(Vec3::new(spot.x, c.center.y, spot.z), 0.0)
            })
            .map(|c| c.max().y)
            .fold(f32::INFINITY, f32::min);
        assert!(lowest_floor.is_finite(), "no floor collider under {spot:?}");
        assert!(
            (terrain - lowest_floor).abs() < 1e-3,
            "terrain {terrain} != lowest floor {lowest_floor} at {spot:?}"
        );

        // The direct terrain lookup reads the same surface...
        assert_eq!(level.terrain_height(spot.x, spot.z), Some(terrain));
        // ...and a downward ray lands on it.
        let hit = raycast_level(&level, Vec3::new(spot.x, 4.0, spot.z), Vec3::DOWN, 8.0)
            .unwrap_or_else(|| panic!("ray fell through the floor at {spot:?}"));
        assert!(
            (hit.point.y - terrain).abs() < 1e-2,
            "ray hit {:.3} but terrain is {terrain} at {spot:?}",
            hit.point.y
        );
        // A flat region has an up-facing normal.
        let normal = level.ground_normal(spot.x, spot.z).expect("no terrain normal");
        assert!(normal.y > 0.99, "flat floor normal is not up at {spot:?}: {normal:?}");
    }
}

/// The `(point, max_step)` form of `ground_height` is the probe that remains
/// after the terrain-only `(x, z)` spelling is retired: it is Y-filtered by the
/// step window, counts only tags that support a stance and folds in the terrain
/// surface.
///
/// "Stance" is [`ColliderTag::supports_stance`] — `Solid`, `Floor` and an opened
/// `OpenDoor` — because that is the set the capsule code lands on. A closed
/// `Door` is not one: standing on a closed door is not standing on ground. The
/// door assertions below are the other half of the contract, so the probe cannot
/// silently widen back to every tag.
#[test]
fn ground_probe_reads_the_highest_surface_within_the_step_window() {
    let mut level = bare_level(vec![
        // Floor top 1.0.
        BoxCollider::floor(Vec3::new(0.0, 0.5, 0.0), Vec3::new(5.0, 0.5, 5.0)),
        // Door top 3.0: a surface this probe must not climb onto.
        BoxCollider {
            center: Vec3::new(0.0, 2.5, 0.0),
            half: Vec3::new(5.0, 0.5, 5.0),
            tag: ColliderTag::Door,
            id: 1,
        },
    ]);
    level.set_terrain(Some(GroundField::new(Heightfield::flat(
        Vec3::ZERO,
        8,
        1.0,
        0.5,
    ))));

    let at = Vec3::new(0.0, 0.0, 0.0);
    // Terrain 0.5 is inside a 0.5 window; the floor top (1.0) is not.
    assert_eq!(level.ground_height(at, 0.5), Some(0.5));
    // A 1.0 window admits the floor, which wins over the terrain.
    assert_eq!(level.ground_height(at, 1.0), Some(1.0));
    // A 3.0 window reaches the door top and still must not climb it: the floor
    // stays the highest walkable surface.
    assert_eq!(
        level.ground_height(at, 3.0),
        Some(1.0),
        "a door top is not a stance surface"
    );
    // No lower bound: the probe from far above reports the highest walkable top,
    // which is the floor and not the door two metres above it.
    assert_eq!(level.ground_height(Vec3::new(0.0, 10.0, 0.0), 0.0), Some(1.0));

    // The same box opened: `mission::open_vault` retags the door `Door ->
    // OpenDoor`, and then its top is a surface the probe does climb.
    let opened = bare_level(vec![BoxCollider {
        center: Vec3::new(0.0, 2.5, 0.0),
        half: Vec3::new(5.0, 0.5, 5.0),
        tag: ColliderTag::OpenDoor,
        id: 1,
    }]);
    assert_eq!(opened.ground_height(Vec3::new(0.0, 10.0, 0.0), 0.0), Some(3.0));

    // Without terrain the same probe is the collider set alone.
    let bare = bare_level(vec![BoxCollider::floor(
        Vec3::new(0.0, 0.5, 0.0),
        Vec3::new(5.0, 0.5, 5.0),
    )]);
    assert_eq!(bare.ground_height(at, 1.0), Some(1.0));
    // The step window is a hard filter: the same probe half a metre short sees
    // nothing at all.
    assert_eq!(bare.ground_height(at, 0.5), None);

    // A point outside the heightfield footprint (but inside the level bounds)
    // must not be answered with a phantom terrain plane.
    let outside = Vec3::new(50.0, 0.0, 50.0);
    assert_eq!(level.terrain_height(outside.x, outside.z), None);
    assert_eq!(
        level.ground_height(Vec3::new(50.0, 5.0, 50.0), 0.0),
        None,
        "uncovered terrain must not invent ground where no collider exists"
    );
}

#[test]
fn actor_spawns_stand_on_solid_ground() {
    let level = level();
    let cops = ferge_prologue::actors::spawn_cops(&level);
    assert!(!cops.is_empty(), "no police spawned from the level markers");
    for cop in &cops {
        let feet = cop.actor.feet;
        let ground = level
            .terrain_height(feet.x, feet.z)
            .or_else(|| level.ground_height(feet, 0.5))
            .unwrap_or_else(|| panic!("cop at {feet:?} spawned in mid-air"));
        assert!(
            (feet.y - ground).abs() < 1e-3,
            "cop at {feet:?} floats off the ground {ground}"
        );
        assert!(
            !collision::point_in_solid(&level, feet + Vec3::new(0.0, 0.9, 0.0)),
            "cop at {feet:?} spawned inside geometry"
        );
        assert!(
            level
                .ground_height(feet + Vec3::new(0.0, 0.1, 0.0), 0.5)
                .is_some(),
            "no ground under cop {feet:?}"
        );
    }

    // A point stuck inside the bank wall is pushed back out.
    let stuck = Vec3::new(INTERIOR_MIN_X, 2.0, 20.0);
    let resolved = resolve_spawn(&level, stuck);
    assert!(
        !collision::point_in_solid(&level, resolved),
        "resolve_spawn left {resolved:?} inside a wall"
    );
}

#[test]
fn water_region_classification_along_the_river() {
    // The renderer owns the Prologue's water body (level and channel constants
    // are private), so classification is exercised through the public
    // WaterBody API over the river corridor the public road constants delimit,
    // with the channel cross-section the renderer models.
    let level = level();
    let water = WaterBody::river(0.02, Vec3::new(0.0, 0.0, -1.0), 0.6);
    let corridor_min_x = -(ROAD_HALF_WIDTH + 58.0);
    let corridor_max_x = -(ROAD_HALF_WIDTH + 1.5);
    let smoothstep = |edge0: f32, edge1: f32, x: f32| {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let rank = |zone: ShoreZone| match zone {
        ShoreZone::Inland => 0,
        ShoreZone::Beach => 1,
        ShoreZone::Shoreline => 2,
        ShoreZone::Underwater => 3,
    };

    for z in [-20.0, -100.0, -200.0, -300.0, TRAIN_CROSSING_Z + 4.0] {
        let bank = level
            .terrain_height(corridor_max_x, z)
            .expect("the river bank is not covered by the level heightfield");
        // River bed incised into the snow plane, deepest at the thalweg.
        let bed = |x: f32| {
            let inset = (x - corridor_min_x).min(corridor_max_x - x).max(0.0);
            bank - 2.2 * smoothstep(0.0, 16.0, inset)
        };

        let mut zones = Vec::new();
        for i in 0..=20 {
            let x = corridor_max_x + (corridor_min_x - corridor_max_x) * i as f32 / 20.0;
            zones.push(water.classify_shore(Vec3::new(x, 0.0, z), bed(x), 0.0));
        }

        // The bank is the waterline: shallow water, never dry land.
        assert_eq!(zones[0], ShoreZone::Shoreline, "z = {z}");
        assert_eq!(zones[20], ShoreZone::Shoreline, "z = {z}");
        // The thalweg is open water.
        assert_eq!(zones[10], ShoreZone::Underwater, "z = {z}");
        // Nothing inside the basin classifies as dry land.
        assert!(
            !zones.iter().any(|zone| matches!(zone, ShoreZone::Inland)),
            "z = {z}: {zones:?}"
        );
        // The channel is symmetric and only deepens away from either bank.
        for i in 0..10 {
            assert_eq!(zones[i], zones[20 - i], "asymmetric channel at z = {z}: {zones:?}");
            assert!(rank(zones[i + 1]) >= rank(zones[i]), "z = {z}: {zones:?}");
        }
        let centre = (corridor_min_x + corridor_max_x) * 0.5;
        assert!(water.is_submerged(Vec3::new(centre, 0.0, z), bed(centre), 0.0));
    }
}

#[test]
fn vault_door_mutation_invalidates_the_collision_index() {
    let mut level = level();
    let door = level
        .colliders
        .iter()
        .position(|c| c.tag == ColliderTag::Door)
        .expect("no vault door collider");
    let center = level.colliders[door].center;
    let door_front = center.z - level.colliders[door].half.z;

    // Warm the cached index and confirm the closed door stops bullets.
    let revision_before = level_collision_revision(&level);
    let hit = raycast_level(
        &level,
        Vec3::new(0.0, 1.2, center.z - 8.0),
        Vec3::new(0.0, 0.0, 1.0),
        12.0,
    )
    .expect("the closed vault door must stop a bullet");
    assert!(
        (hit.point.z - door_front).abs() < 0.1,
        "ray hit {:?}, expected the door plane at z = {door_front}",
        hit.point
    );

    // The vault blast re-tags the door as an opened door; the index must notice.
    level.colliders[door].tag = ColliderTag::OpenDoor;
    let revision_after = level_collision_revision(&level);
    assert_ne!(
        revision_before, revision_after,
        "the spatial index ignored the door tag change"
    );

    // Explicit invalidation (the other public escape hatch) bumps the revision.
    let revision = collision::collision_revision();
    invalidate_collision_index();
    assert_eq!(collision::collision_revision(), revision + 1);

    // Behavioural check on a minimal level: a closed door is not walkable
    // ground, the same box opened by the script is.
    let mut bare = bare_level(vec![BoxCollider {
        center: Vec3::new(0.0, 1.0, 0.0),
        half: Vec3::new(1.0, 1.0, 0.25),
        tag: ColliderTag::Door,
        id: 1,
    }]);
    assert_eq!(ground_below(&bare, Vec3::new(0.0, 3.0, 0.0), 1.0), None);
    bare.colliders[0].tag = ColliderTag::OpenDoor;
    assert_eq!(ground_below(&bare, Vec3::new(0.0, 3.0, 0.0), 1.0), Some(2.0));
}

/// The shipped manifest's envelope is either exactly the union of its own
/// colliders and static vertices (no `bounds` declared: the default) or
/// exactly the declared `bounds` box, which must contain that union. It is
/// never the procedural rectangle `Level::procedural()` carries: the old
/// loader seeded that already-fitted rectangle and `fit_bounds_to_geometry`
/// could only grow it, so the shipped level kept the procedural y/z padding
/// (y up to 40, z up to 60) that the manifest authors nowhere.
#[test]
fn shipped_manifest_bounds_are_fitted_to_its_own_geometry() {
    let Some(level) = ferge_prologue::level_data::load_from_json(&assets_root())
        .expect("the shipped manifest parses")
    else {
        missing_assets(
            "shipped_manifest_bounds_are_fitted_to_its_own_geometry",
            "the shipped manifest",
        );
        return;
    };

    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut grow = |lo: Vec3, hi: Vec3| {
        min = Vec3::new(min.x.min(lo.x), min.y.min(lo.y), min.z.min(lo.z));
        max = Vec3::new(max.x.max(hi.x), max.y.max(hi.y), max.z.max(hi.z));
    };
    for c in &level.colliders {
        grow(c.min(), c.max());
    }
    for batch in &level.batches {
        for v in &batch.mesh.verts {
            grow(v.position, v.position);
        }
    }

    // `bounds` is optional: absent = tight (the default), present = the
    // envelope exactly. Reading the manifest keeps this pin honest either way
    // instead of forbidding a justified margin outright.
    let manifest_text = std::fs::read_to_string(assets_root().join("generated").join("level.json"))
        .expect("the shipped manifest is readable");
    let manifest =
        ow_asset::json::parse_json(&manifest_text).expect("the shipped manifest is JSON");
    let declared = manifest.get("bounds").map(|bounds| {
        let corner = |key: &str| {
            let components = bounds
                .get(key)
                .and_then(|v| v.as_array())
                .unwrap_or_else(|| panic!("bounds.{key} is missing"));
            Vec3::new(
                components[0].as_f64().unwrap() as f32,
                components[1].as_f64().unwrap() as f32,
                components[2].as_f64().unwrap() as f32,
            )
        };
        (corner("min"), corner("max"))
    });
    match declared {
        Some((declared_min, declared_max)) => {
            assert_eq!(
                level.bounds_min, declared_min,
                "the declared envelope is not honoured exactly"
            );
            assert_eq!(
                level.bounds_max, declared_max,
                "the declared envelope is not honoured exactly"
            );
            assert!(
                declared_min.x <= min.x
                    && declared_min.y <= min.y
                    && declared_min.z <= min.z
                    && declared_max.x >= max.x
                    && declared_max.y >= max.y
                    && declared_max.z >= max.z,
                "the declared envelope {declared_min:?}..{declared_max:?} misses the geometry {min:?}..{max:?}"
            );
        }
        None => {
            assert_eq!(
                level.bounds_min, min,
                "the envelope has padding that is not authored geometry"
            );
            assert_eq!(
                level.bounds_max, max,
                "the envelope has padding that is not authored geometry"
            );
        }
    }

    let inside = |p: Vec3| {
        p.x >= level.bounds_min.x
            && p.x <= level.bounds_max.x
            && p.y >= level.bounds_min.y
            && p.y <= level.bounds_max.y
            && p.z >= level.bounds_min.z
            && p.z <= level.bounds_max.z
    };
    for m in &level.markers {
        assert!(
            inside(m.pos),
            "marker {} at {:?} is outside the level bounds",
            m.name,
            m.pos
        );
    }
    for path in &level.camera_paths {
        for key in &path.keys {
            assert!(
                inside(key.pos),
                "{} key at {:?} is outside the level bounds",
                path.name,
                key.pos
            );
        }
    }
    for p in level
        .getaway_path
        .iter()
        .chain(&level.enemy_path)
        .chain(&level.companion_route)
    {
        assert!(inside(*p), "navigation point {p:?} is outside the level bounds");
    }
    assert!(level.terrain.is_some(), "the shipped level lost its terrain");
}

#[test]
fn camera_rail_paths_sample_inside_the_level_bounds() {
    let level = level();
    assert!(!level.camera_paths.is_empty(), "the level has no camera paths");
    for path in &level.camera_paths {
        assert!(path.keys.len() >= 2, "{} is degenerate", path.name);
        let (first, last) = (
            path.keys.first().unwrap().t,
            path.keys.last().unwrap().t,
        );
        for step in 0..=20 {
            let t = first + (last - first) * step as f32 / 20.0;
            let (pos, look, fov) = path.sample(t).expect("path sample");
            assert!(
                pos.x >= level.bounds_min.x
                    && pos.x <= level.bounds_max.x
                    && pos.y >= level.bounds_min.y
                    && pos.y <= level.bounds_max.y
                    && pos.z >= level.bounds_min.z
                    && pos.z <= level.bounds_max.z,
                "{} leaves the level bounds at t = {t}: {pos:?}",
                path.name
            );
            assert!(fov.is_finite() && fov > 0.0, "{} has fov {fov}", path.name);
            assert!(
                look.x.is_finite() && look.y.is_finite() && look.z.is_finite(),
                "{} has a non-finite look target at t = {t}: {look:?}",
                path.name
            );
        }

        // The rendered rail blends the same samples into the live camera.
        let mut camera = CameraRig::new();
        camera.play_rail(&path.name, 0.0, false, Ease::Linear);
        for _ in 0..120 {
            camera.update_rail(FIXED_DT, path);
            let view = camera.view();
            assert!(
                view.pos.x >= level.bounds_min.x
                    && view.pos.x <= level.bounds_max.x
                    && view.pos.y >= level.bounds_min.y
                    && view.pos.y <= level.bounds_max.y
                    && view.pos.z >= level.bounds_min.z
                    && view.pos.z <= level.bounds_max.z,
                "{} rail left the level bounds: {:?}",
                path.name,
                view.pos
            );
            assert!(view.fov_deg.is_finite());
        }
    }
}

/// `level.schema.json` must accept exactly the collider tags the loader knows.
///
/// The schema is a separate artifact with no compile-time link to the code, so
/// before this pin it could (and did) reject `open_door` — a value
/// `level_data` accepts — leaving an author who follows the schema unable to
/// express what the loader supports. Both sides now come from
/// `ColliderTag::schema_name`, and this reads the schema off disk to prove it.
#[test]
fn the_schema_lists_exactly_the_tag_names_the_loader_accepts() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/schema/level.schema.json"
    );
    let schema = std::fs::read_to_string(path).expect("level schema is missing");

    // The tag property's enum is the only `"enum": [...]` list in the file that
    // starts with "solid"; take that one and split it by hand (no JSON dep here).
    let start = schema
        .find("\"enum\": [\"solid\"")
        .expect("the tag enum vanished from the schema");
    let rest = &schema[start..];
    let end = rest.find(']').expect("an unterminated enum in the schema");
    let listed: Vec<&str> = rest["\"enum\": [".len()..end]
        .split(',')
        .map(|name| name.trim().trim_matches('"'))
        .filter(|name| !name.is_empty())
        .collect();

    let expected: Vec<&str> = ColliderTag::ALL.iter().map(|t| t.schema_name()).collect();
    assert_eq!(
        listed, expected,
        "the schema's tag enum and ColliderTag::schema_name have drifted apart"
    );
    // And the loader really does accept every name the schema offers.
    for name in &listed {
        assert!(
            ColliderTag::from_schema_name(name).is_some(),
            "the schema offers `{name}` but the loader cannot parse it"
        );
    }
}

/// The loader reads an optional top-level `bounds` envelope (min/max). The
/// schema is a separate artifact with no compile-time link to the code, so this
/// text pin keeps it documented: an author following the schema must be able to
/// express a margin, and must be told that absent means geometry-tight.
#[test]
fn the_schema_documents_the_optional_bounds_envelope() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/schema/level.schema.json"
    );
    let schema = std::fs::read_to_string(path).expect("level schema is missing");

    assert!(schema.contains("\"bounds\": {"), "the schema lost its bounds field");
    assert!(
        schema.contains("\"min\": { \"$ref\": \"#/definitions/vec3\" }"),
        "bounds.min is not documented as a vec3"
    );
    assert!(
        schema.contains("\"max\": { \"$ref\": \"#/definitions/vec3\" }"),
        "bounds.max is not documented as a vec3"
    );
    assert!(
        schema.contains("Absent (the default) means geometry-tight"),
        "the geometry-tight default is no longer documented"
    );
    assert!(
        schema.contains("contain that union"),
        "the containment rule is no longer documented"
    );
}

// ---------------------------------------------------------------------------
// Revision 2: districts
// ---------------------------------------------------------------------------

/// A checked-in minimal revision-2 manifest must keep loading through the
/// public loader: sectors, portals, spawn points, both graphs and the mission
/// content shared with revision 1. The fixture carries no static objects (a
/// GLB would dwarf it), so sector envelopes come from colliders.
#[test]
fn the_checked_in_revision_two_fixture_loads() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("district_v2");
    let district = ferge_prologue::level_data::load_district_from_json(&root)
        .expect("the checked-in v2 fixture parses")
        .expect("the checked-in v2 fixture exists");

    // Sectors keep their declaration order and their content ranges.
    let names: Vec<&str> = district.sectors.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["plaza", "annex"]);
    assert_eq!(district.level.colliders.len(), 2);
    assert_eq!(district.level.markers.len(), 2);
    assert_eq!(district.sectors[0].colliders, 0..1);
    assert_eq!(district.sectors[1].colliders, 1..2);

    // Spawn points resolve by name, per sector and across the district.
    assert_eq!(district.spawn_points().count(), 2);
    assert_eq!(
        district
            .sector("plaza")
            .unwrap()
            .spawn_point("plaza_spawn")
            .map(|s| s.kind),
        Some(ferge_prologue::level::SpawnKind::Player)
    );
    assert_eq!(
        district
            .sector("annex")
            .unwrap()
            .spawn_point("annex_cop")
            .map(|s| s.kind),
        Some(ferge_prologue::level::SpawnKind::Police)
    );

    // Portals survive and keep their cross-sector targets.
    assert_eq!(district.portals().count(), 2);
    assert_eq!(
        district
            .sector("plaza")
            .unwrap()
            .portal("plaza_gate")
            .expect("plaza portal")
            .target,
        "annex"
    );
    assert_eq!(
        district
            .sector("annex")
            .unwrap()
            .portal("annex_gate")
            .expect("annex portal")
            .target,
        "plaza"
    );

    // Both graphs resolve their edges to node indices.
    let (road_a, _) = district.road_graph.node("road_a").expect("road_a");
    assert_eq!(
        district.road_graph.neighbors(road_a).collect::<Vec<_>>(),
        vec![(1, 6.0)]
    );
    let (walk_a, _) = district.sidewalk_graph.node("walk_a").expect("walk_a");
    assert_eq!(
        district.sidewalk_graph.neighbors(walk_a).collect::<Vec<_>>(),
        vec![(1, 4.0)]
    );

    // The v1 mission content is carried into revision 2.
    assert_eq!(district.level.camera_paths.len(), 1);
    assert_eq!(district.level.camera_paths[0].name, "cold_open");
    assert_eq!(district.level.camera_paths[0].keys.len(), 2);
    assert_eq!(
        district.level.getaway_path,
        vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 10.0)]
    );

    // `load_from_json` flattens the same fixture into one level.
    let level = ferge_prologue::level_data::load_from_json(&root)
        .expect("the fixture parses")
        .expect("the fixture exists");
    assert_eq!(level.colliders.len(), 2);
    assert_eq!(level.camera_paths.len(), 1);
    assert_eq!(level.getaway_path.len(), 2);
    assert!(level.terrain.is_some(), "the fixture lost its terrain");
}

/// Asserts one walk sample is usable: ground within a 0.6 m step and no solid
/// at body heights.
fn check_walk_point(level: &Level, p: Vec3) {
    let ground = level
        .ground_height(p, 0.6)
        .unwrap_or_else(|| panic!("no ground under {p:?}"));
    assert!(
        (p.y - ground).abs() <= 0.6,
        "{p:?} floats {:.2} m above ground {ground}",
        p.y - ground
    );
    for height in [0.3, 0.9, 1.6] {
        assert!(
            !ferge_prologue::collision::point_in_solid(level, p + Vec3::new(0.0, height, 0.0)),
            "{p:?} is blocked at body height {height}"
        );
    }
}

/// Samples `a -> b` every 0.25 m (both endpoints included) with
/// [`check_walk_point`] and returns how many samples were taken.
fn walk_line(level: &Level, a: Vec3, b: Vec3) -> usize {
    let steps = (((b - a).length() / 0.25).ceil() as usize).max(1);
    for step in 0..=steps {
        check_walk_point(level, a + (b - a) * (step as f32 / steps as f32));
    }
    steps + 1
}

/// The generated district root, or `None` when `build_district.py` has not
/// produced it in this checkout (it is gitignored, like every generated GLB).
fn generated_district() -> Option<std::path::PathBuf> {
    let root = assets_root().join("generated").join("district");
    root.join("generated")
        .join("level.json")
        .exists()
        .then_some(root)
}

/// The manifest a generated district was built from.
fn district_manifest(root: &std::path::Path) -> JsonValue {
    let path = root.join("generated").join("level.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    parse_json(&text).expect("the district manifest is JSON")
}

/// One `[x, y, z]` field of a manifest object.
fn manifest_vec3(value: &JsonValue, key: &str) -> Vec3 {
    let components = value
        .get(key)
        .and_then(|v| v.as_array())
        .unwrap_or_else(|| panic!("manifest field '{key}' is not a vec3"));
    assert_eq!(components.len(), 3, "manifest field '{key}' is not a vec3");
    Vec3::new(
        components[0].as_f64().expect("x is a number") as f32,
        components[1].as_f64().expect("y is a number") as f32,
        components[2].as_f64().expect("z is a number") as f32,
    )
}

/// Asserts a loaded graph is its manifest declaration: the same node names and
/// positions, and the same edges resolved by name with the same widths (the
/// loader's default when the manifest omits one).
fn assert_nav_graph_matches(loaded: &NavGraph, declared: &JsonValue, key: &str) {
    let nodes = declared.get_array("nodes").unwrap_or_default();
    assert_eq!(loaded.nodes.len(), nodes.len(), "{key}: node count");
    for (node, declared) in loaded.nodes.iter().zip(nodes) {
        assert_eq!(
            node.name,
            declared.get_str("name").expect("a node has a name"),
            "{key}: node name"
        );
        assert_eq!(
            node.pos,
            manifest_vec3(declared, "pos"),
            "{key}: node '{}' position",
            node.name
        );
    }

    let edges = declared.get_array("edges").unwrap_or_default();
    assert_eq!(loaded.edges.len(), edges.len(), "{key}: edge count");
    for (edge, declared) in loaded.edges.iter().zip(edges) {
        let from = declared.get_str("from").expect("an edge has a from");
        let to = declared.get_str("to").expect("an edge has a to");
        assert_eq!(loaded.nodes[edge.from].name, from, "{key}: edge from");
        assert_eq!(loaded.nodes[edge.to].name, to, "{key}: edge to");
        let width = declared
            .get("width")
            .and_then(|width| width.as_f32())
            .unwrap_or(4.0);
        assert_eq!(edge.width, width, "{key}: edge {from} -> {to} width");
    }
}

/// Traversal pin for the generated district: the avenue spine (road-graph
/// edges whose endpoints both sit on the centre line) and every portal
/// endpoint are sampled every 0.25 m and must stand on ground with clear body
/// space. This is the route the portals chain from the bank into the district.
///
/// `prologue/assets/generated/` is gitignored, so a checkout without the
/// district fails here with a named reason unless `FERGE_ALLOW_MISSING_ASSETS`
/// opts into a printed skip.
#[test]
fn the_generated_district_is_walkable_along_its_graphs() {
    let Some(root) = generated_district() else {
        missing_assets(
            "the_generated_district_is_walkable_along_its_graphs",
            "the generated district",
        );
        return;
    };
    let district = ferge_prologue::level_data::load_district_from_json(&root)
        .expect("the generated district parses")
        .expect("the generated district exists");
    let level = &district.level;
    assert!(!district.sectors.is_empty());
    assert!(!level.colliders.is_empty());

    let mut samples = 0usize;
    for edge in &district.road_graph.edges {
        let a = district.road_graph.nodes[edge.from].pos;
        let b = district.road_graph.nodes[edge.to].pos;
        // Decorative cross-street arms run through placed street props; the
        // avenue spine is the traversal the portals and spawns use.
        if a.x != 0.0 || b.x != 0.0 {
            continue;
        }
        samples += walk_line(level, a, b);
    }
    for sector in &district.sectors {
        for portal in &sector.portals {
            check_walk_point(level, portal.from);
            check_walk_point(level, portal.to);
            samples += 2;
        }
    }
    assert!(samples > 500, "only {samples} walk samples");
}

/// The generated district (gitignored) must survive the public loader exactly
/// as its manifest declares it: the same sector names in order, each sector's
/// share of the flattened level, and the same portals, spawn points, markers
/// and both navigation graphs.
///
/// `prologue/assets/generated/` is gitignored, so a checkout without the
/// district fails here with a named reason unless `FERGE_ALLOW_MISSING_ASSETS`
/// opts into a printed skip.
#[test]
fn district_fixture_loads_through_the_loader() {
    let Some(root) = generated_district() else {
        missing_assets(
            "district_fixture_loads_through_the_loader",
            "the generated district",
        );
        return;
    };
    let manifest = district_manifest(&root);
    let district = ferge_prologue::level_data::load_district_from_json(&root)
        .expect("the generated district parses")
        .expect("the generated district exists");

    let sectors = manifest
        .get_array("sectors")
        .expect("the district manifest declares sectors");
    let loaded: Vec<&str> = district.sectors.iter().map(|s| s.name.as_str()).collect();
    let declared: Vec<&str> = sectors
        .iter()
        .map(|sector| sector.get_str("name").expect("a sector has a name"))
        .collect();
    assert_eq!(loaded, declared, "sector names or order");

    for (sector, declared) in district.sectors.iter().zip(sectors) {
        let label = &sector.name;
        let count = |key: &str| declared.get_array(key).map_or(0, |items| items.len());
        assert_eq!(sector.colliders.len(), count("colliders"), "{label}: colliders");
        assert_eq!(
            sector.batches.len(),
            count("static_objects"),
            "{label}: static objects"
        );
        assert_eq!(sector.markers.len(), count("markers"), "{label}: markers");
    }

    // Portals: name and target in declaration order; every target is a sector.
    let loaded: Vec<(&str, &str, &str)> = district
        .portals()
        .map(|(sector, portal)| {
            (
                sector.name.as_str(),
                portal.name.as_str(),
                portal.target.as_str(),
            )
        })
        .collect();
    let mut declared = Vec::new();
    for sector in sectors {
        let name = sector.get_str("name").expect("a sector has a name");
        for portal in sector.get_array("portals").unwrap_or_default() {
            declared.push((
                name,
                portal.get_str("name").expect("a portal has a name"),
                portal.get_str("target").expect("a portal has a target"),
            ));
        }
    }
    assert_eq!(loaded, declared, "portals");
    for (_, _, target) in &loaded {
        assert!(
            district.sector(target).is_some(),
            "portal targets unknown sector '{target}'"
        );
    }

    // Spawn points: name, kind and position.
    let loaded: Vec<(&str, &str, &str, Vec3)> = district
        .spawn_points()
        .map(|(sector, spawn)| {
            (
                sector.name.as_str(),
                spawn.name.as_str(),
                spawn.kind.schema_name(),
                spawn.pos,
            )
        })
        .collect();
    let mut declared = Vec::new();
    for sector in sectors {
        let name = sector.get_str("name").expect("a sector has a name");
        for spawn in sector.get_array("spawn_points").unwrap_or_default() {
            declared.push((
                name,
                spawn.get_str("name").expect("a spawn has a name"),
                spawn.get_str("kind").unwrap_or("player"),
                manifest_vec3(spawn, "pos"),
            ));
        }
    }
    assert_eq!(loaded, declared, "spawn points");

    // Markers: per sector, name and position in declaration order.
    let loaded: Vec<(&str, &str, Vec3)> = district
        .sectors
        .iter()
        .flat_map(|sector| {
            sector
                .markers(&district.level)
                .iter()
                .map(move |marker| (sector.name.as_str(), marker.name.as_str(), marker.pos))
        })
        .collect();
    let mut declared = Vec::new();
    for sector in sectors {
        let name = sector.get_str("name").expect("a sector has a name");
        for marker in sector.get_array("markers").unwrap_or_default() {
            declared.push((
                name,
                marker.get_str("name").expect("a marker has a name"),
                manifest_vec3(marker, "pos"),
            ));
        }
    }
    assert_eq!(loaded, declared, "markers");

    assert_nav_graph_matches(
        &district.road_graph,
        manifest.get("road_graph").expect("the district has a road graph"),
        "road_graph",
    );
    assert_nav_graph_matches(
        &district.sidewalk_graph,
        manifest
            .get("sidewalk_graph")
            .expect("the district has a sidewalk graph"),
        "sidewalk_graph",
    );
}

/// The generated district's `interiors` block resolves against the flattened
/// level: the three documented rooms, each with a `front` door whose stored
/// collider index is a real `door`/`open_door` collider inside the door's own
/// sector, and every room sector reachable through a portal.
#[test]
fn district_fixture_interiors_load() {
    let Some(root) = generated_district() else {
        missing_assets("district_fixture_interiors_load", "the generated district");
        return;
    };
    let (district, interiors) =
        ferge_prologue::level_data::load_district_with_interiors_from_json(&root)
            .expect("the generated district and its interiors parse")
            .expect("the generated district exists");

    let ids: Vec<&str> = interiors.iter().map(|interior| interior.id.as_str()).collect();
    assert_eq!(ids, ["shop", "police", "safehouse"], "interior ids");

    let mut doors = 0;
    for interior in interiors.iter() {
        assert!(!interior.sectors.is_empty(), "{} owns no sector", interior.id);
        for sector_name in &interior.sectors {
            assert!(
                district.sector(sector_name).is_some(),
                "{} names unknown sector '{sector_name}'",
                interior.id
            );
            assert!(
                district
                    .portals()
                    .any(|(_, portal)| &portal.target == sector_name),
                "no portal leads into {}'s sector '{sector_name}'",
                interior.id
            );
        }

        assert_eq!(interior.doors.len(), 1, "{}: one front door", interior.id);
        let front = interior
            .door("front")
            .unwrap_or_else(|| panic!("{} has no 'front' door", interior.id));
        let sector = district
            .sector(&front.sector)
            .expect("the door's sector exists");
        assert!(
            sector.colliders.contains(&front.collider),
            "{}'s door collider {} is outside sector '{}'",
            interior.id,
            front.collider,
            front.sector
        );
        let collider = district
            .level
            .colliders
            .get(front.collider)
            .expect("the door collider exists in the flattened level");
        assert!(
            matches!(collider.tag, ColliderTag::Door | ColliderTag::OpenDoor),
            "{}'s front door is a {:?}, not a door",
            interior.id,
            collider.tag
        );
        doors += 1;
    }
    assert_eq!(doors, 3, "front doors");
}

/// The bank hall and the district are one continuous walk: out of the bank,
/// down the street, through the connector road and along the district avenue to
/// its south edge. Sampled every 0.25 m, every step must stand on ground with
/// clear body space.
#[test]
fn bank_to_district_is_walkable() {
    let Some(root) = generated_district() else {
        missing_assets("bank_to_district_is_walkable", "the generated district");
        return;
    };
    let district = ferge_prologue::level_data::load_district_from_json(&root)
        .expect("the generated district parses")
        .expect("the generated district exists");
    let level = &district.level;

    // Bank hall -> bank doorway -> street. The first street blocks are the
    // shootout barriers on the centre line (x = 0 at z = -24, and x = 1.6..4.4
    // at z = -30), so the street leg sidesteps to x = 6 between them.
    let path = [
        Vec3::new(0.0, 0.0, 10.0),
        Vec3::new(0.0, 0.0, -6.0),
        Vec3::new(0.0, 0.0, -20.0),
        Vec3::new(6.0, 0.0, -20.0),
        Vec3::new(6.0, 0.0, -34.0),
        Vec3::new(0.0, 0.0, -34.0),
        Vec3::new(0.0, 0.0, -390.0),
        Vec3::new(0.0, 0.0, -450.0),
        Vec3::new(0.0, 0.0, -685.0),
    ];
    let mut samples = 0;
    for pair in path.windows(2) {
        samples += walk_line(level, pair[0], pair[1]);
    }
    println!("bank -> district: {samples} walk samples");
    assert!(samples > 2_000, "only {samples} walk samples");
}

/// Every top-level revision-1 field must be classified for revision 2: it is
/// either carried at the top level, read by shared machinery, moved under
/// `sectors`, or provenance metadata. This pin fails when the v1 schema grows
/// a field that nobody classified - exactly how a v2 manifest would silently
/// lose content.
#[test]
fn revision_two_carries_every_v1_top_level_content_field() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/schema/level.schema.json"
    );
    let text = std::fs::read_to_string(path).expect("level schema is missing");
    let schema = ow_asset::json::parse_json(&text).expect("the schema is JSON");
    let properties = schema
        .get("definitions")
        .and_then(|definitions| definitions.get("manifest_v1"))
        .and_then(|manifest| manifest.get("properties"))
        .and_then(|properties| properties.object_pairs())
        .expect("manifest_v1.properties vanished from the schema");

    // The list this package pins: v1 top-level content with no revision-2
    // structural equivalent, carried by both loaders.
    let carried = ["camera_paths", "vehicle_paths"];
    // Read by both revisions' shared machinery.
    let shared = ["version", "bounds"];
    // Revision 2 reads these inside each sector instead.
    let sector_scoped = ["static_objects", "colliders", "markers"];
    // Provenance only: neither loader reads them.
    let metadata = ["generator", "units"];

    let mut expected: Vec<&str> = carried
        .iter()
        .chain(&shared)
        .chain(&sector_scoped)
        .chain(&metadata)
        .copied()
        .collect();
    expected.sort_unstable();
    let mut actual: Vec<&str> = properties.iter().map(|(name, _)| name.as_str()).collect();
    actual.sort_unstable();
    assert_eq!(
        actual, expected,
        "an unclassified v1 top-level field appeared: revision 2 would silently lose it"
    );
}

// ---------------------------------------------------------------------------
// Revision 2: the interiors extension
// ---------------------------------------------------------------------------

/// The `required` list of one schema definition.
fn schema_required(definitions: &JsonValue, definition: &str) -> Vec<String> {
    definitions
        .get(definition)
        .unwrap_or_else(|| panic!("the schema lost definition '{definition}'"))
        .get_array("required")
        .unwrap_or_else(|| panic!("'{definition}' lost its required list"))
        .iter()
        .map(|field| {
            field
                .as_str()
                .unwrap_or_else(|| panic!("'{definition}.required' holds a non-string"))
                .to_string()
        })
        .collect()
}

/// `level.schema.json` documents the `interiors` extension that
/// `load_district_with_interiors_from_json` enforces. The schema is a separate
/// artifact with no compile-time link to the loader, so this pin reads it off
/// disk and holds the two vocabularies together: the property must exist under
/// `manifest_v2`, reference the `interior` definition, and both definitions
/// must still require exactly the fields the loader rejects a manifest for
/// missing.
#[test]
fn the_schema_documents_the_interiors_extension() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/schema/level.schema.json"
    );
    let text = std::fs::read_to_string(path).expect("level schema is missing");
    let schema = parse_json(&text).expect("the schema is JSON");
    let definitions = schema
        .get("definitions")
        .expect("the schema lost its definitions");

    let interiors = definitions
        .get("manifest_v2")
        .and_then(|manifest| manifest.get("properties"))
        .and_then(|properties| properties.get("interiors"))
        .expect("manifest_v2 lost its interiors property");
    assert_eq!(
        interiors.get("type").and_then(|kind| kind.as_str()),
        Some("array"),
        "manifest_v2.interiors is no longer an array"
    );
    assert_eq!(
        interiors
            .get("items")
            .and_then(|items| items.get("$ref"))
            .and_then(|reference| reference.as_str()),
        Some("#/definitions/interior"),
        "manifest_v2.interiors no longer references the interior definition"
    );

    // `doors` is the only place `interior_door` is used, so pin that link too:
    // a required-field check on an unreferenced definition proves nothing.
    assert_eq!(
        definitions
            .get("interior")
            .and_then(|interior| interior.get("properties"))
            .and_then(|properties| properties.get("doors"))
            .and_then(|doors| doors.get("items"))
            .and_then(|items| items.get("$ref"))
            .and_then(|reference| reference.as_str()),
        Some("#/definitions/interior_door"),
        "interior.doors no longer references the interior_door definition"
    );

    let mut interior = schema_required(definitions, "interior");
    interior.sort_unstable();
    assert_eq!(
        interior,
        ["id", "sectors"],
        "interior.required drifted from what the loader enforces"
    );
    let mut door = schema_required(definitions, "interior_door");
    door.sort_unstable();
    assert_eq!(
        door,
        ["collider", "name", "sector"],
        "interior_door.required drifted from what the loader enforces"
    );
}

/// A minimal revision-2 district with one interior. `bank` holds a floor and a
/// door collider; `vault` is the portal target that makes the interior
/// reachable. No static objects, so no GLB is needed.
fn interiors_manifest(interiors: &str) -> String {
    format!(
        r#"{{
  "version": 2,
  "sectors": [
    {{
      "name": "bank",
      "colliders": [
        {{"center": [0, 0.5, 0], "half_extents": [4, 0.5, 4], "tag": "floor"}},
        {{"center": [0, 1, 4], "half_extents": [1, 1, 0.25], "tag": "door", "id": 1}}
      ],
      "portals": [
        {{"name": "bank_gate", "from": [0, 0, -4], "to": [0, 0, 4], "target": "vault"}}
      ]
    }},
    {{
      "name": "vault",
      "colliders": [
        {{"center": [0, 0.5, 10], "half_extents": [4, 0.5, 4], "tag": "floor"}}
      ],
      "portals": [
        {{"name": "vault_gate", "from": [0, 0, 6], "to": [0, 0, -4], "target": "bank"}}
      ]
    }}
  ],
  "interiors": {interiors}
}}"#
    )
}

/// The loader half of the schema pin: a valid `interiors` block loads beside
/// the district and its door index (sector-local in the manifest) resolves to
/// the flattened level's collider; an out-of-range index rejects the whole
/// manifest instead of dropping the bad interior.
#[test]
fn interiors_load_beside_the_district_and_a_bad_door_index_rejects_the_whole_manifest() {
    let assets = TempAssets::new("interiors_pin");
    let generated = assets.root.join("generated");
    std::fs::create_dir_all(&generated).expect("create the fixture directory");

    std::fs::write(
        generated.join("level.json"),
        interiors_manifest(
            r#"[{"id": "bank_hall", "sectors": ["bank"],
                 "doors": [{"name": "vault", "sector": "bank", "collider": 1}]}]"#,
        ),
    )
    .expect("write the valid fixture");
    let (district, interiors) =
        ferge_prologue::level_data::load_district_with_interiors_from_json(&assets.root)
            .expect("the valid fixture parses")
            .expect("the fixture exists");
    let bank = interiors.get("bank_hall").expect("the interior loads");
    assert!(bank.owns_sector("bank"));
    assert_eq!(bank.doors.len(), 1);
    // The manifest index is sector-local; the loader stores the global one.
    assert_eq!(bank.doors[0].collider, 1);
    assert_eq!(
        district.level.colliders[bank.doors[0].collider].tag,
        ColliderTag::Door
    );

    // Same district, but the door names collider 2 while 'bank' has two
    // colliders (0 and 1): the index is out of range.
    std::fs::write(
        generated.join("level.json"),
        interiors_manifest(
            r#"[{"id": "bank_hall", "sectors": ["bank"],
                 "doors": [{"name": "vault", "sector": "bank", "collider": 2}]}]"#,
        ),
    )
    .expect("write the hostile fixture");
    let error =
        match ferge_prologue::level_data::load_district_with_interiors_from_json(&assets.root) {
            Ok(_) => panic!("a door index outside its sector must reject the manifest"),
            Err(error) => error,
        };
    assert!(
        error.to_string().contains("outside sector"),
        "unexpected error: {error}"
    );
    // The rejection is the interiors extension's, not a broken district: the
    // district-only loader still accepts the same file (interiors are metadata
    // to it), so a partial load would have been possible and was refused.
    assert!(
        ferge_prologue::level_data::load_district_from_json(&assets.root)
            .expect("the district itself is valid")
            .is_some()
    );
}

// ---------------------------------------------------------------------------
// The shipped street as a revision-2 district (round trip)
// ---------------------------------------------------------------------------

/// The shipped revision-1 manifest, or `None` when `assets/generated` has not
/// been produced in this checkout (it is gitignored, like every generated GLB).
fn shipped_manifest() -> Option<JsonValue> {
    let path = assets_root().join("generated").join("level.json");
    if !path.exists() {
        return None;
    }
    let text = std::fs::read_to_string(&path).expect("the shipped manifest is readable");
    Some(parse_json(&text).expect("the shipped manifest is JSON"))
}

/// Asserts a content field is authored and non-empty.
///
/// Revision 1 replaces a section only when the manifest actually supplies one
/// (`load_v1` starts from `Level::procedural`), so an absent or empty array
/// leaves procedural content behind - content a revision-2 district, built from
/// `Level::empty`, has no way to represent.
fn require_authored(root: &JsonValue, field: &str) {
    assert!(
        root.get_array(field).is_some_and(|items| !items.is_empty()),
        "field '{field}' is absent or empty in the shipped manifest: revision 1 would keep \
         procedural defaults that revision 2 cannot represent"
    );
}

/// Mechanically wraps a revision-1 manifest's content into one revision-2
/// sector carrying the same data.
///
/// Every top-level field is classified, and an unclassified field panics with
/// its name: that is the conversion gap this round trip exists to surface,
/// never something to drop silently. The same applies to content the v1 loader
/// would inherit from `Level::procedural` instead of from the manifest.
fn shipped_manifest_as_v2(root: &JsonValue) -> JsonValue {
    let manifest_pairs = root
        .object_pairs()
        .expect("the shipped manifest is a JSON object");
    let mut manifest = vec![("version".to_string(), JsonValue::Number(2.0))];
    let mut sector = vec![("name".to_string(), JsonValue::String("street".to_string()))];

    for (key, value) in manifest_pairs {
        match key.as_str() {
            // Rewritten: revision 2 is what this conversion produces.
            "version" => {}
            // Provenance, plus the fields both revisions read through the same
            // code (`bounds`, `camera_paths`, `vehicle_paths`).
            "generator" | "units" | "bounds" | "camera_paths" | "vehicle_paths" => {
                manifest.push((key.clone(), value.clone()));
            }
            // Revision 2 reads these inside each sector instead.
            "static_objects" | "colliders" | "markers" => {
                sector.push((key.clone(), value.clone()));
            }
            other => panic!("field '{other}' has no revision-2 representation"),
        }
    }

    for field in ["static_objects", "colliders", "markers", "camera_paths"] {
        require_authored(root, field);
    }
    // Route names are applied one by one, so a partial list would also keep a
    // procedural route on the v1 side that revision 2 cannot represent.
    let routes = root.get_array("vehicle_paths").unwrap_or_default();
    for name in ["getaway", "enemy", "companion"] {
        assert!(
            routes
                .iter()
                .any(|path| path.get_str("name") == Some(name) && path.get("points").is_some()),
            "vehicle path '{name}' is absent from the shipped manifest: revision 1 would keep \
             the procedural route that revision 2 cannot represent"
        );
    }

    manifest.push((
        "sectors".to_string(),
        JsonValue::Array(vec![JsonValue::Object(sector)]),
    ));
    JsonValue::Object(manifest)
}

/// Minimal JSON writer for [`JsonValue`] (`ow_asset::json` only parses).
///
/// Numbers are kept as the `f64` the parser read, so `to_string` round-trips
/// them exactly and the converted manifest feeds the loader the same values.
fn json_text(value: &JsonValue) -> String {
    fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Number(n) => {
            assert!(n.is_finite(), "a manifest number must be finite");
            n.to_string()
        }
        JsonValue::String(s) => format!("\"{}\"", escape(s)),
        JsonValue::Array(items) => {
            let items: Vec<String> = items.iter().map(json_text).collect();
            format!("[{}]", items.join(", "))
        }
        JsonValue::Object(pairs) => {
            let fields: Vec<String> = pairs
                .iter()
                .map(|(key, value)| format!("\"{}\": {}", escape(key), json_text(value)))
                .collect();
            format!("{{\n  {}\n}}", fields.join(",\n  "))
        }
    }
}

/// A throwaway assets root holding a converted manifest and the GLBs it names.
struct TempAssets {
    root: std::path::PathBuf,
}

impl TempAssets {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("ferge_{tag}_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&root)
            .unwrap_or_else(|e| panic!("cannot create {}: {e}", root.display()));
        Self { root }
    }
}

impl Drop for TempAssets {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Asserts two flattened levels expose the same world, field by field.
///
/// Values are compared exactly: the revision-2 path re-parses the very same
/// JSON numbers, so any difference is a real conversion loss, not float noise.
fn assert_same_world(v1: &Level, v2: &Level, label: &str) {
    assert_eq!(v1.source, v2.source, "{label}: source");

    assert_eq!(v1.batches.len(), v2.batches.len(), "{label}: static_objects count");
    for (i, (a, b)) in v1.batches.iter().zip(&v2.batches).enumerate() {
        assert_eq!(a.name, b.name, "{label}: static_objects[{i}].name");
        assert_eq!(a.texture, b.texture, "{label}: static_objects[{i}].texture");
        assert_eq!(a.metallic, b.metallic, "{label}: static_objects[{i}].metallic");
        assert_eq!(a.roughness, b.roughness, "{label}: static_objects[{i}].roughness");
        assert_eq!(a.env_mode, b.env_mode, "{label}: static_objects[{i}].env_mode");
        assert_eq!(
            a.mesh.verts, b.mesh.verts,
            "{label}: static_objects[{i}].mesh.vertices"
        );
        assert_eq!(
            a.mesh.indices, b.mesh.indices,
            "{label}: static_objects[{i}].mesh.indices"
        );
    }

    assert_eq!(v1.colliders.len(), v2.colliders.len(), "{label}: colliders count");
    for (i, (a, b)) in v1.colliders.iter().zip(&v2.colliders).enumerate() {
        assert_eq!(a.center, b.center, "{label}: colliders[{i}].center");
        assert_eq!(a.half, b.half, "{label}: colliders[{i}].half_extents");
        assert_eq!(a.tag, b.tag, "{label}: colliders[{i}].tag");
        assert_eq!(a.id, b.id, "{label}: colliders[{i}].id");
    }

    assert_eq!(v1.markers.len(), v2.markers.len(), "{label}: markers count");
    for (i, (a, b)) in v1.markers.iter().zip(&v2.markers).enumerate() {
        assert_eq!(a.name, b.name, "{label}: markers[{i}].name");
        assert_eq!(a.kind, b.kind, "{label}: markers[{i}].kind");
        assert_eq!(a.pos, b.pos, "{label}: markers[{i}].pos");
        assert_eq!(a.radius, b.radius, "{label}: markers[{i}].radius");
        assert_eq!(a.yaw, b.yaw, "{label}: markers[{i}].yaw");
        assert_eq!(a.value, b.value, "{label}: markers[{i}].value");
    }

    assert_eq!(
        v1.camera_paths.len(),
        v2.camera_paths.len(),
        "{label}: camera_paths count"
    );
    for (i, (a, b)) in v1.camera_paths.iter().zip(&v2.camera_paths).enumerate() {
        assert_eq!(a.name, b.name, "{label}: camera_paths[{i}].name");
        assert_eq!(
            a.keys.len(),
            b.keys.len(),
            "{label}: camera_paths[{i}].keys count"
        );
        for (k, (ka, kb)) in a.keys.iter().zip(&b.keys).enumerate() {
            assert_eq!(ka.t, kb.t, "{label}: camera_paths[{i}].keys[{k}].t");
            assert_eq!(ka.pos, kb.pos, "{label}: camera_paths[{i}].keys[{k}].pos");
            assert_eq!(ka.look, kb.look, "{label}: camera_paths[{i}].keys[{k}].look");
            assert_eq!(ka.fov, kb.fov, "{label}: camera_paths[{i}].keys[{k}].fov");
        }
    }

    assert_eq!(v1.getaway_path, v2.getaway_path, "{label}: vehicle_paths[getaway]");
    assert_eq!(v1.enemy_path, v2.enemy_path, "{label}: vehicle_paths[enemy]");
    assert_eq!(
        v1.companion_route, v2.companion_route,
        "{label}: vehicle_paths[companion]"
    );

    assert_eq!(v1.bounds_min, v2.bounds_min, "{label}: bounds.min");
    assert_eq!(v1.bounds_max, v2.bounds_max, "{label}: bounds.max");

    // Terrain is derived: equal colliders and bounds must hash sample-for-sample
    // equal, coverage mask included.
    assert_eq!(
        v1.terrain.as_ref().map(|t| t.signature()),
        v2.terrain.as_ref().map(|t| t.signature()),
        "{label}: terrain signature"
    );
}

/// Mission-relevant collision queries at fixed points: the same world must
/// answer ground probes, solid tests and raycasts identically.
fn assert_same_queries(v1: &Level, v2: &Level) {
    let probes = [
        PLAYER_SPAWN,
        TELLER_POS,
        SUV_SPAWN,
        TRAIN_TRIGGER,
        Vec3::new(0.0, 0.0, 8.0),
        Vec3::new(0.0, 0.0, 20.0),
        Vec3::new(0.0, 0.0, 42.0),
        Vec3::new(0.0, 0.0, -30.0),
        Vec3::new(-5.0, 0.0, -100.0),
        Vec3::new(5.0, 0.0, -260.0),
        Vec3::new(0.0, 0.0, TRAIN_CROSSING_Z + 4.0),
    ];
    for p in probes {
        assert_eq!(v1.ground_height(p, 1.0), v2.ground_height(p, 1.0), "ground probe at {p:?}");
        let above = p + Vec3::new(0.0, 1.0, 0.0);
        assert_eq!(ground_below(v1, above, 0.5), ground_below(v2, above, 0.5), "ground_below at {p:?}");
        assert_eq!(
            v1.terrain_height(p.x, p.z),
            v2.terrain_height(p.x, p.z),
            "terrain height at {p:?}"
        );
        let body = p + Vec3::new(0.0, 0.9, 0.0);
        assert_eq!(
            ferge_prologue::collision::point_in_solid(v1, body),
            ferge_prologue::collision::point_in_solid(v2, body),
            "point_in_solid at {p:?} + 0.9"
        );
    }

    let door = v1
        .colliders
        .iter()
        .find(|c| c.tag == ColliderTag::Door)
        .expect("the shipped street has a vault door");
    let door_front = door.center.z - door.half.z;
    let rays = [
        // Down onto the bank hall floor and the street tarmac.
        (Vec3::new(0.0, 4.0, 8.0), Vec3::DOWN, 8.0),
        (Vec3::new(0.0, 4.0, -120.0), Vec3::DOWN, 8.0),
        // Into the closed vault door (the mission's own line).
        (Vec3::new(0.0, 1.2, door_front - 8.0), Vec3::new(0.0, 0.0, 1.0), 12.0),
        // Down onto the road, and along it from the bank doorway.
        (Vec3::new(0.0, 5.0, -30.0), Vec3::DOWN, 20.0),
        (Vec3::new(0.0, 1.6, 10.0), Vec3::new(0.0, 0.0, -1.0), 40.0),
    ];
    for (origin, dir, max_dist) in rays {
        match (
            raycast_level(v1, origin, dir, max_dist),
            raycast_level(v2, origin, dir, max_dist),
        ) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                assert_eq!(a.t, b.t, "raycast {origin:?} {dir:?}: t");
                assert_eq!(a.point, b.point, "raycast {origin:?} {dir:?}: point");
                assert_eq!(a.normal, b.normal, "raycast {origin:?} {dir:?}: normal");
            }
            (a, b) => panic!("raycast {origin:?} {dir:?} differs: {a:?} vs {b:?}"),
        }
    }
}

/// The shipped street is convertible to revision 2 without losing anything:
/// its manifest content is mechanically wrapped into one sector, loaded
/// through `load_district_from_json`, and compared field by field with the
/// revision-1 load (the same manifest read by `load_from_json`).
///
/// Every representability gap fails with the field named (see
/// `shipped_manifest_as_v2`), so this pin is both the evidence for the
/// "shipped street as a district" question and the guard against a future
/// revision-1 field silently disappearing on the way to revision 2.
#[test]
fn a_shipped_street_manifest_survives_a_v2_round_trip() {
    let Some(manifest) = shipped_manifest() else {
        missing_assets(
            "a_shipped_street_manifest_survives_a_v2_round_trip",
            "the shipped manifest",
        );
        return;
    };
    let glbs: Vec<&str> = manifest
        .get_array("static_objects")
        .unwrap_or_default()
        .iter()
        .filter_map(|object| object.get_str("glb"))
        .collect();
    if glbs
        .iter()
        .any(|glb| !assets_root().join("generated").join(glb).exists())
    {
        // A partial asset set would make revision 1 fall back.
        missing_assets(
            "a_shipped_street_manifest_survives_a_v2_round_trip",
            "a GLB named by the shipped manifest",
        );
        return;
    }

    // The shipped street as revision 1 loads today; the district API wraps it
    // as one sector named "street".
    let v1_district = ferge_prologue::level_data::load_district_from_json(&assets_root())
        .expect("the shipped manifest parses")
        .expect("the shipped manifest exists");

    // The same content as revision 2, written next to copies of its GLBs.
    let v2_manifest = shipped_manifest_as_v2(&manifest);
    let assets = TempAssets::new("shipped_v2_round_trip");
    let generated = assets.root.join("generated");
    std::fs::create_dir_all(&generated).expect("create the converted manifest directory");
    std::fs::write(generated.join("level.json"), json_text(&v2_manifest))
        .expect("write the converted manifest");
    for &glb in &glbs {
        std::fs::copy(
            assets_root().join("generated").join(glb),
            generated.join(glb),
        )
        .unwrap_or_else(|e| panic!("copy {glb}: {e}"));
    }
    let v2_district = ferge_prologue::level_data::load_district_from_json(&assets.root)
        .expect("the converted manifest loads as a revision-2 district")
        .expect("the converted manifest exists");

    // ---- the flattened world, field by field ----
    assert_same_world(&v1_district.level, &v2_district.level, "shipped street v1 -> v2");
    assert_same_queries(&v1_district.level, &v2_district.level);

    // ---- sector metadata: one sector owning everything, like the v1 wrapper ----
    assert_eq!(v2_district.sectors.len(), 1, "sectors: the v1 street is one sector");
    let v1_sector = &v1_district.sectors[0];
    let v2_sector = &v2_district.sectors[0];
    assert_eq!(v1_sector.name, v2_sector.name, "sectors[0].name");
    assert_eq!(v1_sector.bounds, v2_sector.bounds, "sectors[0].bounds");
    assert_eq!(v1_sector.batches, v2_sector.batches, "sectors[0].batches");
    assert_eq!(v1_sector.colliders, v2_sector.colliders, "sectors[0].colliders");
    assert_eq!(v1_sector.markers, v2_sector.markers, "sectors[0].markers");
    assert!(
        v2_sector.spawn_points.is_empty(),
        "sectors[0].spawn_points: revision 1 declares none"
    );
    assert!(
        v2_sector.portals.is_empty(),
        "sectors[0].portals: revision 1 declares none"
    );
    assert!(v2_district.road_graph.is_empty(), "road_graph: revision 1 has none");
    assert!(v2_district.sidewalk_graph.is_empty(), "sidewalk_graph: revision 1 has none");

    // ---- bounds: declared exactly, or fitted to the geometry union ----
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut grow = |lo: Vec3, hi: Vec3| {
        min = Vec3::new(min.x.min(lo.x), min.y.min(lo.y), min.z.min(lo.z));
        max = Vec3::new(max.x.max(hi.x), max.y.max(hi.y), max.z.max(hi.z));
    };
    for c in &v2_district.level.colliders {
        grow(c.min(), c.max());
    }
    for batch in &v2_district.level.batches {
        for v in &batch.mesh.verts {
            grow(v.position, v.position);
        }
    }
    assert!(min.x.is_finite() && max.x.is_finite(), "the shipped geometry is finite");
    match manifest.get("bounds") {
        Some(bounds) => {
            let corner = |key: &str| {
                let components = bounds
                    .get(key)
                    .and_then(|v| v.as_array())
                    .unwrap_or_else(|| panic!("bounds.{key} is missing"));
                Vec3::new(
                    components[0].as_f64().unwrap() as f32,
                    components[1].as_f64().unwrap() as f32,
                    components[2].as_f64().unwrap() as f32,
                )
            };
            assert_eq!(
                v2_district.level.bounds_min,
                corner("min"),
                "bounds.min: a declaration is honoured exactly"
            );
            assert_eq!(
                v2_district.level.bounds_max,
                corner("max"),
                "bounds.max: a declaration is honoured exactly"
            );
        }
        None => {
            assert_eq!(
                v2_district.level.bounds_min, min,
                "bounds.min: absent means the geometry union"
            );
            assert_eq!(
                v2_district.level.bounds_max, max,
                "bounds.max: absent means the geometry union"
            );
        }
    }
    assert_eq!(
        v2_sector.bounds,
        Some(ow_physics::Aabb::new(min, max)),
        "sectors[0].bounds is the geometry union, never a declared margin"
    );
}

// ---------------------------------------------------------------------------
// The generated district as a running open world
// ---------------------------------------------------------------------------

/// The fixed ambient seed the district session replays from.
const DISTRICT_AMBIENT_SEED: u64 = 0x5EED_D157_2026;

/// Length of the scripted district session (s), stepped at 60 Hz.
const OPEN_WORLD_SECONDS: u32 = 60;

/// Short police timers so the 60 s session sees escalation, waves and a
/// clearance instead of a chase that outlives the run.
fn fast_wanted_rules() -> WantedRules {
    WantedRules {
        evasion_delay: 2.0,
        escape_delay: 1.0,
        decay_per_second: 0.1,
        wave_interval: 1.0,
        ..WantedRules::default()
    }
}

/// A 12 m sector edge and a 1 m streaming radius: the shop doorway at x = 128
/// and the interior floor at x >= 130 sit in different sectors, so a crossing
/// must swap the resident set.
fn district_streaming_config() -> StreamingConfig {
    StreamingConfig {
        sector_size: 12.0,
        high_lod_radius: 1.0,
        medium_lod_radius: 1.0,
        low_lod_radius: 1.0,
        max_streaming_radius: 1.0,
        velocity_anticipation_seconds: 0.0,
    }
}

/// A coarse bake: this session only needs the grid to notice a door flip.
fn district_nav_config() -> NavBakeConfig {
    NavBakeConfig {
        cell_size: 2.0,
        agent_radius: 0.35,
        ..NavBakeConfig::default()
    }
}

fn portal_named<'a>(district: &'a District, name: &str) -> &'a Portal {
    district
        .portals()
        .find(|(_, portal)| portal.name == name)
        .map(|(_, portal)| portal)
        .unwrap_or_else(|| panic!("the district has no portal '{name}'"))
}

fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn vec3_bits(v: Vec3) -> [u32; 3] {
    [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()]
}

fn unit_code(kind: UnitKind) -> u32 {
    match kind {
        UnitKind::Cruiser => 0,
        UnitKind::FootCop => 1,
    }
}

fn ambient_kind_code(kind: AmbientKind) -> u8 {
    match kind {
        AmbientKind::Pedestrian => 0,
        AmbientKind::Vehicle => 1,
    }
}

/// Updates `stream` at `position` until its own sector is resident.
fn settle_stream(stream: &mut WorldStream, position: Vec3, frame: u64) {
    for attempt in 0..8 {
        if stream.is_resident(stream.sector_of(position)) {
            return;
        }
        stream.update(position, Vec3::ZERO, frame + attempt);
    }
    assert!(
        stream.is_resident(stream.sector_of(position)),
        "the streaming sector at {position:?} never became resident"
    );
}

/// One cop spawned from a wanted wave slot and steered on the district grid.
struct CopAgent {
    agent: NavAgent,
    cursor: PathCursor,
    path: Path,
}

/// Everything one district session is compared on: bit patterns, so a replay
/// must be identical, not merely close.
#[derive(Debug, PartialEq)]
struct SessionDigest {
    player: [u32; 3],
    world_player: [u32; 3],
    wanted_level: u32,
    wanted_heat: u32,
    wanted_center: [u32; 3],
    wanted_search_time: u32,
    wanted_escape_time: u32,
    waves: Vec<(u32, u32, u32)>,
    ambient_bodies: Vec<(u8, u64, [u32; 3], u32, bool)>,
    ambient_stats: AmbientStats,
    ambient_time: u32,
    ambient_seed: u64,
    cops: Vec<(u32, u32, u32, [u32; 3])>,
    max_cops: usize,
    wave_spawn_events: u64,
    clears: Vec<ClearReason>,
    crossings: u64,
    current_interior: Option<String>,
    resident_sectors: Vec<SectorId>,
    door_open: Option<bool>,
    nav_generation: u64,
    mode: WorldMode,
    active_mission: Option<String>,
    director_mission: Option<String>,
}

/// One scripted 60 s open-world session on a district.
///
/// The world owns wanted and ambient life (ambient authored from the district
/// graphs), while the session drives the interior session, the streamed world
/// and the navigator beside it - the same composition `app.rs` wires.
fn run_district_session(district: &District, interiors: &InteriorSet, spawn: Vec3) -> SessionDigest {
    let mut world = FreeRoam::from_district(
        district,
        FreeRoamConfig {
            wanted_rules: fast_wanted_rules(),
            ambient_config: AmbientConfig {
                seed: DISTRICT_AMBIENT_SEED,
                max_pedestrians: 10,
                max_vehicles: 5,
                ..AmbientConfig::default()
            },
            ..FreeRoamConfig::default()
        },
    );

    // The district's authored graphs are what ambient life runs on: every
    // road node and lane survives the conversion, and the sidewalk hints
    // convert to a non-empty subset (see the assertion below).
    {
        let ambient = world
            .ambient()
            .expect("the district world installs ambient life");
        assert_eq!(
            ambient.road_network().nodes.len(),
            district.road_graph.nodes.len(),
            "ambient life lost road nodes"
        );
        assert_eq!(
            ambient.road_network().lanes.len(),
            district.road_graph.edges.len(),
            "ambient life lost road lanes"
        );
        // Sidewalk edges are hints attached to their nearest lane: one that
        // projects onto a crossing lane with no span is dropped by policy, so
        // a faithful conversion keeps a non-empty subset, never more.
        assert!(
            !ambient.sidewalks().is_empty()
                && ambient.sidewalks().len() <= district.sidewalk_graph.edges.len(),
            "ambient life kept {} of {} sidewalk zones",
            ambient.sidewalks().len(),
            district.sidewalk_graph.edges.len()
        );
        assert!(
            !ambient.crossings().is_empty(),
            "the district's opposite sidewalks author no crossing"
        );
    }

    let mut session = InteriorSession::new(interiors.clone());
    let mut stream = WorldStream::new(district_streaming_config(), StreamingBudget::default());
    stream.register_level(&district.level);
    // Door edits happen on a copy of the level: the district itself stays the
    // loaded truth for streaming and portal lookup, and the navigator is baked
    // from the same copy it is later synced against.
    let mut level = district.level.clone();
    let mut nav = Navigator::new(&level, district_nav_config());
    let mut director = content_registry();

    let entrance = portal_named(district, "portal_street_to_shop");
    let exit = portal_named(district, "portal_shop_to_street");
    assert_eq!(exit.from, entrance.to, "the shop doorway is two-way");
    assert_eq!(entrance.target, "interior_shop");
    assert!(
        session
            .set()
            .owner_of_sector("interior_shop")
            .is_some_and(|interior| interior.id == "shop"),
        "the shop interior owns the portal target"
    );

    let away = spawn + Vec3::new(0.0, 0.0, -150.0);
    let frames = u64::from(OPEN_WORLD_SECONDS) * 60;
    let mut player = spawn;
    let mut hidden = false;
    let mut cops: std::collections::BTreeMap<(u32, u32, u32), CopAgent> =
        std::collections::BTreeMap::new();
    let mut max_cops = 0usize;
    let mut wave_spawn_events = 0u64;
    let mut clears: Vec<ClearReason> = Vec::new();

    for frame in 0..frames {
        match frame {
            60 => {
                let before = world.wanted().expect("wanted is live").level();
                let after = world.commit_crime(Crime::Gunfire).expect("wanted is live");
                assert!(after > before, "the crime escalated the wanted level");
                assert!(world.on_gunshot(player), "ambient life hears the shot");
            }
            360 => {
                // Leave the search area hidden: the escape timer clears the level.
                player = away;
                hidden = true;
            }
            600 => {
                player = spawn;
                hidden = false;
            }
            660 => {
                // A second crime, this time waited out in place: the police
                // decay the level back to zero instead of the player leaving.
                let before = world.wanted().expect("wanted is live").level();
                let after = world.commit_crime(Crime::Gunfire).expect("wanted is live");
                assert!(after > before, "the second crime escalated the wanted level");
            }
            780 => {
                // Hidden but still inside the search radius: heat decays.
                hidden = true;
            }
            1600 => {
                hidden = false;
            }
            1700 => {
                player = entrance.from;
                settle_stream(&mut stream, player, frame);
                assert!(
                    stream.is_resident(stream.sector_of(player)),
                    "the street sector must be resident before the crossing"
                );
            }
            1701 => {
                let departure = stream.sector_of(player);
                let transition = session
                    .travel(&mut player, district, &mut stream, frame)
                    .expect("standing in the shop doorway crosses it");
                assert_eq!(transition.interior.as_deref(), Some("shop"));
                assert_eq!(transition.previous, None);
                assert_eq!(player, entrance.to);
                settle_stream(&mut stream, player, frame);
                let arrival = stream.sector_of(player);
                assert_ne!(arrival, departure, "the doorway must span streaming sectors");
                assert!(
                    stream.is_resident(arrival),
                    "the interior sector is resident after the crossing"
                );
                assert!(
                    !stream.is_resident(departure),
                    "the street sector unloads after the crossing"
                );
            }
            1702 => {
                let update = session
                    .set_door("shop", "front", true, &mut level, &mut nav)
                    .expect("the shop's front door resolves");
                assert!(update.changed, "the door opened");
                assert!(update.nav.changed(), "the navigator applied the door change");
                assert_eq!(session.door_is_open("shop", "front", &level), Some(true));
            }
            1705 => {
                // Step away from the exit portal so it re-arms...
                player = Vec3::new(exit.from.x, 0.0, exit.from.z + 5.0);
                assert!(session.poll(player, district).is_none(), "the doorway is left");
            }
            1706 => {
                // ...then cross back out.
                player = exit.from;
                let back = session
                    .travel(&mut player, district, &mut stream, frame)
                    .expect("the exit doorway crosses back");
                assert_eq!(back.interior, None);
                assert_eq!(back.previous.as_deref(), Some("shop"));
                assert_eq!(player, exit.to);
                settle_stream(&mut stream, player, frame);
                assert!(stream.is_resident(stream.sector_of(player)));
            }
            1800 => {
                world.add_mission_marker(MissionMarker::new(
                    STEALTH_MISSION_ID,
                    "Bank ambush",
                    player,
                    3.0,
                ));
                assert_eq!(
                    world.use_marker(player, &mut director),
                    Ok(STEALTH_MISSION_ID)
                );
                assert_eq!(world.mode(), WorldMode::Mission);
                assert_eq!(world.active_mission(), Some(STEALTH_MISSION_ID));
                assert_eq!(director.active_id(), Some(STEALTH_MISSION_ID));
                assert!(director.is_running(), "the registered mission is running");
            }
            _ => {}
        }

        // The world: the wanted authority ticks first, then ambient life.
        world.update(FIXED_DT, player, Vec3::FORWARD, hidden);

        // The wave events are the cop spawn source.
        let events: Vec<WantedEvent> = world
            .wanted_mut()
            .expect("wanted is live")
            .drain_events()
            .collect();
        for event in events {
            match event {
                WantedEvent::WaveSpawned { .. } => wave_spawn_events += 1,
                WantedEvent::Cleared { reason } => clears.push(reason),
                _ => {}
            }
        }
        {
            let wanted = world.wanted().expect("wanted is live");
            let pending: Vec<SpawnSlot> = wanted.pending_spawns().collect();
            let live: std::collections::BTreeSet<(u32, u32, u32)> = pending
                .iter()
                .map(|slot| (slot.wave, unit_code(slot.kind), slot.slot))
                .collect();
            cops.retain(|key, _| live.contains(key));
            for slot in pending {
                let key = (slot.wave, unit_code(slot.kind), slot.slot);
                if cops.contains_key(&key) {
                    continue;
                }
                let index = cops.len();
                let pos = Vec3::new(0.0, 0.0, player.z - 8.0 - 2.0 * index as f32);
                let path = nav.find_path(pos, player).unwrap_or_else(|| {
                    panic!("no path for cop spawn {slot:?} from {pos:?} to {player:?}")
                });
                cops.insert(
                    key,
                    CopAgent {
                        agent: NavAgent::cop(pos, 0.0),
                        cursor: PathCursor::new(),
                        path,
                    },
                );
            }
            assert!(
                wanted.waves().len() <= wanted.rules().max_waves,
                "active waves exceed the configured cap"
            );
            assert_eq!(
                cops.len(),
                wanted.pending_spawns().count(),
                "cop agents must mirror the wave roster"
            );
            assert!(
                cops.len() <= MAX_WAVES * 9,
                "cop agents exceed the documented per-wave caps"
            );
        }
        for cop in cops.values_mut() {
            let _ = nav.follow(&cop.path, &mut cop.cursor, &mut cop.agent, FIXED_DT);
        }
        max_cops = max_cops.max(cops.len());

        stream.update(player, Vec3::ZERO, frame);

        // Bounded populations and finite state after every step.
        {
            let ambient = world.ambient().expect("ambient is live");
            assert!(
                ambient.pedestrian_count() <= ambient.config().max_pedestrians,
                "pedestrians exceed the configured cap at frame {frame}"
            );
            assert!(
                ambient.vehicle_count() <= ambient.config().max_vehicles,
                "vehicles exceed the configured cap at frame {frame}"
            );
            assert!(
                vec3_finite(player),
                "player position is not finite at frame {frame}"
            );
            assert!(
                vec3_finite(world.player_position()),
                "world player position is not finite at frame {frame}"
            );
            assert!(
                vec3_finite(world.wanted().expect("wanted is live").search_center()),
                "wanted search centre is not finite at frame {frame}"
            );
            for body in ambient.bodies() {
                assert!(
                    vec3_finite(body.position),
                    "ambient body {body:?} is not finite at frame {frame}"
                );
            }
        }
        for cop in cops.values() {
            assert!(
                vec3_finite(cop.agent.position),
                "cop agent position is not finite at frame {frame}"
            );
        }
    }

    let wanted = world.wanted().expect("wanted is live");
    let ambient = world.ambient().expect("ambient is live");
    SessionDigest {
        player: vec3_bits(player),
        world_player: vec3_bits(world.player_position()),
        wanted_level: wanted.level(),
        wanted_heat: wanted.heat().to_bits(),
        wanted_center: vec3_bits(wanted.search_center()),
        wanted_search_time: wanted.search_time().to_bits(),
        wanted_escape_time: wanted.escape_time().to_bits(),
        waves: wanted
            .waves()
            .iter()
            .map(|wave| (wave.index, wave.level, wave.age.to_bits()))
            .collect(),
        ambient_bodies: ambient
            .bodies()
            .iter()
            .map(|body| {
                (
                    ambient_kind_code(body.kind),
                    body.id,
                    vec3_bits(body.position),
                    body.yaw.to_bits(),
                    body.panicked,
                )
            })
            .collect(),
        ambient_stats: *ambient.stats(),
        ambient_time: ambient.sim_time().to_bits(),
        ambient_seed: ambient.rng_seed(),
        cops: cops
            .iter()
            .map(|(key, cop)| (key.0, key.1, key.2, vec3_bits(cop.agent.position)))
            .collect(),
        max_cops,
        wave_spawn_events,
        clears,
        crossings: session.crossings(),
        current_interior: session.current_id().map(str::to_string),
        resident_sectors: stream.resident_sectors(),
        door_open: session.door_is_open("shop", "front", &level),
        nav_generation: nav.generation(),
        mode: world.mode(),
        active_mission: world.active_mission().map(str::to_string),
        director_mission: director.active_id().map(str::to_string),
    }
}

/// End-to-end proof that the generated district runs as an open world: the
/// manifest loads, a free-roam world is built over it with ambient life on its
/// authored graphs, a deterministic 60 s loop escalates and clears a wanted
/// level (spawning cops from the wave events), crosses an interior doorway in
/// both directions while the streamed sectors swap and a door flip re-syncs
/// navigation, and a registered mission starts from a world marker - twice,
/// with identical results.
///
/// `prologue/assets/generated/` is gitignored, so a checkout without the
/// district fails here with a named reason unless `FERGE_ALLOW_MISSING_ASSETS`
/// opts into a printed skip.
#[test]
fn the_generated_district_runs_as_an_open_world() {
    let Some(root) = generated_district() else {
        missing_assets(
            "the_generated_district_runs_as_an_open_world",
            "the generated district",
        );
        return;
    };
    let (district, interiors) =
        ferge_prologue::level_data::load_district_with_interiors_from_json(&root)
            .expect("the generated district and its interiors parse")
            .expect("the generated district exists");

    // 1. The manifest loaded: sectors, portals, spawns and interiors.
    assert!(!district.sectors.is_empty(), "the district has no sectors");
    assert!(district.portals().count() > 0, "the district has no portals");
    assert!(!interiors.is_empty(), "the district has no interiors");

    // 2. The player starts at a street spawn the district declares.
    let spawn = district
        .spawn_points()
        .find(|(_, spawn)| spawn.kind == SpawnKind::Player)
        .map(|(_, spawn)| spawn.pos)
        .expect("the district declares a player spawn");
    assert!(
        district.sector_at(spawn).is_some(),
        "the player spawn {spawn:?} is outside every sector envelope"
    );
    assert!(
        district
            .road_graph
            .nodes
            .iter()
            .any(|node| (node.pos - spawn).length() < 50.0),
        "the player spawn {spawn:?} is not on the district's street graph"
    );

    // 3. The full 60 s session, replayed from the same seed and inputs.
    let first = run_district_session(&district, &interiors, spawn);
    let second = run_district_session(&district, &interiors, spawn);
    assert_eq!(
        first, second,
        "the same seed and inputs must replay the district session identically"
    );

    // 4. What the session established.
    assert!(first.wave_spawn_events > 0, "no police wave ever spawned");
    assert!(
        first.max_cops > 0,
        "no cop was ever spawned from a wave event"
    );
    assert_eq!(
        first.clears,
        vec![ClearReason::LeftArea, ClearReason::Waited],
        "the player must escape once by leaving and once by waiting it out"
    );
    assert!(
        first.ambient_stats.spawned_pedestrians + first.ambient_stats.spawned_vehicles > 0,
        "ambient life spawned nothing: {:?}",
        first.ambient_stats
    );
    assert_eq!(
        first.crossings, 2,
        "the shop was entered and left exactly once"
    );
    assert_eq!(
        first.current_interior, None,
        "the session ends outside the shop"
    );
    assert_eq!(first.door_open, Some(true), "the opened door stays open");
    assert_eq!(
        first.mode,
        WorldMode::Mission,
        "the marker switched the world mode"
    );
    assert_eq!(first.active_mission.as_deref(), Some(STEALTH_MISSION_ID));
    assert_eq!(first.director_mission.as_deref(), Some(STEALTH_MISSION_ID));
    assert!(!first.resident_sectors.is_empty(), "nothing stayed streamed");
}