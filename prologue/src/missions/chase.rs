//! "District Run": a vehicle chase through the district street.
//!
//! The mission is a [`MissionDef`] hosted by the live [`Mission`]: its
//! objectives read and write the same state the app loop owns - the player,
//! the getaway SUV, the wanted authority and the HUD - so it can be registered
//! on the mission director beside the heist instead of building a parallel
//! world.
//!
//! # Declared failure points
//!
//! - the getaway SUV is wrecked (`take-the-wheel` and every chase leg),
//! - the player dies (every objective),
//! - the fleeing car escapes a chase leg (beyond [`ESCAPE_DISTANCE`]),
//! - the fleeing car reaches the crossing before the ram (`pit-the-car`),
//! - the [`CHASE_TIME_LIMIT`] budget runs out, which contains an objective
//!   that never completes (the library's documented policy).
//!
//! # District route
//!
//! [`CHASE_LEGS`] follow the drivable street the bank opens onto, from the
//! bank curb to the train crossing; the district manifest splits that space
//! into the `bank_street`, `district_gate`, `district_market` and
//! `district_yard` sectors, which the checkpoint labels use. The route is
//! mission data (constant positions), so the mission needs no level handle in
//! its hooks.

use ow_math::Vec3;

use super::{
    FailurePolicy, Marker, MarkerKind, MissionDef, ObjectiveDef, ObjectiveHooks, Reward, Step,
};
use crate::collision::dist_xz;
use crate::mission::Mission;
use crate::missions::common::{inside_bank, player_dead, player_pos, say};

/// Id of the chase on the mission director.
pub const CHASE_MISSION_ID: &str = "prologue-district-chase";

/// Simulated-seconds budget for the whole chase.
pub const CHASE_TIME_LIMIT: f32 = 300.0;

/// Wanted level the chase ends under, before the player lies low.
pub const CHASE_HEAT: u32 = 3;

/// How fast the fleeing car drives a chase leg, in m/s.
const FLEE_SPEED: f32 = 16.0;

/// How fast the damaged car limps through the ram leg, in m/s.
const RAM_FLEE_SPEED: f32 = 9.6;

/// Beyond this gap the fleeing car escaped the chase.
pub const ESCAPE_DISTANCE: f32 = 60.0;

/// Within this gap the player caught the fleeing car.
pub const CATCH_DISTANCE: f32 = 7.0;

/// Within this gap, at [`RAM_SPEED`], the player rams the fleeing car.
pub const RAM_DISTANCE: f32 = 6.0;

/// Minimum speed for a ram, in m/s.
pub const RAM_SPEED: f32 = 8.0;

/// Seconds the player must lie low inside the bank for the heat to drop.
pub const LAY_LOW_TIME: f32 = 2.0;

/// One straight of the fleeing car's route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Leg {
    pub from: Vec3,
    pub to: Vec3,
}

const fn leg(from: Vec3, to: Vec3) -> Leg {
    Leg { from, to }
}

/// The fleeing car's route: three chase legs from the bank curb to the yard.
pub const CHASE_LEGS: [Leg; 3] = [
    leg(Vec3::new(0.0, 0.0, -60.0), Vec3::new(0.0, 0.0, -140.0)),
    leg(Vec3::new(0.0, 0.0, -140.0), Vec3::new(0.0, 0.0, -220.0)),
    leg(Vec3::new(0.0, 0.0, -220.0), Vec3::new(0.0, 0.0, -300.0)),
];

/// The final straight: the fleeing car tries to reach the train crossing.
pub const RAM_LEG: Leg = leg(Vec3::new(0.0, 0.0, -300.0), Vec3::new(0.0, 0.0, -330.0));

