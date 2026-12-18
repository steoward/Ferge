//! Layered animation state machines.
//!
//! A state machine is a graph of named states, each playing one clip, joined
//! by conditional transitions. Every update advances the active state's
//! clock, fires due events, selects at most one transition, and samples the
//! result into a [`Pose`].
//!
//! Selection is deterministic: among transitions whose source matches the
//! active state and whose conditions all pass, the highest priority wins;
//! ties go to the earliest declaration. Specificity is not considered: an
//! `any` transition and a state-specific one at the same priority are ordered
//! purely by declaration. A transition starts a cross-fade of its `duration`
//! from the pose at the moment of the switch.
//!
//! # Interruption and re-entry semantics
//!
//! - A transition may fire while a cross-fade is running. The current blended
//!   pose is snapshotted as the source of the new fade, so the output is
//!   continuous; the previous fade is discarded.
//! - A transition back into the active state is a re-entry: the state's clock
//!   resets to zero, its events become eligible again, and (with a non-zero
//!   duration) it cross-fades from the pose captured on entry. Wildcard
//!   [`Transition::any`] transitions never re-enter the active state; an
//!   explicit `Transition::new(i, i)` is the opt-in form.
//! - Events are tested against the state that was active during the update,
//!   before any transition. A state entered by a transition starts firing its
//!   events on the next update.
//! - Each event fires at most once per state entry, even if the state loops.
//!   Events crossed by one update are returned in the order the playback path
//!   crosses them (declaration order for equal crossings).
//! - At most one transition is selected per update and the update's `dt` is
//!   consumed by the state active at the start, so a state entered mid-update
//!   is first advanced on the next update. A zero (or sanitised) `dt` still
//!   collects entry events and evaluates transitions.
//!
//! Layers stack in declaration order. Layer 0 is the base; every layer,
//! including the base, is composited through its [`BlendMask`] over the pose
//! accumulated so far (the identity pose for the base). A layer only writes
//! bones it actually authored, so an all-ones mask cannot erase bones from
//! lower layers that the layer's clip does not touch.

use std::sync::Arc;

use crate::blend::{cross_fade, BlendMask, Pose};
use crate::clip::{map_playback_time_f64, AnimationClip, WrapMode};

/// A global set of named animation parameters shared by every layer.
///
/// Flags are just parameters whose value is `0.0` or `1.0`; a missing
/// parameter reads as `0.0`, so unset flags are off and unset numeric
/// parameters compare against zero. NaN is stored as `0.0` (the same policy
/// [`Condition`] applies to its thresholds), so a bad value can neither turn a
/// flag on nor stall every numeric comparison. Infinities are kept.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParameterSet {
    values: Vec<(String, f32)>,
}

impl ParameterSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a set from `(name, value)` pairs. Later pairs win.
    pub fn from_pairs<I, K>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, f32)>,
        K: Into<String>,
    {
        let mut set = Self::new();
        for (name, value) in pairs {
            set.set(name, value);
        }
        set
    }

    /// Sets a parameter, replacing any previous value. NaN is stored as
    /// `0.0`.
    pub fn set(&mut self, name: impl Into<String>, value: f32) {
        let name = name.into();
        let value = sanitize_parameter(value);
        if let Some(entry) = self.values.iter_mut().find(|(n, _)| *n == name) {
            entry.1 = value;
        } else {
            self.values.push((name, value));
        }
    }

    /// Sets a flag to `1.0` (on) or `0.0` (off).
    pub fn set_flag(&mut self, name: impl Into<String>, on: bool) {
        self.set(name, if on { 1.0 } else { 0.0 });
    }

    /// A parameter's value, or `0.0` when it is missing.
    pub fn get(&self, name: &str) -> f32 {
        self.values
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0.0, |(_, value)| *value)
    }

    /// Whether a flag is on (non-zero). Missing flags are off.
    pub fn flag(&self, name: &str) -> bool {
        self.get(name) != 0.0
    }

    pub fn contains(&self, name: &str) -> bool {
        self.values.iter().any(|(n, _)| n == name)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// One condition guarding a [`Transition`]; every condition on a transition
/// must pass for it to be considered.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// Parameter is strictly greater than the threshold.
    Greater { parameter: String, threshold: f32 },
    /// Parameter is strictly less than the threshold.
    Less { parameter: String, threshold: f32 },
    /// Parameter is non-zero (a flag is on).
    Flag { parameter: String },
    /// Parameter is zero (a flag is off).
    NotFlag { parameter: String },
}

impl Condition {
    pub fn greater(parameter: impl Into<String>, threshold: f32) -> Self {
        Self::Greater {
            parameter: parameter.into(),
            threshold,
        }
    }

    pub fn less(parameter: impl Into<String>, threshold: f32) -> Self {
        Self::Less {
            parameter: parameter.into(),
            threshold,
        }
    }

    pub fn flag(parameter: impl Into<String>) -> Self {
        Self::Flag {
            parameter: parameter.into(),
        }
    }

    pub fn not_flag(parameter: impl Into<String>) -> Self {
        Self::NotFlag {
            parameter: parameter.into(),
        }
    }

    /// Evaluates against a parameter set; missing parameters read as zero.
    ///
    /// A NaN threshold is treated as `0.0`, matching how NaN parameter values
    /// are stored, so NaN never makes a comparison silently unsatisfiable.
    pub fn evaluate(&self, params: &ParameterSet) -> bool {
        match self {
            Condition::Greater {
                parameter,
                threshold,
            } => params.get(parameter) > sanitize_parameter(*threshold),
            Condition::Less {
                parameter,
                threshold,
            } => params.get(parameter) < sanitize_parameter(*threshold),
            Condition::Flag { parameter } => params.flag(parameter),
            Condition::NotFlag { parameter } => !params.flag(parameter),
        }
    }
}

/// An event keyed to a normalized time inside a state.
#[derive(Debug, Clone, PartialEq)]
pub struct StateEventDef {
    pub name: String,
    /// Normalized time in the state's playback, where `0.0` is entry and
    /// `1.0` is one full clip duration. Always in `0..=1`: finite values are
    /// clamped, NaN becomes `0.0` (entry), and infinities clamp to the ends.
    pub normalized_time: f32,
}

impl StateEventDef {
    pub fn new(name: impl Into<String>, normalized_time: f32) -> Self {
        Self {
            name: name.into(),
            normalized_time: sanitize_event_time(normalized_time),
        }
    }
}

/// A named state: one clip plus looping, speed and event overrides.
#[derive(Debug, Clone)]
pub struct AnimState {
    pub name: String,
    /// Index into the machine's clip slice.
    pub clip: usize,
    /// Per-state wrap override; `None` uses the clip's own wrap mode.
    pub wrap_mode: Option<WrapMode>,
    /// Playback speed multiplier (composes with the clip's speed).
    pub speed: f32,
    /// Events fired at normalized times, once per state entry.
    pub events: Vec<StateEventDef>,
}

impl AnimState {
    pub fn new(name: impl Into<String>, clip: usize) -> Self {
        Self {
            name: name.into(),
            clip,
            wrap_mode: None,
            speed: 1.0,
            events: Vec::new(),
        }
    }

    pub fn with_wrap_mode(mut self, mode: WrapMode) -> Self {
        self.wrap_mode = Some(mode);
        self
    }

    pub fn with_speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }

    pub fn with_event(mut self, name: impl Into<String>, normalized_time: f32) -> Self {
        self.events
            .push(StateEventDef::new(name, normalized_time));
        self
    }
}

/// A directed transition between states.
///
/// `from: None` matches any active state, except that a wildcard transition
/// whose target is already active is skipped: holding a global interrupt
/// condition cannot restart the state every update. Use an explicit
/// `Transition::new(i, i)` to opt into self re-entry. Conditions are ANDed;
/// priority is compared first and declaration order breaks ties.
#[derive(Debug, Clone)]
pub struct Transition {
    pub from: Option<usize>,
    pub to: usize,
    /// Cross-fade length in seconds. Zero (or a non-finite value) is a cut.
    pub duration: f32,
    /// Higher wins. Ties go to the earlier-declared transition.
    pub priority: i32,
    pub conditions: Vec<Condition>,
}

impl Transition {
    /// A transition that only fires from `from`.
    pub fn new(from: usize, to: usize) -> Self {
        Self {
            from: Some(from),
            to,
            duration: 0.0,
            priority: 0,
            conditions: Vec::new(),
        }
    }

    /// A transition that fires from any state.
    ///
    /// It never re-enters the state that is already active (the target is
    /// skipped instead), so a persistent condition cannot livelock the
    /// machine. Use [`Transition::new`] with equal indices to force re-entry.
    pub fn any(to: usize) -> Self {
        Self {
            from: None,
            to,
            duration: 0.0,
            priority: 0,
            conditions: Vec::new(),
        }
    }

