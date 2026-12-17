//! Persistent wanted level: stars, police response waves and evasion.
//!
//! The mission stages may *force* a level for scripted beats, but this module
//! is the authority for what the level means: crime heat against star
//! thresholds, the police search area and the evasion timers, which response
//! waves to spawn, and the three ways out (leave the area, wait it out, pay a
//! bribe). The HUD and the mission read [`Wanted::level`] instead of keeping
//! their own counters.
//!
//! Everything here is pure state: no level geometry, no actors, no clock. The
//! caller feeds one tick with the player's position and whether the player is
//! hidden from the police, then drains the queued [`WantedEvent`]s.
//!
//! # Hostile input policy
//!
//! Every entry point is total. Hostile values are sanitised before they touch
//! state; none is stored and none can panic:
//!
//! * `dt`: a non-finite or negative step advances no time (0).
//! * Player position: if any component is non-finite the whole tick is
//!   ignored - the last good search centre, the hidden flag and every timer
//!   stay unchanged.
//! * Crime points: non-finite or negative adds nothing; huge values saturate
//!   the heat at [`WantedRules::max_heat`], which is always finite.
//! * Rules: a non-positive or non-finite radius/delay/decay/interval falls back
//!   to the [`WantedRules::default`] value; a threshold ladder that is not
//!   finite, positive and strictly increasing is replaced by the default
//!   ladder; wave and bribe prices are clamped to their caps.
//! * Money: the bribe takes a signed amount, so negative money cannot pay, and
//!   the price is a `u32` no larger than [`MAX_BRIBE_COST`].
//! * Saved state: [`Wanted::restore`] adopts a snapshot only when every field
//!   is representable (see its docs); a corrupt or out-of-range snapshot is
//!   rejected whole and the authority keeps its state exactly.
//!
//! Wave ordering is deterministic: active waves keep ascending index order,
//! each wave lists cruisers before foot cops and then by slot, and despawns are
//! reported newest wave first. Two identical sessions therefore produce
//! identical event streams.

use ow_gameplay::save::WantedSnapshot;
use ow_math::Vec3;

/// Highest star level the module tracks (the HUD shows five).
pub const MAX_STARS: u32 = 5;

/// Hard cap on simultaneously active response waves.
pub const MAX_WAVES: usize = 8;

/// Hard cap on the per-star bribe price.
pub const MAX_BRIBE_PER_STAR: u32 = 20_000;

/// Largest bribe [`Wanted::bribe_cost`] can return.
pub const MAX_BRIBE_COST: u32 = MAX_BRIBE_PER_STAR * MAX_STARS;

/// Cruisers one wave may ask for.
const MAX_CRUISERS_PER_WAVE: u32 = 3;

/// Foot cops one wave may ask for.
const MAX_FOOT_COPS_PER_WAVE: u32 = 6;

/// Bound on the queued event backlog: a caller that never drains cannot grow
/// it without bound, and the oldest event is dropped first.
const MAX_PENDING_EVENTS: usize = 64;

// ---------------------------------------------------------------------------
// Crimes
// ---------------------------------------------------------------------------

/// A crime the world can report, with its heat cost in crime points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crime {
    /// Vandalism, trespass, a stolen hot dog: the small stuff.
    Mischief,
    /// A round fired in public.
    Gunfire,
    /// A civilian beaten or shot.
    Assault,
    /// A vehicle taken from its owner.
    VehicleTheft,
    /// An explosion.
    Explosion,
    /// A police officer killed.
    CopKilled,
}

impl Crime {
    /// Every crime, in ascending severity.
    pub const ALL: [Crime; 6] = [
        Crime::Mischief,
        Crime::Gunfire,
        Crime::Assault,
        Crime::VehicleTheft,
        Crime::Explosion,
        Crime::CopKilled,
    ];

    /// Heat added by this crime, in the same points as the star thresholds.
    pub fn points(self) -> f32 {
        match self {
            Crime::Mischief => 0.5,
            Crime::Gunfire => 1.0,
            Crime::Assault => 1.5,
            Crime::VehicleTheft => 2.0,
            Crime::Explosion => 4.0,
            Crime::CopKilled => 6.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Phase and clearance
// ---------------------------------------------------------------------------

/// What the police are doing right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WantedPhase {
    /// No wanted level: no police response.
    Calm,
    /// The police know roughly where the player is: crimes escalate and
    /// reinforcement waves arrive.
    Pursuit,
    /// The player is hidden or outside the search area: heat decays and no
    /// new waves arrive.
    Evasion,
}

/// Why the wanted level reached zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearReason {
    /// The player stayed outside the search area for the escape delay.
    LeftArea,
    /// The heat decayed to zero while the player waited or hid.
    Waited,
    /// The player paid the bribe.
    Paid,
    /// The mission forced the level to zero.
    Forced,
}

// ---------------------------------------------------------------------------
// Waves
// ---------------------------------------------------------------------------

/// A police unit a wave asks the mission to spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnitKind {
    /// A cruiser: the car itself plus its crew.
    Cruiser,
    /// A cop on foot.
    FootCop,
}

/// One spawn request. Ordered by `(wave, kind, slot)` with [`UnitKind`]'s
/// declaration order, which is the deterministic order waves are built in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnSlot {
    /// Wave that owns this unit.
    pub wave: u32,
    /// What to spawn.
    pub kind: UnitKind,
    /// 0-based slot within the wave for this unit kind.
    pub slot: u32,
}

/// One police response wave.
#[derive(Clone, Debug, PartialEq)]
pub struct Wave {
    /// Monotonic wave id, never reused.
    pub index: u32,
    /// Star level the wave answers.
    pub level: u32,
    /// Seconds the wave has been active.
    pub age: f32,
    /// Spawn requests in deterministic order.
    slots: Vec<SpawnSlot>,
}

impl Wave {
    fn new(index: u32, level: u32) -> Self {
        let level = level.max(1);
        let cruisers = (1 + (level - 1) / 2).min(MAX_CRUISERS_PER_WAVE);
        let foot = (level + 1).min(MAX_FOOT_COPS_PER_WAVE);
        let mut slots = Vec::with_capacity((cruisers + foot) as usize);
        for slot in 0..cruisers {
            slots.push(SpawnSlot {
                wave: index,
                kind: UnitKind::Cruiser,
                slot,
            });
        }
        for slot in 0..foot {
            slots.push(SpawnSlot {
                wave: index,
                kind: UnitKind::FootCop,
                slot,
            });
        }
        Self {
            index,
            level,
            age: 0.0,
            slots,
        }
    }