/// The chase as a mission definition.
pub fn chase_mission() -> MissionDef<Mission> {
    MissionDef::new(
        CHASE_MISSION_ID,
        "District Run",
        vec![
            objective("take-the-wheel", ChaseStep::TakeWheel)
                .marker(Marker::new("suv", MarkerKind::Vehicle))
                .checkpoint("CHASE START"),
            leg_objective(
                "leg-market",
                "Chase the fleeing car through the market",
                CHASE_LEGS[0],
                "DISTRICT MARKET",
            ),
            leg_objective(
                "leg-gate",
                "Keep on it through the gate",
                CHASE_LEGS[1],
                "DISTRICT GATE",
            ),
            leg_objective(
                "leg-yard",
                "Don't lose it in the yard",
                CHASE_LEGS[2],
                "DISTRICT YARD",
            ),
            objective(
                "pit-the-car",
                ChaseStep::Ram {
                    target: RAM_LEG.from,
                },
            )
            .marker(Marker::new("train_trigger", MarkerKind::Objective))
            .checkpoint("TRAIN CROSSING")
            .beat("PrologueDistrictChase"),
            objective("lose-the-heat", ChaseStep::LoseHeat { lay_low: 0.0 })
                .marker(Marker::new("teller", MarkerKind::Objective))
                .checkpoint("LOSING THE HEAT")
                .wanted(0),
        ],
    )
    .failure(FailurePolicy::FailMission)
    .reward(Reward {
        cash: 15_000,
        text: Some("MISSION PASSED"),
    })
    .time_limit(CHASE_TIME_LIMIT)
}

fn objective(id: &'static str, step: ChaseStep) -> ObjectiveDef<Mission> {
    let text = step.text();
    ObjectiveDef::with_hooks(id, step).text(text)
}

fn leg_objective(
    id: &'static str,
    text: &'static str,
    leg: Leg,
    checkpoint: &'static str,
) -> ObjectiveDef<Mission> {
    objective(
        id,
        ChaseStep::Leg {
            leg,
            target: leg.from,
            text,
        },
    )
    .checkpoint(checkpoint)
}

/// One chase objective.
///
/// The enum owns each objective's mutable state, so a checkpoint retry
/// re-enters with fresh state through [`ObjectiveHooks::enter`]: the fleeing
/// target restarts at its leg start and the lie-low timer at zero.
enum ChaseStep {
    TakeWheel,
    Leg {
        leg: Leg,
        target: Vec3,
        text: &'static str,
    },
    Ram {
        target: Vec3,
    },
    LoseHeat {
        lay_low: f32,
    },
}

impl ChaseStep {
    /// The HUD line for this objective. One source for the definition's
    /// static text and the live mission's objective field.
    fn text(&self) -> &'static str {
        match self {
            Self::TakeWheel => "Get in the getaway SUV",
            Self::Leg { text, .. } => text,
            Self::Ram { .. } => "Ram the fleeing car",
            Self::LoseHeat { .. } => "Lose the police - lie low in the bank",
        }
    }
}

impl ObjectiveHooks<Mission> for ChaseStep {
    fn enter(&mut self, mission: &mut Mission) -> Step {
        mission.objective = self.text().to_string();
        match self {
            Self::TakeWheel => say(mission, "MICHAEL: The SUV's at the curb. Go!", 3.5),
            Self::Leg { leg, target, .. } => {
                *target = leg.from;
                say(mission, "BRAD: Don't lose them!", 3.0);
            }
            Self::Ram { target } => {
                *target = RAM_LEG.from;
                say(mission, "TREVOR: Hit them! Hit them now!", 3.0);
            }
            Self::LoseHeat { lay_low } => {
                *lay_low = 0.0;
                mission.wanted.force_level(CHASE_HEAT);
                say(
                    mission,
                    "BRAD: Cops! Duck into the bank and let it cool.",
                    3.5,
                );
            }
        }
        Step::Continue
    }

