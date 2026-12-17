//! Behavior trees and perception for AI agents (RAGE-style task trees).
//!
//! A [`Behavior`] is a composable node that is ticked once per AI update. The
//! [`Blackboard`] carries the shared world snapshot (delta time, current
//! target, threat level, AI state and scratch flags) between nodes.
//!
//! The tree is an ownership tree: every node owns its children as
//! `Box<dyn Behavior>`, so a node can never be its own ancestor (no cycles),
//! can never be reached twice (no duplicate nodes) and can never reference a
//! missing child (no dangling indices). Composite cursors are internal state
//! re-checked against the child list on every tick, so even mutating the
//! public `children` vectors between ticks cannot slice out of bounds.

use std::collections::HashMap;

use ow_math::Vec3;

/// Result of ticking a behavior node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    Success,
    Failure,
    Running,
}

/// High-level AI state stored on the blackboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AiState {
    #[default]
    Idle,
    Alert,
    Combat,
    Flee,
}

/// Shared state passed to every behavior node during a tick.
#[derive(Debug, Clone, Default)]
pub struct Blackboard {
    /// Seconds elapsed since the previous tick.
    pub delta_time: f32,
    /// Position of the currently perceived target, if any.
    pub target: Option<Vec3>,
    /// Normalized threat estimate in `0.0..=1.0`.
    pub threat_level: f32,
    /// Current high-level AI state.
    pub state: AiState,
    /// Scratch `f32` values shared between nodes (see the flag helpers).
    pub flags: HashMap<String, f32>,
}

impl Blackboard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores an `f32` flag under `name`.
    pub fn set_flag(&mut self, name: impl Into<String>, value: f32) {
        self.flags.insert(name.into(), value);
    }

    /// Returns the `f32` flag stored under `name`, if any.
    pub fn get_flag(&self, name: &str) -> Option<f32> {
        self.flags.get(name).copied()
    }

    /// Returns the flag stored under `name`, or `default` when absent.
    pub fn get_flag_or(&self, name: &str, default: f32) -> f32 {
        self.get_flag(name).unwrap_or(default)
    }

    /// Removes a flag, returning its previous value.
    pub fn remove_flag(&mut self, name: &str) -> Option<f32> {
        self.flags.remove(name)
    }

    /// Updates [`Self::target`] when `target` falls inside the perception cone.
    ///
    /// Returns `true` when the target was perceived. A target that is no
    /// longer visible is kept as the last known position; clear
    /// [`Self::target`] explicitly when that memory should expire.
    pub fn perceive(
        &mut self,
        observer: Vec3,
        forward: Vec3,
        fov_degrees: f32,
        max_distance: f32,
        target: Vec3,
    ) -> bool {
        let visible = perceives(observer, forward, fov_degrees, max_distance, target);
        if visible {
            self.target = Some(target);
        }
        visible
    }
}

/// A node in a behavior tree.
pub trait Behavior {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status;
}

/// Runs children in order, failing fast on the first failure.
///
/// The index of the running child is kept between ticks, so a child that
/// returned [`Status::Running`] is resumed instead of restarting the sequence.
pub struct Sequence {
    pub children: Vec<Box<dyn Behavior>>,
    current: usize,
}

impl Sequence {
    pub fn new(children: Vec<Box<dyn Behavior>>) -> Self {
        Self {
            children,
            current: 0,
        }
    }

    /// Restarts the sequence from the first child.
    pub fn reset(&mut self) {
        self.current = 0;
    }
}

impl Behavior for Sequence {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status {
        while self.current < self.children.len() {
            match self.children[self.current].tick(blackboard) {
                Status::Success => self.current += 1,
                Status::Running => return Status::Running,
                Status::Failure => {
                    self.current = 0;
                    return Status::Failure;
                }
            }
        }
        self.current = 0;
        Status::Success
    }
}

/// Runs children in order until one succeeds (first success wins).
pub struct Selector {
    pub children: Vec<Box<dyn Behavior>>,
    current: usize,
}

impl Selector {
    pub fn new(children: Vec<Box<dyn Behavior>>) -> Self {
        Self {
            children,
            current: 0,
        }
    }