    /// Spawn requests, cruisers first, then foot cops, each by slot.
    pub fn slots(&self) -> &[SpawnSlot] {
        &self.slots
    }

    /// Cruisers this wave asks for.
    pub fn cruisers(&self) -> u32 {
        self.slots
            .iter()
            .filter(|slot| slot.kind == UnitKind::Cruiser)
            .count() as u32
    }

    /// Foot cops this wave asks for.
    pub fn foot_cops(&self) -> u32 {
        self.slots
            .iter()
            .filter(|slot| slot.kind == UnitKind::FootCop)
            .count() as u32
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// State change produced by the module, in the order it happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WantedEvent {
    /// The star level rose.
    Escalated { from: u32, to: u32 },
    /// The star level fell (including to zero).
    Deescalated { from: u32, to: u32 },
    /// A response wave became active; its units are on [`Wanted::wave`].
    WaveSpawned { index: u32, level: u32 },
    /// A wave was withdrawn; the mission should despawn its units.
    WaveDespawned { index: u32 },
    /// Police started searching instead of pursuing.
    EvasionStarted,
    /// Police regained the trail; decay stopped.
    EvasionEnded,
    /// The wanted level reached zero.
    Cleared { reason: ClearReason },
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

/// Tunables for one [`Wanted`] instance.
///
/// Always install through [`Wanted::with_rules`], which sanitises a hostile
/// configuration (see the module policy). The defaults are a five-star ladder
/// of 1/3/6/10/16 crime points, a 55 m search radius, a 4 s evasion delay, a
/// 15 s escape delay, 0.75 heat per second of decay, a reinforcement wave
/// every 9 s (at most 4 at once) and 750 cash per star for a bribe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WantedRules {
    /// Heat needed for stars 1..=5; must be finite, positive and increasing.
    pub star_thresholds: [f32; MAX_STARS as usize],
    /// Seconds hidden or outside the search area before heat starts decaying.
    pub evasion_delay: f32,
    /// Seconds outside the search area before the police give up entirely.
    pub escape_delay: f32,
    /// Heat lost per second once evasion has started.
    pub decay_per_second: f32,
    /// Radius around the last known position the police search.
    pub search_radius: f32,
    /// Seconds between reinforcement waves during pursuit.
    pub wave_interval: f32,
    /// Maximum simultaneously active waves (`0` disables waves).
    pub max_waves: usize,
    /// Bribe price per star.
    pub bribe_per_star: u32,
}

impl Default for WantedRules {
    fn default() -> Self {
        Self {
            star_thresholds: [1.0, 3.0, 6.0, 10.0, 16.0],
            evasion_delay: 4.0,
            escape_delay: 15.0,
            decay_per_second: 0.75,
            search_radius: 55.0,
            wave_interval: 9.0,
            max_waves: 4,
            bribe_per_star: 750,
        }
    }
}

impl WantedRules {
    /// Heat cap: finite and above the last star threshold, so huge crime
    /// values saturate instead of reaching infinity.
    pub fn max_heat(&self) -> f32 {
        let top = self.star_thresholds[MAX_STARS as usize - 1];
        if top.is_finite() && top > 0.0 {
            (top * 2.0).min(f32::MAX)
        } else {
            32.0
        }
    }

    /// Repairs a hostile configuration into a usable one.
    ///
    /// Positive scalars fall back to their default when they are non-finite or
    /// non-positive; the threshold ladder is kept only when every threshold is
    /// finite, positive and strictly increasing; wave and bribe values are
    /// clamped to their caps.
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        let thresholds = self.star_thresholds;
        let ladder_ok = thresholds.iter().all(|t| t.is_finite() && *t > 0.0)
            && thresholds.windows(2).all(|pair| pair[0] < pair[1]);
        Self {
            star_thresholds: if ladder_ok {
                thresholds
            } else {
                defaults.star_thresholds
            },
            evasion_delay: positive_or(self.evasion_delay, defaults.evasion_delay),
            escape_delay: positive_or(self.escape_delay, defaults.escape_delay),
            decay_per_second: positive_or(self.decay_per_second, defaults.decay_per_second),
            search_radius: positive_or(self.search_radius, defaults.search_radius),
            wave_interval: positive_or(self.wave_interval, defaults.wave_interval),
            max_waves: self.max_waves.min(MAX_WAVES),
            bribe_per_star: self.bribe_per_star.min(MAX_BRIBE_PER_STAR),
        }
    }
}

fn positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

// ---------------------------------------------------------------------------
// Restore
// ---------------------------------------------------------------------------

/// Why [`Wanted::restore`] rejected a snapshot.
///
/// A rejected snapshot is a typed no-op: the authority keeps its state
/// exactly (see the module's hostile input policy).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WantedRestoreError {
    /// The star level is above [`MAX_STARS`].
    LevelOutOfRange,
    /// Heat is non-finite, negative or above [`WantedRules::max_heat`].
    HeatOutOfRange,
    /// The search centre is not a finite point.
    SearchCenterNotFinite,
    /// A timer is non-finite, negative or above the escape cap.
    TimerOutOfRange,
    /// The snapshot cannot come from a live authority: its level is not the
    /// one its heat produces, or evasion is flagged with no wanted level.
    Inconsistent,
}

impl std::fmt::Display for WantedRestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::LevelOutOfRange => "the wanted level is outside 0..=MAX_STARS",
            Self::HeatOutOfRange => "the wanted heat is outside 0..=max_heat",
            Self::SearchCenterNotFinite => "the search centre is not a finite point",
            Self::TimerOutOfRange => "an evasion timer is outside 0..=escape cap",
            Self::Inconsistent => "the snapshot cannot come from a live wanted state",
        })
    }
}

impl std::error::Error for WantedRestoreError {}

// ---------------------------------------------------------------------------
// Wanted
// ---------------------------------------------------------------------------

