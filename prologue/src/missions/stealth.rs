//! "Bank Ambush": a stealth entry that ends in a wanted-level ambush.
//!
//! Hosted by the live [`Mission`] like the heist, so the interior bounds are
//! the ones the level actually builds, and the wanted authority is the real
//! [`Wanted`](crate::wanted::Wanted) module rather than a mission-local counter.
//!
//! # Declared failure points
//!
//! - the teller's guard spots the player (`sneak-past-teller`),
//! - the player is caught in the charge's blast (`get-clear`),
//! - the player is killed in the ambush (`survive-ambush`, and every other
//!   objective through the shared death check),
//! - the [`STEALTH_TIME_LIMIT`] budget runs out, which contains an objective
//!   that never completes (the library's documented policy).
//!
//! # Interiors
//!
//! The waypoints live inside the bank interior volume
//! ([`inside_bank`](super::common::inside_bank)): the lobby, the teller
//! counter and the vault door. The dedicated interiors module (W24-30) can
//! later replace the volume test with a portal check; the mission waypoints do
//! not change.

use ow_math::Vec3;

use super::{
    FailurePolicy, Marker, MarkerKind, MissionDef, ObjectiveDef, ObjectiveHooks, Reward, Step,
};
use crate::collision::dist_xz;
use crate::level::{TELLER_POS, VAULT_DOOR_Z};
use crate::mission::Mission;
use crate::missions::common::{inside_bank, player_dead, say};
use crate::wanted::Crime;

/// Id of the stealth mission on the mission director.
pub const STEALTH_MISSION_ID: &str = "prologue-bank-ambush";

/// Simulated-seconds budget for the whole mission.
pub const STEALTH_TIME_LIMIT: f32 = 180.0;

/// Wanted level forced when the charge blows the ambush open.
pub const AMBUSH_HEAT: u32 = 3;

/// Distance from the teller's guard that puts the player on his line.
pub const GUARD_SIGHT: f32 = 6.0;

/// Seconds on the guard's line before he spots the player.
pub const GUARD_GRACE: f32 = 1.0;

/// Distance from the vault door that counts as planting range.
pub const PLANT_RADIUS: f32 = 3.5;

/// Seconds the player must hold position to plant the charge.
pub const PLANT_TIME: f32 = 2.0;

/// Fuse after the charge is planted, in seconds.
pub const FUSE: f32 = 5.0;

/// Blast radius of the charge around the vault door.
pub const BLAST_RADIUS: f32 = 10.0;

/// Seconds the player must survive the ambush.
pub const SURVIVE_TIME: f32 = 8.0;

/// The vault door, the charge's anchor point.
const VAULT_DOOR: Vec3 = Vec3::new(0.0, 0.0, VAULT_DOOR_Z);

/// The stealth mission as a mission definition.
pub fn stealth_mission() -> MissionDef<Mission> {
    MissionDef::new(
        STEALTH_MISSION_ID,
        "Bank Ambush",
        vec![
            objective("enter-bank", StealthStep::EnterBank)
                .marker(Marker::new("exit", MarkerKind::Objective))
                .checkpoint("BANK LOBBY"),
            objective("sneak-past-teller", StealthStep::Sneak { exposure: 0.0 })
                .marker(Marker::new("teller", MarkerKind::Objective))
                .checkpoint("TELLER COUNTER"),
            objective("plant-charge", StealthStep::Plant { planted: 0.0 })
                .marker(Marker::new("vault", MarkerKind::Objective))
                .checkpoint("VAULT"),
            objective("get-clear", StealthStep::GetClear { fuse: FUSE })
                .marker(Marker::new("exit", MarkerKind::Objective))
                .checkpoint("VAULT BLAST"),
            objective("survive-ambush", StealthStep::Survive { survived: 0.0 })
                .checkpoint("AMBUSH")
                .beat("PrologueBankAmbush")
                .wanted(AMBUSH_HEAT),
            objective("escape", StealthStep::Escape)
                .marker(Marker::new("exit", MarkerKind::Objective))
                .checkpoint("ESCAPE")
                .reward(Reward::cash(10_000)),
        ],
    )
    .failure(FailurePolicy::FailMission)
    .reward(Reward {
        cash: 20_000,
        text: Some("MISSION PASSED"),
    })
    .time_limit(STEALTH_TIME_LIMIT)
}