    pub fn with_duration(mut self, duration: f32) -> Self {
        self.duration = duration;
        self
    }

    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_condition(mut self, condition: Condition) -> Self {
        self.conditions.push(condition);
        self
    }
}

/// An event emitted by a state machine update.
#[derive(Debug, Clone, PartialEq)]
pub struct StateEvent {
    pub state: String,
    pub event: String,
    /// The event's normalized time (already clamped to `0..=1`), not the
    /// (possibly overshot) progress at which it fired.
    pub normalized_time: f32,
}

/// The output of one [`StateMachine::update`].
#[derive(Debug, Clone)]
pub struct StateMachineUpdate {
    pub pose: Pose,
    /// Bones this update actually authored, including both sides of a
    /// running cross-fade. Layers use this to avoid writing bones their clip
    /// does not touch.
    pub authored_bones: Vec<bool>,
    pub events: Vec<StateEvent>,
}

/// A running cross-fade from a captured pose into the active state.
#[derive(Debug, Clone)]
struct Fade {
    from_pose: Pose,
    /// Bones authored by the captured pose.
    from_authored: Vec<bool>,
    elapsed: f32,
    duration: f32,
}

impl Fade {
    fn progress(&self) -> f32 {
        if self.duration > 0.0 {
            (self.elapsed / self.duration).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

/// Where a machine's clip bank lives.
///
/// A borrowed bank ties the machine to its host's lifetime, which is fine for
/// a machine rebuilt per frame. A shared bank keeps the data alive itself, so
/// a host can store the machine *next to* the bank it animates instead of
/// rebuilding it every frame.
#[derive(Debug, Clone)]
enum ClipSource<'a> {
    Borrowed(&'a [AnimationClip]),
    Shared(Arc<[AnimationClip]>),
}

impl ClipSource<'_> {
    fn as_slice(&self) -> &[AnimationClip] {
        match self {
            ClipSource::Borrowed(clips) => clips,
            ClipSource::Shared(clips) => clips,
        }
    }
}

/// A state machine over a clip bank.
///
/// Clips are referenced by index so the machine itself stays cheap to copy
/// around; the host owns the actual clip data (see [`ClipSource`] for how a
/// machine can also keep a shared bank alive).
#[derive(Debug, Clone)]
pub struct StateMachine<'a> {
    clips: ClipSource<'a>,
    bone_count: usize,
    states: Vec<AnimState>,
    transitions: Vec<Transition>,
    initial: usize,
    current: Option<usize>,
    /// Seconds of playback in the current state, in clip-time (already
    /// scaled by state and clip speed). f64 so a long-running machine cannot
    /// overflow to infinity or lose small frame deltas to the ULP.
    state_time: f64,
    /// Raw normalized progress at the previous update, used to detect event
    /// crossings in either playback direction.
    previous_progress: f64,
    /// Per-event "already fired this entry" flags for the current state.
    fired: Vec<bool>,
    fade: Option<Fade>,
}

impl<'a> StateMachine<'a> {
    pub fn new(clips: &'a [AnimationClip], bone_count: usize) -> Self {
        Self {
            clips: ClipSource::Borrowed(clips),
            bone_count,
            states: Vec::new(),
            transitions: Vec::new(),
            initial: 0,
            current: None,
            state_time: 0.0,
            previous_progress: 0.0,
            fired: Vec::new(),
            fade: None,
        }
    }

    /// Builds a machine over a shared clip bank that it keeps alive itself.
    ///
    /// Unlike [`new`](Self::new), the machine owns a handle to the clips, so a
    /// host can store it alongside its own handle to the same data without a
    /// self-referential borrow. The bank is shared, not copied: every machine
    /// holding the handle samples the same clip data.
    pub fn from_shared(clips: Arc<[AnimationClip]>, bone_count: usize) -> Self {
        Self {
            clips: ClipSource::Shared(clips),
            bone_count,
            states: Vec::new(),
            transitions: Vec::new(),
            initial: 0,
            current: None,
            state_time: 0.0,
            previous_progress: 0.0,
            fired: Vec::new(),
            fade: None,
        }
    }

    /// Sets the state entered on the first update (default 0).
    ///
    /// An out-of-range index is not clamped to the last state: the first
    /// update falls back to state 0, matching [`enter`](Self::enter), which
    /// ignores invalid indices.
    pub fn with_initial_state(mut self, state: usize) -> Self {
        self.initial = state;
        self
    }

    /// Adds a state and returns its index.
    pub fn add_state(&mut self, state: AnimState) -> usize {
        self.states.push(state);
        self.states.len() - 1
    }

    /// Adds a transition and returns its declaration index.
    pub fn add_transition(&mut self, transition: Transition) -> usize {
        self.transitions.push(transition);
        self.transitions.len() - 1
    }

    pub fn bone_count(&self) -> usize {
        self.bone_count
    }

    pub fn state_count(&self) -> usize {
        self.states.len()
    }

    pub fn transition_count(&self) -> usize {
        self.transitions.len()
    }

    pub fn state(&self, index: usize) -> Option<&AnimState> {
        self.states.get(index)
    }

    pub fn current_state(&self) -> Option<usize> {
        self.current
    }

    pub fn current_state_name(&self) -> Option<&str> {
        self.current
            .and_then(|index| self.states.get(index))
            .map(|state| state.name.as_str())
    }

    /// Seconds of playback in the current state, including speed scaling.
    ///
    /// The clock is accumulated in f64; this accessor narrows it for callers.
    pub fn state_time(&self) -> f32 {
        self.state_time as f32
    }

    pub fn is_fading(&self) -> bool {
        self.fade.is_some()
    }

    /// Progress of the running cross-fade in `0..=1` (`1.0` when idle).
    pub fn fade_progress(&self) -> f32 {
        self.fade.as_ref().map_or(1.0, Fade::progress)
    }

    /// Immediately switches to `state`, resetting its clock and events.
    ///
    /// This is a hard cut, not a transition: no cross-fade is started. An
    /// out-of-range index is ignored.
    pub fn enter(&mut self, state: usize) {
        if state >= self.states.len() {
            return;
        }
        self.current = Some(state);
        self.state_time = 0.0;
        self.previous_progress = 0.0;
        self.fired = vec![false; self.states[state].events.len()];
        self.fade = None;
    }

    /// Re-enters `state` and advances it by `elapsed` seconds in one call.
    ///
    /// Equivalent to [`enter`](Self::enter) followed by
    /// [`update`](Self::update), but named for hosts that persist a machine and
    /// replay a layer from a saved playback position instead of rebuilding the
    /// machine every frame. All other machine state (states, transitions, clip
    /// bank) is kept.
    pub fn replay(
        &mut self,
        state: usize,
        elapsed: f32,
        params: &ParameterSet,
    ) -> StateMachineUpdate {
        self.enter(state);
        self.update(elapsed, params)
    }

    /// Advances the machine by `dt` seconds and returns the blended pose plus
    /// any events that fired.
    ///
    /// Non-finite or negative `dt` is treated as zero; a zero `dt` still
    /// collects entry events and evaluates transitions (it is not "paused").
    /// Speeds that are non-finite are treated as zero. Negative speeds play
    /// backwards: events fire when the playback path crosses their normalized
    /// time in either direction, still at most once per entry.
    ///
    /// Events crossed in the same update are returned in traversal order
    /// (declaration order for equal crossings), not declaration order.
    pub fn update(&mut self, dt: f32, params: &ParameterSet) -> StateMachineUpdate {
        let dt = sanitize_dt(dt);
        if self.states.is_empty() {
            return StateMachineUpdate {
                pose: Pose::identity(self.bone_count),
                authored_bones: vec![false; self.bone_count],
                events: Vec::new(),
            };
        }
        if self.current.is_none() {
            let initial = if self.initial < self.states.len() {
                self.initial
            } else {
                0
            };
            self.enter(initial);
        }
        let current = match self.current {
            Some(index) => index,
            None => {
                return StateMachineUpdate {
                    pose: Pose::identity(self.bone_count),
                    authored_bones: vec![false; self.bone_count],
                    events: Vec::new(),
                }
            }
        };

        self.advance(dt, current);
        let events = self.collect_events(current);
        let (active, active_authored) = self.sample_state(current, self.state_time);
        let (blended, blended_authored) =
            self.blend_with_fade(&active, &active_authored, dt);

        if let Some(index) = self.select_transition(current, params) {
            let target = self.transitions[index].to;
            let duration = sanitize_duration(self.transitions[index].duration);
            self.current = Some(target);
            self.state_time = 0.0;
            self.previous_progress = 0.0;
            self.fired = vec![false; self.states[target].events.len()];
            if duration > 0.0 {
                self.fade = Some(Fade {
                    from_pose: blended.clone(),
                    from_authored: blended_authored.clone(),
                    elapsed: 0.0,
                    duration,
                });
                // The fade starts at progress zero, so this update still
                // shows the captured pose: no pop on the switch.
                return StateMachineUpdate {
                    pose: blended,
                    authored_bones: blended_authored,
                    events,
                };
            }
            self.fade = None;
            let (pose, authored_bones) = self.sample_state(target, 0.0);
            return StateMachineUpdate {
                pose,
                authored_bones,
                events,
            };
        }

        StateMachineUpdate {
            pose: blended,
            authored_bones: blended_authored,
            events,
        }
    }