    fn update(&mut self, mission: &mut Mission, dt: f32) -> Step {
        if player_dead(mission) {
            return Step::fail("you died during the chase");
        }
        match self {
            Self::TakeWheel => {
                if mission.car.destroyed {
                    return Step::fail("the getaway SUV was wrecked");
                }
                if mission.in_vehicle {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
            Self::Leg { leg, target, .. } => {
                if mission.in_vehicle && mission.car.destroyed {
                    return Step::fail("the getaway SUV was wrecked");
                }
                advance(target, leg.to, FLEE_SPEED, dt);
                let gap = dist_xz(player_pos(mission), *target);
                if gap > ESCAPE_DISTANCE {
                    Step::fail("the fleeing car escaped")
                } else if gap <= CATCH_DISTANCE {
                    Step::Complete
                } else {
                    Step::Continue
                }
            }
            Self::Ram { target } => {
                let gap = dist_xz(player_pos(mission), *target);
                if mission.in_vehicle && mission.car.speed() >= RAM_SPEED && gap <= RAM_DISTANCE {
                    return Step::Complete;
                }
                advance(target, RAM_LEG.to, RAM_FLEE_SPEED, dt);
                if dist_xz(*target, RAM_LEG.to) < 0.05 {
                    Step::fail("the fleeing car reached the crossing")
                } else {
                    Step::Continue
                }
            }
            Self::LoseHeat { lay_low } => {
                if mission.wanted.level() == 0 {
                    return Step::Complete;
                }
                if !mission.in_vehicle && inside_bank(mission.player.position()) {
                    *lay_low += dt;
                    if *lay_low >= LAY_LOW_TIME {
                        // The scripted beat owns de-escalation: once the
                        // player is off the street the police lose the trail.
                        // The wanted module stays the authority and applies
                        // the drop itself.
                        mission.wanted.force_level(0);
                        return Step::Complete;
                    }
                } else {
                    *lay_low = 0.0;
                }
                Step::Continue
            }
        }
    }
}

/// Moves `target` toward `to` by `speed * dt`, never overshooting.
fn advance(target: &mut Vec3, to: Vec3, speed: f32, dt: f32) {
    let remaining = to - *target;
    let distance = remaining.length();
    if distance > 0.0 {
        *target += remaining.normalize() * (speed * dt).min(distance);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::Player;
    use crate::level::{Level, SUV_SPAWN};
    use crate::missions::{MissionRun, Record, Status};
    use crate::vehicles::Car;
    use crate::FIXED_DT;

    fn host() -> Mission {
        Mission::new(&Level::procedural())
    }

    fn start() -> MissionRun<Mission> {
        MissionRun::start(chase_mission()).expect("the chase definition validates")
    }

    fn tick(run: &mut MissionRun<Mission>, mission: &mut Mission) -> Status {
        run.update(mission, FIXED_DT).clone()
    }

    fn ticks(run: &mut MissionRun<Mission>, mission: &mut Mission, count: u32) {
        for _ in 0..count {
            tick(run, mission);
        }
    }

    fn per_second() -> u32 {
        (1.0 / FIXED_DT).round() as u32
    }

    /// Places the player in the SUV at `pos`, moving at `speed` m/s.
    fn drive_to(mission: &mut Mission, pos: Vec3, speed: f32) {
        mission.in_vehicle = true;
        mission.car = Car::suv(pos, 0.0);
        mission.car.vehicle.linear_velocity = Vec3::new(0.0, 0.0, speed);
    }

    /// Gets into the car and clears the three chase legs, arriving at the ram.
    fn reach_the_ram(run: &mut MissionRun<Mission>, mission: &mut Mission) {
        drive_to(mission, SUV_SPAWN, 20.0);
        tick(run, mission); // take-the-wheel completes
        for leg in CHASE_LEGS {
            drive_to(mission, leg.from, 20.0);
            tick(run, mission);
        }
        assert_eq!(run.current_id(), Some("pit-the-car"));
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
    fn the_chase_completes_in_a_scripted_run() {
        let mut mission = host();
        let mut run = start();

        // Take the wheel.
        assert_eq!(run.current_id(), Some("take-the-wheel"));
        drive_to(&mut mission, SUV_SPAWN, 20.0);
        assert_eq!(tick(&mut run, &mut mission), Status::Running);
        assert_eq!(run.current_id(), Some("leg-market"));
        assert!(
            mission.subtitle.contains("MICHAEL"),
            "dialogue = {:?}",
            mission.subtitle
        );
        // The HUD keeps the last entered objective's line until the next
        // objective enters.
        assert_eq!(mission.objective, "Get in the getaway SUV");

        // Each leg: fall a car length behind, then close the gap.
        for (index, leg) in CHASE_LEGS.into_iter().enumerate() {
            drive_to(&mut mission, leg.from - Vec3::new(0.0, 0.0, 20.0), 20.0);
            assert_eq!(tick(&mut run, &mut mission), Status::Running, "leg {index}");
            let follow = leg.from + (leg.to - leg.from).normalize() * (FLEE_SPEED * FIXED_DT * 3.0);
            drive_to(&mut mission, follow, 20.0);
            tick(&mut run, &mut mission);
        }
        assert_eq!(run.current_id(), Some("pit-the-car"));
        assert!(
            mission.subtitle.contains("BRAD"),
            "dialogue = {:?}",
            mission.subtitle
        );

        // The ram: get on the target at speed.
        drive_to(&mut mission, RAM_LEG.from, 12.0);
        assert_eq!(tick(&mut run, &mut mission), Status::Running);
        assert_eq!(run.current_id(), Some("lose-the-heat"));
        assert!(
            mission.subtitle.contains("TREVOR"),
            "dialogue = {:?}",
            mission.subtitle
        );

        // Losing the heat forces the police response on entry, then the player
        // parks and lies low inside the bank.
        tick(&mut run, &mut mission);
        assert_eq!(mission.wanted.level(), CHASE_HEAT);
        mission.in_vehicle = false;
        mission.player = Player::new(Vec3::new(0.0, 0.0, 20.0), 0.0);
        ticks(
            &mut run,
            &mut mission,
            per_second() * LAY_LOW_TIME as u32 + 1,
        );
        assert_eq!(run.status(), &Status::Passed);
        assert_eq!(mission.wanted.level(), 0, "the heat did not drop");
        assert_eq!(run.banked_cash(), 15_000);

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
                "CHASE START",
                "DISTRICT MARKET",
                "DISTRICT GATE",
                "DISTRICT YARD",
                "TRAIN CROSSING",
                "LOSING THE HEAT",
            ]
        );
        assert!(run
            .history()
            .iter()
            .any(|record| matches!(record, Record::MissionReward(Reward { cash: 15_000, .. }))));
    }

    #[test]
    fn the_chase_fails_when_the_target_escapes() {
        let mut mission = host();
        let mut run = start();
        drive_to(&mut mission, SUV_SPAWN, 20.0);
        tick(&mut run, &mut mission); // take the wheel
        drive_to(&mut mission, Vec3::new(0.0, 0.0, 200.0), 0.0);
        tick(&mut run, &mut mission);
        assert_failed(&run, "escaped");
    }

    #[test]
    fn the_chase_fails_when_the_suv_is_wrecked() {
        let mut mission = host();
        let mut run = start();
        mission.in_vehicle = true;
        mission.car.destroyed = true;
        tick(&mut run, &mut mission);
        assert_failed(&run, "wrecked");
    }

    #[test]
    fn the_chase_fails_when_the_player_dies() {
        let mut mission = host();
        let mut run = start();
        mission.player.alive = false;
        mission.player.health = 0.0;
        tick(&mut run, &mut mission);
        assert_failed(&run, "died");
    }

    #[test]
    fn the_chase_fails_when_the_ram_misses_and_the_car_reaches_the_crossing() {
        let mut mission = host();
        let mut run = start();
        reach_the_ram(&mut run, &mut mission);
        // Sit still at the leg start: the damaged car limps to the crossing.
        drive_to(&mut mission, RAM_LEG.from, 0.0);
        let mut updates = 0;
        while run.is_running() && updates < 600 {
            run.update(&mut mission, 0.25);
            updates += 1;
        }
        assert_failed(&run, "crossing");
    }

    #[test]
    fn the_chase_fails_on_its_time_limit_when_an_objective_never_completes() {
        // The documented containment: no implicit timeout on an objective,
        // but the mission budget always ends it.
        let mut mission = host();
        let mut run = start();
        let mut updates = 0;
        while run.is_running() && updates < 1_000 {
            run.update(&mut mission, 1.0);
            updates += 1;
        }
        assert_failed(&run, "time limit");
        assert!(updates <= CHASE_TIME_LIMIT as u32 + 1);
    }

    #[test]
    fn seek_to_restores_a_chase_position() {
        let mut mission = host();
        let mut run = start();
        assert!(run.seek_to(4), "a fresh run can seek");
        assert_eq!(run.current_id(), Some("pit-the-car"));
        tick(&mut run, &mut mission);
        assert_eq!(run.checkpoint_index(), 4);
        assert!(!run.seek_to(0), "an open attempt refuses a seek");
    }

    #[test]
    fn every_chase_marker_resolves_in_the_level() {
        let level = Level::procedural();
        for objective in chase_mission().objectives {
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
    fn the_chase_heat_is_a_wanted_level_the_system_accepts() {
        const { assert!(CHASE_HEAT <= crate::wanted::MAX_STARS) };
    }
}