    /// Restarts the selector from the first child.
    pub fn reset(&mut self) {
        self.current = 0;
    }
}

impl Behavior for Selector {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status {
        while self.current < self.children.len() {
            match self.children[self.current].tick(blackboard) {
                Status::Failure => self.current += 1,
                Status::Running => return Status::Running,
                Status::Success => {
                    self.current = 0;
                    return Status::Success;
                }
            }
        }
        self.current = 0;
        Status::Failure
    }
}

/// Inverts `Success` and `Failure`, passing `Running` through unchanged.
pub struct Inverter(pub Box<dyn Behavior>);

impl Behavior for Inverter {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status {
        match self.0.tick(blackboard) {
            Status::Success => Status::Failure,
            Status::Failure => Status::Success,
            Status::Running => Status::Running,
        }
    }
}

/// Runs `child` up to `times` times.
pub struct Repeat {
    pub child: Box<dyn Behavior>,
    pub times: u32,
    completed: u32,
}

impl Repeat {
    pub fn new(child: Box<dyn Behavior>, times: u32) -> Self {
        Self {
            child,
            times,
            completed: 0,
        }
    }

    /// Discards the progress of the current repetition cycle.
    pub fn reset(&mut self) {
        self.completed = 0;
    }
}

impl Behavior for Repeat {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status {
        if self.completed >= self.times {
            self.completed = 0;
            return Status::Success;
        }

        match self.child.tick(blackboard) {
            Status::Success => {
                self.completed += 1;
                if self.completed >= self.times {
                    self.completed = 0;
                    Status::Success
                } else {
                    Status::Running
                }
            }
            Status::Failure => {
                self.completed = 0;
                Status::Failure
            }
            Status::Running => Status::Running,
        }
    }
}

/// Returns `Running` until `seconds` worth of blackboard delta time has accrued.
///
/// `elapsed` is reset when the wait completes so the node can be reused by
/// repeating parents.
pub struct Wait {
    pub seconds: f32,
    pub elapsed: f32,
}

impl Wait {
    pub fn new(seconds: f32) -> Self {
        Self {
            seconds: seconds.max(0.0),
            elapsed: 0.0,
        }
    }

    /// Restarts the wait from zero.
    pub fn reset(&mut self) {
        self.elapsed = 0.0;
    }
}

impl Behavior for Wait {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status {
        // The fields are public, so a struct literal can inject NaN.
        // `elapsed >= NaN` is false forever, which would silently freeze the
        // tree on this branch; a NaN duration is treated as an already
        // finished wait and a NaN accumulator restarts from zero.
        if self.seconds.is_nan() {
            self.seconds = 0.0;
        }
        if !self.elapsed.is_finite() {
            self.elapsed = 0.0;
        }
        self.elapsed += blackboard.delta_time.max(0.0);
        if self.elapsed >= self.seconds {
            self.elapsed = 0.0;
            Status::Success
        } else {
            Status::Running
        }
    }
}

/// Succeeds when the predicate returns `true`, fails otherwise.
pub struct Condition(pub Box<dyn Fn(&Blackboard) -> bool>);

impl Behavior for Condition {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status {
        if (self.0)(blackboard) {
            Status::Success
        } else {
            Status::Failure
        }
    }
}

/// Runs a closure and yields whatever status it returns.
pub struct Action(pub Box<dyn FnMut(&mut Blackboard) -> Status>);

impl Behavior for Action {
    fn tick(&mut self, blackboard: &mut Blackboard) -> Status {
        (self.0)(blackboard)
    }
}