    fn advance(&mut self, dt: f32, state_index: usize) {
        let state_speed = sanitize_speed(self.states[state_index].speed) as f64;
        let clip_speed = self
            .clips
            .as_slice()
            .get(self.states[state_index].clip)
            .map_or(1.0, |clip| sanitize_speed(clip.speed) as f64);
        let delta = dt as f64 * state_speed * clip_speed;
        // Cap one update's advance: an absurd dt * speed product must not
        // overflow the clock or push it so high that later frame deltas fall
        // below the f64 ULP.
        let delta = if delta.is_nan() {
            0.0
        } else {
            delta.clamp(-MAX_ADVANCE_SECONDS, MAX_ADVANCE_SECONDS)
        };
        self.state_time += delta;
    }

    fn collect_events(&mut self, state_index: usize) -> Vec<StateEvent> {
        let clip = self.clips.as_slice().get(self.states[state_index].clip);
        let duration = clip.map_or(0.0, |clip| clip.duration as f64);
        let wrap_mode = clip.map_or(WrapMode::Once, |clip| {
            self.states[state_index].wrap_mode.unwrap_or(clip.wrap_mode)
        });
        let has_timeline = duration.is_finite() && duration > 0.0;
        let now = if has_timeline {
            self.state_time / duration
        } else {
            0.0
        };
        let previous = self.previous_progress;
        self.previous_progress = now;

        let event_count = self.states[state_index].events.len();
        let mut crossed: Vec<(f64, StateEvent)> = Vec::new();
        for index in 0..event_count {
            if self.fired.get(index).copied().unwrap_or(false) {
                continue;
            }
            let (event_time, event_name) = {
                let def = &self.states[state_index].events[index];
                (
                    sanitize_event_time(def.normalized_time),
                    def.name.as_str(),
                )
            };
            // A missing or zero-duration clip has no timeline: only events at
            // entry (normalized time 0) fire, once per entry.
            let crossing = if has_timeline {
                first_crossing(previous, now, event_time as f64, wrap_mode)
            } else if event_time <= 0.0 {
                Some(previous)
            } else {
                None
            };
            if let Some(crossing) = crossing {
                crossed.push((
                    crossing,
                    StateEvent {
                        state: self.states[state_index].name.clone(),
                        event: event_name.to_owned(),
                        normalized_time: event_time,
                    },
                ));
                if let Some(fired) = self.fired.get_mut(index) {
                    *fired = true;
                }
            }
        }

        // Traversal order: whichever crossing is closest to where this update
        // started comes first. Stable sort keeps declaration order for ties.
        crossed.sort_by(|a, b| {
            (a.0 - previous)
                .abs()
                .total_cmp(&(b.0 - previous).abs())
        });
        crossed.into_iter().map(|(_, event)| event).collect()
    }

    fn sample_state(&self, state_index: usize, time: f64) -> (Pose, Vec<bool>) {
        let mut authored = vec![false; self.bone_count];
        let Some(state) = self.states.get(state_index) else {
            return (Pose::identity(self.bone_count), authored);
        };
        let Some(clip) = self.clips.as_slice().get(state.clip) else {
            return (Pose::identity(self.bone_count), authored);
        };
        let wrap_mode = state.wrap_mode.unwrap_or(clip.wrap_mode);
        // Speed is already folded into `state_time`, so map with speed 1.
        let mapped = map_playback_time_f64(clip.duration as f64, 1.0, wrap_mode, time) as f32;

        let mut pose = Pose::identity(self.bone_count);
        for channel in &clip.channels {
            if channel.bone < self.bone_count {
                pose.locals[channel.bone] = channel.track.sample(mapped);
                authored[channel.bone] = true;
            }
        }
        for track in &clip.morph_channels {
            pose.morphs.set(&track.target, track.sample(mapped));
        }
        (pose, authored)
    }

    fn blend_with_fade(
        &mut self,
        active: &Pose,
        active_authored: &[bool],
        dt: f32,
    ) -> (Pose, Vec<bool>) {
        let Some(fade) = self.fade.as_mut() else {
            return (active.clone(), active_authored.to_vec());
        };
        fade.elapsed += dt;
        let progress = fade.progress();
        if progress >= 1.0 {
            self.fade = None;
            return (active.clone(), active_authored.to_vec());
        }

        let pose = cross_fade(&fade.from_pose, active, progress);
        // Union of both sides: a bone only the outgoing state authored is
        // still being faded out and must be written while progress < 1.
        let mut authored = fade.from_authored.clone();
        if authored.len() < active_authored.len() {
            authored.resize(active_authored.len(), false);
        }
        for (index, value) in authored.iter_mut().enumerate() {
            *value = *value || active_authored.get(index).copied().unwrap_or(false);
        }
        (pose, authored)
    }

    fn select_transition(&self, current: usize, params: &ParameterSet) -> Option<usize> {
        let mut best: Option<(i32, usize)> = None;
        for (index, transition) in self.transitions.iter().enumerate() {
            if transition.to >= self.states.len() {
                continue;
            }
            // A wildcard interrupt that targets the active state is a no-op;
            // otherwise a persistent condition would restart it every update.
            if transition.from.is_none() && transition.to == current {
                continue;
            }
            if transition.from.is_some_and(|from| from != current) {
                continue;
            }
            if !transition
                .conditions
                .iter()
                .all(|condition| condition.evaluate(params))
            {
                continue;
            }
            match best {
                // `>=` keeps the earlier declaration on a tie.
                Some((priority, _)) if priority >= transition.priority => {}
                _ => best = Some((transition.priority, index)),
            }
        }
        best.map(|(_, index)| index)
    }
}

/// One named layer: a machine plus the mask used when compositing it over the
/// layers below.
#[derive(Debug, Clone)]
pub struct StateLayer<'a> {
    pub name: String,
    pub machine: StateMachine<'a>,
    pub mask: BlendMask,
}

impl<'a> StateLayer<'a> {
    /// Creates a layer with an all-ones mask.
    ///
    /// All-ones is safe: a layer only writes bones its clip actually authored
    /// (plus morph targets present in its pose), so unauthored base bones are
    /// left untouched rather than replaced with identity.
    pub fn new(name: impl Into<String>, machine: StateMachine<'a>) -> Self {
        let mask = BlendMask::all(machine.bone_count());
        Self {
            name: name.into(),
            machine,
            mask,
        }
    }

    /// Overrides the layer's mask.
    ///
    /// The mask applies to every layer, including the base (layer 0), where it
    /// blends against the identity pose. Mask weight 0 keeps the pose below,
    /// weight 1 takes this layer's authored values.
    pub fn with_mask(mut self, mask: BlendMask) -> Self {
        self.mask = mask;
        self
    }
}

/// An event from a layered update, tagged with the layer that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct LayeredEvent {
    pub layer: usize,
    pub event: StateEvent,
}

/// The output of one [`LayeredStateMachine::update`].
#[derive(Debug, Clone)]
pub struct LayeredUpdate {
    pub pose: Pose,
    pub events: Vec<LayeredEvent>,
}

/// A stack of state machines, one per body region, composited with masks.
///
/// Layers are composited in declaration order over the identity pose. Each
/// layer's authored bones are blended through its mask: mask weight 0 keeps
/// the pose below, weight 1 takes the layer's value. The output always has the
/// base layer's bone count: layer bones beyond it are ignored, and bones a
/// layer does not author are left as the lower layers wrote them.
#[derive(Debug, Clone)]
pub struct LayeredStateMachine<'a> {
    layers: Vec<StateLayer<'a>>,
}

impl<'a> LayeredStateMachine<'a> {
    pub fn new(layers: Vec<StateLayer<'a>>) -> Self {
        Self { layers }
    }

    pub fn add_layer(&mut self, layer: StateLayer<'a>) -> usize {
        self.layers.push(layer);
        self.layers.len() - 1
    }

    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    pub fn layer(&self, index: usize) -> Option<&StateLayer<'a>> {
        self.layers.get(index)
    }

    pub fn layer_mut(&mut self, index: usize) -> Option<&mut StateLayer<'a>> {
        self.layers.get_mut(index)
    }

    /// Bone count of the base layer (zero when there are no layers).
    pub fn bone_count(&self) -> usize {
        self.layers
            .first()
            .map_or(0, |layer| layer.machine.bone_count())
    }

    /// Updates every layer with the same `dt` and global parameters, then
    /// composites the poses bottom-up.
    ///
    /// The result is always sized to the base layer. Events are returned
    /// layer by layer, and within a layer in traversal order.
    pub fn update(&mut self, dt: f32, params: &ParameterSet) -> LayeredUpdate {
        let mut pose = Pose::identity(self.bone_count());
        let mut events = Vec::new();

        for (index, layer) in self.layers.iter_mut().enumerate() {
            let update = layer.machine.update(dt, params);
            for event in update.events {
                events.push(LayeredEvent {
                    layer: index,
                    event,
                });
            }
            composite_layer(
                &mut pose,
                &update.pose,
                &update.authored_bones,
                &layer.mask,
            );
        }

        LayeredUpdate { pose, events }
    }
}

