//! Shared helpers for the authored missions.
//!
//! Both content missions are hosted by the live [`Mission`], so a hook can
//! drive exactly the state the app loop owns: the player, the getaway car, the
//! wanted authority and the HUD text. Nothing here duplicates simulation
//! logic; the helpers only read and write public mission state.

use ow_math::Vec3;

use crate::level::{CEILING_Y, INTERIOR_MAX_X, INTERIOR_MAX_Z, INTERIOR_MIN_X, INTERIOR_MIN_Z};
use crate::mission::Mission;

/// Sets a timed subtitle line on the live mission (the HUD's dialogue slot).
pub fn say(mission: &mut Mission, line: &'static str, seconds: f32) {
    mission.subtitle = line.to_string();
    mission.subtitle_time = seconds;
}

/// Whether `pos` is inside the bank interior volume.
///
/// Uses the same bounds the level builds its interior from, so a mission
/// waypoint agrees with the geometry the player can actually stand in. This is
/// the interior seam available at HEAD; the dedicated interiors module
/// (W24-30) can replace it with a portal test without changing a mission's
/// waypoints.
pub fn inside_bank(pos: Vec3) -> bool {
    (INTERIOR_MIN_X..=INTERIOR_MAX_X).contains(&pos.x)
        && (INTERIOR_MIN_Z..=INTERIOR_MAX_Z).contains(&pos.z)
        && pos.y < CEILING_Y
}

/// The position objectives measure: the car while driving, the player on foot.
pub fn player_pos(mission: &Mission) -> Vec3 {
    if mission.in_vehicle {
        mission.car.pos()
    } else {
        mission.player.position()
    }
}

/// Whether the player died: the flag or the health resource.
///
/// Both are checked because callers can drain the public health without
/// clearing `alive` (and the reverse), exactly like the heist's own failure
/// check.
pub fn player_dead(mission: &Mission) -> bool {
    !mission.player.alive || mission.player.health <= 0.0
}