fn objective(id: &'static str, step: StealthStep) -> ObjectiveDef<Mission> {
    let text = step.text();
    ObjectiveDef::with_hooks(id, step).text(text)
}

/// One stealth objective.
///
/// State lives in the enum, so [`ObjectiveHooks::enter`] resets it on a
/// checkpoint retry: a spotted attempt re-enters with zero exposure, and a
/// half-planted charge with zero progress.
enum StealthStep {
    EnterBank,
    Sneak { exposure: f32 },
    Plant { planted: f32 },
    GetClear { fuse: f32 },
    Survive { survived: f32 },
    Escape,
}

impl StealthStep {
    /// The HUD line for this objective. One source for the definition's
    /// static text and the live mission's objective field.
    fn text(&self) -> &'static str {
        match self {
            Self::EnterBank => "Get inside the bank",
            Self::Sneak { .. } => "Sneak past the teller unseen",
            Self::Plant { .. } => "Plant the charge on the vault door",
            Self::GetClear { .. } => "Get clear before it blows",
            Self::Survive { .. } => "Survive the police ambush",
            Self::Escape => "Escape the bank",
        }
    }
}

impl ObjectiveHooks<Mission> for StealthStep {
    fn enter(&mut self, mission: &mut Mission) -> Step {
        mission.objective = self.text().to_string();
        match self {
            Self::EnterBank => say(mission, "MICHAEL: In and out. No noise.", 3.5),
            Self::Sneak { exposure } => {
                *exposure = 0.0;
                say(
                    mission,
                    "TREVOR: Guard's at the counter. Stay off his line.",
                    3.5,
                );
            }
            Self::Plant { planted } => {
                *planted = 0.0;
                say(mission, "TREVOR: Charge on the seam. Two seconds.", 3.0);
            }
            Self::GetClear { fuse } => {
                *fuse = FUSE;
                say(mission, "MICHAEL: Five seconds! Get clear!", 3.0);
            }
            Self::Survive { survived } => {
                *survived = 0.0;
                mission.wanted.force_level(AMBUSH_HEAT);
                say(mission, "BRAD: They heard it - here they come!", 3.5);
            }
            Self::Escape => say(mission, "MICHAEL: Out the front! Don't stop!", 3.0),
        }
        Step::Continue
    }