/// Blends one layer into the accumulated pose.
///
/// The accumulator keeps its length: layer bones past it are ignored, and
/// bones the layer did not author keep their accumulated value. Morph targets
/// follow the same rule -- the layer only writes targets present in its pose,
/// so base-only targets survive an all-ones mask.
fn composite_layer(base: &mut Pose, layer: &Pose, authored_bones: &[bool], mask: &BlendMask) {
    let count = base.locals.len().min(layer.locals.len());
    for index in 0..count {
        if !authored_bones.get(index).copied().unwrap_or(false) {
            continue;
        }
        let weight = mask.weight(index);
        if weight <= 0.0 {
            continue;
        }
        base.locals[index] = if weight >= 1.0 {
            layer.locals[index]
        } else {
            base.locals[index].lerp(&layer.locals[index], weight)
        };
    }

    for (name, value) in layer.morphs.iter() {
        let weight = mask.morph_weight(name);
        if weight <= 0.0 {
            continue;
        }
        let current = base.morphs.get(name);
        base.morphs.set(
            name,
            if weight >= 1.0 {
                value
            } else {
                current + (value - current) * weight
            },
        );
    }
}

/// Largest playback advance a single update may add to the clock, in
/// seconds. Absurd `dt * speed` products are clamped to this so the f64 clock
/// cannot overflow and later frame deltas are never swallowed by the ULP.
const MAX_ADVANCE_SECONDS: f64 = 1.0e9;