/// Persistent wanted level and its police response.
///
/// Feed [`Self::tick`] once per frame with the player's position and whether
/// the player is hidden; report crimes through [`Self::add_crime`] /
/// [`Self::report_crime`]; let a scripted beat call [`Self::force_level`]; and
/// drain [`Self::drain_events`] to spawn/despawn the units and update the HUD.
#[derive(Clone, Debug)]
pub struct Wanted {
    rules: WantedRules,
    level: u32,
    heat: f32,
    hidden: bool,
    search_center: Vec3,
    /// Seconds hidden or outside the search radius.
    evasion_time: f32,
    /// Seconds outside the search radius.
    outside_time: f32,
    /// Whether heat is currently decaying.
    evading: bool,
    /// Pursuit seconds accumulated toward the next reinforcement wave.
    wave_timer: f32,
    /// Id of the next wave to spawn.
    next_wave: u32,
    waves: Vec<Wave>,
    events: Vec<WantedEvent>,
}

impl Default for Wanted {
    fn default() -> Self {
        Self::new()
    }
}

impl Wanted {
    /// A calm wanted level with the default rules.
    pub fn new() -> Self {
        Self::with_rules(WantedRules::default())
    }

    /// A calm wanted level with `rules` sanitised.
    pub fn with_rules(rules: WantedRules) -> Self {
        Self {
            rules: rules.sanitized(),
            level: 0,
            heat: 0.0,
            hidden: false,
            search_center: Vec3::ZERO,
            evasion_time: 0.0,
            outside_time: 0.0,
            evading: false,
            wave_timer: 0.0,
            next_wave: 0,
            waves: Vec::new(),
            events: Vec::new(),
        }
    }

    // -- Readers -----------------------------------------------------------

    /// The installed (sanitised) rules.
    pub fn rules(&self) -> WantedRules {
        self.rules
    }

    /// Current star level, 0..=[`MAX_STARS`].
    pub fn level(&self) -> u32 {
        self.level
    }

    /// Accumulated crime heat.
    pub fn heat(&self) -> f32 {
        self.heat
    }

    /// Whether the player was hidden on the last tick.
    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// What the police are doing right now.
    pub fn phase(&self) -> WantedPhase {
        if self.level == 0 {
            WantedPhase::Calm
        } else if self.evading {
            WantedPhase::Evasion
        } else {
            WantedPhase::Pursuit
        }
    }

    /// Last known player position the police search around.
    pub fn search_center(&self) -> Vec3 {
        self.search_center
    }

    /// Seconds hidden or outside the search area (capped at the escape delay).
    pub fn search_time(&self) -> f32 {
        self.evasion_time
    }

    /// Seconds outside the search area (capped at the escape delay).
    pub fn escape_time(&self) -> f32 {
        self.outside_time
    }

    /// Progress 0..=1 from "police pursuing" to "heat starts decaying".
    pub fn evasion_progress(&self) -> f32 {
        (self.evasion_time / self.rules.evasion_delay).clamp(0.0, 1.0)
    }

    /// Active waves, ascending by index.
    pub fn waves(&self) -> &[Wave] {
        &self.waves
    }

    /// The active wave with `index`, if it is still active.
    pub fn wave(&self, index: u32) -> Option<&Wave> {
        self.waves.iter().find(|wave| wave.index == index)
    }