/// Wall-less perception test.
///
/// Returns `true` when `target` is within `max_distance` of `observer` and
/// inside the `fov_degrees` field-of-view cone around `forward`. Line-of-sight
/// occlusion is the caller's responsibility.
pub fn perceives(
    observer: Vec3,
    forward: Vec3,
    fov_degrees: f32,
    max_distance: f32,
    target: Vec3,
) -> bool {
    // A non-finite observer or target is not a position: NaN slips through
    // every range comparison (all of them are false), and an infinite target
    // passes `length() > range` when the range is infinite too, so it would be
    // "perceived" at 360 degrees.
    if !super::finite_vec3(observer) || !super::finite_vec3(target) {
        return false;
    }

    let offset = target - observer;
    // Finite endpoints can still difference to infinity (for example
    // `-f32::MAX` to `f32::MAX`); the cone direction computed from such an
    // offset is garbage, so the target is treated as not perceived.
    if !super::finite_vec3(offset) {
        return false;
    }
    let distance_squared = offset.length_squared();

    // A target on top of the observer is always perceived (unless the range
    // itself is negative).
    if distance_squared <= f32::EPSILON {
        return max_distance >= 0.0;
    }

    let range = max_distance.max(0.0);
    // `length()` is scale-safe; squaring here would overflow to `inf` for
    // large coordinates and let an out-of-range target through.
    if offset.length() > range {
        return false;
    }

    let fov = fov_degrees.clamp(0.0, 360.0);
    if fov >= 360.0 {
        return true;
    }

    let forward = forward.normalize();
    // `normalize` returns non-finite vectors unchanged (they cannot be
    // scaled), and `length_squared` of an infinite vector is `inf`, which
    // would pass the epsilon check and let `inf` dot products accept
    // targets arbitrarily far off the cone.
    if !super::finite_vec3(forward) || forward.length_squared() <= f32::EPSILON {
        return false;
    }

    let direction = offset.normalize();
    let half_angle = fov.to_radians() * 0.5;
    direction.dot(&forward) >= half_angle.cos()
}

/// Threat level at which a ped stops fighting and starts fleeing.
pub const THREAT_FLEE_THRESHOLD: f32 = 0.75;

/// Threat level at which a ped with a target engages in combat.
pub const THREAT_COMBAT_THRESHOLD: f32 = 0.25;