    fn update(&mut self, mission: &mut Mission, dt: f32) -> Step {
        if player_dead(mission) {
            return Step::fail("you died");
        }
        let player = mission.player.position();
        match self {
            Self::EnterBank => {
                if inside_bank(player) {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
            Self::Sneak { exposure } => {
                if mission.wanted.level() > 0 {
                    return Step::fail("the guard raised the alarm");
                }
                if dist_xz(player, TELLER_POS) < GUARD_SIGHT {
                    *exposure += dt;
                    if *exposure >= GUARD_GRACE {
                        // The guard calls it in: the wanted authority owns
                        // the escalation, the mission only reports it.
                        mission.wanted.force_level(1);
                        return Step::fail("the guard spotted you");
                    }
                } else {
                    *exposure = 0.0;
                }
                if player.z >= TELLER_POS.z + 1.0 {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
            Self::Plant { planted } => {
                if dist_xz(player, VAULT_DOOR) <= PLANT_RADIUS {
                    *planted += dt;
                    if *planted >= PLANT_TIME {
                        return Step::Complete;
                    }
                } else {
                    // Walking away drops the half-planted charge.
                    *planted = 0.0;
                }
                Step::Continue
            }
            Self::GetClear { fuse } => {
                *fuse -= dt;
                if *fuse > 0.0 {
                    return Step::Continue;
                }
                if dist_xz(player, VAULT_DOOR) < BLAST_RADIUS {
                    return Step::fail("caught in your own blast");
                }
                mission.wanted.report_crime(Crime::Explosion);
                Step::Complete
            }
            Self::Survive { survived } => {
                *survived += dt;
                if *survived >= SURVIVE_TIME {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
            Self::Escape => {
                if inside_bank(player) {
                    Step::Continue
                } else {
                    Step::Complete
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::Player;
    use crate::level::Level;
    use crate::missions::{MissionRun, Record, Status};
    use crate::FIXED_DT;

    fn host() -> Mission {
        Mission::new(&Level::procedural())
    }

    fn start() -> MissionRun<Mission> {
        MissionRun::start(stealth_mission()).expect("the stealth definition validates")
    }

    fn tick(run: &mut MissionRun<Mission>, mission: &mut Mission) -> Status {
        run.update(mission, FIXED_DT).clone()
    }

    fn per_second() -> u32 {
        (1.0 / FIXED_DT).round() as u32
    }

    /// Puts the player on foot at `pos`.
    fn at(mission: &mut Mission, pos: Vec3) {
        mission.in_vehicle = false;
        mission.player = Player::new(pos, 0.0);
    }

    /// Ticks until the current objective changes (or the run ends), so a
    /// timed objective is burned exactly and not one tick past its end.
    fn tick_until_next(run: &mut MissionRun<Mission>, mission: &mut Mission, limit: u32) -> u32 {
        let current = run.current_id();
        let mut count = 0;
        while run.is_running() && run.current_id() == current && count < limit {
            tick(run, mission);
            count += 1;
        }
        count
    }

    /// Enters the bank and flanks the teller guard along the east wall.
    fn sneak_in(run: &mut MissionRun<Mission>, mission: &mut Mission) {
        at(mission, Vec3::new(0.0, 0.0, 8.0));
        tick(run, mission); // the lobby objective completes
        at(mission, Vec3::new(8.0, 0.0, 18.0));
        tick(run, mission);
        assert_eq!(run.current_id(), Some("plant-charge"));
    }

    /// Holds the vault door until the charge is planted.
    fn plant(run: &mut MissionRun<Mission>, mission: &mut Mission) {
        at(mission, Vec3::new(0.0, 0.0, 34.0));
        tick_until_next(run, mission, per_second() * PLANT_TIME as u32 + 10);
        assert_eq!(run.current_id(), Some("get-clear"));
    }

    fn assert_failed(run: &MissionRun<Mission>, needle: &str) {
        match run.status() {
            Status::Failed(reason) => assert!(
                reason.contains(needle),
                "failure reason {reason:?} does not mention {needle:?}"
            ),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn the_stealth_mission_completes_in_a_scripted_run() {
        let mut mission = host();
        let mut run = start();

        // The lobby objective is current from spawn; one frame enters it.
        assert_eq!(tick(&mut run, &mut mission), Status::Running);
        assert_eq!(run.current_id(), Some("sneak-past-teller"));
        assert!(
            mission.subtitle.contains("MICHAEL"),
            "dialogue = {:?}",
            mission.subtitle
        );
        // The HUD keeps the last entered objective's line until the next
        // objective enters.
        assert_eq!(mission.objective, "Get inside the bank");

        // Flank the guard along the east wall instead of walking his line.
        at(&mut mission, Vec3::new(8.0, 0.0, 18.0));
        assert_eq!(tick(&mut run, &mut mission), Status::Running);
        assert_eq!(run.current_id(), Some("plant-charge"));

        // Hold the vault door to plant the charge.
        plant(&mut run, &mut mission);

        // Back off and let it blow.
        at(&mut mission, Vec3::new(0.0, 0.0, 20.0));
        tick_until_next(&mut run, &mut mission, per_second() * FUSE as u32 + 10);
        assert_eq!(run.current_id(), Some("survive-ambush"));
        assert!(
            mission.wanted.level() > 0,
            "the explosion reported no crime to the wanted system"
        );

        // The ambush escalates the wanted level and must be survived.
        tick(&mut run, &mut mission);
        assert_eq!(mission.wanted.level(), AMBUSH_HEAT);
        tick_until_next(
            &mut run,
            &mut mission,
            per_second() * SURVIVE_TIME as u32 + 10,
        );
        assert_eq!(run.current_id(), Some("escape"));

        // Out the front.
        at(&mut mission, Vec3::new(0.0, 0.0, -6.0));
        assert_eq!(tick(&mut run, &mut mission), Status::Passed);
        assert_eq!(run.banked_cash(), 30_000);

        let checkpoints: Vec<&str> = run
            .history()
            .iter()
            .filter_map(|record| match record {
                Record::Checkpoint { name, .. } => Some(*name),
                _ => None,
            })
            .collect();
        assert_eq!(
            checkpoints,
            [
                "BANK LOBBY",
                "TELLER COUNTER",
                "VAULT",
                "VAULT BLAST",
                "AMBUSH",
                "ESCAPE",
            ]
        );
    }

    #[test]
    fn the_guard_fails_the_sneak_when_the_player_lingers_on_his_line() {
        let mut mission = host();
        let mut run = start();
        tick(&mut run, &mut mission); // the lobby objective completes
        assert_eq!(run.current_id(), Some("sneak-past-teller"));

        // Two metres from the guard: on his line until he calls it in.
        at(&mut mission, Vec3::new(0.0, 0.0, 14.0));
        let mut ticks = 0;
        while run.is_running() && ticks < 600 {
            tick(&mut run, &mut mission);
            ticks += 1;
        }
        assert_failed(&run, "spotted");
        assert_eq!(
            mission.wanted.level(),
            1,
            "the guard's report must escalate the wanted level"
        );

        // The retry re-enters the sneak with a fresh exposure timer. The host
        // restores the wanted level from its checkpoint (save v2 stores it).
        assert!(run.retry_from_checkpoint());
        assert_eq!(run.current_id(), Some("sneak-past-teller"));
        mission.wanted.force_level(0);
        at(&mut mission, Vec3::new(8.0, 0.0, 18.0));
        tick(&mut run, &mut mission);
        assert_eq!(run.current_id(), Some("plant-charge"));
    }

    #[test]
    fn the_charge_fails_the_player_who_stays_at_the_vault() {
        let mut mission = host();
        let mut run = start();
        sneak_in(&mut run, &mut mission);
        plant(&mut run, &mut mission);
        // Stay on the vault door while the fuse burns.
        let burned = tick_until_next(&mut run, &mut mission, per_second() * FUSE as u32 + 10);
        assert!(burned > 0);
        assert_failed(&run, "blast");
    }

    #[test]
    fn the_ambush_fails_when_the_player_is_killed() {
        let mut mission = host();
        let mut run = start();
        sneak_in(&mut run, &mut mission);
        plant(&mut run, &mut mission);
        at(&mut mission, Vec3::new(0.0, 0.0, 20.0));
        tick_until_next(&mut run, &mut mission, per_second() * FUSE as u32 + 10);
        assert_eq!(run.current_id(), Some("survive-ambush"));

        tick(&mut run, &mut mission); // enter the ambush
        assert_eq!(mission.wanted.level(), AMBUSH_HEAT);
        mission.player.alive = false;
        mission.player.health = 0.0;
        tick(&mut run, &mut mission);
        assert_failed(&run, "died");
    }

    #[test]
    fn the_stealth_mission_fails_on_its_time_limit_when_an_objective_never_completes() {
        let mut mission = host();
        let mut run = start();
        // Leave the player on the street, short of the teller counter: the
        // sneak objective can never complete from there.
        at(&mut mission, Vec3::new(0.0, 0.0, -30.0));
        let mut updates = 0;
        while run.is_running() && updates < 1_000 {
            run.update(&mut mission, 1.0);
            updates += 1;
        }
        assert_failed(&run, "time limit");
        assert!(updates <= STEALTH_TIME_LIMIT as u32 + 1);
    }

    #[test]
    fn seek_to_restores_a_stealth_position() {
        let mut mission = host();
        let mut run = start();
        assert!(run.seek_to(2), "a fresh run can seek");
        assert_eq!(run.current_id(), Some("plant-charge"));
        tick(&mut run, &mut mission);
        assert_eq!(run.checkpoint_index(), 2);
        assert!(!run.seek_to(0), "an open attempt refuses a seek");
    }

    #[test]
    fn every_stealth_marker_resolves_in_the_level() {
        let level = Level::procedural();
        for objective in stealth_mission().objectives {
            if let Some(marker) = objective.marker {
                assert!(
                    level.marker(marker.name).is_some(),
                    "marker '{}' does not exist in the level",
                    marker.name
                );
            }
        }
    }

    #[test]
    fn the_interior_bounds_agree_with_the_level() {
        // The bank volume the mission waypoints rely on: a lobby point is
        // inside, the street outside.
        assert!(inside_bank(Vec3::new(0.0, 0.0, 8.0)));
        assert!(inside_bank(Vec3::new(8.0, 0.0, 34.0)));
        assert!(!inside_bank(Vec3::new(0.0, 0.0, -6.0)));
        assert!(!inside_bank(Vec3::new(20.0, 0.0, 8.0)));
    }
}