    /// Every active spawn request in deterministic order: waves ascending,
    /// cruisers before foot cops, then by slot.
    ///
    /// A mission that only reacts to events spawns on [`WantedEvent::WaveSpawned`]
    /// and reads one wave; this iterator is for reconciliation (a checkpoint
    /// restore, a HUD roster) that needs the whole live response at once.
    pub fn pending_spawns(&self) -> impl Iterator<Item = SpawnSlot> + '_ {
        self.waves
            .iter()
            .flat_map(|wave| wave.slots.iter().copied())
    }

    /// Price of clearing the current level by bribe.
    pub fn bribe_cost(&self) -> u32 {
        self.rules
            .bribe_per_star
            .saturating_mul(self.level)
            .min(MAX_BRIBE_COST)
    }

    /// Queued events, oldest first.
    pub fn events(&self) -> &[WantedEvent] {
        &self.events
    }

    /// Drains the queued events, oldest first.
    pub fn drain_events(&mut self) -> impl Iterator<Item = WantedEvent> + '_ {
        self.events.drain(..)
    }

    // -- Mutators ----------------------------------------------------------

    /// Reports one crime. Ignored while the player is hidden: the police
    /// cannot escalate on what they did not see.
    pub fn report_crime(&mut self, crime: Crime) {
        self.add_crime(crime.points());
    }

    /// Adds `points` of crime heat and escalates through the star thresholds.
    ///
    /// Ignored while hidden, and for non-finite or non-positive points. Huge
    /// values saturate at [`WantedRules::max_heat`].
    pub fn add_crime(&mut self, points: f32) {
        if self.hidden || !points.is_finite() || points <= 0.0 {
            return;
        }
        let from = self.level;
        self.heat = (self.heat + points).min(self.rules.max_heat());
        let to = self.level_for_heat(self.heat);
        if to > from {
            self.level = to;
            if from == 0 {
                self.begin_pursuit();
            }
            self.push_event(WantedEvent::Escalated { from, to });
        }
    }

    /// Scripted override: the mission sets the level directly.
    ///
    /// The value is clamped to [`MAX_STARS`]. The reported event follows the
    /// real direction: a rise is [`WantedEvent::Escalated`], a drop is
    /// [`WantedEvent::Deescalated`] (with every wave above the new level
    /// withdrawn in the same call, newest wave first), and an unchanged level
    /// reports nothing. The module stays the authority afterwards: the forced
    /// level still decays through evasion and still spawns/withdraws waves
    /// like any other level.
    pub fn force_level(&mut self, level: u32) {
        let to = level.min(MAX_STARS);
        let from = self.level;
        if to == from {
            return;
        }
        if to == 0 {
            self.clear(ClearReason::Forced);
            return;
        }
        self.level = to;
        self.heat = self.heat_for_level(to);
        if from == 0 {
            self.begin_pursuit();
        }
        if to > from {
            self.push_event(WantedEvent::Escalated { from, to });
        } else {
            self.push_event(WantedEvent::Deescalated { from, to });
        }
        self.despawn_waves_above(to);
    }

    /// Pays the bribe with `available` cash, clearing the level instantly.
    ///
    /// Returns the price charged, or `None` when there is nothing to clear or
    /// the money is negative or short. The caller subtracts the returned price
    /// from the wallet; the module never owns the player's money.
    pub fn try_bribe(&mut self, available: i64) -> Option<u32> {
        if self.level == 0 || available < 0 {
            return None;
        }
        let cost = self.bribe_cost();
        if (available as u64) < cost as u64 {
            return None;
        }
        self.clear(ClearReason::Paid);
        Some(cost)
    }

    /// Advances the wanted state by one frame.
    ///
    /// `player` is the player's feet position and `hidden` says whether the
    /// police currently have no line of sight. A visible player is tracked
    /// exactly (the search centre follows them); a hidden player leaves the
    /// police searching the last known spot, so running away while hidden
    /// eventually takes the player outside the search radius.
    pub fn tick(&mut self, dt: f32, player: Vec3, hidden: bool) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        if !position_is_finite(player) {
            return;
        }
        self.hidden = hidden;
        if !hidden {
            self.search_center = player;
        }
        let outside = distance_xz(player, self.search_center) > self.rules.search_radius;

        for wave in &mut self.waves {
            // `min` keeps an overflowing add from storing infinity.
            wave.age = (wave.age + dt).min(f32::MAX);
        }
        self.despawn_waves_above(self.level);

        if self.level == 0 {
            self.evasion_time = 0.0;
            self.outside_time = 0.0;
            self.evading = false;
            self.wave_timer = 0.0;
            return;
        }

        if hidden || outside {
            let cap = self.rules.escape_delay.max(self.rules.evasion_delay);
            self.evasion_time = (self.evasion_time + dt).min(cap);
            if outside {
                self.outside_time = (self.outside_time + dt).min(cap);
            } else {
                self.outside_time = 0.0;
            }
        } else {
            self.evasion_time = 0.0;
            self.outside_time = 0.0;
        }

        let was_evading = self.evading;
        self.evading = self.evasion_time >= self.rules.evasion_delay;
        if self.evading && !was_evading {
            self.push_event(WantedEvent::EvasionStarted);
        } else if !self.evading && was_evading {
            self.push_event(WantedEvent::EvasionEnded);
        }

        // Leaving the area is the fast way out: the police give up once the
        // player has been outside the search radius long enough.
        if self.outside_time >= self.rules.escape_delay {
            self.clear(ClearReason::LeftArea);
            return;
        }

        if self.evading {
            self.decay(dt);
        } else {
            self.reinforce(dt);
        }
    }

    // -- Restore -----------------------------------------------------------

    /// Adopts a saved wanted state exactly, or rejects it whole.
    ///
    /// The snapshot is the persistent part of the authority: star level, heat,
    /// search centre, hidden and evading flags and both evasion timers. It is
    /// adopted only when it is a state this authority can actually reach:
    ///
    /// - the level is at most [`MAX_STARS`] and is the level its heat produces
    ///   on the installed threshold ladder,
    /// - the heat is finite and inside `0..=`[`WantedRules::max_heat`],
    /// - the search centre is a finite point,
    /// - both timers are finite, non-negative and at most the escape cap
    ///   (`escape_delay.max(evasion_delay)`),
    /// - evasion is never flagged with no wanted level.
    ///
    /// A rejected snapshot is a typed no-op ([`WantedRestoreError`]): not one
    /// field changes, and the queued events stay. On success the state is
    /// exactly the snapshot's, so the response is re-established from it
    /// alone: active waves are dropped (the payload does not carry them;
    /// reconcile units with [`Self::pending_spawns`]), the wave timer restarts
    /// at zero and the pending event queue is cleared. The next wave id stays
    /// monotonic, so an id is never reused across a restore.
    pub fn restore(&mut self, snapshot: WantedSnapshot) -> Result<(), WantedRestoreError> {
        self.check_snapshot(&snapshot)?;
        self.level = u32::from(snapshot.level);
        self.heat = snapshot.heat;
        self.hidden = snapshot.hidden;
        self.search_center = Vec3::new(
            snapshot.search_center[0],
            snapshot.search_center[1],
            snapshot.search_center[2],
        );
        self.evasion_time = snapshot.search_time;
        self.outside_time = snapshot.escape_time;
        self.evading = snapshot.evading;
        self.waves.clear();
        self.wave_timer = 0.0;
        self.events.clear();
        Ok(())
    }

    /// Why `snapshot` cannot be adopted by [`Self::restore`], if it cannot.
    fn check_snapshot(&self, snapshot: &WantedSnapshot) -> Result<(), WantedRestoreError> {
        if u32::from(snapshot.level) > MAX_STARS {
            return Err(WantedRestoreError::LevelOutOfRange);
        }
        let heat_cap = self.rules.max_heat();
        if !snapshot.heat.is_finite() || !(0.0..=heat_cap).contains(&snapshot.heat) {
            return Err(WantedRestoreError::HeatOutOfRange);
        }
        let centre = Vec3::new(
            snapshot.search_center[0],
            snapshot.search_center[1],
            snapshot.search_center[2],
        );
        if !position_is_finite(centre) {
            return Err(WantedRestoreError::SearchCenterNotFinite);
        }
        let time_cap = self.rules.escape_delay.max(self.rules.evasion_delay);
        if !capped_time(snapshot.search_time, time_cap)
            || !capped_time(snapshot.escape_time, time_cap)
        {
            return Err(WantedRestoreError::TimerOutOfRange);
        }
        if snapshot.evading && snapshot.level == 0 {
            return Err(WantedRestoreError::Inconsistent);
        }
        if self.level_for_heat(snapshot.heat) != u32::from(snapshot.level) {
            return Err(WantedRestoreError::Inconsistent);
        }
        Ok(())
    }

    // -- Internals ---------------------------------------------------------

    /// Heat decays while evading; the level follows the heat and higher-level
    /// waves are withdrawn as it drops.
    fn decay(&mut self, dt: f32) {
        let from = self.level;
        let heat = (self.heat - self.rules.decay_per_second * dt).max(0.0);
        let to = self.level_for_heat(heat);
        if to == 0 {
            self.clear(ClearReason::Waited);
            return;
        }
        self.heat = heat;
        if to < from {
            self.level = to;
            self.push_event(WantedEvent::Deescalated { from, to });
            self.despawn_waves_above(to);
        }
    }

    /// Spawns a reinforcement wave once per interval while pursuing.
    fn reinforce(&mut self, dt: f32) {
        self.wave_timer += dt;
        while self.wave_timer >= self.rules.wave_interval && self.waves.len() < self.rules.max_waves
        {
            self.wave_timer -= self.rules.wave_interval;
            self.spawn_wave();
        }
        // At the cap the timer must not bank an unbounded backlog.
        if self.waves.len() >= self.rules.max_waves {
            self.wave_timer = self.wave_timer.min(self.rules.wave_interval);
        }
    }

    fn begin_pursuit(&mut self) {
        self.evasion_time = 0.0;
        self.outside_time = 0.0;
        self.evading = false;
        // The first wave of a fresh pursuit arrives on the next tick.
        self.wave_timer = self.rules.wave_interval;
    }

    fn spawn_wave(&mut self) {
        let index = self.next_wave;
        self.next_wave = self.next_wave.saturating_add(1);
        let level = self.level.max(1);
        self.waves.push(Wave::new(index, level));
        self.push_event(WantedEvent::WaveSpawned { index, level });
    }

    /// Withdraws every wave above `level`, newest wave first.
    fn despawn_waves_above(&mut self, level: u32) {
        if !self.waves.iter().any(|wave| wave.level > level) {
            return;
        }
        let mut removed = Vec::new();
        self.waves.retain(|wave| {
            if wave.level > level {
                removed.push(wave.index);
                false
            } else {
                true
            }
        });
        removed.sort_unstable_by(|a, b| b.cmp(a));
        for index in removed {
            self.push_event(WantedEvent::WaveDespawned { index });
        }
    }

    /// Clears to zero: withdraws every wave and reports the level drop.
    fn clear(&mut self, reason: ClearReason) {
        let from = self.level;
        self.level = 0;
        self.heat = 0.0;
        if self.evading {
            self.evading = false;
            self.push_event(WantedEvent::EvasionEnded);
        }
        self.evasion_time = 0.0;
        self.outside_time = 0.0;
        self.wave_timer = 0.0;
        if from > 0 {
            self.push_event(WantedEvent::Deescalated { from, to: 0 });
        }
        self.despawn_waves_above(0);
        self.push_event(WantedEvent::Cleared { reason });
    }

    fn level_for_heat(&self, heat: f32) -> u32 {
        let mut level = 0;
        for threshold in self.rules.star_thresholds {
            if heat >= threshold {
                level += 1;
            } else {
                break;
            }
        }
        level.min(MAX_STARS)
    }

    /// Heat placed inside a star's band, so a forced level does not drop the
    /// instant decay starts.
    fn heat_for_level(&self, level: u32) -> f32 {
        let level = level.min(MAX_STARS);
        if level == 0 {
            return 0.0;
        }
        let index = level as usize - 1;
        let lower = self.rules.star_thresholds[index];
        let upper = if level == MAX_STARS {
            self.rules.max_heat()
        } else {
            self.rules.star_thresholds[index + 1]
        };
        ((lower + upper) * 0.5).clamp(lower, upper)
    }

    fn push_event(&mut self, event: WantedEvent) {
        if self.events.len() >= MAX_PENDING_EVENTS {
            self.events.remove(0);
        }
        self.events.push(event);
    }
}