/// Builds the standard pedestrian combat behavior tree.
///
/// The tree first requires a perceived target (populate it with
/// [`Blackboard::perceive`] or by assigning [`Blackboard::target`]). It then
/// selects between fleeing (high threat), combat (moderate threat) and
/// alerting (target in sight but not yet dangerous).
pub fn build_ped_behavior() -> Sequence {
    Sequence::new(vec![
        // Perceive: only act when a target has been acquired.
        Box::new(Condition(Box::new(|bb: &Blackboard| bb.target.is_some()))),
        // React to the threat level.
        Box::new(Selector::new(vec![
            // High threat: flee.
            Box::new(Sequence::new(vec![
                Box::new(Condition(Box::new(|bb: &Blackboard| {
                    bb.threat_level >= THREAT_FLEE_THRESHOLD
                }))),
                Box::new(Action(Box::new(|bb: &mut Blackboard| {
                    bb.state = AiState::Flee;
                    Status::Success
                }))),
            ])),
            // Moderate threat: fight.
            Box::new(Sequence::new(vec![
                Box::new(Condition(Box::new(|bb: &Blackboard| {
                    bb.threat_level >= THREAT_COMBAT_THRESHOLD
                }))),
                Box::new(Action(Box::new(|bb: &mut Blackboard| {
                    bb.state = AiState::Combat;
                    Status::Success
                }))),
            ])),
            // Target seen but not threatening yet: alert.
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                bb.state = AiState::Alert;
                Status::Success
            }))),
        ])),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blackboard(delta_time: f32) -> Blackboard {
        Blackboard {
            delta_time,
            ..Blackboard::default()
        }
    }

    #[test]
    fn sequence_fails_fast() {
        let mut sequence = Sequence::new(vec![
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                bb.set_flag("first", 1.0);
                Status::Failure
            }))),
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                bb.set_flag("second", 1.0);
                Status::Success
            }))),
        ]);

        let mut bb = Blackboard::default();
        assert_eq!(sequence.tick(&mut bb), Status::Failure);
        assert_eq!(bb.get_flag("first"), Some(1.0));
        assert_eq!(bb.get_flag("second"), None);
    }

    #[test]
    fn sequence_keeps_running_state() {
        let mut sequence = Sequence::new(vec![
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                let ticks = bb.get_flag_or("first_ticks", 0.0) + 1.0;
                bb.set_flag("first_ticks", ticks);
                if ticks >= 2.0 {
                    Status::Success
                } else {
                    Status::Running
                }
            }))),
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                bb.set_flag("second", 1.0);
                Status::Success
            }))),
        ]);

        let mut bb = Blackboard::default();
        assert_eq!(sequence.tick(&mut bb), Status::Running);
        assert_eq!(bb.get_flag("second"), None);

        // The running child is resumed; the second child only runs once the
        // first one succeeds.
        assert_eq!(sequence.tick(&mut bb), Status::Success);
        assert_eq!(bb.get_flag("first_ticks"), Some(2.0));
        assert_eq!(bb.get_flag("second"), Some(1.0));
    }

    #[test]
    fn selector_picks_first_success() {
        let mut selector = Selector::new(vec![
            Box::new(Action(Box::new(|_: &mut Blackboard| Status::Failure))),
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                bb.set_flag("picked", 2.0);
                Status::Success
            }))),
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                bb.set_flag("picked", 3.0);
                Status::Success
            }))),
        ]);

        let mut bb = Blackboard::default();
        assert_eq!(selector.tick(&mut bb), Status::Success);
        assert_eq!(bb.get_flag("picked"), Some(2.0));
    }

    #[test]
    fn selector_fails_when_all_children_fail() {
        let mut selector = Selector::new(vec![
            Box::new(Action(Box::new(|_: &mut Blackboard| Status::Failure))),
            Box::new(Action(Box::new(|_: &mut Blackboard| Status::Failure))),
        ]);
        assert_eq!(selector.tick(&mut Blackboard::default()), Status::Failure);
    }

    #[test]
    fn inverter_flips_success_and_failure() {
        let mut succeeds = Inverter(Box::new(Condition(Box::new(|_: &Blackboard| true))));
        let mut fails = Inverter(Box::new(Condition(Box::new(|_: &Blackboard| false))));
        let mut running = Inverter(Box::new(Action(Box::new(|_: &mut Blackboard| {
            Status::Running
        }))));

        let mut bb = Blackboard::default();
        assert_eq!(succeeds.tick(&mut bb), Status::Failure);
        assert_eq!(fails.tick(&mut bb), Status::Success);
        assert_eq!(running.tick(&mut bb), Status::Running);
    }

    #[test]
    fn wait_accumulates_delta_time() {
        let mut wait = Wait::new(0.25);
        let mut bb = blackboard(0.1);

        assert_eq!(wait.tick(&mut bb), Status::Running);
        assert_eq!(wait.tick(&mut bb), Status::Running);
        // 0.3 seconds accrued, past the 0.25 second threshold.
        assert_eq!(wait.tick(&mut bb), Status::Success);

        // The wait restarts so repeating parents can use it again.
        assert_eq!(wait.tick(&mut bb), Status::Running);
        wait.reset();
        assert_eq!(wait.tick(&mut bb), Status::Running);
    }

    #[test]
    fn repeat_runs_child_until_times() {
        let mut repeat = Repeat::new(
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                let runs = bb.get_flag_or("runs", 0.0) + 1.0;
                bb.set_flag("runs", runs);
                Status::Success
            }))),
            3,
        );

        let mut bb = Blackboard::default();
        assert_eq!(repeat.tick(&mut bb), Status::Running);
        assert_eq!(repeat.tick(&mut bb), Status::Running);
        assert_eq!(repeat.tick(&mut bb), Status::Success);
        assert_eq!(bb.get_flag("runs"), Some(3.0));
    }

    #[test]
    fn repeat_propagates_failure() {
        let mut repeat = Repeat::new(
            Box::new(Action(Box::new(|_: &mut Blackboard| Status::Failure))),
            3,
        );
        assert_eq!(repeat.tick(&mut Blackboard::default()), Status::Failure);
    }

    #[test]
    fn perception_inside_cone_and_range() {
        let observer = Vec3::ZERO;
        let forward = Vec3::FORWARD;

        assert!(perceives(
            observer,
            forward,
            90.0,
            10.0,
            Vec3::new(0.0, 0.0, 5.0)
        ));
        // Exactly at the maximum range still counts.
        assert!(perceives(
            observer,
            forward,
            90.0,
            10.0,
            Vec3::new(0.0, 0.0, 10.0)
        ));
        // A 360 degree FOV sees behind the observer.
        assert!(perceives(
            observer,
            forward,
            360.0,
            10.0,
            Vec3::new(0.0, 0.0, -5.0)
        ));
    }

    #[test]
    fn perception_outside_cone_or_range() {
        let observer = Vec3::ZERO;
        let forward = Vec3::FORWARD;

        // 90 degrees to the side is outside a 90 degree cone (45 half-angle).
        assert!(!perceives(
            observer,
            forward,
            90.0,
            10.0,
            Vec3::new(5.0, 0.0, 0.0)
        ));
        // Beyond the maximum distance.
        assert!(!perceives(
            observer,
            forward,
            90.0,
            10.0,
            Vec3::new(0.0, 0.0, 20.0)
        ));
        // Behind the observer.
        assert!(!perceives(
            observer,
            forward,
            90.0,
            10.0,
            Vec3::new(0.0, 0.0, -5.0)
        ));
    }

    #[test]
    fn perception_range_does_not_overflow_for_large_coordinates() {
        // Squared distance overflows to infinity here; the range check must
        // still reject a target that is farther than max_distance.
        assert!(!perceives(
            Vec3::ZERO,
            Vec3::FORWARD,
            360.0,
            1.0e30,
            Vec3::new(0.0, 0.0, 1.0e35),
        ));
        // ...and still accept one that is inside it.
        assert!(perceives(
            Vec3::ZERO,
            Vec3::FORWARD,
            360.0,
            1.0e30,
            Vec3::new(0.0, 0.0, 1.0e25),
        ));
    }

    #[test]
    fn blackboard_flags_and_state_transitions() {
        let mut bb = Blackboard::new();
        assert_eq!(bb.state, AiState::Idle);
        assert_eq!(bb.get_flag("morale"), None);
        assert_eq!(bb.get_flag_or("morale", 1.0), 1.0);

        bb.set_flag("morale", 0.5);
        assert_eq!(bb.get_flag("morale"), Some(0.5));

        bb.state = AiState::Alert;
        assert_eq!(bb.state, AiState::Alert);
        bb.state = AiState::Combat;
        assert_eq!(bb.state, AiState::Combat);
        bb.state = AiState::Flee;
        assert_eq!(bb.state, AiState::Flee);

        assert_eq!(bb.remove_flag("morale"), Some(0.5));
        assert_eq!(bb.get_flag("morale"), None);
    }

    #[test]
    fn blackboard_perceive_sets_target_inside_cone() {
        let mut bb = Blackboard::default();
        let target = Vec3::new(0.0, 0.0, 5.0);
        assert!(bb.perceive(Vec3::ZERO, Vec3::FORWARD, 90.0, 10.0, target));
        assert_eq!(bb.target, Some(target));

        assert!(!bb.perceive(
            Vec3::ZERO,
            Vec3::FORWARD,
            90.0,
            10.0,
            Vec3::new(0.0, 0.0, -5.0)
        ));
        // The last known position is retained.
        assert_eq!(bb.target, Some(target));
    }

    #[test]
    fn ped_behavior_requires_target() {
        let mut behavior = build_ped_behavior();
        let mut bb = Blackboard {
            threat_level: 0.9,
            ..Blackboard::default()
        };

        assert_eq!(behavior.tick(&mut bb), Status::Failure);
        assert_eq!(bb.state, AiState::Idle);
    }

    #[test]
    fn ped_behavior_transitions_with_threat() {
        let mut behavior = build_ped_behavior();
        let mut bb = Blackboard {
            target: Some(Vec3::new(0.0, 0.0, 5.0)),
            threat_level: 0.0,
            ..Blackboard::default()
        };

        assert_eq!(behavior.tick(&mut bb), Status::Success);
        assert_eq!(bb.state, AiState::Alert);

        bb.threat_level = 0.5;
        assert_eq!(behavior.tick(&mut bb), Status::Success);
        assert_eq!(bb.state, AiState::Combat);

        bb.threat_level = 0.9;
        assert_eq!(behavior.tick(&mut bb), Status::Success);
        assert_eq!(bb.state, AiState::Flee);
    }

    #[test]
    fn empty_composites_return_their_identity_status() {
        let mut bb = Blackboard::default();
        assert_eq!(Sequence::new(Vec::new()).tick(&mut bb), Status::Success);
        assert_eq!(Selector::new(Vec::new()).tick(&mut bb), Status::Failure);

        // Zero repetitions succeed without ever running the child.
        let mut never = Repeat::new(
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                bb.set_flag("ran", 1.0);
                Status::Success
            }))),
            0,
        );
        assert_eq!(never.tick(&mut bb), Status::Success);
        assert_eq!(bb.get_flag("ran"), None);
    }

    /// A true cycle cannot be built from the shipped nodes: children are owned
    /// through `Box<dyn Behavior>`, so every edge points down a finite tree.
    /// The only safe-Rust way to forge one is interior mutability, and there
    /// the re-entrant borrow is refused instead of recursing without bound.
    #[test]
    #[should_panic]
    fn a_forged_shared_ownership_cycle_is_rejected() {
        use std::cell::RefCell;
        use std::rc::Rc;

        type Slot = Rc<RefCell<Option<Box<dyn Behavior>>>>;

        struct Reenter(Slot);
        impl Behavior for Reenter {
            fn tick(&mut self, bb: &mut Blackboard) -> Status {
                match &mut *self.0.borrow_mut() {
                    Some(child) => child.tick(bb),
                    None => Status::Failure,
                }
            }
        }

        let slot: Slot = Rc::new(RefCell::new(None));
        // slot -> Reenter -> slot: a cycle the ownership API cannot express.
        *slot.borrow_mut() = Some(Box::new(Reenter(Rc::clone(&slot))));
        let mut root = Reenter(Rc::clone(&slot));
        let _ = root.tick(&mut Blackboard::default());
    }

    #[test]
    fn selector_keeps_running_state_across_ticks() {
        let mut selector = Selector::new(vec![
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                let ticks = bb.get_flag_or("first_ticks", 0.0) + 1.0;
                bb.set_flag("first_ticks", ticks);
                Status::Failure
            }))),
            Box::new(Action(Box::new(|bb: &mut Blackboard| {
                let ticks = bb.get_flag_or("second_ticks", 0.0) + 1.0;
                bb.set_flag("second_ticks", ticks);
                if ticks >= 2.0 {
                    Status::Success
                } else {
                    Status::Running
                }
            }))),
        ]);

        let mut bb = Blackboard::default();
        assert_eq!(selector.tick(&mut bb), Status::Running);
        assert_eq!(bb.get_flag("first_ticks"), Some(1.0));
        assert_eq!(bb.get_flag("second_ticks"), Some(1.0));

        // The running child is resumed: the failed first child is not re-run.
        assert_eq!(selector.tick(&mut bb), Status::Success);
        assert_eq!(bb.get_flag("first_ticks"), Some(1.0));
        assert_eq!(bb.get_flag("second_ticks"), Some(2.0));
    }

    /// `children` is public, so an embedder can remove nodes while the
    /// internal cursor points at them. The cursor must never slice out of
    /// bounds, and the composite must stay usable afterwards.
    #[test]
    fn a_running_composite_survives_its_children_being_truncated() {
        let mut bb = Blackboard::default();

        let mut sequence = Sequence::new(vec![
            Box::new(Action(Box::new(|_: &mut Blackboard| Status::Running))),
            Box::new(Action(Box::new(|_: &mut Blackboard| Status::Success))),
        ]);
        assert_eq!(sequence.tick(&mut bb), Status::Running);
        sequence.children.clear();
        assert_eq!(sequence.tick(&mut bb), Status::Success);
        sequence.children.push(Box::new(Action(Box::new(
            |_: &mut Blackboard| Status::Success,
        ))));
        assert_eq!(sequence.tick(&mut bb), Status::Success);

        let mut selector = Selector::new(vec![Box::new(Action(Box::new(
            |_: &mut Blackboard| Status::Running,
        )))]);
        assert_eq!(selector.tick(&mut bb), Status::Running);
        selector.children.clear();
        assert_eq!(selector.tick(&mut bb), Status::Failure);
    }

    #[test]
    fn child_order_is_deterministic_across_runs() {
        fn ordered_sequence() -> Sequence {
            let mut children: Vec<Box<dyn Behavior>> = Vec::new();
            for id in 1..=3 {
                children.push(Box::new(Action(Box::new(move |bb: &mut Blackboard| {
                    bb.set_flag("order", bb.get_flag_or("order", 0.0) * 10.0 + id as f32);
                    Status::Success
                }))));
            }
            Sequence::new(children)
        }

        let mut sequence = ordered_sequence();
        let mut bb = Blackboard::default();
        for _ in 0..2 {
            bb.set_flag("order", 0.0);
            assert_eq!(sequence.tick(&mut bb), Status::Success);
            assert_eq!(bb.get_flag("order"), Some(123.0));
        }
    }

    /// The tree is recursive by ownership; a deep chain must still tick to the
    /// leaf's result without corrupting the cursor state on the way back up.
    #[test]
    fn deep_nesting_keeps_the_leaf_result() {
        let mut node: Box<dyn Behavior> = Box::new(Action(Box::new(|_: &mut Blackboard| {
            Status::Success
        })));
        for _ in 0..1024 {
            node = Box::new(Sequence::new(vec![node]));
        }
        assert_eq!(node.tick(&mut Blackboard::default()), Status::Success);
    }

    #[test]
    fn non_finite_perception_inputs_are_never_visible() {
        // A NaN or infinite target is not a position, even with unlimited
        // field of view and range.
        assert!(!perceives(
            Vec3::ZERO,
            Vec3::FORWARD,
            360.0,
            f32::INFINITY,
            Vec3::new(f32::NAN, 0.0, 0.0),
        ));
        assert!(!perceives(
            Vec3::ZERO,
            Vec3::FORWARD,
            360.0,
            f32::INFINITY,
            Vec3::new(f32::INFINITY, 0.0, 0.0),
        ));
        // A non-finite observer has no meaningful cone either.
        assert!(!perceives(
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::FORWARD,
            360.0,
            10.0,
            Vec3::new(0.0, 0.0, 5.0),
        ));
        // A non-finite forward vector must not act as a wildcard: it is not a
        // direction.
        assert!(!perceives(
            Vec3::ZERO,
            Vec3::new(f32::INFINITY, 0.0, 0.0),
            90.0,
            10.0,
            Vec3::new(5.0, 0.0, 0.0),
        ));
        // Finite endpoints whose difference overflows have no trustworthy
        // direction either.
        assert!(!perceives(
            Vec3::new(-f32::MAX, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            90.0,
            f32::INFINITY,
            Vec3::new(f32::MAX, 0.0, 0.0),
        ));
    }

    #[test]
    fn non_finite_threat_level_falls_back_to_alert() {
        let mut behavior = build_ped_behavior();
        let mut bb = Blackboard {
            target: Some(Vec3::ZERO),
            threat_level: f32::NAN,
            ..Blackboard::default()
        };
        assert_eq!(behavior.tick(&mut bb), Status::Success);
        assert_eq!(bb.state, AiState::Alert);
    }

    /// `seconds` and `elapsed` are public, so a struct literal can inject NaN.
    /// `elapsed >= NaN` is false forever, which would silently freeze the
    /// behavior tree on that branch for the rest of the level.
    #[test]
    fn a_wait_with_non_finite_state_still_completes() {
        let mut nan_everything = Wait {
            seconds: f32::NAN,
            elapsed: f32::NAN,
        };
        assert_eq!(nan_everything.tick(&mut blackboard(0.1)), Status::Success);

        let mut nan_elapsed = Wait {
            seconds: 1.0,
            elapsed: f32::NAN,
        };
        assert_eq!(nan_elapsed.tick(&mut blackboard(0.1)), Status::Running);
        assert_eq!(nan_elapsed.tick(&mut blackboard(1.0)), Status::Success);
    }

    #[test]
    fn a_nan_delta_time_does_not_stall_a_wait_forever() {
        let mut wait = Wait::new(0.25);
        assert_eq!(wait.tick(&mut blackboard(f32::NAN)), Status::Running);
        // The NaN step contributed nothing; the next finite step still counts.
        assert_eq!(wait.tick(&mut blackboard(0.3)), Status::Success);
    }
}