/// First raw progress position in `[previous, now]` (order-independent) at
/// which the wrapped timeline visits `event`, or `None` if it does not.
///
/// Working in normalized progress rather than a clamped `0..=1` value makes
/// backward and multi-loop playback exact: a Loop timeline visits event `e`
/// at every `e + k`, and a Ping-Pong timeline at `e + 2k` and `2 - e + 2k`.
fn first_crossing(previous: f64, now: f64, event: f64, wrap_mode: WrapMode) -> Option<f64> {
    if !previous.is_finite() || !now.is_finite() {
        return Some(previous);
    }
    let lo = previous.min(now);
    let hi = previous.max(now);
    match wrap_mode {
        WrapMode::Once => {
            // The clamped timeline only visits the event when the raw
            // interval touches it.
            (event >= lo && event <= hi).then_some(event.clamp(lo, hi))
        }
        WrapMode::Loop => nearest_in_period(previous, lo, hi, event, 1.0),
        WrapMode::PingPong => {
            let forward = nearest_in_period(previous, lo, hi, event, 2.0);
            let mirrored = nearest_in_period(previous, lo, hi, 2.0 - event, 2.0);
            match (forward, mirrored) {
                (Some(a), Some(b)) => Some(if (a - previous).abs() <= (b - previous).abs() {
                    a
                } else {
                    b
                }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        }
    }
}

/// Nearest `target + k * period` inside `[lo, hi]`, measured from `previous`.
///
/// `previous` is always one endpoint of the interval, so the nearest valid
/// residue is also the first one reached when travelling from it.
fn nearest_in_period(previous: f64, lo: f64, hi: f64, target: f64, period: f64) -> Option<f64> {
    let base = ((previous - target) / period).round();
    let mut best: Option<f64> = None;
    for offset in [-1.0, 0.0, 1.0] {
        let candidate = target + (base + offset) * period;
        if candidate < lo || candidate > hi {
            continue;
        }
        if best.is_none_or(|b| (candidate - previous).abs() < (b - previous).abs()) {
            best = Some(candidate);
        }
    }
    best
}

/// NaN collapses to zero everywhere a parameter is compared, so a bad value
/// cannot simultaneously turn a flag on and fail every numeric comparison.
fn sanitize_parameter(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value
    }
}

/// Clamps an event time to `0..=1`; NaN means "at entry" and infinities clamp
/// to the ends.
fn sanitize_event_time(time: f32) -> f32 {
    if time.is_nan() {
        0.0
    } else {
        time.clamp(0.0, 1.0)
    }
}

fn sanitize_dt(dt: f32) -> f32 {
    if dt.is_finite() && dt > 0.0 {
        dt
    } else {
        0.0
    }
}

fn sanitize_speed(speed: f32) -> f32 {
    if speed.is_finite() {
        speed
    } else {
        0.0
    }
}

fn sanitize_duration(duration: f32) -> f32 {
    if duration.is_finite() && duration > 0.0 {
        duration
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track::{Interpolation, Keyframe, MorphTrack, TransformTrack};
    use ow_math::{Transform, Vec3};

    /// One bone held at a constant position (zero-duration clip).
    fn constant_clip(name: &str, bone: usize, position: Vec3) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        clip.add_channel(
            bone,
            TransformTrack::new(Interpolation::Step)
                .with_translation_keys(vec![Keyframe::new(0.0, position)]),
        );
        clip
    }

    /// One bone ramping linearly from zero to `end` over `duration`.
    fn ramp_clip(name: &str, bone: usize, end: Vec3, duration: f32) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        clip.add_channel(
            bone,
            TransformTrack::new(Interpolation::Linear).with_translation_keys(vec![
                Keyframe::new(0.0, Vec3::ZERO),
                Keyframe::new(duration, end),
            ]),
        );
        clip
    }

    fn two_bone_clip(name: &str, first: (usize, Vec3), second: (usize, Vec3)) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        for (bone, position) in [first, second] {
            clip.add_channel(
                bone,
                TransformTrack::new(Interpolation::Step)
                    .with_translation_keys(vec![Keyframe::new(0.0, position)]),
            );
        }
        clip
    }

    fn bone_clip(name: &str, bones: &[(usize, Vec3)]) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        for (bone, position) in bones {
            clip.add_channel(
                *bone,
                TransformTrack::new(Interpolation::Step)
                    .with_translation_keys(vec![Keyframe::new(0.0, *position)]),
            );
        }
        clip
    }

    fn machine_with<'a>(
        clips: &'a [AnimationClip],
        bone_count: usize,
        states: Vec<AnimState>,
        transitions: Vec<Transition>,
    ) -> StateMachine<'a> {
        let mut machine = StateMachine::new(clips, bone_count);
        for state in states {
            machine.add_state(state);
        }
        for transition in transitions {
            machine.add_transition(transition);
        }
        machine
    }

    #[test]
    fn transition_selection_prefers_priority() {
        let clips = vec![
            constant_clip("idle", 0, Vec3::ZERO),
            constant_clip("walk", 0, Vec3::new(1.0, 0.0, 0.0)),
            constant_clip("run", 0, Vec3::new(2.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![
                AnimState::new("idle", 0),
                AnimState::new("walk", 1),
                AnimState::new("run", 2),
            ],
            vec![
                Transition::new(0, 1)
                    .with_priority(1)
                    .with_condition(Condition::flag("moving")),
                Transition::new(0, 2)
                    .with_priority(5)
                    .with_condition(Condition::flag("moving")),
                // Highest priority of all, but its condition is false.
                Transition::new(0, 0)
                    .with_priority(9)
                    .with_condition(Condition::flag("never")),
            ],
        );
        let mut params = ParameterSet::new();
        params.set_flag("moving", true);

        machine.update(0.0, &params);
        assert_eq!(machine.current_state(), Some(2), "priority 5 beats priority 1");
    }

    #[test]
    fn equal_priority_uses_declaration_order() {
        let clips = vec![
            constant_clip("idle", 0, Vec3::ZERO),
            constant_clip("first", 0, Vec3::new(1.0, 0.0, 0.0)),
            constant_clip("second", 0, Vec3::new(2.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![
                AnimState::new("idle", 0),
                AnimState::new("first", 1),
                AnimState::new("second", 2),
            ],
            vec![Transition::new(0, 1), Transition::new(0, 2)],
        );

        machine.update(0.0, &ParameterSet::new());
        assert_eq!(
            machine.current_state(),
            Some(1),
            "the earlier declaration wins a priority tie"
        );
    }

    #[test]
    fn transition_conditions_are_anded() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 0, Vec3::new(1.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("a", 0), AnimState::new("b", 1)],
            vec![Transition::new(0, 1)
                .with_condition(Condition::flag("armed"))
                .with_condition(Condition::greater("speed", 1.0))],
        );
        let mut params = ParameterSet::new();
        params.set_flag("armed", true);
        params.set("speed", 0.5);

        machine.update(0.0, &params);
        assert_eq!(machine.current_state(), Some(0), "one failing condition blocks it");

        params.set("speed", 1.5);
        machine.update(0.0, &params);
        assert_eq!(machine.current_state(), Some(1), "all conditions pass");
    }

    #[test]
    fn parameters_and_conditions() {
        let mut params = ParameterSet::new();
        assert_eq!(params.get("speed"), 0.0, "missing parameters read as zero");
        assert!(!params.flag("aiming"), "missing flags are off");
        assert!(params.is_empty());

        params.set("speed", 1.5);
        params.set_flag("aiming", true);
        assert_eq!(params.get("speed"), 1.5);
        assert!(params.flag("aiming"));
        assert_eq!(params.len(), 2);

        params.set("speed", 2.5);
        assert_eq!(params.get("speed"), 2.5, "later values replace");
        assert_eq!(params.len(), 2);

        assert!(Condition::greater("speed", 2.0).evaluate(&params));
        assert!(!Condition::greater("speed", 3.0).evaluate(&params));
        assert!(Condition::less("speed", 3.0).evaluate(&params));
        assert!(!Condition::less("speed", 2.0).evaluate(&params));
        assert!(Condition::flag("aiming").evaluate(&params));
        assert!(!Condition::not_flag("aiming").evaluate(&params));
        assert!(!Condition::flag("missing").evaluate(&params));
        assert!(Condition::not_flag("missing").evaluate(&params));
    }

    #[test]
    fn cross_fade_reaches_half_way_at_half_duration() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 0, Vec3::new(10.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("a", 0), AnimState::new("b", 1)],
            vec![Transition::new(0, 1)
                .with_duration(1.0)
                .with_condition(Condition::flag("go"))],
        );
        let mut params = ParameterSet::new();
        params.set_flag("go", true);

        let start = machine.update(0.0, &params);
        assert_eq!(
            start.pose.locals[0].position,
            Vec3::ZERO,
            "the fade starts on the source pose"
        );
        assert!(machine.is_fading());
        assert_eq!(machine.fade_progress(), 0.0);

        let mid = machine.update(0.5, &params);
        assert!(
            (mid.pose.locals[0].position.x - 5.0).abs() < 1e-5,
            "smoothstep(0.5) is exactly 0.5, got {}",
            mid.pose.locals[0].position.x
        );
        assert!((machine.fade_progress() - 0.5).abs() < 1e-5);

        let end = machine.update(0.5, &params);
        assert_eq!(end.pose.locals[0].position, Vec3::new(10.0, 0.0, 0.0));
        assert!(!machine.is_fading(), "the fade completes at its duration");
    }

    #[test]
    fn state_events_fire_once_per_entry() {
        let clips = vec![ramp_clip("walk", 0, Vec3::new(1.0, 0.0, 0.0), 2.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("walk", 0).with_event("footstep", 0.5)],
            vec![Transition::new(0, 0).with_condition(Condition::flag("restart"))],
        );
        let params = ParameterSet::new();

        let mut fired = 0;
        // Two seconds is a full loop: the event crosses 0.5 exactly once.
        for _ in 0..8 {
            fired += machine.update(0.25, &params).events.len();
        }
        assert_eq!(fired, 1, "event fires once per entry even across loops");

        // Another full loop must not repeat it for the same entry.
        for _ in 0..8 {
            fired += machine.update(0.25, &params).events.len();
        }
        assert_eq!(fired, 1);

        // Re-entry resets the entry, making the event eligible again.
        let mut restart = ParameterSet::new();
        restart.set_flag("restart", true);
        machine.update(0.0, &restart);
        assert_eq!(machine.state_time(), 0.0, "re-entry restarts the clock");
        restart.set_flag("restart", false);
        let mut refired = 0;
        for _ in 0..8 {
            refired += machine.update(0.25, &restart).events.len();
        }
        assert_eq!(refired, 1, "re-entry fires the event once more");
    }

    #[test]
    fn events_keep_declaration_order() {
        let clips = vec![ramp_clip("clip", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("s", 0)
                .with_event("first", 0.0)
                .with_event("second", 0.5)],
            vec![],
        );

        let events = machine.update(1.0, &ParameterSet::new()).events;
        assert_eq!(
            events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        assert!(events.iter().all(|event| event.state == "s"));
    }

    #[test]
    fn layer_masks_isolate_bones() {
        let clips = vec![
            constant_clip("lower", 0, Vec3::new(5.0, 0.0, 0.0)),
            two_bone_clip(
                "upper",
                (0, Vec3::new(9.0, 0.0, 0.0)),
                (1, Vec3::new(7.0, 0.0, 0.0)),
            ),
        ];
        let lower = machine_with(&clips, 2, vec![AnimState::new("lower", 0)], vec![]);
        let upper = machine_with(&clips, 2, vec![AnimState::new("upper", 1)], vec![]);

        let mut mask = BlendMask::filled(2, 0.0);
        mask.set_weight(1, 1.0);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("lower", lower),
            StateLayer::new("upper", upper).with_mask(mask),
        ]);

        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(
            out.pose.locals[0].position,
            Vec3::new(5.0, 0.0, 0.0),
            "bone 0 is masked out of the upper layer"
        );
        assert_eq!(
            out.pose.locals[1].position,
            Vec3::new(7.0, 0.0, 0.0),
            "bone 1 is fully owned by the upper layer"
        );

        // A half-weight mask lands halfway between the lower and upper poses.
        layered.layer_mut(1).unwrap().mask.set_weight(1, 0.5);
        let half = layered.update(0.0, &ParameterSet::new());
        assert!(
            (half.pose.locals[1].position.x - 3.5).abs() < 1e-5,
            "expected 3.5, got {}",
            half.pose.locals[1].position.x
        );
    }

    #[test]
    fn interruption_snapshots_the_current_blend() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 0, Vec3::new(10.0, 0.0, 0.0)),
            constant_clip("c", 0, Vec3::new(20.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![
                AnimState::new("a", 0),
                AnimState::new("b", 1),
                AnimState::new("c", 2),
            ],
            vec![
                Transition::new(0, 1)
                    .with_duration(1.0)
                    .with_condition(Condition::flag("to_b")),
                Transition::new(1, 2)
                    .with_duration(1.0)
                    .with_condition(Condition::flag("to_c")),
            ],
        );
        let mut params = ParameterSet::new();
        params.set_flag("to_b", true);
        machine.update(0.0, &params);
        params.set_flag("to_b", false);

        let before = machine.update(0.5, &params).pose.locals[0].position;
        assert!((before.x - 5.0).abs() < 1e-5, "mid-fade pose is 5, got {before:?}");

        params.set_flag("to_c", true);
        let interrupted = machine.update(0.0, &params).pose.locals[0].position;
        assert!(
            (interrupted.x - before.x).abs() < 1e-5,
            "interrupting must not pop: {} vs {}",
            interrupted.x,
            before.x
        );

        let mid = machine.update(0.5, &params).pose.locals[0].position;
        assert!(
            (mid.x - 12.5).abs() < 1e-5,
            "the new fade runs from the snapshot to c, got {}",
            mid.x
        );

        let end = machine.update(0.5, &params).pose.locals[0].position;
        assert!((end.x - 20.0).abs() < 1e-5);
    }

    #[test]
    fn state_wrap_override_controls_looping() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(4.0, 0.0, 0.0), 2.0)];

        let mut once = machine_with(
            &clips,
            1,
            vec![AnimState::new("once", 0).with_wrap_mode(WrapMode::Once)],
            vec![],
        );
        let clamped = once.update(2.5, &ParameterSet::new()).pose;
        assert!(
            (clamped.locals[0].position.x - 4.0).abs() < 1e-5,
            "Once clamps at the end, got {:?}",
            clamped.locals[0].position
        );

        let mut looping = machine_with(
            &clips,
            1,
            vec![AnimState::new("loop", 0).with_wrap_mode(WrapMode::Loop)],
            vec![],
        );
        let wrapped = looping.update(2.5, &ParameterSet::new()).pose;
        assert!(
            (wrapped.locals[0].position.x - 1.0).abs() < 1e-5,
            "Loop wraps 2.5s onto the quarter point, got {:?}",
            wrapped.locals[0].position
        );
    }

    #[test]
    fn state_and_clip_speed_compose() {
        let mut clip = ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0);
        clip.speed = 2.0;
        let clips = vec![clip];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("fast", 0)
                .with_speed(2.0)
                .with_event("half", 0.5)],
            vec![],
        );

        // dt 0.25 * state 2x * clip 2x = 1.0s of playback.
        let out = machine.update(0.25, &ParameterSet::new());
        assert!((machine.state_time() - 1.0).abs() < 1e-6);
        assert_eq!(out.events.len(), 1, "the event crosses 0.5 normalized");
    }

    #[test]
    fn initial_state_and_enter_select_states() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 0, Vec3::new(3.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("a", 0), AnimState::new("b", 1)],
            vec![],
        )
        .with_initial_state(1);

        let out = machine.update(0.0, &ParameterSet::new());
        assert_eq!(machine.current_state(), Some(1));
        assert_eq!(out.pose.locals[0].position, Vec3::new(3.0, 0.0, 0.0));

        machine.enter(0);
        assert_eq!(machine.current_state(), Some(0));
        assert_eq!(machine.state_time(), 0.0);
        machine.enter(99);
        assert_eq!(machine.current_state(), Some(0), "out-of-range enter is ignored");
    }

    #[test]
    fn any_source_transition_matches_every_state() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 0, Vec3::new(1.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("a", 0), AnimState::new("b", 1)],
            vec![Transition::any(0).with_condition(Condition::flag("go"))],
        );
        machine.enter(1);
        let mut params = ParameterSet::new();
        params.set_flag("go", true);

        machine.update(0.0, &params);
        assert_eq!(
            machine.current_state(),
            Some(0),
            "a from-any transition matches the active state"
        );
    }

    #[test]
    fn missing_clips_and_invalid_targets_degrade_gracefully() {
        let clips = vec![constant_clip("only", 0, Vec3::ZERO)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("ghost", 99), AnimState::new("real", 0)],
            vec![Transition::new(0, 99)],
        );

        let out = machine.update(0.0, &ParameterSet::new());
        assert_eq!(out.pose.locals.len(), 1);
        assert_eq!(out.pose.locals[0], Transform::identity());
        assert_eq!(
            machine.current_state(),
            Some(0),
            "a transition to a missing state is ignored"
        );

        let mut valid = machine_with(
            &clips,
            1,
            vec![AnimState::new("a", 0), AnimState::new("b", 0)],
            vec![Transition::new(0, 1)],
        );
        valid.update(0.0, &ParameterSet::new());
        assert_eq!(valid.current_state(), Some(1));
    }

    #[test]
    fn non_finite_and_negative_dt_do_not_advance() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut machine = machine_with(&clips, 1, vec![AnimState::new("s", 0)], vec![]);
        let params = ParameterSet::new();

        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            machine.update(dt, &params);
            assert_eq!(machine.state_time(), 0.0, "dt {dt} must not advance");
        }
        machine.update(0.5, &params);
        assert!((machine.state_time() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn empty_machine_returns_identity() {
        let clips: Vec<AnimationClip> = Vec::new();
        let mut machine = StateMachine::new(&clips, 4);
        let out = machine.update(1.0, &ParameterSet::new());
        assert_eq!(out.pose.locals.len(), 4);
        assert!(out.pose.locals.iter().all(|local| *local == Transform::identity()));
        assert!(out.events.is_empty());
    }

    #[test]
    fn upper_body_aim_layers_over_locomotion() {
        // Bone 0: hips, bone 1: spine, bone 2: arm.
        let clips = vec![
            ramp_clip("walk", 0, Vec3::new(1.0, 0.0, 0.0), 1.0),
            two_bone_clip(
                "aim",
                (1, Vec3::new(0.0, 0.5, 0.0)),
                (2, Vec3::new(0.0, 1.0, 0.0)),
            ),
        ];
        let lower = machine_with(&clips, 3, vec![AnimState::new("walk", 0)], vec![]);
        let upper = machine_with(&clips, 3, vec![AnimState::new("aim", 1)], vec![]);

        let mut mask = BlendMask::filled(3, 0.0);
        mask.set_weight(1, 0.5);
        mask.set_weight(2, 1.0);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("lower", lower),
            StateLayer::new("upper", upper).with_mask(mask),
        ]);

        let out = layered.update(0.5, &ParameterSet::new());
        assert!(
            (out.pose.locals[0].position.x - 0.5).abs() < 1e-5,
            "hips follow locomotion, got {:?}",
            out.pose.locals[0].position
        );
        assert!(
            (out.pose.locals[1].position.y - 0.25).abs() < 1e-5,
            "spine takes half of the aim pose, got {:?}",
            out.pose.locals[1].position
        );
        assert_eq!(
            out.pose.locals[2].position,
            Vec3::new(0.0, 1.0, 0.0),
            "arm follows the aim layer"
        );
    }

    #[test]
    fn layered_events_are_tagged_and_ordered_by_layer() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 1, Vec3::ZERO),
        ];
        let lower = machine_with(
            &clips,
            2,
            vec![AnimState::new("a", 0).with_event("low", 0.0)],
            vec![],
        );
        let upper = machine_with(
            &clips,
            2,
            vec![AnimState::new("b", 1).with_event("high", 0.0)],
            vec![],
        );
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("lower", lower),
            StateLayer::new("upper", upper),
        ]);

        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(out.events.len(), 2);
        assert_eq!(out.events[0].layer, 0);
        assert_eq!(out.events[0].event.event, "low");
        assert_eq!(out.events[1].layer, 1);
        assert_eq!(out.events[1].event.event, "high");
    }

    #[test]
    fn layered_machine_without_layers_is_empty() {
        let mut layered = LayeredStateMachine::new(Vec::new());
        let out = layered.update(1.0, &ParameterSet::new());
        assert!(out.pose.locals.is_empty());
        assert!(out.events.is_empty());
        assert_eq!(layered.bone_count(), 0);
    }

    #[test]
    fn layers_composite_over_the_base_bone_count() {
        let clips = vec![
            bone_clip(
                "base",
                &[
                    (0, Vec3::new(5.0, 0.0, 0.0)),
                    (1, Vec3::new(6.0, 0.0, 0.0)),
                    (2, Vec3::new(7.0, 0.0, 0.0)),
                ],
            ),
            constant_clip("short", 0, Vec3::new(9.0, 0.0, 0.0)),
            bone_clip(
                "long",
                &[
                    (0, Vec3::new(9.0, 0.0, 0.0)),
                    (1, Vec3::new(8.0, 0.0, 0.0)),
                    (2, Vec3::new(7.0, 0.0, 0.0)),
                ],
            ),
        ];

        // A shorter upper layer, fully masked out, must not drop base bones.
        let base = machine_with(&clips, 3, vec![AnimState::new("base", 0)], vec![]);
        let short = machine_with(&clips, 1, vec![AnimState::new("short", 1)], vec![]);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("base", base),
            StateLayer::new("short", short).with_mask(BlendMask::filled(1, 0.0)),
        ]);
        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(out.pose.locals.len(), 3, "output keeps the base bone count");
        assert_eq!(layered.bone_count(), 3);
        assert_eq!(out.pose.locals[1].position, Vec3::new(6.0, 0.0, 0.0));
        assert_eq!(out.pose.locals[2].position, Vec3::new(7.0, 0.0, 0.0));

        // A longer upper layer must not leak bones past the base, even at
        // mask weight 1.
        let base = machine_with(&clips, 1, vec![AnimState::new("base", 0)], vec![]);
        let long = machine_with(&clips, 3, vec![AnimState::new("long", 2)], vec![]);
        let mut mask = BlendMask::filled(3, 1.0);
        mask.set_weight(0, 0.0);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("base", base),
            StateLayer::new("long", long).with_mask(mask),
        ]);
        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(out.pose.locals.len(), 1, "output keeps the base bone count");
        assert_eq!(out.pose.locals[0].position, Vec3::new(5.0, 0.0, 0.0));
    }

    #[test]
    fn any_self_transition_does_not_restart_the_state() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("s", 0).with_event("entry", 0.0)],
            vec![Transition::any(0).with_condition(Condition::flag("hold"))],
        );
        let mut params = ParameterSet::new();
        params.set_flag("hold", true);

        assert_eq!(machine.update(0.0, &params).events.len(), 1);
        let second = machine.update(0.25, &params);
        assert!(
            (machine.state_time() - 0.25).abs() < 1e-6,
            "wildcard self-transition must not reset the clock"
        );
        assert!(second.events.is_empty(), "entry event must not refire");
    }

    #[test]
    fn zero_duration_and_missing_clips_only_fire_entry_events() {
        let clips = vec![constant_clip("zero", 0, Vec3::ZERO)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("zero", 0)
                .with_event("at0", 0.0)
                .with_event("at50", 0.5)
                .with_event("at100", 1.0)],
            vec![],
        );
        let first = machine.update(0.0, &ParameterSet::new());
        assert_eq!(
            first
                .events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            vec!["at0"]
        );
        for _ in 0..4 {
            assert!(machine.update(0.25, &ParameterSet::new()).events.is_empty());
        }

        let mut ghost = machine_with(
            &clips,
            1,
            vec![AnimState::new("ghost", 99)
                .with_event("g0", 0.0)
                .with_event("g50", 0.5)],
            vec![],
        );
        let out = ghost.update(0.0, &ParameterSet::new());
        assert_eq!(
            out.events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            vec!["g0"]
        );
        assert_eq!(out.pose.locals[0], Transform::identity());
    }

    #[test]
    fn nan_parameters_and_thresholds_behave_as_zero() {
        let mut params = ParameterSet::new();
        params.set("x", f32::NAN);
        assert_eq!(params.get("x"), 0.0);
        assert!(!params.flag("x"));
        assert!(!Condition::flag("x").evaluate(&params));
        assert!(Condition::not_flag("x").evaluate(&params));
        assert!(!Condition::greater("x", 0.0).evaluate(&params));
        assert!(!Condition::less("x", 0.0).evaluate(&params));
        assert!(Condition::greater("x", -1.0).evaluate(&params));
        assert!(Condition::less("x", 1.0).evaluate(&params));

        params.set("x", 1.0);
        assert!(Condition::greater("x", f32::NAN).evaluate(&params));
        assert!(!Condition::less("x", f32::NAN).evaluate(&params));
    }

    #[test]
    fn all_ones_upper_mask_preserves_unauthored_base_bones_and_morphs() {
        let mut base_clip = constant_clip("base", 0, Vec3::new(5.0, 0.0, 0.0));
        base_clip.add_morph_channel(MorphTrack::constant("BASEONLY", 0.8));
        let mut upper_clip = constant_clip("upper", 1, Vec3::new(8.0, 0.0, 0.0));
        upper_clip.add_morph_channel(MorphTrack::constant("UPONLY", 1.0));
        let clips = vec![base_clip, upper_clip];

        let base = machine_with(&clips, 2, vec![AnimState::new("base", 0)], vec![]);
        let upper = machine_with(&clips, 2, vec![AnimState::new("upper", 1)], vec![]);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("base", base),
            StateLayer::new("upper", upper),
        ]);

        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(
            out.pose.locals[0].position,
            Vec3::new(5.0, 0.0, 0.0),
            "unauthored base bone survives an all-ones upper mask"
        );
        assert_eq!(out.pose.locals[1].position, Vec3::new(8.0, 0.0, 0.0));
        assert!((out.pose.morphs.get("BASEONLY") - 0.8).abs() < 1e-6);
        assert!((out.pose.morphs.get("UPONLY") - 1.0).abs() < 1e-6);
    }

    #[test]
    fn event_times_are_clamped_to_the_unit_range() {
        assert_eq!(StateEventDef::new("below", -0.5).normalized_time, 0.0);
        assert_eq!(StateEventDef::new("above", 1.5).normalized_time, 1.0);
        assert_eq!(StateEventDef::new("nan", f32::NAN).normalized_time, 0.0);
        assert_eq!(StateEventDef::new("inf", f32::INFINITY).normalized_time, 1.0);
        assert_eq!(
            StateEventDef::new("neg_inf", f32::NEG_INFINITY).normalized_time,
            0.0
        );

        // A >1 event is a 1.0 event: on a non-looping state it fires when the
        // timeline reaches the end. (On Loop, 1.0 is the same phase as entry.)
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 2.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("s", 0)
                .with_wrap_mode(WrapMode::Once)
                .with_event("end", 1.5)],
            vec![],
        );
        assert!(machine.update(1.0, &ParameterSet::new()).events.is_empty());
        assert_eq!(machine.update(1.0, &ParameterSet::new()).events.len(), 1);
    }

    #[test]
    fn negative_speed_fires_events_while_playing_backwards() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("back", 0)
                .with_speed(-1.0)
                .with_event("zero", 0.0)
                .with_event("half", 0.5)
                .with_event("one", 1.0)],
            vec![],
        );
        let params = ParameterSet::new();

        let mut fired = Vec::new();
        for _ in 0..4 {
            fired.extend(
                machine
                    .update(0.25, &params)
                    .events
                    .into_iter()
                    .map(|event| event.event),
            );
        }
        assert_eq!(fired, vec!["zero", "one", "half"]);
    }

    #[test]
    fn transition_frame_keeps_dt_and_events_with_the_old_state() {
        let clips = vec![
            ramp_clip("a", 0, Vec3::new(1.0, 0.0, 0.0), 1.0),
            ramp_clip("b", 0, Vec3::new(2.0, 0.0, 0.0), 1.0),
            constant_clip("c", 0, Vec3::new(3.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![
                AnimState::new("a", 0),
                AnimState::new("b", 1).with_event("b0", 0.0),
                AnimState::new("c", 2),
            ],
            vec![
                Transition::new(0, 1)
                    .with_duration(0.5)
                    .with_condition(Condition::flag("go")),
                Transition::new(1, 2).with_condition(Condition::flag("go")),
            ],
        );
        let mut params = ParameterSet::new();
        params.set_flag("go", true);

        machine.update(0.0, &params);
        assert_eq!(machine.current_state(), Some(1));

        // The update's dt advances B, B's entry event is collected, then B is
        // cut away: the returned pose is C's while the event belongs to B.
        let out = machine.update(0.5, &params);
        assert_eq!(machine.current_state(), Some(2));
        assert_eq!(machine.state_time(), 0.0);
        assert_eq!(
            out.events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            vec!["b0"]
        );
        assert_eq!(out.pose.locals[0].position, Vec3::new(3.0, 0.0, 0.0));
    }

    #[test]
    fn huge_dt_does_not_freeze_the_machine() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 3.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("s", 0).with_speed(2.0)],
            vec![],
        );

        machine.update(2e38, &ParameterSet::new());
        assert!(machine.state_time.is_finite(), "clock must not overflow");

        let pose = machine.update(0.25, &ParameterSet::new()).pose;
        assert!(machine.state_time.is_finite());
        // 1e9 s is on phase 1.0 of the 3 s loop; +0.5 s lands on 1.5.
        assert!(
            (pose.locals[0].position.x - 0.5).abs() < 1e-5,
            "later frames must still advance, got {}",
            pose.locals[0].position.x
        );
    }

    #[test]
    fn invalid_initial_state_falls_back_to_first() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 0, Vec3::new(3.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("a", 0), AnimState::new("b", 1)],
            vec![],
        )
        .with_initial_state(999);

        machine.update(0.0, &ParameterSet::new());
        assert_eq!(
            machine.current_state(),
            Some(0),
            "invalid initial falls back to the first state, not the last"
        );
    }

    #[test]
    fn state_machine_types_are_reexported_at_the_crate_root() {
        use crate::{map_playback_time, BlendMask, WrapMode};

        let mask = BlendMask::all(1);
        assert_eq!(mask.weight(0), 1.0);
        assert_eq!(WrapMode::Loop, WrapMode::Loop);
        assert_eq!(map_playback_time(2.0, 1.0, WrapMode::Once, 5.0), 2.0);
    }

    #[test]
    fn events_crossed_together_follow_the_timeline() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("s", 0)
                .with_event("late", 0.9)
                .with_event("early", 0.1)
                .with_event("mid", 0.5)],
            vec![],
        );

        let events = machine.update(1.0, &ParameterSet::new()).events;
        assert_eq!(
            events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            vec!["early", "mid", "late"],
            "one update crossing several events reports them in timeline order"
        );
    }

    #[test]
    fn base_layer_mask_applies_over_identity() {
        let clips = vec![constant_clip("base", 0, Vec3::new(5.0, 0.0, 0.0))];
        let base = machine_with(&clips, 1, vec![AnimState::new("base", 0)], vec![]);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("base", base).with_mask(BlendMask::filled(1, 0.0)),
        ]);

        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(
            out.pose.locals[0],
            Transform::identity(),
            "the base layer's mask blends against identity"
        );
    }

    #[test]
    fn shared_clip_bank_matches_a_borrowed_one() {
        let clips: Arc<[AnimationClip]> = vec![
            ramp_clip("a", 0, Vec3::new(1.0, 0.0, 0.0), 1.0),
            ramp_clip("b", 0, Vec3::new(2.0, 0.0, 0.0), 1.0),
        ]
        .into();
        fn configure(machine: &mut StateMachine<'_>) {
            machine.add_state(AnimState::new("a", 0).with_event("half", 0.5));
            machine.add_state(AnimState::new("b", 1));
            machine.add_transition(
                Transition::new(0, 1).with_condition(Condition::flag("go")),
            );
        }
        let mut shared = StateMachine::from_shared(Arc::clone(&clips), 1);
        let mut borrowed = StateMachine::new(&clips, 1);
        configure(&mut shared);
        configure(&mut borrowed);

        let mut params = ParameterSet::new();
        for frame in 0..10 {
            if frame == 4 {
                params.set_flag("go", true);
            }
            let a = shared.update(0.1, &params);
            let b = borrowed.update(0.1, &params);
            assert_eq!(a.pose.locals, b.pose.locals, "frame {frame}");
            assert_eq!(a.authored_bones, b.authored_bones, "frame {frame}");
            assert_eq!(a.events, b.events, "frame {frame}");
            assert_eq!(shared.current_state(), borrowed.current_state());
        }
    }

    #[test]
    fn replay_matches_enter_then_update_in_place() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut persistent = machine_with(
            &clips,
            1,
            vec![AnimState::new("s", 0).with_event("half", 0.5)],
            vec![],
        );
        let params = ParameterSet::new();
        let mut elapsed = 0.0;
        for _ in 0..6 {
            elapsed += 0.2;
            let replayed = persistent.replay(0, elapsed, &params);

            let mut rebuilt = machine_with(
                &clips,
                1,
                vec![AnimState::new("s", 0).with_event("half", 0.5)],
                vec![],
            );
            rebuilt.enter(0);
            let expected = rebuilt.update(elapsed, &params);

            assert_eq!(replayed.pose.locals, expected.pose.locals);
            assert_eq!(replayed.authored_bones, expected.authored_bones);
            assert_eq!(replayed.events, expected.events);
            assert_eq!(persistent.state_time(), rebuilt.state_time());
        }
    }

    #[test]
    fn ping_pong_events_fire_on_the_mirrored_backward_path() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("back", 0)
                .with_wrap_mode(WrapMode::PingPong)
                .with_speed(-1.0)
                .with_event("quarter", 0.25)],
            vec![],
        );

        // Backwards from 0 the path reaches raw -0.25, which PingPong mirrors
        // to phase 0.25: the event is crossed even though progress is negative.
        let events = machine.update(0.25, &ParameterSet::new()).events;
        assert_eq!(
            events
                .iter()
                .map(|event| event.event.as_str())
                .collect::<Vec<_>>(),
            vec!["quarter"]
        );
    }

    #[test]
    fn nan_mask_weight_is_full_weight_not_pose_poison() {
        let clips = vec![
            constant_clip("base", 0, Vec3::new(5.0, 0.0, 0.0)),
            constant_clip("upper", 0, Vec3::new(9.0, 0.0, 0.0)),
        ];
        let base = machine_with(&clips, 1, vec![AnimState::new("base", 0)], vec![]);
        let upper = machine_with(&clips, 1, vec![AnimState::new("upper", 1)], vec![]);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("base", base),
            StateLayer::new("upper", upper).with_mask(BlendMask::filled(1, f32::NAN)),
        ]);

        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(
            out.pose.locals[0].position,
            Vec3::new(9.0, 0.0, 0.0),
            "NaN mask weight behaves as 1.0, never as a NaN pose"
        );
    }

    #[test]
    fn mask_size_mismatches_use_the_safe_accessor() {
        let clips = vec![constant_clip("base", 0, Vec3::new(5.0, 0.0, 0.0))];
        let base = machine_with(&clips, 1, vec![AnimState::new("base", 0)], vec![]);

        // A mask longer than the pose: extra entries are simply never read.
        let mut mask = BlendMask::all(4);
        mask.set_weight(0, 1.0);
        mask.set_weight(3, 0.0);
        mask.set_morph_weight("GHOST", 0.0);
        let mut layered =
            LayeredStateMachine::new(vec![StateLayer::new("base", base).with_mask(mask)]);
        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(out.pose.locals.len(), 1);
        assert_eq!(out.pose.locals[0].position, Vec3::new(5.0, 0.0, 0.0));

        // A mask shorter than the pose: missing bones use the mask default
        // instead of panicking. `filled(0, 0.0)` is a full no-op on the base.
        let base = machine_with(&clips, 1, vec![AnimState::new("base", 0)], vec![]);
        let mut layered = LayeredStateMachine::new(vec![
            StateLayer::new("base", base).with_mask(BlendMask::filled(0, 0.0)),
        ]);
        let out = layered.update(0.0, &ParameterSet::new());
        assert_eq!(out.pose.locals[0], Transform::identity());
    }

    #[test]
    fn equal_priority_resolves_by_declaration_not_specificity() {
        let clips = vec![
            constant_clip("idle", 0, Vec3::ZERO),
            constant_clip("specific", 0, Vec3::new(1.0, 0.0, 0.0)),
            constant_clip("wild", 0, Vec3::new(2.0, 0.0, 0.0)),
        ];
        let states = || {
            vec![
                AnimState::new("idle", 0),
                AnimState::new("specific", 1),
                AnimState::new("wild", 2),
            ]
        };

        // Wildcard declared first wins the tie.
        let mut wild_first = machine_with(
            &clips,
            1,
            states(),
            vec![Transition::any(2), Transition::new(0, 1)],
        );
        wild_first.update(0.0, &ParameterSet::new());
        assert_eq!(wild_first.current_state(), Some(2));

        // Declaring the specific transition first flips the winner.
        let mut specific_first = machine_with(
            &clips,
            1,
            states(),
            vec![Transition::new(0, 1), Transition::any(2)],
        );
        specific_first.update(0.0, &ParameterSet::new());
        assert_eq!(specific_first.current_state(), Some(1));
    }

    #[test]
    fn invalid_high_priority_targets_do_not_block_valid_transitions() {
        let clips = vec![
            constant_clip("a", 0, Vec3::ZERO),
            constant_clip("b", 0, Vec3::new(1.0, 0.0, 0.0)),
        ];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("a", 0), AnimState::new("b", 1)],
            vec![
                Transition::new(0, 99).with_priority(10),
                Transition::new(0, 1).with_priority(1),
            ],
        );

        machine.update(0.0, &ParameterSet::new());
        assert_eq!(
            machine.current_state(),
            Some(1),
            "the invalid target is skipped without blocking the valid one"
        );
    }

    #[test]
    fn first_crossing_matches_an_exhaustive_residue_search() {
        // Independent reference: enumerate every residue the timeline visits
        // near the interval and check existence, validity and nearest distance.
        fn residues(event: f64, mode: WrapMode) -> Vec<f64> {
            let mut out = Vec::new();
            for k in -8..=8 {
                let k = k as f64;
                match mode {
                    WrapMode::Once => out.push(event),
                    WrapMode::Loop => out.push(event + k),
                    WrapMode::PingPong => {
                        out.push(event + 2.0 * k);
                        out.push(2.0 - event + 2.0 * k);
                    }
                }
            }
            out
        }
        fn phase(p: f64, mode: WrapMode) -> f64 {
            match mode {
                WrapMode::Once => p.clamp(0.0, 1.0),
                WrapMode::Loop => p.rem_euclid(1.0),
                WrapMode::PingPong => {
                    let m = p.rem_euclid(2.0);
                    if m <= 1.0 {
                        m
                    } else {
                        2.0 - m
                    }
                }
            }
        }

        let times: [f64; 11] = [
            -2.5, -1.0, -0.25, -0.0, 0.0, 0.25, 0.5, 0.9, 1.0, 1.5, 2.5,
        ];
        for mode in [WrapMode::Once, WrapMode::Loop, WrapMode::PingPong] {
            for previous in times {
                for now in times {
                    let lo = previous.min(now);
                    let hi = previous.max(now);
                    for event in [0.0, 0.1, 0.5, 0.9, 1.0] {
                        let expected: Vec<f64> = residues(event, mode)
                            .into_iter()
                            .filter(|&c| c >= lo && c <= hi)
                            .collect();
                        let got = first_crossing(previous, now, event, mode);
                        assert_eq!(
                            got.is_some(),
                            !expected.is_empty(),
                            "{mode:?} {previous}->{now} event {event}: got {got:?}, residues {expected:?}"
                        );
                        if let Some(crossing) = got {
                            assert!((lo..=hi).contains(&crossing));
                            let event_phase = if mode == WrapMode::Loop {
                                event.rem_euclid(1.0)
                            } else {
                                event
                            };
                            assert!(
                                (phase(crossing, mode) - event_phase).abs() < 1e-9,
                                "{mode:?} {previous}->{now} event {event}: crossing {crossing} is not a visit"
                            );
                            let nearest = expected
                                .iter()
                                .map(|c| (c - previous).abs())
                                .fold(f64::INFINITY, f64::min);
                            assert!(
                                ((crossing - previous).abs() - nearest).abs() < 1e-9,
                                "{mode:?} {previous}->{now} event {event}: crossing {crossing} is not the first"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn event_at_an_exact_crossing_fires_once() {
        let clips = vec![ramp_clip("ramp", 0, Vec3::new(1.0, 0.0, 0.0), 1.0)];
        let mut machine = machine_with(
            &clips,
            1,
            vec![AnimState::new("s", 0).with_event("half", 0.5)],
            vec![],
        );
        let params = ParameterSet::new();

        // dt exactly 0.5 lands on the event time.
        assert_eq!(machine.update(0.5, &params).events.len(), 1);
        // Staying exactly on it must not fire it again.
        assert!(machine.update(0.0, &params).events.is_empty());
        // Passing it must not fire it again either.
        assert!(machine.update(0.25, &params).events.is_empty());
    }
}