fn position_is_finite(position: Vec3) -> bool {
    position.x.is_finite() && position.y.is_finite() && position.z.is_finite()
}

/// A saved timer value the tick could have produced: finite and inside the cap.
fn capped_time(value: f32, cap: f32) -> bool {
    value.is_finite() && (0.0..=cap).contains(&value)
}

/// Ground-plane distance, computed in `f64` so huge coordinates cannot
/// overflow to infinity before the comparison.
fn distance_xz(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x as f64 - b.x as f64;
    let dz = a.z as f64 - b.z as f64;
    dx.hypot(dz) as f32
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use ow_math::Vec3;

    const DT: f32 = 1.0 / 60.0;

    /// Short timers so the state-machine tests stay fast.
    fn fast_rules() -> WantedRules {
        WantedRules {
            evasion_delay: 1.0,
            escape_delay: 3.0,
            decay_per_second: 1.0,
            wave_interval: 1.0,
            ..WantedRules::default()
        }
    }

    fn tick_seconds(wanted: &mut Wanted, seconds: f32, position: Vec3, hidden: bool) {
        let steps = (seconds / DT).round() as u32;
        for _ in 0..steps {
            wanted.tick(DT, position, hidden);
        }
    }

    fn events(wanted: &mut Wanted) -> Vec<WantedEvent> {
        wanted.drain_events().collect()
    }

    fn count_cleared(wanted: &mut Wanted, reason: ClearReason) -> usize {
        events(wanted)
            .into_iter()
            .filter(|event| *event == WantedEvent::Cleared { reason })
            .count()
    }

    // -- Escalation --------------------------------------------------------

    #[test]
    fn crimes_escalate_through_the_star_thresholds() {
        let mut wanted = Wanted::new();
        assert_eq!(wanted.level(), 0);

        wanted.report_crime(Crime::Gunfire); // 1.0 -> star 1
        assert_eq!(wanted.level(), 1);
        wanted.add_crime(2.0); // 3.0 -> star 2
        assert_eq!(wanted.level(), 2);
        wanted.add_crime(3.0); // 6.0 -> star 3
        assert_eq!(wanted.level(), 3);
        wanted.add_crime(4.0); // 10.0 -> star 4
        assert_eq!(wanted.level(), 4);
        wanted.add_crime(6.0); // 16.0 -> star 5
        assert_eq!(wanted.level(), 5);

        let escalations: Vec<u32> = events(&mut wanted)
            .into_iter()
            .filter_map(|event| match event {
                WantedEvent::Escalated { to, .. } => Some(to),
                _ => None,
            })
            .collect();
        assert_eq!(escalations, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn huge_crime_values_saturate_at_the_cap() {
        let mut wanted = Wanted::new();
        wanted.add_crime(f32::MAX);
        assert_eq!(wanted.level(), MAX_STARS);
        assert!(wanted.heat().is_finite());
        assert_eq!(wanted.heat(), wanted.rules().max_heat());
    }

    #[test]
    fn forced_level_is_clamped_and_still_decays() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(u32::MAX);
        assert_eq!(wanted.level(), MAX_STARS);

        // The mission forced it, but the module decides when it goes away.
        tick_seconds(&mut wanted, 9.5, Vec3::ZERO, true);
        assert!(
            wanted.level() < MAX_STARS,
            "a forced level must still decay: {}",
            wanted.level()
        );
    }

    #[test]
    fn forcing_a_lower_level_reports_deescalation_and_withdraws_waves() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(5);
        wanted.tick(DT, Vec3::ZERO, false);
        tick_seconds(&mut wanted, 1.05, Vec3::ZERO, false);
        let active: Vec<u32> = wanted.waves().iter().map(|wave| wave.index).collect();
        assert_eq!(active.len(), 2, "two level-5 waves are active");
        let _ = events(&mut wanted);

        wanted.force_level(2);

        assert_eq!(wanted.level(), 2);
        assert!(
            wanted.waves().is_empty(),
            "waves above the new level must despawn in the same call"
        );
        let dropped = events(&mut wanted);
        assert_eq!(
            dropped,
            vec![
                WantedEvent::Deescalated { from: 5, to: 2 },
                WantedEvent::WaveDespawned { index: active[1] },
                WantedEvent::WaveDespawned { index: active[0] },
            ],
            "one Deescalated, then the despawns newest wave first"
        );
        assert!(
            !dropped
                .iter()
                .any(|event| matches!(event, WantedEvent::Escalated { .. })),
            "a drop is never an escalation"
        );
    }

    #[test]
    fn forcing_a_higher_level_reports_escalation() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(2);
        let _ = events(&mut wanted);

        wanted.force_level(5);

        assert_eq!(wanted.level(), 5);
        assert_eq!(
            events(&mut wanted),
            vec![WantedEvent::Escalated { from: 2, to: 5 }]
        );
    }

    #[test]
    fn forcing_the_same_level_reports_nothing() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(3);
        wanted.tick(DT, Vec3::ZERO, false);
        let waves = wanted.waves().len();
        let _ = events(&mut wanted);

        wanted.force_level(3);

        assert_eq!(wanted.level(), 3);
        assert_eq!(wanted.waves().len(), waves, "a no-op keeps the response");
        assert!(events(&mut wanted).is_empty());
    }

    #[test]
    fn checkpoint_round_trip_keeps_the_forced_level() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(4);
        wanted.tick(DT, Vec3::ZERO, false);

        // A checkpoint stores the star level; a restart restores it into a
        // fresh authority (mission.rs rebuilds `Wanted::new()` then forces).
        let saved = wanted.level();
        let mut restored = Wanted::new();
        restored.force_level(saved);
        assert_eq!(restored.level(), saved);
        assert!(
            restored.heat() > 0.0,
            "a restored level must sit in its star band, not at zero heat"
        );

        // The in-memory round trip keeps the level and the live response.
        let clone = wanted.clone();
        assert_eq!(clone.level(), wanted.level());
        assert_eq!(clone.waves(), wanted.waves());
    }

    // -- Evasion and clearance --------------------------------------------

    #[test]
    fn escape_decays_the_level_after_the_evasion_delay() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(2);

        tick_seconds(&mut wanted, 0.5, Vec3::ZERO, false);
        assert_eq!(wanted.level(), 2, "visible: no decay");

        tick_seconds(&mut wanted, 0.5, Vec3::ZERO, true);
        assert_eq!(wanted.level(), 2, "hidden but still inside the delay");

        tick_seconds(&mut wanted, 5.0, Vec3::ZERO, true);
        assert_eq!(wanted.level(), 0);
        assert_eq!(wanted.phase(), WantedPhase::Calm);
        assert_eq!(count_cleared(&mut wanted, ClearReason::Waited), 1);
    }

    #[test]
    fn leaving_the_area_clears_after_the_escape_delay() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(5);
        wanted.tick(DT, Vec3::ZERO, false); // establish the search centre
        let far = Vec3::new(1_000.0, 0.0, 0.0);
        // A hair past the delay: f32 accumulation of 1/60 steps rounds down.
        tick_seconds(&mut wanted, 3.2, far, true);
        assert_eq!(wanted.level(), 0);
        assert_eq!(count_cleared(&mut wanted, ClearReason::LeftArea), 1);
    }

    #[test]
    fn being_seen_again_stops_the_decay() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(3);
        tick_seconds(&mut wanted, 1.5, Vec3::ZERO, true);
        assert!(wanted.phase() == WantedPhase::Evasion);
        let level = wanted.level();
        tick_seconds(&mut wanted, 1.0, Vec3::ZERO, false);
        assert_eq!(wanted.level(), level, "seen again: decay stops");
        assert!(wanted.phase() == WantedPhase::Pursuit);
        assert!(events(&mut wanted).contains(&WantedEvent::EvasionEnded));
    }

    #[test]
    fn no_escalation_while_hidden() {
        let mut wanted = Wanted::new();
        wanted.tick(DT, Vec3::ZERO, true);
        wanted.report_crime(Crime::CopKilled);
        assert_eq!(wanted.level(), 0);
        assert_eq!(wanted.heat(), 0.0);

        wanted.force_level(2);
        wanted.tick(DT, Vec3::ZERO, true);
        wanted.add_crime(1_000.0);
        assert_eq!(wanted.level(), 2, "hidden crimes cannot escalate");
    }

    #[test]
    fn bribe_clears_instantly_and_charges_per_star() {
        let mut wanted = Wanted::new();
        wanted.force_level(3);
        wanted.tick(DT, Vec3::ZERO, false);
        let cost = wanted.bribe_cost();
        assert_eq!(cost, 3 * WantedRules::default().bribe_per_star);

        assert_eq!(wanted.try_bribe(cost as i64 - 1), None);
        assert_eq!(wanted.level(), 3, "short money changes nothing");
        assert_eq!(wanted.try_bribe(-1), None);
        assert_eq!(wanted.level(), 3, "negative money cannot pay");

        assert_eq!(wanted.try_bribe(cost as i64), Some(cost));
        assert_eq!(wanted.level(), 0);
        assert!(wanted.waves().is_empty());
        assert_eq!(count_cleared(&mut wanted, ClearReason::Paid), 1);
    }

    // -- Waves -------------------------------------------------------------

    #[test]
    fn waves_spawn_and_despawn_in_deterministic_order() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(3);
        wanted.tick(DT, Vec3::ZERO, false);

        assert_eq!(wanted.waves().len(), 1);
        let first = &wanted.waves()[0];
        assert_eq!((first.index, first.level), (0, 3));
        let spawned: Vec<(UnitKind, u32)> = first
            .slots()
            .iter()
            .map(|slot| (slot.kind, slot.slot))
            .collect();
        assert_eq!(
            spawned,
            vec![
                (UnitKind::Cruiser, 0),
                (UnitKind::Cruiser, 1),
                (UnitKind::FootCop, 0),
                (UnitKind::FootCop, 1),
                (UnitKind::FootCop, 2),
                (UnitKind::FootCop, 3),
            ],
            "cruisers first, then foot cops, each by slot"
        );
        assert_eq!(first.cruisers(), 2);
        assert_eq!(first.foot_cops(), 4);
        let flattened: Vec<SpawnSlot> = wanted.pending_spawns().collect();
        assert_eq!(flattened, first.slots());

        // One reinforcement per interval.
        tick_seconds(&mut wanted, 1.05, Vec3::ZERO, false);
        assert_eq!(wanted.waves().len(), 2);
        assert_eq!(wanted.waves()[1].index, 1);

        // Clearing withdraws newest first.
        wanted.force_level(0);
        assert!(wanted.waves().is_empty());
        let despawns: Vec<u32> = events(&mut wanted)
            .into_iter()
            .filter_map(|event| match event {
                WantedEvent::WaveDespawned { index } => Some(index),
                _ => None,
            })
            .collect();
        assert_eq!(despawns, vec![1, 0]);
    }

    #[test]
    fn waves_follow_the_level_down() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(5);
        wanted.tick(DT, Vec3::ZERO, false);
        assert_eq!(wanted.waves()[0].level, 5);

        // Decay drops the level below the wave's and withdraws it.
        tick_seconds(&mut wanted, 10.0, Vec3::ZERO, true);
        assert!(wanted.level() < 5);
        assert!(wanted
            .waves()
            .iter()
            .all(|wave| wave.level <= wanted.level()));
    }

    #[test]
    fn max_waves_caps_the_response() {
        let rules = WantedRules {
            max_waves: 2,
            ..fast_rules()
        };
        let mut wanted = Wanted::with_rules(rules);
        wanted.force_level(4);
        tick_seconds(&mut wanted, 5.0, Vec3::ZERO, false);
        assert_eq!(wanted.waves().len(), 2);
    }

    #[test]
    fn identical_sessions_produce_identical_events() {
        fn run() -> (Vec<WantedEvent>, Vec<Wave>) {
            let mut wanted = Wanted::with_rules(fast_rules());
            wanted.force_level(3);
            tick_seconds(&mut wanted, 0.5, Vec3::ZERO, false);
            tick_seconds(&mut wanted, 0.5, Vec3::ZERO, false);
            tick_seconds(&mut wanted, 1.5, Vec3::ZERO, true);
            wanted.add_crime(1.0);
            let events = wanted.drain_events().collect();
            (events, wanted.waves().to_vec())
        }
        assert_eq!(run(), run());
    }

    // -- Hostile input -----------------------------------------------------

    #[test]
    fn non_finite_position_is_ignored_for_the_tick() {
        let mut wanted = Wanted::new();
        wanted.force_level(2);
        wanted.tick(DT, Vec3::new(4.0, 0.0, 0.0), false);
        let centre = wanted.search_center();
        let level = wanted.level();
        let time = wanted.search_time();

        wanted.tick(1.0, Vec3::new(f32::NAN, 0.0, 0.0), true);
        assert_eq!(wanted.search_center(), centre);
        assert_eq!(wanted.level(), level);
        assert_eq!(wanted.search_time(), time);
        assert!(!wanted.hidden(), "the ignored tick must not flip the flag");
    }

    #[test]
    fn hostile_crime_values_add_nothing() {
        let mut wanted = Wanted::new();
        wanted.add_crime(2.0);
        let heat = wanted.heat();
        wanted.add_crime(-10.0);
        wanted.add_crime(f32::NAN);
        wanted.add_crime(f32::INFINITY);
        assert_eq!(wanted.heat(), heat);
    }

    #[test]
    fn hostile_rules_fall_back_to_defaults() {
        let defaults = WantedRules::default();
        let wanted = Wanted::with_rules(WantedRules {
            star_thresholds: [f32::NAN; MAX_STARS as usize],
            evasion_delay: f32::NAN,
            escape_delay: -1.0,
            decay_per_second: 0.0,
            search_radius: 0.0,
            wave_interval: f32::INFINITY,
            max_waves: usize::MAX,
            bribe_per_star: u32::MAX,
        });
        let rules = wanted.rules();
        assert_eq!(rules.star_thresholds, defaults.star_thresholds);
        assert_eq!(rules.evasion_delay, defaults.evasion_delay);
        assert_eq!(rules.escape_delay, defaults.escape_delay);
        assert_eq!(rules.decay_per_second, defaults.decay_per_second);
        assert_eq!(rules.search_radius, defaults.search_radius);
        assert_eq!(rules.wave_interval, defaults.wave_interval);
        assert_eq!(rules.max_waves, MAX_WAVES);
        assert_eq!(rules.bribe_per_star, MAX_BRIBE_PER_STAR);
        assert!(rules.max_heat().is_finite());
    }

    #[test]
    fn a_non_increasing_threshold_ladder_is_rejected() {
        let defaults = WantedRules::default();
        let wanted = Wanted::with_rules(WantedRules {
            // Positive and finite, but not increasing.
            star_thresholds: [1.0, 1.0, 2.0, 3.0, 4.0],
            ..WantedRules::default()
        });
        assert_eq!(wanted.rules().star_thresholds, defaults.star_thresholds);

        // A zero first threshold would make star 1 impossible to decay.
        let wanted = Wanted::with_rules(WantedRules {
            star_thresholds: [0.0, 1.0, 2.0, 3.0, 4.0],
            ..WantedRules::default()
        });
        assert_eq!(wanted.rules().star_thresholds, defaults.star_thresholds);
    }

    #[test]
    fn non_finite_dt_advances_nothing() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(2);
        wanted.tick(f32::NAN, Vec3::ZERO, true);
        assert_eq!(wanted.search_time(), 0.0);
        wanted.tick(f32::INFINITY, Vec3::ZERO, true);
        assert_eq!(wanted.search_time(), 0.0);
        wanted.tick(-1.0, Vec3::ZERO, true);
        assert_eq!(wanted.search_time(), 0.0);
    }

    // -- Save restore ------------------------------------------------------

    /// The save payload for `wanted`, exactly as `FreeRoam::write_save` builds it.
    fn snapshot(wanted: &Wanted) -> WantedSnapshot {
        WantedSnapshot {
            level: wanted.level() as u8,
            heat: wanted.heat(),
            search_center: [
                wanted.search_center().x,
                wanted.search_center().y,
                wanted.search_center().z,
            ],
            search_time: wanted.search_time(),
            escape_time: wanted.escape_time(),
            hidden: wanted.hidden(),
            evading: wanted.phase() == WantedPhase::Evasion,
        }
    }

    /// Bitwise equality of every field a snapshot carries.
    fn assert_same_state(a: &Wanted, b: &Wanted) {
        assert_eq!(a.level(), b.level(), "level");
        assert_eq!(a.heat().to_bits(), b.heat().to_bits(), "heat");
        assert_eq!(
            a.search_time().to_bits(),
            b.search_time().to_bits(),
            "search time"
        );
        assert_eq!(
            a.escape_time().to_bits(),
            b.escape_time().to_bits(),
            "escape time"
        );
        assert_eq!(
            a.search_center().x.to_bits(),
            b.search_center().x.to_bits(),
            "search centre x"
        );
        assert_eq!(
            a.search_center().y.to_bits(),
            b.search_center().y.to_bits(),
            "search centre y"
        );
        assert_eq!(
            a.search_center().z.to_bits(),
            b.search_center().z.to_bits(),
            "search centre z"
        );
        assert_eq!(a.hidden(), b.hidden(), "hidden");
        assert_eq!(a.phase(), b.phase(), "phase");
    }

    #[test]
    fn a_live_snapshot_round_trips_bit_exactly() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(3);
        wanted.tick(DT, Vec3::new(7.0, 0.0, -3.0), false);
        // Hidden and outside the search area: both timers accumulate and the
        // heat decays once evasion starts.
        tick_seconds(&mut wanted, 1.2, Vec3::new(7.0, 0.0, 200.0), true);
        assert_eq!(wanted.phase(), WantedPhase::Evasion);
        assert!(wanted.search_time() > 0.0);
        assert!(wanted.escape_time() > 0.0);
        let saved = snapshot(&wanted);

        // A live target with another level, a queued wave and a queued event.
        let mut restored = Wanted::with_rules(fast_rules());
        restored.force_level(1);
        tick_seconds(&mut restored, 1.1, Vec3::ZERO, false);
        assert!(!restored.waves().is_empty());
        assert!(!restored.events().is_empty());

        restored
            .restore(saved)
            .expect("a state the authority can reach restores");

        assert_same_state(&wanted, &restored);
        // The response is not part of the payload: it restarts from the
        // snapshot alone instead of keeping the target's old waves/events.
        assert!(restored.waves().is_empty());
        assert!(restored.events().is_empty());
    }

    #[test]
    fn a_corrupt_snapshot_is_rejected_without_changing_anything() {
        let mut wanted = Wanted::with_rules(fast_rules());
        wanted.force_level(3);
        wanted.tick(DT, Vec3::new(7.0, 0.0, -3.0), false);
        tick_seconds(&mut wanted, 0.5, Vec3::new(7.0, 0.0, 200.0), true);
        let before = wanted.clone();
        let good = snapshot(&wanted);
        let cap = wanted.rules().escape_delay.max(wanted.rules().evasion_delay);

        let rejected = [
            (
                WantedSnapshot {
                    level: MAX_STARS as u8 + 1,
                    ..good
                },
                WantedRestoreError::LevelOutOfRange,
            ),
            (
                WantedSnapshot {
                    heat: f32::NAN,
                    ..good
                },
                WantedRestoreError::HeatOutOfRange,
            ),
            (
                WantedSnapshot {
                    heat: -1.0,
                    ..good
                },
                WantedRestoreError::HeatOutOfRange,
            ),
            (
                WantedSnapshot {
                    heat: wanted.rules().max_heat() + 1.0,
                    ..good
                },
                WantedRestoreError::HeatOutOfRange,
            ),
            (
                WantedSnapshot {
                    search_center: [0.0, f32::INFINITY, 0.0],
                    ..good
                },
                WantedRestoreError::SearchCenterNotFinite,
            ),
            (
                WantedSnapshot {
                    search_time: f32::NAN,
                    ..good
                },
                WantedRestoreError::TimerOutOfRange,
            ),
            (
                WantedSnapshot {
                    escape_time: -1.0,
                    ..good
                },
                WantedRestoreError::TimerOutOfRange,
            ),
            (
                WantedSnapshot {
                    search_time: cap + 1.0,
                    ..good
                },
                WantedRestoreError::TimerOutOfRange,
            ),
            (
                WantedSnapshot {
                    level: 0,
                    heat: 0.0,
                    evading: true,
                    ..good
                },
                WantedRestoreError::Inconsistent,
            ),
            (
                WantedSnapshot { level: 1, ..good },
                WantedRestoreError::Inconsistent,
            ),
        ];
        for (bad, error) in rejected {
            assert_eq!(wanted.restore(bad), Err(error), "for {bad:?}");
            assert_same_state(&wanted, &before);
            assert_eq!(wanted.waves(), before.waves(), "a rejection keeps waves");
            assert_eq!(
                wanted.events(),
                before.events(),
                "a rejection keeps queued events"
            );
        }
    }
}
