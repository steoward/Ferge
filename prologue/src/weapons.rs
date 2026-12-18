//! Hitscan weapons: spread, recoil, ammunition and damage resolution.
//!
//! Damage is resolved by raycasting the level and every actor capsule, picking
//! the nearest hit. There is no projectile simulation — GTA's firearms in the
//! mission range are hitscan, and it keeps the 60 Hz loop deterministic.
//!
//! Feel is layered on top of the raw numbers:
//! - [`Recoil`] is a deterministic spring-damper fed by a per-shot impulse, so
//!   aim punch recovers smoothly instead of snapping back. It is integrated in
//!   closed form, so the result depends on elapsed time, not on tick size.
//! - Bloom grows while the trigger is down and decays over time, widening the
//!   cone between shots. Only the first shot from a fully settled weapon (bloom
//!   exactly zero) keeps full base accuracy.
//! - [`WeaponEvent`] turns shots, reloads and (via [`Weapon::record_hit`]) hits
//!   into a small enum the mission and FX layer can consume.
//!
//! [`WeaponClass`] is the weapon catalog: every class owns its spec, fire mode,
//! recoil, bloom and delivery (hitscan, explosive [`Blast`], or a melee
//! reach-and-cone with no ray). [`Loadout`] carries one weapon per class and
//! [`ClassPickup`] feeds it. The legacy [`WeaponKind`]/[`Inventory`] API is kept
//! unchanged for the mission's three kind-keyed slots.

use ow_math::Vec3;

use crate::collision::{dist_xz, ray_capsule, raycast_level};
use crate::level::Level;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponKind {
    Pistol,
    Rifle,
    /// Close-range weapon that lives in [`WeaponSlot::Pickup`] by default.
    Shotgun,
}

impl WeaponKind {
    /// The class this legacy kind belongs to.
    pub fn class(self) -> WeaponClass {
        match self {
            WeaponKind::Pistol => WeaponClass::Pistol,
            WeaponKind::Rifle => WeaponClass::Rifle,
            WeaponKind::Shotgun => WeaponClass::Shotgun,
        }
    }

    /// Inventory slot this weapon belongs to by default.
    pub fn default_slot(self) -> WeaponSlot {
        match self {
            WeaponKind::Pistol => WeaponSlot::Pistol,
            WeaponKind::Rifle => WeaponSlot::Carbine,
            WeaponKind::Shotgun => WeaponSlot::Pickup,
        }
    }

    pub fn spec(self) -> WeaponSpec {
        self.class().spec()
    }

    /// Per-shot recoil impulse `(pitch, yaw)` in radians per second, fed into
    /// the spring-damper. The carbine kicks harder per shot than the pistol.
    pub fn recoil_impulse(self) -> (f32, f32) {
        self.class().recoil_impulse()
    }

    /// Bloom gained per shot, in 0..1 units.
    pub fn bloom_per_shot(self) -> f32 {
        self.class().bloom_per_shot()
    }

    /// Bloom units recovered per second.
    pub fn bloom_decay(self) -> f32 {
        self.class().bloom_decay()
    }

    /// Spread multiplier at full bloom.
    pub fn max_bloom_mult(self) -> f32 {
        self.class().max_bloom_mult()
    }

    /// Fire mode the weapon ships with.
    pub fn default_fire_mode(self) -> FireMode {
        self.class().fire_mode()
    }
}

/// Behavioural class of a weapon: the catalog entry that owns its numbers.
///
/// The three legacy [`WeaponKind`]s map to [`WeaponClass::Pistol`],
/// [`WeaponClass::Rifle`] and [`WeaponClass::Shotgun`], so the mission keeps
/// working through the same enums. The other classes are reached through
/// [`Weapon::of_class`] and the class-keyed [`Loadout`].
///
/// The class also selects the delivery:
/// - firearms are hitscan rays resolved by [`hitscan`] (the shotgun still fires
///   one ray: pellet fanning is not modelled);
/// - [`WeaponClass::Explosive`] delivers a [`Blast`], resolved radially against
///   the level colliders and the actors the caller passes in;
/// - [`WeaponClass::Melee`] has **no ray**: it resolves a short ground-plane
///   cone through [`melee_strike`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WeaponClass {
    Pistol,
    Smg,
    Rifle,
    Sniper,
    Shotgun,
    Explosive,
    Melee,
}

impl WeaponClass {
    pub const COUNT: usize = 7;
    pub const ALL: [WeaponClass; Self::COUNT] = [
        Self::Pistol,
        Self::Smg,
        Self::Rifle,
        Self::Sniper,
        Self::Shotgun,
        Self::Explosive,
        Self::Melee,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Pistol),
            1 => Some(Self::Smg),
            2 => Some(Self::Rifle),
            3 => Some(Self::Sniper),
            4 => Some(Self::Shotgun),
            5 => Some(Self::Explosive),
            6 => Some(Self::Melee),
            _ => None,
        }
    }

    /// The class's numbers. Falloff, spread and the headshot multiplier are the
    /// same [`WeaponSpec`] fields every weapon uses; the values for the three
    /// legacy classes are exactly the ones the shipped mission was tuned with.
    pub fn spec(self) -> WeaponSpec {
        match self {
            Self::Pistol => WeaponSpec {
                name: "COMBAT PISTOL",
                damage: 34.0,
                headshot_mult: 2.0,
                rpm: 260.0,
                magazine: 12,
                reserve: 120,
                spread_hip: 0.030,
                spread_aim: 0.007,
                recoil_pitch: 0.030,
                recoil_yaw: 0.008,
                range: 90.0,
                reload_time: 1.45,
            },
            Self::Smg => WeaponSpec {
                name: "MICRO SMG",
                damage: 18.0,
                headshot_mult: 1.75,
                rpm: 900.0,
                magazine: 30,
                reserve: 180,
                spread_hip: 0.026,
                spread_aim: 0.009,
                recoil_pitch: 0.010,
                recoil_yaw: 0.004,
                range: 80.0,
                reload_time: 1.7,
            },
            Self::Rifle => WeaponSpec {
                name: "CARBINE RIFLE",
                damage: 25.0,
                headshot_mult: 2.0,
                rpm: 620.0,
                magazine: 30,
                reserve: 240,
                spread_hip: 0.022,
                spread_aim: 0.0045,
                recoil_pitch: 0.014,
                recoil_yaw: 0.005,
                range: 140.0,
                reload_time: 2.1,
            },
            Self::Sniper => WeaponSpec {
                name: "MARKSMAN RIFLE",
                damage: 110.0,
                headshot_mult: 2.5,
                rpm: 48.0,
                magazine: 5,
                reserve: 25,
                spread_hip: 0.075,
                spread_aim: 0.0012,
                recoil_pitch: 0.090,
                recoil_yaw: 0.018,
                range: 400.0,
                reload_time: 3.0,
            },
            Self::Shotgun => WeaponSpec {
                name: "PUMP SHOTGUN",
                damage: 55.0,
                headshot_mult: 1.5,
                rpm: 75.0,
                magazine: 6,
                reserve: 36,
                spread_hip: 0.055,
                spread_aim: 0.040,
                recoil_pitch: 0.060,
                recoil_yaw: 0.020,
                range: 40.0,
                reload_time: 2.6,
            },
            Self::Explosive => WeaponSpec {
                name: "ROCKET LAUNCHER",
                damage: 90.0,
                headshot_mult: 1.0,
                rpm: 40.0,
                magazine: 1,
                reserve: 4,
                spread_hip: 0.020,
                spread_aim: 0.010,
                recoil_pitch: 0.100,
                recoil_yaw: 0.020,
                range: 200.0,
                reload_time: 2.8,
            },
            Self::Melee => WeaponSpec {
                name: "PATROL BATON",
                damage: 26.0,
                headshot_mult: 1.0,
                rpm: 110.0,
                magazine: 1,
                reserve: 0,
                spread_hip: 0.0,
                spread_aim: 0.0,
                recoil_pitch: 0.0,
                recoil_yaw: 0.0,
                range: MELEE_REACH.reach,
                reload_time: 0.0,
            },
        }
    }

    /// Fire mode the class ships with.
    pub fn fire_mode(self) -> FireMode {
        match self {
            Self::Smg | Self::Rifle => FireMode::Auto,
            Self::Pistol | Self::Sniper | Self::Shotgun | Self::Explosive | Self::Melee => {
                FireMode::Semi
            }
        }
    }

    /// Per-shot recoil impulse `(pitch, yaw)` in radians per second.
    ///
    /// Every value stays far below [`Recoil::MAX_KICK`], so the boundary cap
    /// never touches legitimate fire.
    pub fn recoil_impulse(self) -> (f32, f32) {
        match self {
            Self::Pistol => (0.30, 0.10),
            Self::Smg => (0.16, 0.05),
            Self::Rifle => (0.42, 0.14),
            Self::Sniper => (0.95, 0.24),
            Self::Shotgun => (0.65, 0.22),
            Self::Explosive => (1.20, 0.30),
            Self::Melee => (0.06, 0.02),
        }
    }

    /// Bloom gained per shot, in 0..1 units.
    pub fn bloom_per_shot(self) -> f32 {
        match self {
            Self::Pistol => 0.20,
            Self::Smg => 0.09,
            Self::Rifle => 0.12,
            Self::Sniper => 0.60,
            Self::Shotgun => 0.35,
            Self::Explosive => 0.50,
            Self::Melee => 0.0,
        }
    }

    /// Bloom units recovered per second.
    pub fn bloom_decay(self) -> f32 {
        match self {
            Self::Pistol => 0.70,
            Self::Smg => 1.20,
            Self::Rifle => 0.80,
            Self::Sniper => 0.35,
            Self::Shotgun => 0.55,
            Self::Explosive => 0.50,
            Self::Melee => 1.0,
        }
    }

    /// Spread multiplier at full bloom.
    pub fn max_bloom_mult(self) -> f32 {
        match self {
            Self::Pistol => 2.2,
            Self::Smg => 2.5,
            Self::Rifle => 2.6,
            Self::Sniper => 1.6,
            Self::Shotgun => 1.8,
            Self::Explosive => 1.2,
            Self::Melee => 1.0,
        }
    }

    /// How the class delivers its damage.
    pub fn delivery(self) -> Delivery {
        match self {
            Self::Explosive => Delivery::Explosive {
                radius: BLAST_RADIUS,
            },
            Self::Melee => Delivery::Melee { reach: MELEE_REACH },
            Self::Pistol | Self::Smg | Self::Rifle | Self::Sniper | Self::Shotgun => {
                Delivery::Hitscan
            }
        }
    }

    /// Whether firing consumes a round. Melee is the only class that does not:
    /// its swing is gated by the fire interval alone.
    pub fn uses_ammo(self) -> bool {
        self != Self::Melee
    }

    /// The legacy kind that carries this class through the kind-keyed APIs
    /// (save packing, [`Inventory`], [`WeaponEvent::Pickup`]).
    ///
    /// This is a compatibility tag, not an identity: several classes share one
    /// kind (the SMG and the sniper both report [`WeaponKind::Rifle`]), so a
    /// class weapon belongs in the class-keyed [`Loadout`] and must not be
    /// mixed into the kind-keyed [`Inventory`].
    pub fn legacy_kind(self) -> WeaponKind {
        match self {
            Self::Pistol => WeaponKind::Pistol,
            Self::Smg | Self::Rifle | Self::Sniper => WeaponKind::Rifle,
            Self::Shotgun | Self::Explosive | Self::Melee => WeaponKind::Shotgun,
        }
    }

    /// The blast this class delivers at `center`, or `None` when it is not
    /// explosive.
    pub fn blast(self, center: Vec3) -> Option<Blast> {
        match self.delivery() {
            Delivery::Explosive { radius } => Some(Blast {
                center,
                radius,
                damage: self.spec().damage,
            }),
            _ => None,
        }
    }

    /// The reach volume of a melee class, or `None` when the class has none.
    pub fn melee_reach(self) -> Option<MeleeReach> {
        match self.delivery() {
            Delivery::Melee { reach } => Some(reach),
            _ => None,
        }
    }
}

/// How a class delivers its damage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Delivery {
    /// A hitscan ray resolved by [`hitscan`] / [`fire`].
    Hitscan,
    /// Radial damage, resolved by [`Blast::resolve`].
    Explosive { radius: f32 },
    /// A reach-and-cone strike with no ray, resolved by [`melee_strike`].
    Melee { reach: MeleeReach },
}

/// Reach volume of a melee strike.
///
/// Policy (there is deliberately no ray): the strike is a ground-plane cone.
/// - `reach` is the maximum XZ distance from the attacker to the target's
///   capsule axis;
/// - `half_angle` is the maximum angle between the attacker's forward
///   (projected onto the ground plane) and the direction to the target;
/// - `vertical` is the maximum feet-to-feet height difference.
///
/// It does not test occlusion: a wall does not block a swing. That is the
/// documented contract, not an accident -- melee is resolved without a ray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeReach {
    pub reach: f32,
    pub half_angle: f32,
    pub vertical: f32,
}

/// Blast radius of the explosive class, in metres.
pub const BLAST_RADIUS: f32 = 6.0;

/// Reach volume of the melee class: a 45 degree half-angle cone, 1.8 m deep,
/// with at most 1.2 m of feet-to-feet vertical separation.
pub const MELEE_REACH: MeleeReach = MeleeReach {
    reach: 1.8,
    half_angle: std::f32::consts::FRAC_PI_4,
    vertical: 1.2,
};

#[derive(Clone, Copy, Debug)]
pub struct WeaponSpec {
    pub name: &'static str,
    pub damage: f32,
    pub headshot_mult: f32,
    pub rpm: f32,
    pub magazine: u32,
    pub reserve: u32,
    pub spread_hip: f32,
    pub spread_aim: f32,
    pub recoil_pitch: f32,
    pub recoil_yaw: f32,
    pub range: f32,
    pub reload_time: f32,
}

impl WeaponSpec {
    /// Cone half-angle with no bloom (the first-shot accuracy).
    pub fn base_spread(&self, aiming: bool) -> f32 {
        if aiming {
            self.spread_aim
        } else {
            self.spread_hip
        }
    }

    /// Seconds between shots at the nominal rate of fire.
    pub fn fire_interval(&self) -> f32 {
        60.0 / self.rpm.max(1.0)
    }

    /// Damage after distance falloff: full damage up close, then a linear
    /// drop to 45% at maximum range.
    ///
    /// Hostile values are contained: non-finite or non-positive damage returns
    /// zero, an unusable range disables falloff, and a non-finite distance
    /// counts as point blank.
    pub fn damage_at(&self, distance: f32) -> f32 {
        if !self.damage.is_finite() || self.damage <= 0.0 {
            return 0.0;
        }
        let range = if self.range.is_finite() && self.range > 0.0 {
            self.range
        } else {
            return self.damage;
        };
        let d = if distance.is_finite() {
            distance.max(0.0)
        } else {
            0.0
        };
        let start = range * 0.4;
        if d <= start {
            return self.damage;
        }
        let t = ((d - start) / (range - start)).clamp(0.0, 1.0);
        self.damage * (1.0 - 0.55 * t)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FireMode {
    /// One shot per trigger press.
    Semi,
    /// Keeps firing while the trigger is held.
    Auto,
}

/// Deterministic spring-damper recoil.
///
/// A shot adds angular velocity; the spring pulls the offset back to zero and
/// the damper bleeds off the velocity. Horizontal kick alternates direction
/// every shot, so the same input sequence always produces the same pattern.
#[derive(Clone, Copy, Debug)]
pub struct Recoil {
    /// Current aim offset in radians (positive pitch = aim up).
    pub pitch: f32,
    pub yaw: f32,
    pitch_vel: f32,
    yaw_vel: f32,
    /// Deterministic horizontal kick direction, flipped every shot.
    swing: f32,
}

impl Recoil {
    /// Spring stiffness (rad/s² per rad).
    pub const STIFFNESS: f32 = 170.0;
    /// Damping (rad/s per rad).
    pub const DAMPING: f32 = 19.0;
    /// Largest angular impulse accepted per axis, in radians per second.
    ///
    /// The hardest shipped weapon impulse is 0.65 rad/s, so this never touches
    /// legitimate fire. It keeps one hostile [`Self::kick`] from driving the
    /// spring into f32 overflow, and the accumulated velocity is capped to the
    /// same value so the spring can always settle again.
    pub const MAX_KICK: f32 = 10.0;
    /// Largest aim offset the spring state may carry, in radians. The public
    /// fields can be written directly; clamping them keeps the closed-form
    /// integration from overflowing.
    const MAX_OFFSET: f32 = 100.0;
    /// Largest frame time integrated in one call. Recovery is exponential, so
    /// anything past this is already at rest; clamping keeps a clock jump or a
    /// hostile `dt` from producing absurd angles or non-finite intermediates.
    const MAX_DT: f32 = 0.25;

    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one shot's angular impulse (radians per second).
    ///
    /// Boundary policy: non-finite or non-positive components are ignored, and
    /// the horizontal alternation only advances when a yaw impulse is actually
    /// applied, so a zero-yaw kick cannot desync the deterministic pattern. A
    /// finite impulse is capped at [`Self::MAX_KICK`], and the accumulated
    /// velocity is capped too (a poisoned velocity restarts from rest), so a
    /// hostile kick can never leave the finite range or wedge the settle
    /// state.
    pub fn kick(&mut self, pitch: f32, yaw: f32) {
        if pitch.is_finite() && pitch > 0.0 {
            self.pitch_vel = add_impulse(self.pitch_vel, pitch.min(Self::MAX_KICK));
        }
        if yaw.is_finite() && yaw > 0.0 {
            self.swing = -self.swing;
            self.yaw_vel = add_impulse(self.yaw_vel, yaw.min(Self::MAX_KICK) * self.swing);
        }
    }

    /// Advances the spring-damper recovery.
    ///
    /// The underdamped solution is integrated in closed form, so the result is
    /// independent of how elapsed time is split into ticks. `dt` is sanitized:
    /// non-finite input is ignored and large frames are clamped, so the cost is
    /// O(1) no matter what the caller passes.
    pub fn tick(&mut self, dt: f32) {
        if !dt.is_finite() {
            return;
        }
        let dt = dt.clamp(0.0, Self::MAX_DT);
        if dt <= 0.0 {
            return;
        }
        let alpha = Self::DAMPING * 0.5;
        let omega_d = (Self::STIFFNESS - alpha * alpha).max(0.0).sqrt();
        if omega_d <= 0.0 {
            return;
        }
        integrate_axis(&mut self.pitch, &mut self.pitch_vel, dt, alpha, omega_d);
        integrate_axis(&mut self.yaw, &mut self.yaw_vel, dt, alpha, omega_d);

        // Snap tiny residuals so a long session never accumulates drift.
        if self.pitch.abs() < 1e-5 && self.pitch_vel.abs() < 1e-4 {
            self.pitch = 0.0;
            self.pitch_vel = 0.0;
        }
        if self.yaw.abs() < 1e-5 && self.yaw_vel.abs() < 1e-4 {
            self.yaw = 0.0;
            self.yaw_vel = 0.0;
        }
    }

    /// Whether the spring has fully settled back to the rest pose.
    pub fn is_settled(&self) -> bool {
        self.pitch.abs() < 1e-5
            && self.yaw.abs() < 1e-5
            && self.pitch_vel.abs() < 1e-4
            && self.yaw_vel.abs() < 1e-4
    }
}

/// Exact solution of `x'' + 2·alpha·x' + omega²·x = 0` over `dt` (underdamped).
///
/// Position and velocity are updated together from the same closed form, which
/// makes the integration partition-independent and unconditionally stable.
/// The state is sanitized first: a poisoned axis resets to rest, and an absurd
/// but finite one is clamped into the documented range, so the result is
/// always finite.
fn integrate_axis(pos: &mut f32, vel: &mut f32, dt: f32, alpha: f32, omega_d: f32) {
    if !pos.is_finite() || !vel.is_finite() {
        // A poisoned spring resets to rest instead of staying NaN forever.
        *pos = 0.0;
        *vel = 0.0;
        return;
    }
    let x0 = (*pos).clamp(-Recoil::MAX_OFFSET, Recoil::MAX_OFFSET);
    let v0 = (*vel).clamp(-Recoil::MAX_KICK, Recoil::MAX_KICK);
    let decay = (-alpha * dt).exp();
    let (sin, cos) = (omega_d * dt).sin_cos();
    *pos = bounded(
        decay * (x0 * cos + ((v0 + alpha * x0) / omega_d) * sin),
        Recoil::MAX_OFFSET,
    );
    *vel = bounded(
        decay * (v0 * cos - ((Recoil::STIFFNESS * x0 + alpha * v0) / omega_d) * sin),
        Recoil::MAX_KICK,
    );
}

/// Clamps `value` into `[-limit, limit]`, replacing a non-finite value by zero.
fn bounded(value: f32, limit: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-limit, limit)
    } else {
        0.0
    }
}

/// Adds a capped impulse to a velocity, restarting from rest when the stored
/// velocity was poisoned.
fn add_impulse(vel: f32, impulse: f32) -> f32 {
    let base = if vel.is_finite() { vel } else { 0.0 };
    bounded(base + impulse, Recoil::MAX_KICK)
}

impl Default for Recoil {
    fn default() -> Self {
        Self {
            pitch: 0.0,
            yaw: 0.0,
            pitch_vel: 0.0,
            yaw_vel: 0.0,
            swing: 1.0,
        }
    }
}

/// Small event stream produced by the weapon for mission/FX consumption.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WeaponEvent {
    /// A round was fired; spawn a muzzle flash at the muzzle.
    MuzzleFlash,
    /// The shot hit level geometry.
    Impact { point: Vec3, normal: Vec3 },
    /// The shot hit the actor at `actor` (index into the target slice).
    ActorHit {
        actor: usize,
        point: Vec3,
        normal: Vec3,
        headshot: bool,
    },
    /// Trigger pulled but the weapon could not fire (empty or reloading).
    DryFire,
    ReloadStarted,
    ReloadFinished,
    /// A reload was cancelled before it finished. No rounds were loaded and
    /// the progress is discarded: a later reload starts from zero.
    ReloadCancelled,
    /// A ground pickup was collected. `slot` received the weapon itself when
    /// `ammo` is zero, otherwise `ammo` reserve rounds were added to it.
    Pickup {
        kind: WeaponKind,
        slot: WeaponSlot,
        ammo: u32,
    },
}

/// Typed result of one hitscan shot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Index into the target slice, `None` when level geometry was hit.
    pub actor: Option<usize>,
    pub point: Vec3,
    pub normal: Vec3,
    pub distance: f32,
    pub headshot: bool,
    /// Damage to apply to `actor`, already including falloff and headshot.
    pub damage: f32,
}

impl Hit {
    pub fn is_actor(&self) -> bool {
        self.actor.is_some()
    }

    /// Event the mission/FX layer can consume for this hit.
    pub fn event(&self) -> WeaponEvent {
        match self.actor {
            Some(actor) => WeaponEvent::ActorHit {
                actor,
                point: self.point,
                normal: self.normal,
                headshot: self.headshot,
            },
            None => WeaponEvent::Impact {
                point: self.point,
                normal: self.normal,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct Weapon {
    pub kind: WeaponKind,
    /// Class override for weapons built by [`Weapon::of_class`]. `None` keeps
    /// the legacy behaviour driven by [`Self::kind`].
    class: Option<WeaponClass>,
    pub in_magazine: u32,
    pub reserve: u32,
    /// Time accumulated toward the next shot. While the trigger is held the
    /// full debt is carried so a long frame is paid back over later shots;
    /// once released, at most one interval is banked.
    fire_accum: f32,
    reload_left: f32,
    /// Bloom from sustained fire, 0..1.
    pub bloom: f32,
    /// Spring-damper aim punch fed by every shot.
    pub recoil: Recoil,
    /// Selected fire mode.
    pub mode: FireMode,
    /// Trigger state last frame, used for semi-auto edge detection.
    trigger_latch: bool,
    /// Set when a held trigger must not fire (after a switch or a re-base):
    /// automatic fire waits for a release even though the trigger is down.
    trigger_blocked: bool,
    /// One press made while the weapon could not fire yet, spent when ready.
    queued_press: bool,
    /// Whether a dry click was already reported for this trigger hold.
    dry_reported: bool,
    events: Vec<WeaponEvent>,
    /// Events evicted from the bounded queue since construction.
    events_dropped: u32,
    pub shots_fired: u32,
    pub shots_hit: u32,
}

impl Weapon {
    /// Upper bound on queued events. When full, the oldest event is dropped and
    /// [`Self::events_dropped`] is incremented; the newest events are kept.
    const MAX_QUEUED_EVENTS: usize = 32;

    pub fn new(kind: WeaponKind) -> Self {
        Self::build(kind, None)
    }

    /// A weapon driven by the class catalog instead of a legacy kind.
    ///
    /// The stored [`Self::kind`] is [`WeaponClass::legacy_kind`], a
    /// compatibility tag for the kind-keyed APIs; [`Self::class`] is
    /// authoritative for the spec, fire mode, recoil and bloom.
    pub fn of_class(class: WeaponClass) -> Self {
        Self::build(class.legacy_kind(), Some(class))
    }

    fn build(kind: WeaponKind, class: Option<WeaponClass>) -> Self {
        let profile = class.unwrap_or_else(|| kind.class());
        let spec = profile.spec();
        Self {
            kind,
            class,
            in_magazine: spec.magazine,
            reserve: spec.reserve,
            fire_accum: spec.fire_interval(),
            reload_left: 0.0,
            bloom: 0.0,
            recoil: Recoil::new(),
            mode: profile.fire_mode(),
            trigger_latch: false,
            trigger_blocked: false,
            queued_press: false,
            dry_reported: false,
            events: Vec::new(),
            events_dropped: 0,
            shots_fired: 0,
            shots_hit: 0,
        }
    }

    /// The class driving this weapon: the explicit catalog class for a
    /// [`Self::of_class`] weapon, otherwise the legacy kind's class.
    pub fn class(&self) -> WeaponClass {
        self.class.unwrap_or_else(|| self.kind.class())
    }

    pub fn spec(&self) -> WeaponSpec {
        self.class().spec()
    }

    /// Seconds between shots at the nominal rate of fire.
    pub fn fire_interval(&self) -> f32 {
        self.spec().fire_interval()
    }

    pub fn is_reloading(&self) -> bool {
        self.reload_left > 0.0
    }

    pub fn reload_progress(&self) -> f32 {
        let total = self.spec().reload_time;
        if self.reload_left <= 0.0 || total <= 0.0 {
            return 1.0;
        }
        1.0 - (self.reload_left / total).clamp(0.0, 1.0)
    }

    pub fn can_fire(&self) -> bool {
        self.fire_accum >= self.fire_interval() - 1e-6
            && self.reload_left <= 0.0
            && (self.in_magazine > 0 || !self.class().uses_ammo())
    }

    pub fn begin_reload(&mut self) {
        if !self.class().uses_ammo() {
            // Melee has no magazine to refill; a swing is gated by the fire
            // interval alone, so a reload request is a documented no-op.
            return;
        }
        if self.is_reloading() || self.in_magazine >= self.spec().magazine || self.reserve == 0 {
            return;
        }
        self.reload_left = self.spec().reload_time;
        self.push_event(WeaponEvent::ReloadStarted);
    }

    /// Cancels a reload in progress. Returns whether one was cancelled.
    ///
    /// A cancelled reload loads nothing: the magazine keeps the rounds it had
    /// when the reload started, and all progress is discarded, so the next
    /// reload takes the full reload time again. A buffered trigger press is
    /// dropped as well, so the cancelled reload cannot fire later, and
    /// [`WeaponEvent::ReloadCancelled`] is queued for event-driven reload UI.
    /// Callers that invoke this directly (rather than through the inventory's
    /// switch) intentionally skip reload timing.
    pub fn cancel_reload(&mut self) -> bool {
        if self.reload_left <= 0.0 {
            return false;
        }
        self.reload_left = 0.0;
        self.queued_press = false;
        self.push_event(WeaponEvent::ReloadCancelled);
        true
    }

    /// Adds reserve rounds, saturating at `u32::MAX`.
    ///
    /// Returns how many rounds were actually accepted.
    pub fn add_reserve(&mut self, amount: u32) -> u32 {
        let before = self.reserve;
        self.reserve = self.reserve.saturating_add(amount);
        self.reserve - before
    }

    pub fn tick(&mut self, dt: f32) {
        // A non-finite frame time is a broken clock, not an instruction to
        // jump the simulation forward.
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let interval = self.fire_interval();
        self.fire_accum += dt;
        // While the trigger is held, keep every bit of accumulated time so a
        // hitch is paid back over the following shots. Once released, bank at
        // most one shot so idling cannot turn into a burst. A reload cannot
        // fire at all, so its time is capped too: otherwise holding the
        // trigger through a reload banks a whole magazine of shots and dumps
        // them at frame rate the moment it finishes.
        if !self.trigger_latch || self.reload_left > 0.0 {
            self.fire_accum = self.fire_accum.min(interval);
        }
        let bloom = if self.bloom.is_finite() { self.bloom } else { 0.0 };
        self.bloom = (bloom - dt * self.class().bloom_decay()).max(0.0);
        self.recoil.tick(dt);
        if self.reload_left > 0.0 {
            self.reload_left -= dt;
            if self.reload_left <= 0.0 {
                self.reload_left = 0.0;
                let spec = self.spec();
                let need = spec.magazine.saturating_sub(self.in_magazine);
                let take = need.min(self.reserve);
                self.in_magazine += take;
                self.reserve -= take;
                self.push_event(WeaponEvent::ReloadFinished);
            }
        }
    }

    /// Consumes a round and returns the cone half-angle to fire with.
    ///
    /// A class that does not use ammo (melee) keeps its round: the swing is
    /// limited by the fire interval, never by the magazine.
    pub fn consume_shot(&mut self, aiming: bool) -> Option<f32> {
        if !self.can_fire() {
            return None;
        }
        let uses_ammo = self.class().uses_ammo();
        if uses_ammo {
            self.in_magazine -= 1;
        }
        // The subtraction is deliberately not clamped: a slightly negative
        // remainder is debt the next shot has to earn back, which keeps the
        // long-run rate exact.
        self.fire_accum -= self.fire_interval();
        // Spread is sampled before the shot's bloom is added: a shot from a
        // settled weapon (bloom exactly zero) is exactly base accuracy.
        let spread = self.current_spread(aiming);
        let bloom = if self.bloom.is_finite() { self.bloom } else { 0.0 };
        self.bloom = (bloom + self.class().bloom_per_shot()).min(1.0);
        self.shots_fired += 1;
        let (pitch, yaw) = self.class().recoil_impulse();
        self.recoil.kick(pitch, yaw);
        self.push_event(WeaponEvent::MuzzleFlash);
        if uses_ammo && self.in_magazine == 0 && self.reserve > 0 {
            self.begin_reload();
        }
        Some(spread)
    }

    /// Fires respecting the selected [`FireMode`]. `trigger` is the held state:
    /// semi-auto needs a fresh press, automatic keeps firing while held.
    ///
    /// One press is buffered while the trigger stays held: a semi-auto press
    /// made during cooldown or reloading fires as soon as it is ready, unless
    /// it is released first. A failed attempt only emits
    /// [`WeaponEvent::DryFire`] when the magazine is empty and there is no
    /// reserve, at most once per trigger hold; an empty weapon with reserve
    /// starts a reload instead.
    ///
    /// Automatic fire also honours the block left by [`Self::sync_trigger`] or
    /// a slot switch: a trigger already held across either does not fire until
    /// it is released and pressed again.
    pub fn try_fire(&mut self, aiming: bool, trigger: bool) -> Option<f32> {
        let pressed = trigger && !self.trigger_latch;
        self.trigger_latch = trigger;
        if pressed {
            self.queued_press = true;
        }
        if !trigger {
            self.dry_reported = false;
            self.trigger_blocked = false;
            // A buffered press is only wanted while the trigger stays down:
            // a tap released during a reload or cooldown must not fire later.
            self.queued_press = false;
        }
        let wants = match self.mode {
            FireMode::Semi => self.queued_press,
            FireMode::Auto => trigger && !self.trigger_blocked,
        };
        if !wants {
            return None;
        }
        if let Some(shot) = self.consume_shot(aiming) {
            self.queued_press = false;
            self.dry_reported = false;
            return Some(shot);
        }
        if self.in_magazine == 0 {
            if self.reserve > 0 {
                // Keep the buffered press: it fires when the reload completes.
                self.begin_reload();
            } else {
                if !self.dry_reported {
                    self.push_event(WeaponEvent::DryFire);
                    self.dry_reported = true;
                }
                self.queued_press = false;
            }
        }
        // Cooldown or reload: the buffered press survives until it can fire.
        None
    }

    /// Re-bases the trigger state without firing.
    ///
    /// Call once per frame while the weapon is outside its firing stage: the
    /// latch is set to the held state and any buffered press or dry-fire
    /// report is dropped, so a press made elsewhere (or a trigger held through
    /// a stage transition) cannot fire on re-entry. A held trigger also blocks
    /// automatic fire until it is released, so re-entry needs a fresh press in
    /// both modes.
    pub fn sync_trigger(&mut self, held: bool) {
        self.trigger_latch = held;
        self.trigger_blocked = held;
        self.queued_press = false;
        self.dry_reported = false;
    }

    /// Re-bases the trigger after a slot switch, given the trigger state at
    /// the moment of the switch: the next shot needs a fresh press on both the
    /// outgoing and the incoming weapon.
    ///
    /// A held trigger is not a new press: semi-auto keeps its latch set and
    /// automatic fire is blocked until the trigger is released. A released
    /// trigger leaves the latch clear, so the first press after the switch
    /// fires immediately instead of being eaten. Any buffered press or
    /// dry-fire report is dropped, so a press made while holstered cannot
    /// leak into the other weapon.
    fn reset_trigger_for_switch(&mut self, held: bool) {
        self.trigger_latch = held;
        self.trigger_blocked = held;
        self.queued_press = false;
        self.dry_reported = false;
    }

    /// Instantaneous recoil magnitudes derived from bloom. Kept for callers
    /// that apply camera punch directly; see [`Self::recoil_offset`] for the
    /// spring-damper state.
    pub fn recoil(&self) -> (f32, f32) {
        let spec = self.spec();
        let s = 1.0 + self.bloom * 1.4;
        (spec.recoil_pitch * s, spec.recoil_yaw * s)
    }

    /// Current spring-damper aim offset `(pitch, yaw)` in radians.
    pub fn recoil_offset(&self) -> (f32, f32) {
        (self.recoil.pitch, self.recoil.yaw)
    }

    /// Whether the recoil spring has fully recovered.
    pub fn recoil_settled(&self) -> bool {
        self.recoil.is_settled()
    }

    /// Cone half-angle with no bloom.
    pub fn first_shot_spread(&self, aiming: bool) -> f32 {
        self.spec().base_spread(aiming)
    }

    /// Current cone half-angle including bloom, clamped to the weapon cap.
    pub fn current_spread(&self, aiming: bool) -> f32 {
        let base = self.first_shot_spread(aiming);
        let bloom = if self.bloom.is_finite() {
            self.bloom.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mult = 1.0 + bloom * (self.class().max_bloom_mult() - 1.0);
        (base * mult).min(base * self.class().max_bloom_mult())
    }

    /// Queued events, oldest first.
    pub fn events(&self) -> &[WeaponEvent] {
        &self.events
    }

    /// Events evicted by the bounded queue since construction. A non-zero
    /// value means a consumer is draining too slowly and lost the oldest
    /// events; the newest are always kept.
    pub fn events_dropped(&self) -> u32 {
        self.events_dropped
    }

    /// Removes and returns the queued events.
    ///
    /// The queue hands its allocation to the caller, so the next queued event
    /// reallocates: a per-frame consumer should use
    /// [`Self::drain_events_into`] instead, which keeps this queue's capacity.
    pub fn take_events(&mut self) -> Vec<WeaponEvent> {
        std::mem::take(&mut self.events)
    }

    /// Moves the queued events into `out`, keeping this queue's allocation.
    ///
    /// The bounded queue is emptied, not handed over: a weapon that fires every
    /// frame keeps the capacity it grew once instead of reallocating on the
    /// next shot (the allocation-free steady state for the mission's per-frame
    /// drain). `append` moves the elements and leaves the queue's buffer in
    /// place, where [`Self::take_events`] would have given it away.
    fn drain_events_into(&mut self, out: &mut Vec<WeaponEvent>) {
        out.append(&mut self.events);
    }

    /// Queues the event for a resolved [`Hit`], so the same stream carries
    /// muzzle flashes and impacts. A clean miss (`None`) queues nothing.
    ///
    /// This is the production path for a player shot: the mission resolves the
    /// ray, applies damage and hands the [`Hit`] back here, so [`Hit::event`]
    /// is converted in exactly one place and the hit leaves through the same
    /// drain as the trigger events.
    pub fn record_hit(&mut self, hit: Option<Hit>) {
        if let Some(hit) = hit {
            self.push_event(hit.event());
        }
    }

    fn push_event(&mut self, event: WeaponEvent) {
        if self.events.len() >= Self::MAX_QUEUED_EVENTS {
            // Drop-oldest overflow policy: keep the newest events and make the
            // loss observable through `events_dropped`.
            self.events.remove(0);
            self.events_dropped = self.events_dropped.saturating_add(1);
        }
        self.events.push(event);
    }

    pub fn accuracy(&self) -> f32 {
        if self.shots_fired == 0 {
            0.0
        } else {
            self.shots_hit as f32 / self.shots_fired as f32
        }
    }
}

// ---------------------------------------------------------------------------
// Inventory and pickups
// ---------------------------------------------------------------------------

/// Fixed weapon slots carried by the player.
///
/// The declaration order is the cycling order: [`WeaponSlot::ALL`] is walked
/// forward by [`Inventory::next_weapon`] and backward by
/// [`Inventory::previous_weapon`], wrapping around. Empty slots are skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WeaponSlot {
    /// Starting sidearm.
    Pistol,
    /// Primary carbine.
    Carbine,
    /// Weapons picked up from the ground.
    Pickup,
}

impl WeaponSlot {
    pub const COUNT: usize = 3;
    pub const ALL: [WeaponSlot; Self::COUNT] = [Self::Pistol, Self::Carbine, Self::Pickup];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Pistol),
            1 => Some(Self::Carbine),
            2 => Some(Self::Pickup),
            _ => None,
        }
    }
}

/// Outcome of a request to change the equipped slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SwitchResult {
    Switched { from: WeaponSlot, to: WeaponSlot },
    /// The requested slot is already equipped.
    AlreadyCurrent,
    /// The requested slot holds no weapon.
    Empty,
    /// The switch cooldown has not elapsed yet.
    CoolingDown { remaining: f32 },
    /// The equipped weapon is reloading; cancel the reload first.
    Reloading,
}

impl SwitchResult {
    pub fn switched(self) -> bool {
        matches!(self, Self::Switched { .. })
    }
}

/// The player's carried weapons.
///
/// Every slot owns a complete [`Weapon`], so magazine, reserve, bloom, recoil
/// and fire timing stay isolated per weapon. Only the equipped weapon can
/// fire; [`Inventory::tick`] still advances the others.
#[derive(Clone, Debug)]
pub struct Inventory {
    slots: [Option<Weapon>; WeaponSlot::COUNT],
    current: usize,
    switch_cooldown: f32,
}

impl Inventory {
    /// Seconds a switch locks out further switches.
    pub const SWITCH_COOLDOWN: f32 = 0.30;
    /// Residual below which the switch cooldown counts as elapsed. Mirrors the
    /// fire-rate epsilon so f32 subtraction residue cannot make
    /// [`Self::can_switch`] disagree with [`Self::switch_to`].
    const SWITCH_EPSILON: f32 = 1e-6;

    /// Sidearm and carbine equipped, pickup slot empty, sidearm selected.
    pub fn new() -> Self {
        let mut slots: [Option<Weapon>; WeaponSlot::COUNT] = std::array::from_fn(|_| None);
        slots[WeaponSlot::Pistol.index()] = Some(Weapon::new(WeaponKind::Pistol));
        slots[WeaponSlot::Carbine.index()] = Some(Weapon::new(WeaponKind::Rifle));
        Self {
            slots,
            current: WeaponSlot::Pistol.index(),
            switch_cooldown: 0.0,
        }
    }

    /// Inventory carrying exactly one weapon, in its default slot.
    pub fn with_only(kind: WeaponKind) -> Self {
        let mut slots: [Option<Weapon>; WeaponSlot::COUNT] = std::array::from_fn(|_| None);
        let slot = kind.default_slot();
        slots[slot.index()] = Some(Weapon::new(kind));
        Self {
            slots,
            current: slot.index(),
            switch_cooldown: 0.0,
        }
    }

    /// The equipped weapon. The current slot is never empty.
    pub fn current(&self) -> &Weapon {
        self.slots[self.current]
            .as_ref()
            .expect("the current slot is never empty")
    }

    /// The equipped weapon, mutably.
    pub fn current_mut(&mut self) -> &mut Weapon {
        self.slots[self.current]
            .as_mut()
            .expect("the current slot is never empty")
    }

    pub fn current_slot(&self) -> WeaponSlot {
        WeaponSlot::from_index(self.current).expect("the current index is a valid slot")
    }

    pub fn slot(&self, slot: WeaponSlot) -> Option<&Weapon> {
        self.slots[slot.index()].as_ref()
    }

    pub fn slot_mut(&mut self, slot: WeaponSlot) -> Option<&mut Weapon> {
        self.slots[slot.index()].as_mut()
    }

    pub fn has_kind(&self, kind: WeaponKind) -> bool {
        self.slot_of_kind(kind).is_some()
    }

    /// Slot carrying `kind`, if any.
    pub fn slot_of_kind(&self, kind: WeaponKind) -> Option<WeaponSlot> {
        WeaponSlot::ALL
            .into_iter()
            .find(|slot| self.slots[slot.index()].as_ref().is_some_and(|w| w.kind == kind))
    }

    /// Seconds left on the switch cooldown.
    pub fn switch_cooldown(&self) -> f32 {
        self.switch_cooldown
    }

    /// Whether a switch is possible right now: cooldown elapsed and the
    /// equipped weapon is not reloading.
    pub fn can_switch(&self) -> bool {
        self.switch_cooldown <= Self::SWITCH_EPSILON && !self.current().is_reloading()
    }

    /// Whether `slot` can be switched to right now.
    pub fn can_switch_to(&self, slot: WeaponSlot) -> bool {
        self.slot(slot).is_some() && slot != self.current_slot() && self.can_switch()
    }

    /// Switches to `slot` if it is occupied, off cooldown and the equipped
    /// weapon is not reloading.
    pub fn switch_to(&mut self, slot: WeaponSlot) -> SwitchResult {
        self.switch_to_inner(slot, false)
    }

    /// Switches to `slot`, cancelling a reload in progress on the equipped
    /// weapon when the switch succeeds instead of refusing it.
    ///
    /// The other gates still apply: an empty slot, the current slot or an
    /// active switch cooldown refuses the switch and leaves the reload running.
    pub fn switch_to_cancelling_reload(&mut self, slot: WeaponSlot) -> SwitchResult {
        self.switch_to_inner(slot, true)
    }

    fn switch_to_inner(&mut self, slot: WeaponSlot, cancel_reload: bool) -> SwitchResult {
        if self.slots[slot.index()].is_none() {
            return SwitchResult::Empty;
        }
        let from = self.current_slot();
        if slot == from {
            return SwitchResult::AlreadyCurrent;
        }
        if self.current().is_reloading() && !cancel_reload {
            return SwitchResult::Reloading;
        }
        if self.switch_cooldown > Self::SWITCH_EPSILON {
            return SwitchResult::CoolingDown {
                remaining: self.switch_cooldown,
            };
        }
        if cancel_reload {
            self.current_mut().cancel_reload();
        }
        // A switch never carries trigger state across: buffered presses and
        // stale latches are dropped on both weapons, so neither the one put
        // away nor the one drawn can fire without a fresh press. The held
        // state comes from the weapon being put away, which is the one that
        // has been polled with the player's input.
        let held = self.slots[from.index()]
            .as_ref()
            .is_some_and(|weapon| weapon.trigger_latch);
        if let Some(weapon) = self.slots[from.index()].as_mut() {
            weapon.reset_trigger_for_switch(held);
        }
        if let Some(weapon) = self.slots[slot.index()].as_mut() {
            weapon.reset_trigger_for_switch(held);
        }
        self.current = slot.index();
        self.switch_cooldown = Self::SWITCH_COOLDOWN;
        SwitchResult::Switched { from, to: slot }
    }

    /// Switches to the next occupied slot in [`WeaponSlot::ALL`] order,
    /// wrapping around.
    pub fn next_weapon(&mut self) -> SwitchResult {
        self.cycle(1)
    }

    /// Switches to the previous occupied slot, wrapping around.
    pub fn previous_weapon(&mut self) -> SwitchResult {
        self.cycle(-1)
    }

    fn cycle(&mut self, direction: isize) -> SwitchResult {
        let count = WeaponSlot::COUNT as isize;
        let start = self.current as isize;
        for step in 1..=count {
            let index = (start + direction * step).rem_euclid(count) as usize;
            if index == self.current {
                return SwitchResult::AlreadyCurrent;
            }
            if self.slots[index].is_some() {
                let slot = WeaponSlot::from_index(index).expect("cycle indices stay in range");
                return self.switch_to(slot);
            }
        }
        SwitchResult::AlreadyCurrent
    }

    /// Advances the switch cooldown and every carried weapon.
    ///
    /// Holstered weapons keep recovering bloom and recoil (and finish any
    /// reload) so switching never freezes their state, but they can never
    /// fire: their fire debt is capped at one shot no matter what their
    /// trigger latch says, so a stale latch cannot bank an unbounded burst
    /// for the moment they are drawn again. Hostile frame times are sanitized
    /// exactly like [`Weapon::tick`].
    pub fn tick(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let remaining = (self.switch_cooldown - dt).max(0.0);
        // Snap the f32 residue so the cooldown is partition-independent: three
        // 0.1 s frames from 0.30 must free the switch exactly like one 0.3 s.
        self.switch_cooldown = if remaining <= Self::SWITCH_EPSILON {
            0.0
        } else {
            remaining
        };
        let current = self.current;
        for (index, weapon) in self.slots.iter_mut().enumerate() {
            let Some(weapon) = weapon else {
                continue;
            };
            weapon.tick(dt);
            if index != current {
                weapon.fire_accum = weapon.fire_accum.min(weapon.fire_interval());
            }
        }
    }

    /// Adds reserve rounds to the carried `kind`, saturating at `u32::MAX`.
    ///
    /// Returns the slot and how many rounds were accepted, or `None` when the
    /// weapon is not carried.
    pub fn give_ammo(&mut self, kind: WeaponKind, amount: u32) -> Option<(WeaponSlot, u32)> {
        let slot = self.slot_of_kind(kind)?;
        let weapon = self.slots[slot.index()].as_mut()?;
        Some((slot, weapon.add_reserve(amount)))
    }

    /// Adds `kind` to the inventory and returns its slot, or `None` when it is
    /// already carried or no slot is free.
    ///
    /// The weapon's default slot is preferred, otherwise the first empty slot
    /// is used. A full inventory refuses the weapon: nothing is replaced, so
    /// the equipped weapon and every carried weapon's state survive a pickup
    /// the inventory cannot take.
    pub fn give_weapon(&mut self, kind: WeaponKind) -> Option<WeaponSlot> {
        if self.has_kind(kind) {
            return None;
        }
        let home = kind.default_slot();
        let slot = if self.slots[home.index()].is_none() {
            home
        } else {
            WeaponSlot::ALL
                .into_iter()
                .find(|slot| self.slots[slot.index()].is_none())?
        };
        self.slots[slot.index()] = Some(Weapon::new(kind));
        Some(slot)
    }

    /// Drains the event queues of every carried weapon, in slot order.
    ///
    /// Each weapon's queue keeps its own order, but across weapons the events
    /// are grouped by slot, not chronological: a consumer that needs strict
    /// cross-weapon ordering must drain every frame or use per-slot queues.
    /// Event loss from a bounded queue is reported by [`Self::events_dropped`].
    ///
    /// This allocates exactly one buffer per call, because the list is handed
    /// to the caller and dropped there. A per-frame consumer should call
    /// [`Self::drain_events_into`] with a buffer it owns instead: that path
    /// allocates nothing and also leaves every weapon queue's capacity intact
    /// (a queue handed over by `take_events` reallocates on its next event).
    pub fn take_events(&mut self) -> Vec<WeaponEvent> {
        let mut events = Vec::new();
        self.drain_events_into(&mut events);
        events
    }

    /// Appends the queued events of every carried weapon to `out`, in slot
    /// order, without allocating.
    ///
    /// This is the steady-state form of [`Self::take_events`]: the caller's
    /// buffer is reused across frames and the weapon queues are drained rather
    /// than replaced, so neither side allocates once `out` has grown to its
    /// working size.
    pub fn drain_events_into(&mut self, out: &mut Vec<WeaponEvent>) {
        for weapon in self.slots.iter_mut().flatten() {
            weapon.drain_events_into(out);
        }
    }

    /// Events evicted by the per-weapon bounded queues since construction,
    /// summed over every carried weapon. It survives [`Self::take_events`], so
    /// a consumer can detect loss it never saw.
    pub fn events_dropped(&self) -> u32 {
        self.slots
            .iter()
            .flatten()
            .fold(0u32, |sum, weapon| sum.saturating_add(weapon.events_dropped()))
    }

    /// Queues `event` on the weapon in `slot`, the slot the event reports.
    fn queue_event(&mut self, slot: WeaponSlot, event: WeaponEvent) {
        if let Some(weapon) = self.slots[slot.index()].as_mut() {
            weapon.push_event(event);
        }
    }
}

impl Default for Inventory {
    fn default() -> Self {
        Self::new()
    }
}

/// A weapon lying on the ground.
///
/// Walking inside [`Self::radius`] (measured on the ground plane) grants the
/// weapon when the inventory does not carry it yet, or reserve ammo when it
/// does. After a successful pickup the item disappears for
/// [`Self::respawn_time`] seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponPickup {
    pub kind: WeaponKind,
    pub position: Vec3,
    pub radius: f32,
    /// Reserve rounds granted when `kind` is already carried.
    pub ammo: u32,
    /// Seconds before the pickup returns after being collected.
    pub respawn_time: f32,
    respawn_left: f32,
}

impl WeaponPickup {
    pub const DEFAULT_RADIUS: f32 = 1.5;
    pub const DEFAULT_AMMO: u32 = 60;
    pub const DEFAULT_RESPAWN: f32 = 20.0;

    pub fn new(kind: WeaponKind, position: Vec3) -> Self {
        Self {
            kind,
            position,
            radius: Self::DEFAULT_RADIUS,
            ammo: Self::DEFAULT_AMMO,
            respawn_time: Self::DEFAULT_RESPAWN,
            respawn_left: 0.0,
        }
    }

    pub fn with_radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    pub fn with_ammo(mut self, ammo: u32) -> Self {
        self.ammo = ammo;
        self
    }

    pub fn with_respawn(mut self, seconds: f32) -> Self {
        // A non-finite or negative delay would make the pickup available again
        // immediately (or never), so it falls back to the default instead.
        self.respawn_time = if seconds.is_finite() && seconds >= 0.0 {
            seconds
        } else {
            Self::DEFAULT_RESPAWN
        };
        self
    }

    /// Whether the pickup can be collected (not waiting to respawn).
    pub fn is_available(&self) -> bool {
        self.respawn_left <= 0.0
    }

    /// Seconds until the pickup returns; zero when it is available.
    pub fn respawn_left(&self) -> f32 {
        self.respawn_left
    }

    /// Whether `player` stands inside the pickup radius.
    ///
    /// Only the ground-plane distance counts, so standing above or below the
    /// item still collects it. A non-finite or non-positive radius never
    /// matches.
    pub fn in_range(&self, player: Vec3) -> bool {
        self.radius.is_finite()
            && self.radius > 0.0
            && is_finite_vec(self.position)
            && is_finite_vec(player)
            && dist_xz(self.position, player) <= self.radius
    }

    /// Advances the respawn timer. Hostile frame times are ignored.
    pub fn tick(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.respawn_left = (self.respawn_left - dt).max(0.0);
    }

    /// Tries to collect the pickup for `inventory` from `player` position.
    ///
    /// Returns the granted [`WeaponEvent::Pickup`], already queued on the
    /// event stream of the weapon in `event.slot` (the weapon that received
    /// it), or `None` when out of range, still respawning, or when the
    /// inventory cannot take the weapon.
    pub fn try_collect(
        &mut self,
        inventory: &mut Inventory,
        player: Vec3,
    ) -> Option<WeaponEvent> {
        if !self.is_available() || !self.in_range(player) {
            return None;
        }
        let (slot, event) = if inventory.has_kind(self.kind) {
            let (slot, granted) = inventory.give_ammo(self.kind, self.ammo)?;
            if granted == 0 && self.ammo > 0 {
                // A saturated reserve would waste the pickup: leave it on the
                // ground instead of consuming it for nothing.
                return None;
            }
            (
                slot,
                WeaponEvent::Pickup {
                    kind: self.kind,
                    slot,
                    ammo: granted,
                },
            )
        } else {
            let slot = inventory.give_weapon(self.kind)?;
            (
                slot,
                WeaponEvent::Pickup {
                    kind: self.kind,
                    slot,
                    ammo: 0,
                },
            )
        };
        // A non-finite respawn time would make the pickup available again on
        // the next frame (an infinite ammo farm), so it falls back to the
        // default. Zero is honoured as "respawn immediately".
        self.respawn_left = if self.respawn_time.is_finite() {
            self.respawn_time.max(0.0)
        } else {
            Self::DEFAULT_RESPAWN
        };
        inventory.queue_event(slot, event);
        Some(event)
    }
}

// ---------------------------------------------------------------------------
// Class-keyed loadout and pickups
// ---------------------------------------------------------------------------

/// Outcome of a request to change the equipped class.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoadoutSwitch {
    Switched { from: WeaponClass, to: WeaponClass },
    /// The requested class is already equipped.
    AlreadyCurrent,
    /// The requested class is not carried.
    Empty,
    /// The switch cooldown has not elapsed yet.
    CoolingDown { remaining: f32 },
    /// The equipped weapon is reloading; cancel the reload first.
    Reloading,
}

impl LoadoutSwitch {
    pub fn switched(self) -> bool {
        matches!(self, Self::Switched { .. })
    }
}

/// Class-keyed inventory: at most one complete [`Weapon`] per [`WeaponClass`].
///
/// The legacy [`Inventory`] is keyed by [`WeaponSlot`], and its three slots are
/// pinned by the save packing in `app.rs` (three 19-bit records), so it cannot
/// grow a slot per class. The loadout keeps one weapon per class instead and
/// reuses the same switch rules: a cooldown, a refusal while reloading, and a
/// trigger re-base on both weapons so neither fires without a fresh press.
#[derive(Clone, Debug)]
pub struct Loadout {
    slots: [Option<Weapon>; WeaponClass::COUNT],
    current: usize,
    switch_cooldown: f32,
}

impl Loadout {
    /// Seconds a switch locks out further switches.
    pub const SWITCH_COOLDOWN: f32 = Inventory::SWITCH_COOLDOWN;
    /// Residual below which the switch cooldown counts as elapsed. Mirrors the
    /// fire-rate epsilon so f32 subtraction residue cannot make
    /// [`Self::can_switch`] disagree with [`Self::switch_to`].
    const SWITCH_EPSILON: f32 = 1e-6;

    /// Pistol and rifle carried, pistol equipped (the mission's starting pair).
    pub fn new() -> Self {
        let mut loadout = Self::with_only(WeaponClass::Pistol);
        loadout.give_weapon(WeaponClass::Rifle);
        loadout
    }

    /// Loadout carrying exactly one class weapon.
    pub fn with_only(class: WeaponClass) -> Self {
        let mut slots: [Option<Weapon>; WeaponClass::COUNT] = std::array::from_fn(|_| None);
        slots[class.index()] = Some(Weapon::of_class(class));
        Self {
            slots,
            current: class.index(),
            switch_cooldown: 0.0,
        }
    }

    /// The equipped weapon. The current class is never empty.
    pub fn current(&self) -> &Weapon {
        self.slots[self.current]
            .as_ref()
            .expect("the current class is never empty")
    }

    /// The equipped weapon, mutably.
    pub fn current_mut(&mut self) -> &mut Weapon {
        self.slots[self.current]
            .as_mut()
            .expect("the current class is never empty")
    }

    pub fn current_class(&self) -> WeaponClass {
        WeaponClass::from_index(self.current).expect("the current index is a valid class")
    }

    pub fn slot(&self, class: WeaponClass) -> Option<&Weapon> {
        self.slots[class.index()].as_ref()
    }

    pub fn slot_mut(&mut self, class: WeaponClass) -> Option<&mut Weapon> {
        self.slots[class.index()].as_mut()
    }

    pub fn has_class(&self, class: WeaponClass) -> bool {
        self.slots[class.index()].is_some()
    }

    /// Seconds left on the switch cooldown.
    pub fn switch_cooldown(&self) -> f32 {
        self.switch_cooldown
    }

    /// Whether a switch is possible right now: cooldown elapsed and the
    /// equipped weapon is not reloading.
    pub fn can_switch(&self) -> bool {
        self.switch_cooldown <= Self::SWITCH_EPSILON && !self.current().is_reloading()
    }

    /// Whether `class` can be switched to right now.
    pub fn can_switch_to(&self, class: WeaponClass) -> bool {
        self.slot(class).is_some() && class != self.current_class() && self.can_switch()
    }

    /// Switches to `class` if it is carried, off cooldown and the equipped
    /// weapon is not reloading.
    pub fn switch_to(&mut self, class: WeaponClass) -> LoadoutSwitch {
        self.switch_to_inner(class, false)
    }

    /// Switches to `class`, cancelling a reload in progress on the equipped
    /// weapon when the switch succeeds instead of refusing it.
    pub fn switch_to_cancelling_reload(&mut self, class: WeaponClass) -> LoadoutSwitch {
        self.switch_to_inner(class, true)
    }

    fn switch_to_inner(&mut self, class: WeaponClass, cancel_reload: bool) -> LoadoutSwitch {
        if self.slots[class.index()].is_none() {
            return LoadoutSwitch::Empty;
        }
        let from = self.current_class();
        if class == from {
            return LoadoutSwitch::AlreadyCurrent;
        }
        if self.current().is_reloading() && !cancel_reload {
            return LoadoutSwitch::Reloading;
        }
        if self.switch_cooldown > Self::SWITCH_EPSILON {
            return LoadoutSwitch::CoolingDown {
                remaining: self.switch_cooldown,
            };
        }
        if cancel_reload {
            self.current_mut().cancel_reload();
        }
        // A switch never carries trigger state across: buffered presses and
        // stale latches are dropped on both weapons, exactly like `Inventory`.
        let held = self.slots[from.index()]
            .as_ref()
            .is_some_and(|weapon| weapon.trigger_latch);
        if let Some(weapon) = self.slots[from.index()].as_mut() {
            weapon.reset_trigger_for_switch(held);
        }
        if let Some(weapon) = self.slots[class.index()].as_mut() {
            weapon.reset_trigger_for_switch(held);
        }
        self.current = class.index();
        self.switch_cooldown = Self::SWITCH_COOLDOWN;
        LoadoutSwitch::Switched { from, to: class }
    }

    /// Switches to the next carried class in [`WeaponClass::ALL`] order,
    /// wrapping around.
    pub fn next_weapon(&mut self) -> LoadoutSwitch {
        self.cycle(1)
    }

    /// Switches to the previous carried class, wrapping around.
    pub fn previous_weapon(&mut self) -> LoadoutSwitch {
        self.cycle(-1)
    }

    fn cycle(&mut self, direction: isize) -> LoadoutSwitch {
        let count = WeaponClass::COUNT as isize;
        let start = self.current as isize;
        for step in 1..=count {
            let index = (start + direction * step).rem_euclid(count) as usize;
            if index == self.current {
                return LoadoutSwitch::AlreadyCurrent;
            }
            if self.slots[index].is_some() {
                let class = WeaponClass::from_index(index).expect("cycle indices stay in range");
                return self.switch_to(class);
            }
        }
        LoadoutSwitch::AlreadyCurrent
    }

    /// Advances the switch cooldown and every carried weapon.
    ///
    /// Holstered weapons keep recovering bloom and recoil (and finish any
    /// reload), but their fire debt is capped at one shot, exactly like
    /// [`Inventory::tick`]. Hostile frame times are sanitized the same way.
    pub fn tick(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        let remaining = (self.switch_cooldown - dt).max(0.0);
        self.switch_cooldown = if remaining <= Self::SWITCH_EPSILON {
            0.0
        } else {
            remaining
        };
        let current = self.current;
        for (index, weapon) in self.slots.iter_mut().enumerate() {
            let Some(weapon) = weapon else {
                continue;
            };
            weapon.tick(dt);
            if index != current {
                weapon.fire_accum = weapon.fire_accum.min(weapon.fire_interval());
            }
        }
    }

    /// Adds reserve rounds to the carried class, saturating at `u32::MAX`.
    ///
    /// Returns the class and how many rounds were accepted, or `None` when the
    /// class is not carried or does not use ammo (melee).
    pub fn give_ammo(&mut self, class: WeaponClass, amount: u32) -> Option<(WeaponClass, u32)> {
        let weapon = self.slots[class.index()].as_mut()?;
        if !weapon.class().uses_ammo() {
            return None;
        }
        Some((class, weapon.add_reserve(amount)))
    }

    /// Adds `class` to the loadout and returns it, or `None` when it is
    /// already carried.
    pub fn give_weapon(&mut self, class: WeaponClass) -> Option<WeaponClass> {
        let slot = &mut self.slots[class.index()];
        if slot.is_some() {
            return None;
        }
        *slot = Some(Weapon::of_class(class));
        Some(class)
    }

    /// Drains the event queues of every carried weapon, in class order.
    pub fn take_events(&mut self) -> Vec<WeaponEvent> {
        let mut events = Vec::new();
        self.drain_events_into(&mut events);
        events
    }

    /// Appends the queued events of every carried weapon to `out`, in class
    /// order, without allocating.
    pub fn drain_events_into(&mut self, out: &mut Vec<WeaponEvent>) {
        for weapon in self.slots.iter_mut().flatten() {
            weapon.drain_events_into(out);
        }
    }

    /// Events evicted by the per-weapon bounded queues since construction,
    /// summed over every carried weapon.
    pub fn events_dropped(&self) -> u32 {
        self.slots
            .iter()
            .flatten()
            .fold(0u32, |sum, weapon| sum.saturating_add(weapon.events_dropped()))
    }
}

impl Default for Loadout {
    fn default() -> Self {
        Self::new()
    }
}

/// The outcome of collecting a [`ClassPickup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassPickupEvent {
    pub class: WeaponClass,
    /// Reserve rounds granted; zero when the weapon itself was granted.
    pub ammo: u32,
}

/// A class weapon lying on the ground.
///
/// Same collection rule as [`WeaponPickup`]: walking inside [`Self::radius`]
/// grants the weapon when the loadout does not carry it yet, or reserve ammo
/// when it does. A carried class that does not use ammo (melee) has nothing to
/// top up, so its pickup is left on the ground instead of being consumed for
/// nothing. After a successful pickup the item disappears for
/// [`Self::respawn_time`] seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClassPickup {
    pub class: WeaponClass,
    pub position: Vec3,
    pub radius: f32,
    /// Reserve rounds granted when `class` is already carried.
    pub ammo: u32,
    /// Seconds before the pickup returns after being collected.
    pub respawn_time: f32,
    respawn_left: f32,
}

impl ClassPickup {
    pub const DEFAULT_RADIUS: f32 = WeaponPickup::DEFAULT_RADIUS;
    pub const DEFAULT_AMMO: u32 = WeaponPickup::DEFAULT_AMMO;
    pub const DEFAULT_RESPAWN: f32 = WeaponPickup::DEFAULT_RESPAWN;

    pub fn new(class: WeaponClass, position: Vec3) -> Self {
        Self {
            class,
            position,
            radius: Self::DEFAULT_RADIUS,
            ammo: Self::DEFAULT_AMMO,
            respawn_time: Self::DEFAULT_RESPAWN,
            respawn_left: 0.0,
        }
    }

    pub fn with_radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    pub fn with_ammo(mut self, ammo: u32) -> Self {
        self.ammo = ammo;
        self
    }

    pub fn with_respawn(mut self, seconds: f32) -> Self {
        // A non-finite or negative delay would make the pickup available again
        // immediately (or never), so it falls back to the default instead.
        self.respawn_time = if seconds.is_finite() && seconds >= 0.0 {
            seconds
        } else {
            Self::DEFAULT_RESPAWN
        };
        self
    }

    /// Whether the pickup can be collected (not waiting to respawn).
    pub fn is_available(&self) -> bool {
        self.respawn_left <= 0.0
    }

    /// Seconds until the pickup returns; zero when it is available.
    pub fn respawn_left(&self) -> f32 {
        self.respawn_left
    }

    /// Whether `player` stands inside the pickup radius.
    ///
    /// Only the ground-plane distance counts, and a non-finite or
    /// non-positive radius never matches, exactly like [`WeaponPickup`].
    pub fn in_range(&self, player: Vec3) -> bool {
        self.radius.is_finite()
            && self.radius > 0.0
            && is_finite_vec(self.position)
            && is_finite_vec(player)
            && dist_xz(self.position, player) <= self.radius
    }

    /// Advances the respawn timer. Hostile frame times are ignored.
    pub fn tick(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.respawn_left = (self.respawn_left - dt).max(0.0);
    }

    /// Tries to collect the pickup for `loadout` from `player`.
    ///
    /// Returns the granted [`ClassPickupEvent`], or `None` when out of range,
    /// still respawning, or when the loadout cannot take it.
    pub fn try_collect(
        &mut self,
        loadout: &mut Loadout,
        player: Vec3,
    ) -> Option<ClassPickupEvent> {
        if !self.is_available() || !self.in_range(player) {
            return None;
        }
        let event = if loadout.has_class(self.class) {
            let (_, granted) = loadout.give_ammo(self.class, self.ammo)?;
            if granted == 0 && self.ammo > 0 {
                // A saturated reserve would waste the pickup: leave it on the
                // ground instead of consuming it for nothing.
                return None;
            }
            ClassPickupEvent {
                class: self.class,
                ammo: granted,
            }
        } else {
            loadout.give_weapon(self.class)?;
            ClassPickupEvent {
                class: self.class,
                ammo: 0,
            }
        };
        // A non-finite respawn time would make the pickup available again on
        // the next frame (an infinite ammo farm), so it falls back to the
        // default. Zero is honoured as "respawn immediately".
        self.respawn_left = if self.respawn_time.is_finite() {
            self.respawn_time.max(0.0)
        } else {
            Self::DEFAULT_RESPAWN
        };
        Some(event)
    }
}

// ---------------------------------------------------------------------------
// Hit resolution
// ---------------------------------------------------------------------------

/// Anything that can be shot.
pub trait Damageable {
    fn capsule(&self) -> (Vec3, f32, f32);
    fn is_alive(&self) -> bool;
    fn apply_damage(&mut self, amount: f32, headshot: bool) -> bool;
}

/// Legacy shot summary. Kept for existing callers; [`hitscan`] returns the
/// richer typed [`Hit`].
///
/// Note: [`fire`] deliberately keeps the pre-merge damage model (full damage,
/// no distance falloff). Use [`hitscan`] when falloff is wanted; migrating
/// silently changes long-range damage by up to 55%.
#[derive(Clone, Copy, Debug)]
pub struct ShotOutcome {
    pub end: Vec3,
    pub hit_actor: Option<usize>,
    pub headshot: bool,
    pub damage: f32,
    pub hit_world: bool,
}

/// Nearest thing hit by a ray.
struct NearestHit {
    actor: Option<usize>,
    point: Vec3,
    normal: Vec3,
    distance: f32,
    headshot: bool,
}

fn is_finite_vec(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Validates a shot ray and normalizes its direction.
///
/// Boundary policy: a direction is scale-invariant, so any finite non-zero
/// vector is accepted and normalized with the scale-safe [`Vec3::normalize`] --
/// huge components must not overflow into a rejection or a NaN. Non-finite
/// origin/direction components, a zero direction and an unusable range reject
/// the shot outright; callers turn that into a clean miss.
fn sanitized_ray(origin: Vec3, dir: Vec3, range: f32) -> Option<(Vec3, f32)> {
    if !is_finite_vec(origin) || !is_finite_vec(dir) || !range.is_finite() || range <= 0.0 {
        return None;
    }
    let dir = dir.normalize();
    if dir == Vec3::ZERO {
        return None;
    }
    Some((dir, range))
}

/// `origin + dir * t`, saturated to the finite f32 range.
///
/// The ordinary f32 result is returned bit-for-bit when it is finite; only an
/// overflowing (or NaN) component is recomputed in f64 and clamped, so a huge
/// but finite origin/range can never leak an infinite tracer or hit point.
fn ray_point(origin: Vec3, dir: Vec3, t: f32) -> Vec3 {
    let point = origin + dir * t;
    if is_finite_vec(point) {
        return point;
    }
    let axis = |o: f32, d: f32| {
        let value = o as f64 + d as f64 * t as f64;
        if value.is_nan() {
            o
        } else {
            value.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
        }
    };
    Vec3::new(axis(origin.x, dir.x), axis(origin.y, dir.y), axis(origin.z, dir.z))
}

/// A finite point for a hit: the reported point when it is finite, otherwise
/// the saturating ray point.
fn sanitized_point(point: Vec3, origin: Vec3, dir: Vec3, t: f32) -> Vec3 {
    if is_finite_vec(point) {
        point
    } else {
        ray_point(origin, dir, t)
    }
}

/// A unit hit normal that is always finite: non-finite or zero-length normals
/// are replaced by the deterministic fallback `-dir` (unit, because `dir` is),
/// and huge finite normals are normalized scale-safely.
fn sanitized_normal(normal: Vec3, dir: Vec3) -> Vec3 {
    if is_finite_vec(normal) {
        let normal = normal.normalize();
        if normal != Vec3::ZERO {
            return normal;
        }
    }
    -dir
}

/// End point for a shot that resolved nothing, without ever producing a
/// non-finite tracer.
fn miss_end(origin: Vec3, dir: Vec3, range: f32) -> Vec3 {
    match sanitized_ray(origin, dir, range) {
        Some((dir, range)) => ray_point(origin, dir, range),
        None if is_finite_vec(origin) => origin,
        None => Vec3::ZERO,
    }
}

/// Ray against level colliders plus every live actor capsule, keeping only
/// the nearest hit. Actors behind a wall are never considered.
fn nearest_hit(
    level: &Level,
    origin: Vec3,
    dir: Vec3,
    max_range: f32,
    targets: &[(Vec3, f32, f32, bool)],
) -> Option<NearestHit> {
    let (dir, max_range) = sanitized_ray(origin, dir, max_range)?;
    let world_hit =
        raycast_level(level, origin, dir, max_range).filter(|h| h.t.is_finite() && h.t >= 0.0);
    let world_t = world_hit.map_or(max_range, |h| h.t);
    let mut best = world_hit.map(|h| NearestHit {
        actor: None,
        point: sanitized_point(h.point, origin, dir, h.t),
        normal: sanitized_normal(h.normal, dir),
        distance: h.t,
        headshot: false,
    });

    for (i, (feet, radius, height, alive)) in targets.iter().enumerate() {
        if !*alive
            || !is_finite_vec(*feet)
            || !radius.is_finite()
            || !height.is_finite()
            || *radius <= 0.0
            || *height <= 0.0
        {
            continue;
        }
        if let Some(t) = ray_capsule(origin, dir, *feet, *radius, *height, world_t) {
            if best.as_ref().is_none_or(|b| t < b.distance) {
                let point = ray_point(origin, dir, t);
                // Headshot if the impact is in the top 18% of the capsule.
                let headshot = point.y >= feet.y + height * 0.86;
                best = Some(NearestHit {
                    actor: Some(i),
                    point,
                    normal: sanitized_normal(
                        capsule_normal(point, *feet, *radius, *height, dir),
                        dir,
                    ),
                    distance: t,
                    headshot,
                });
            }
        }
    }
    best
}

/// Outward normal of a capsule at `point`.
///
/// Side hits use the radial direction and cap hits answer `UP`/`DOWN`. A point
/// exactly on the axis has no defined outward direction (with a real radius it
/// is unreachable): the mid-axis fallback faces the shooter (`-dir`), which is
/// the correct outward normal for an entry hit and its reverse for an exit hit.
/// Nothing downstream distinguishes the two, so that degenerate case stays a
/// documented limitation rather than a claimed invariant (qa-weapons QA-W07).
fn capsule_normal(point: Vec3, feet: Vec3, radius: f32, height: f32, dir: Vec3) -> Vec3 {
    let bottom = feet.y + radius;
    let top = (feet.y + height - radius).max(bottom);
    let axis = Vec3::new(feet.x, point.y.clamp(bottom, top), feet.z);
    let n = point - axis;
    let eps = (radius.abs() * 1e-3).max(1e-6);
    if n.length() > eps {
        return n.normalize();
    }
    if point.y > top {
        return Vec3::UP;
    }
    if point.y < bottom {
        return Vec3::DOWN;
    }
    let radial = Vec3::new(point.x - feet.x, 0.0, point.z - feet.z);
    if radial.length() > eps {
        radial.normalize()
    } else if dir.length_squared() > 1e-12 {
        // Last resort: face the shooter, assuming the ray came from outside.
        -dir.normalize()
    } else {
        Vec3::UP
    }
}

/// Resolves one hitscan shot.
///
/// `targets` is indexed so the caller can apply damage itself; this function
/// only reports what was hit and where the tracer should end.
///
/// This is the legacy path: damage is full at any distance (no falloff), see
/// [`hitscan`] for the falloff-aware variant. Unusable rays (non-finite or zero
/// direction, invalid range) resolve as a clean miss.
pub fn fire(
    level: &Level,
    origin: Vec3,
    dir: Vec3,
    spec: &WeaponSpec,
    targets: &[(Vec3, f32, f32, bool)],
) -> ShotOutcome {
    match nearest_hit(level, origin, dir, spec.range, targets) {
        Some(hit) => ShotOutcome {
            end: hit.point,
            hit_actor: hit.actor,
            headshot: hit.headshot,
            damage: if hit.actor.is_some() {
                shot_damage(spec, hit.headshot)
            } else {
                0.0
            },
            hit_world: hit.actor.is_none(),
        },
        None => ShotOutcome {
            end: miss_end(origin, dir, spec.range),
            hit_actor: None,
            headshot: false,
            damage: 0.0,
            hit_world: false,
        },
    }
}

/// Damage for a resolved actor hit, with hostile spec values contained.
fn shot_damage(spec: &WeaponSpec, headshot: bool) -> f32 {
    let mult = if headshot {
        if spec.headshot_mult.is_finite() {
            spec.headshot_mult.max(0.0)
        } else {
            1.0
        }
    } else {
        1.0
    };
    let damage = spec.damage * mult;
    if damage.is_finite() {
        damage.max(0.0)
    } else {
        0.0
    }
}

/// Resolves one hitscan shot into a typed [`Hit`] with distance falloff.
///
/// Only the nearest hit is returned. `damage` is non-zero only for actor hits
/// and already includes falloff and the headshot multiplier, so the caller can
/// apply it exactly once. Unusable rays resolve to `None`.
pub fn hitscan(
    level: &Level,
    origin: Vec3,
    dir: Vec3,
    spec: &WeaponSpec,
    targets: &[(Vec3, f32, f32, bool)],
) -> Option<Hit> {
    let hit = nearest_hit(level, origin, dir, spec.range, targets)?;
    let damage = match hit.actor {
        Some(_) => {
            let falloff = spec.damage_at(hit.distance);
            let mult = if hit.headshot {
                if spec.headshot_mult.is_finite() {
                    spec.headshot_mult.max(0.0)
                } else {
                    1.0
                }
            } else {
                1.0
            };
            let damage = falloff * mult;
            if damage.is_finite() {
                damage.max(0.0)
            } else {
                0.0
            }
        }
        None => 0.0,
    };
    Some(Hit {
        actor: hit.actor,
        point: hit.point,
        normal: hit.normal,
        distance: hit.distance,
        headshot: hit.headshot,
        damage,
    })
}

// ---------------------------------------------------------------------------
// Explosive blasts and melee strikes
// ---------------------------------------------------------------------------

/// One actor caught by a [`Blast`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlastHit {
    /// Index into the target slice.
    pub actor: usize,
    /// Closest point on the actor's capsule axis to the blast center.
    pub point: Vec3,
    /// Distance from the center to that point.
    pub distance: f32,
    /// Damage after radial falloff; always finite and positive.
    pub damage: f32,
}

/// A radial explosion at a point.
///
/// [`Self::resolve`] is a pure query: it reads the level colliders and the
/// actor capsules it is given and returns the hit list. It never applies
/// damage, spawns FX or touches global state -- the caller does that.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blast {
    pub center: Vec3,
    pub radius: f32,
    /// Damage at the center; falls off quadratically to zero at `radius`.
    pub damage: f32,
}

impl Blast {
    /// Resolves the blast against `level` colliders and `targets`.
    ///
    /// Boundary policy: a non-finite center, a non-finite or non-positive
    /// radius, and non-finite or non-positive damage resolve to no hits.
    /// Targets are filtered exactly like [`hitscan`] targets (alive, finite
    /// capsule, positive radius and height) and keep their slice order, so the
    /// result is deterministic. Distance is measured to the capsule's vertical
    /// axis, not its surface. A target is shielded when level geometry blocks
    /// the segment from the center to it; the occlusion probe starts just off
    /// the center so an explosion sitting on a wall still reaches the space in
    /// front of it. Only targets taking positive damage are reported, and every
    /// returned distance and damage is finite.
    pub fn resolve(&self, level: &Level, targets: &[(Vec3, f32, f32, bool)]) -> Vec<BlastHit> {
        let mut hits = Vec::new();
        if !is_finite_vec(self.center)
            || !self.radius.is_finite()
            || self.radius <= 0.0
            || !self.damage.is_finite()
            || self.damage <= 0.0
        {
            return hits;
        }
        for (actor, (feet, radius, height, alive)) in targets.iter().enumerate() {
            if !*alive
                || !is_finite_vec(*feet)
                || !radius.is_finite()
                || !height.is_finite()
                || *radius <= 0.0
                || *height <= 0.0
            {
                continue;
            }
            let a = *feet + Vec3::new(0.0, *radius, 0.0);
            let b = *feet + Vec3::new(0.0, (*height - *radius).max(*radius), 0.0);
            let point = closest_on_segment(self.center, a, b);
            if !is_finite_vec(point) {
                continue;
            }
            let distance = (point - self.center).length();
            if !distance.is_finite() || distance > self.radius {
                continue;
            }
            if !self.exposed(level, point, distance) {
                continue;
            }
            let damage = self.damage * blast_falloff(distance, self.radius);
            if !damage.is_finite() || damage <= 0.0 {
                continue;
            }
            hits.push(BlastHit {
                actor,
                point,
                distance,
                damage,
            });
        }
        hits
    }

    /// Whether level geometry leaves the segment center -> `point` clear.
    fn exposed(&self, level: &Level, point: Vec3, distance: f32) -> bool {
        if distance <= 1e-4 {
            return true;
        }
        let dir = (point - self.center) / distance;
        if !is_finite_vec(dir) {
            return false;
        }
        // Start just past the center: an explosion resting on a wall must not
        // block itself with a t=0 hit, while the wall still shields the far
        // side. `raycast_level` keeps its own boundary policy.
        let offset = 0.05f32.min(distance * 0.5);
        let origin = self.center + dir * offset;
        if !is_finite_vec(origin) {
            return false;
        }
        let max_dist = distance - offset;
        if max_dist <= 0.0 {
            return true;
        }
        raycast_level(level, origin, dir, max_dist).is_none()
    }
}

/// Closest point on segment `a..b` to `point`, robust to hostile magnitudes.
fn closest_on_segment(point: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let denom = ab.dot(&ab);
    if !denom.is_finite() || denom <= 1e-12 {
        return a;
    }
    let t = (point - a).dot(&ab) / denom;
    if !t.is_finite() {
        return a;
    }
    a + ab * t.clamp(0.0, 1.0)
}

/// Radial falloff: 1 at the center, 0 at the edge, quadratic in between.
fn blast_falloff(distance: f32, radius: f32) -> f32 {
    let t = (distance / radius).clamp(0.0, 1.0);
    (1.0 - t) * (1.0 - t)
}

/// One actor hit by a melee strike.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeHit {
    pub actor: usize,
    /// Ground-plane distance from the attacker to the target.
    pub distance: f32,
    pub damage: f32,
}

/// Resolves a melee swing as a reach-and-cone query -- there is no ray.
///
/// Policy, pinned by the tests:
/// - the attacker's forward is projected onto the ground plane; a zero
///   horizontal forward never hits;
/// - a target is in reach when its XZ distance to the attacker is `<=
///   reach.reach` (inclusive) and it lies within `reach.half_angle` of forward;
/// - `reach.vertical` bounds the feet-to-feet height difference (capsule height
///   is not considered);
/// - only alive targets with a valid capsule, nearest first, ties by slice
///   order; damage is the full strike damage (no distance falloff);
/// - there is no occlusion test: walls do not block a swing.
///
/// Boundary policy: non-finite inputs, a non-positive reach/angle/damage and a
/// negative vertical budget resolve to no hit.
pub fn melee_strike(
    attacker: Vec3,
    forward: Vec3,
    reach: MeleeReach,
    damage: f32,
    targets: &[(Vec3, f32, f32, bool)],
) -> Option<MeleeHit> {
    if !is_finite_vec(attacker)
        || !is_finite_vec(forward)
        || !reach.reach.is_finite()
        || reach.reach <= 0.0
        || !reach.half_angle.is_finite()
        || reach.half_angle <= 0.0
        || !reach.vertical.is_finite()
        || reach.vertical < 0.0
        || !damage.is_finite()
        || damage <= 0.0
    {
        return None;
    }
    let flat = Vec3::new(forward.x, 0.0, forward.z);
    let flat_len = flat.length();
    if !flat_len.is_finite() || flat_len <= 1e-6 {
        return None;
    }
    let forward = flat / flat_len;
    let cos_cone = reach.half_angle.clamp(0.0, std::f32::consts::PI).cos();

    let mut best: Option<MeleeHit> = None;
    for (actor, (feet, radius, height, alive)) in targets.iter().enumerate() {
        if !*alive
            || !is_finite_vec(*feet)
            || !radius.is_finite()
            || !height.is_finite()
            || *radius <= 0.0
            || *height <= 0.0
        {
            continue;
        }
        if (feet.y - attacker.y).abs() > reach.vertical {
            continue;
        }
        let to = Vec3::new(feet.x - attacker.x, 0.0, feet.z - attacker.z);
        let distance = to.length();
        if !distance.is_finite() || distance > reach.reach {
            continue;
        }
        if distance > 1e-6 {
            let dir = to / distance;
            if dir.dot(&forward) < cos_cone {
                continue;
            }
        }
        if best.as_ref().is_none_or(|b| distance < b.distance) {
            best = Some(MeleeHit {
                actor,
                distance,
                damage,
            });
        }
    }
    best
}

/// Largest spread sampled by [`spread_dir`], as a radial tangent offset.
///
/// The sample is `forward + perpendicular * r` with `r = spread * √u`, so a
/// spread of 1.0 is already a 45° cone half-angle. Larger values are clamped:
/// past this a "spread" no longer describes a weapon cone, and clamping keeps
/// hostile callers inside a documented range.
pub const MAX_SPREAD: f32 = 1.0;

/// Builds a direction inside a cone around `forward`.
///
/// Boundary policy: a non-finite `forward` returns the zero vector; a
/// non-finite or non-positive `spread` returns `forward` unchanged without
/// consuming randomness; a finite positive spread is clamped to
/// [`MAX_SPREAD`]. The result is always finite (unit for a non-zero forward).
pub fn spread_dir(forward: Vec3, spread: f32, rng: &mut Rng) -> Vec3 {
    if !is_finite_vec(forward) {
        return Vec3::ZERO;
    }
    if !spread.is_finite() {
        return forward;
    }
    let spread = spread.clamp(0.0, MAX_SPREAD);
    if spread <= 0.0 {
        return forward;
    }
    let up = if forward.y.abs() > 0.95 { Vec3::RIGHT } else { Vec3::UP };
    let right = forward.cross(up).normalize();
    let up2 = right.cross(forward).normalize();

    // Uniform disc sample, then tilt.
    let r = spread * rng.next_f32().sqrt();
    let a = rng.next_f32() * std::f32::consts::TAU;
    (forward + right * (a.cos() * r) + up2 * (a.sin() * r)).normalize()
}

/// Small xorshift RNG — deterministic and allocation-free.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(0x9E37_79B9_7F4A_7C15))
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 32) as u32
    }

    pub fn next_f32(&mut self) -> f32 {
        (self.next_u32() as f32) / (u32::MAX as f32)
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }

    pub fn chance(&mut self, p: f32) -> bool {
        self.next_f32() < p
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new(0xDEAD_BEEF_CAFE_1234)
    }
}

/// Line-of-sight check used by AI.
///
/// Non-finite endpoints report no line of sight: an invalid position must not
/// be treated as unobstructed.
pub fn has_los(level: &Level, from: Vec3, to: Vec3) -> bool {
    if !is_finite_vec(from) || !is_finite_vec(to) {
        return false;
    }
    let d = to - from;
    let dist = d.length();
    if dist < 0.01 {
        return true;
    }
    let dir = d / dist;
    match raycast_level(level, from, dir, dist) {
        Some(h) => h.t >= dist - 0.35,
        None => true,
    }
}

/// True when `a` can see `b` and is within `range`.
pub fn can_engage(level: &Level, eye: Vec3, target: Vec3, range: f32) -> bool {
    dist_xz(eye, target) <= range && has_los(level, eye, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{BoxCollider, LevelSource};

    fn test_level(colliders: Vec<BoxCollider>) -> Level {
        Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders,
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::new(-200.0, -20.0, -200.0),
            bounds_max: Vec3::new(200.0, 40.0, 200.0),
            terrain: None,
            terrain_revision: 0,
        }
    }

    fn peak_recoil(kind: WeaponKind) -> f32 {
        let mut w = Weapon::new(kind);
        assert!(w.consume_shot(false).is_some());
        let mut peak = 0.0f32;
        for _ in 0..120 {
            w.tick(1.0 / 60.0);
            peak = peak.max(w.recoil_offset().0);
        }
        peak
    }

    #[test]
    fn recoil_spring_recovers_after_a_shot() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        assert!(w.consume_shot(false).is_some());
        w.tick(1.0 / 60.0);
        let (pitch, _) = w.recoil_offset();
        assert!(pitch > 0.0, "the shot should push the aim up, got {pitch}");

        for _ in 0..240 {
            w.tick(1.0 / 60.0);
        }
        let (pitch, yaw) = w.recoil_offset();
        assert!(pitch.abs() < 1e-3, "pitch should settle, got {pitch}");
        assert!(yaw.abs() < 1e-3, "yaw should settle, got {yaw}");
        assert!(w.recoil_settled());
    }

    #[test]
    fn carbine_kicks_harder_than_pistol() {
        let pistol = peak_recoil(WeaponKind::Pistol);
        let rifle = peak_recoil(WeaponKind::Rifle);
        assert!(
            rifle > pistol,
            "carbine peak {rifle} should exceed pistol peak {pistol}"
        );
    }

    #[test]
    fn recoil_is_deterministic() {
        let run = || {
            let mut w = Weapon::new(WeaponKind::Rifle);
            let mut trace = Vec::new();
            for _ in 0..8 {
                assert!(w.consume_shot(false).is_some());
                for _ in 0..6 {
                    w.tick(1.0 / 60.0);
                    trace.push(w.recoil_offset());
                }
            }
            trace
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn bloom_grows_per_shot_and_decays_over_time() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        let first = w.consume_shot(false).unwrap();
        assert!(
            (first - w.first_shot_spread(false)).abs() < 1e-6,
            "the first shot should use base accuracy"
        );
        let bloom_after_first = w.bloom;
        assert!(bloom_after_first > 0.0);

        // Wait exactly one fire interval: still not enough decay to erase the
        // shot's bloom, so the next shot is wider.
        let interval = w.fire_interval();
        w.tick(interval);
        let second = w.consume_shot(false).unwrap();
        assert!(second > first, "sustained fire should bloom: {second} vs {first}");
        assert!(w.bloom > bloom_after_first);

        let before = w.bloom;
        w.tick(0.1);
        assert!(w.bloom < before, "bloom should decay with time");
        w.tick(3.0);
        assert_eq!(w.bloom, 0.0, "bloom should bottom out at zero");
    }

    #[test]
    fn bloom_is_clamped_and_spread_stays_capped() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.in_magazine = 10_000;
        w.reserve = 0;
        for _ in 0..200 {
            let interval = w.fire_interval();
            w.tick(interval);
            assert!(w.consume_shot(false).is_some());
        }
        assert!(w.bloom <= 1.0);
        let base = w.first_shot_spread(false);
        assert!(w.current_spread(false) <= base * w.kind.max_bloom_mult() + 1e-6);
    }

    #[test]
    fn hitscan_picks_the_nearest_target() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 8.0),
            Vec3::new(3.0, 2.0, 0.5),
        )]);
        let origin = Vec3::new(0.0, 1.0, 0.0);
        let dir = Vec3::new(0.0, 0.0, 1.0);
        let spec = WeaponKind::Rifle.spec();

        // Both actors are in front of the wall; the second one is nearer.
        let targets = [
            (Vec3::new(0.0, 0.0, 6.0), 0.35, 1.8, true),
            (Vec3::new(0.0, 0.0, 2.0), 0.35, 1.8, true),
        ];
        let hit = hitscan(&level, origin, dir, &spec, &targets).expect("actor hit");
        assert_eq!(hit.actor, Some(1), "nearest actor wins");
        assert!(hit.distance < 2.0 + 0.35 + 0.01);
        assert!(hit.damage > 0.0);
        assert!(matches!(hit.event(), WeaponEvent::ActorHit { actor: 1, .. }));

        // A dead near actor is skipped, so the far one is next.
        let targets = [
            (Vec3::new(0.0, 0.0, 6.0), 0.35, 1.8, true),
            (Vec3::new(0.0, 0.0, 2.0), 0.35, 1.8, false),
        ];
        let hit = hitscan(&level, origin, dir, &spec, &targets).expect("far actor hit");
        assert_eq!(hit.actor, Some(0));
    }

    #[test]
    fn hitscan_wall_blocks_actors_behind_it() {
        let level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 3.0),
            Vec3::new(3.0, 2.0, 0.5),
        )]);
        let targets = [(Vec3::new(0.0, 0.0, 6.0), 0.35, 1.8, true)];
        let hit = hitscan(
            &level,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            &WeaponKind::Rifle.spec(),
            &targets,
        )
        .expect("wall hit");
        assert_eq!(hit.actor, None);
        assert!((hit.distance - 2.5).abs() < 1e-3);
        assert!(hit.normal.z < -0.9, "normal should face the shooter");
        assert_eq!(hit.damage, 0.0);
        assert!(matches!(hit.event(), WeaponEvent::Impact { .. }));
    }

    #[test]
    fn damage_falls_off_with_distance() {
        let spec = WeaponKind::Rifle.spec();
        assert!((spec.damage_at(0.0) - spec.damage).abs() < 1e-6);
        let mid = spec.damage_at(spec.range * 0.5);
        let far = spec.damage_at(spec.range);
        assert!(mid < spec.damage);
        assert!(far < mid);
        assert!(far >= spec.damage * 0.44);
    }

    #[test]
    fn cannot_fire_while_reloading() {
        let mut w = Weapon::new(WeaponKind::Pistol);
        assert!(w.consume_shot(false).is_some());
        w.begin_reload();
        assert!(w.is_reloading());

        // Rate of fire is ready again, but the reload still blocks the shot.
        let interval = w.fire_interval();
        w.tick(interval);
        assert!(w.consume_shot(false).is_none());
        assert!(w.try_fire(false, true).is_none());
        assert_eq!(w.in_magazine, w.spec().magazine - 1);

        let reload = w.spec().reload_time;
        w.tick(reload + 0.01);
        assert!(!w.is_reloading());
        assert_eq!(w.in_magazine, w.spec().magazine);
        assert!(w.consume_shot(false).is_some());
    }

    #[test]
    fn fire_rate_accumulates_without_losing_time() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.in_magazine = 10_000;
        w.reserve = 0;
        let dt = 1.0 / 120.0;
        let steps = 600; // five seconds
        let mut shots = 0u32;
        for _ in 0..steps {
            w.tick(dt);
            if w.try_fire(false, true).is_some() {
                shots += 1;
            }
        }
        let total = steps as f32 * dt;
        let expected = (total / w.fire_interval()).floor() as u32 + 1;
        assert_eq!(shots, expected, "accumulator should keep the exact cadence");
    }

    #[test]
    fn semi_needs_a_fresh_press_while_auto_keeps_firing() {
        let mut semi = Weapon::new(WeaponKind::Pistol);
        assert_eq!(semi.mode, FireMode::Semi);
        assert!(semi.try_fire(false, true).is_some());
        semi.tick(semi.fire_interval() + 0.01);
        assert!(semi.try_fire(false, true).is_none(), "holding must not refire");
        semi.tick(semi.fire_interval() + 0.01);
        assert!(semi.try_fire(false, false).is_none());
        assert!(semi.try_fire(false, true).is_some(), "release + press refires");

        let mut auto = Weapon::new(WeaponKind::Rifle);
        assert_eq!(auto.mode, FireMode::Auto);
        assert!(auto.try_fire(false, true).is_some());
        auto.tick(auto.fire_interval() + 0.01);
        assert!(auto.try_fire(false, true).is_some(), "held trigger keeps firing");
    }

    #[test]
    fn shots_and_failures_emit_events() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        assert!(w.take_events().is_empty());
        assert!(w.try_fire(false, true).is_some());
        assert!(w.take_events().contains(&WeaponEvent::MuzzleFlash));

        // Empty magazine: a fresh press reports a dry fire.
        w.in_magazine = 0;
        w.reserve = 0;
        let interval = w.fire_interval();
        w.tick(interval + 0.01);
        assert!(w.try_fire(false, false).is_none());
        assert!(w.try_fire(false, true).is_none());
        assert!(w.take_events().contains(&WeaponEvent::DryFire));
    }

    #[test]
    fn reload_emits_start_and_finish_events() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        assert!(w.consume_shot(false).is_some());
        w.begin_reload();
        assert!(w.take_events().contains(&WeaponEvent::ReloadStarted));
        let reload = w.spec().reload_time;
        w.tick(reload + 0.01);
        assert!(w.take_events().contains(&WeaponEvent::ReloadFinished));
    }

    // -- QA regressions ----------------------------------------------------

    fn dry_fires(w: &mut Weapon) -> usize {
        w.take_events()
            .iter()
            .filter(|e| **e == WeaponEvent::DryFire)
            .count()
    }

    #[test]
    fn recoil_tick_terminates_for_hostile_dt() {
        let mut r = Recoil::new();
        r.kick(0.42, 0.14);
        for dt in [
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            1e6,
            f32::NAN,
            -1.0,
            0.0,
        ] {
            r.tick(dt);
            assert!(r.pitch.is_finite() && r.yaw.is_finite());
            assert!(r.pitch_vel.is_finite() && r.yaw_vel.is_finite());
        }
        // A finite but absurd frame is clamped, not stepped through.
        r.kick(0.42, 0.14);
        r.tick(1e30);
        assert!(r.pitch.is_finite() && r.yaw.is_finite());

        // The same hostile frame time must not poison the weapon tick.
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.tick(f32::INFINITY);
        w.tick(f32::NAN);
        assert!(w.can_fire(), "a broken clock should not consume the ready shot");
        assert!(w.recoil_offset().0.is_finite());
    }

    #[test]
    fn recoil_integration_is_partition_independent() {
        let sample = |dt: f32| {
            let mut r = Recoil::new();
            r.kick(0.42, 0.14);
            let steps = (0.1 / dt).round() as u32;
            for _ in 0..steps {
                r.tick(dt);
            }
            (r.pitch, r.yaw)
        };
        let reference = sample(0.1);
        for dt in [1.0 / 30.0, 1.0 / 60.0, 1.0 / 120.0, 1.0 / 240.0] {
            let got = sample(dt);
            assert!(
                (got.0 - reference.0).abs() < 1e-5,
                "pitch depends on the tick partition at dt={dt}: {} vs {}",
                got.0,
                reference.0
            );
            assert!(
                (got.1 - reference.1).abs() < 1e-5,
                "yaw depends on the tick partition at dt={dt}: {} vs {}",
                got.1,
                reference.1
            );
        }
    }

    #[test]
    fn large_dt_frames_carry_fire_debt() {
        let count = |frame: f32| {
            let mut w = Weapon::new(WeaponKind::Rifle);
            w.in_magazine = 10_000;
            w.reserve = 0;
            let mut shots = if w.try_fire(false, true).is_some() { 1 } else { 0 };
            let frames = (3.5 / frame).round() as u32;
            for _ in 0..frames {
                w.tick(frame);
                while w.try_fire(false, true).is_some() {
                    shots += 1;
                }
            }
            shots
        };
        let reference = count(1.0 / 240.0);
        assert_eq!(reference, 37, "3.5 s at carbine RPM is 37 shots");
        for frame in [1.0 / 60.0, 1.0 / 30.0, 0.25, 0.5] {
            assert_eq!(
                count(frame),
                reference,
                "a frame of {frame} s must not discard fire time"
            );
        }
    }

    #[test]
    fn fire_debt_survives_until_spent() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.in_magazine = 10_000;
        w.reserve = 0;
        let interval = w.fire_interval();
        assert!(w.try_fire(false, true).is_some(), "initial ready shot");
        w.tick(0.25);
        assert!(w.try_fire(false, true).is_some());
        assert!(
            w.fire_accum > interval,
            "leftover debt should be kept, got {}",
            w.fire_accum
        );
        let debt = w.fire_accum;
        w.tick(0.0);
        assert!(
            w.fire_accum >= debt,
            "a held tick must not discard carried debt"
        );
        assert!(w.try_fire(false, false).is_none());
        w.tick(0.0);
        assert!(
            w.fire_accum <= interval + 1e-6,
            "releasing the trigger clamps the bank"
        );
    }

    #[test]
    fn semi_press_during_reload_is_buffered() {
        let mut w = Weapon::new(WeaponKind::Pistol);
        assert!(w.try_fire(false, true).is_some());
        assert!(w.try_fire(false, false).is_none());
        w.begin_reload();
        let interval = w.fire_interval();
        w.tick(interval);
        assert!(w.try_fire(false, true).is_none(), "reload still blocks");
        let reload = w.spec().reload_time;
        w.tick(reload);
        assert!(
            w.try_fire(false, true).is_some(),
            "the buffered press fires once the reload completes"
        );
    }

    #[test]
    fn semi_press_during_cooldown_is_buffered() {
        let mut w = Weapon::new(WeaponKind::Pistol);
        assert!(w.try_fire(false, true).is_some());
        assert!(w.try_fire(false, false).is_none());
        assert!(w.try_fire(false, true).is_none(), "cooldown blocks the shot");
        assert!(
            !w.take_events().contains(&WeaponEvent::DryFire),
            "a cooldown wait is not a dry fire"
        );
        let interval = w.fire_interval();
        w.tick(interval);
        assert!(
            w.try_fire(false, true).is_some(),
            "the buffered press fires after the cooldown"
        );
    }

    #[test]
    fn semi_buffered_press_is_dropped_on_release() {
        let mut w = Weapon::new(WeaponKind::Pistol);
        assert!(w.try_fire(false, true).is_some());
        w.begin_reload();
        w.tick(w.fire_interval());
        assert!(
            w.try_fire(false, true).is_none(),
            "the press is buffered while the reload runs"
        );
        assert!(w.try_fire(false, false).is_none(), "release");
        w.tick(w.spec().reload_time);
        assert!(
            w.try_fire(false, false).is_none(),
            "a buffered press released during the reload must not fire"
        );
        assert!(
            w.try_fire(false, true).is_some(),
            "a fresh press after the reload fires"
        );
    }

    #[test]
    fn synced_trigger_requires_a_fresh_press() {
        let mut w = Weapon::new(WeaponKind::Pistol);
        // The trigger was already held before this stage: no fresh press.
        w.sync_trigger(true);
        assert!(w.try_fire(false, true).is_none());
        assert!(w.try_fire(false, false).is_none());
        assert!(w.try_fire(false, true).is_some(), "a new press fires");

        // A press buffered during the cooldown is discarded by the re-base.
        w.try_fire(false, false); // release
        w.try_fire(false, true); // press while cooling down: buffered
        w.sync_trigger(false);
        w.tick(w.fire_interval());
        assert!(
            w.try_fire(false, false).is_none(),
            "sync must clear the buffered press"
        );
        assert!(w.try_fire(false, true).is_some(), "a fresh press fires");
    }

    #[test]
    fn synced_held_trigger_does_not_fire_auto() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        // Automatic fire must also honour the re-base: a trigger held through
        // a stage transition is not a fresh press.
        w.sync_trigger(true);
        assert!(w.try_fire(false, true).is_none());
        w.sync_trigger(false);
        assert!(w.try_fire(false, true).is_some(), "a fresh press fires");
    }

    #[test]
    fn damage_at_rejects_negative_damage() {
        let mut spec = WeaponKind::Rifle.spec();
        spec.damage = -10.0;
        assert_eq!(spec.damage_at(0.0), 0.0);
        assert_eq!(spec.damage_at(spec.range), 0.0);
    }

    #[test]
    fn auto_held_through_empty_reloads_and_keeps_firing() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.in_magazine = 1;
        assert!(w.try_fire(false, true).is_some(), "last round");
        assert!(w.is_reloading(), "an empty magazine auto-reloads when reserve lasts");
        let reload = w.spec().reload_time;
        w.tick(reload);
        assert!(
            w.try_fire(false, true).is_some(),
            "held auto resumes after the reload"
        );
    }

    #[test]
    fn empty_auto_attempt_reloads_when_reserve_remains() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.in_magazine = 0;
        let interval = w.fire_interval();
        w.tick(interval);
        assert!(w.try_fire(false, true).is_none());
        assert!(w.is_reloading(), "held auto starts the reload");
    }

    #[test]
    fn dry_fire_only_when_empty_and_once_per_hold() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.in_magazine = 0;
        w.reserve = 0;
        let interval = w.fire_interval();
        w.tick(interval);
        assert!(w.try_fire(false, true).is_none());
        assert_eq!(dry_fires(&mut w), 1);
        w.tick(interval);
        assert!(w.try_fire(false, true).is_none());
        assert_eq!(dry_fires(&mut w), 0, "holding must not click every frame");
        assert!(w.try_fire(false, false).is_none());
        assert!(w.try_fire(false, true).is_none());
        assert_eq!(dry_fires(&mut w), 1, "a new press clicks again");
    }

    #[test]
    fn hostile_inputs_are_sanitized() {
        let level = test_level(Vec::new());
        let targets = [(Vec3::new(0.0, 0.0, 2.0), 0.35, 1.8, true)];
        let mut spec = WeaponKind::Rifle.spec();
        let origin = Vec3::new(0.0, 1.0, 0.0);
        let forward = Vec3::new(0.0, 0.0, 1.0);

        // Zero and non-finite directions are a miss, not a spurious t=0 hit.
        assert!(hitscan(&level, origin, Vec3::ZERO, &spec, &targets).is_none());
        assert!(hitscan(&level, origin, Vec3::new(f32::NAN, 0.0, 0.0), &spec, &targets).is_none());
        let miss = fire(&level, origin, Vec3::ZERO, &spec, &targets);
        assert!(miss.hit_actor.is_none());
        assert!(miss.end.x.is_finite() && miss.end.y.is_finite() && miss.end.z.is_finite());

        // Non-unit directions are normalized, so range stays in metres.
        let unit = hitscan(&level, origin, forward, &spec, &targets).expect("unit hit");
        let doubled = hitscan(&level, origin, forward * 2.0, &spec, &targets).expect("doubled hit");
        assert!((unit.distance - doubled.distance).abs() < 1e-4);

        // Invalid range means the shot cannot resolve.
        spec.range = f32::INFINITY;
        assert!(hitscan(&level, origin, forward, &spec, &targets).is_none());
        spec.range = -5.0;
        assert!(hitscan(&level, origin, forward, &spec, &targets).is_none());

        // Non-finite or negative damage is contained to zero.
        spec.range = 140.0;
        spec.damage = f32::NAN;
        let hit = hitscan(&level, origin, forward, &spec, &targets).expect("hit");
        assert_eq!(hit.damage, 0.0);
        spec.damage = -10.0;
        let hit = hitscan(&level, origin, forward, &spec, &targets).expect("hit");
        assert_eq!(hit.damage, 0.0);

        // Hostile bloom cannot widen the cone to NaN.
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.bloom = f32::NAN;
        assert!(w.current_spread(false).is_finite());

        // Non-finite spread falls back to the forward direction.
        let mut rng = Rng::default();
        assert_eq!(spread_dir(forward, f32::NAN, &mut rng), forward);
    }

    /// Boundary policy (QA-W06): hostile ray inputs are rejected or saturated,
    /// never propagated, and huge finite values stay finite.
    #[test]
    fn ray_boundaries_reject_hostile_inputs_and_saturate_huge_ones() {
        let level = test_level(Vec::new());
        let targets = [(Vec3::new(0.0, 0.0, 2.0), 0.35, 1.8, true)];
        let spec = WeaponKind::Rifle.spec();
        let origin = Vec3::new(0.0, 1.0, 0.0);
        let forward = Vec3::new(0.0, 0.0, 1.0);

        // NaN/inf origins are a deterministic clean miss: nothing hits and the
        // tracer end stays finite.
        for hostile in [
            Vec3::new(f32::NAN, 1.0, 0.0),
            Vec3::new(f32::INFINITY, 1.0, 0.0),
            Vec3::new(0.0, f32::NEG_INFINITY, 0.0),
        ] {
            assert!(hitscan(&level, hostile, forward, &spec, &targets).is_none());
            let miss = fire(&level, hostile, forward, &spec, &targets);
            assert!(miss.hit_actor.is_none());
            assert_eq!(miss.damage, 0.0);
            assert!(!miss.hit_world);
            assert!(
                is_finite_vec(miss.end),
                "end {:?} from {hostile:?}",
                miss.end
            );
        }

        // A zero direction is rejected instead of resolving a spurious t=0 hit
        // at the origin.
        assert!(hitscan(&level, origin, Vec3::ZERO, &spec, &targets).is_none());
        let miss = fire(&level, origin, Vec3::ZERO, &spec, &targets);
        assert_eq!(miss.end, origin, "a rejected ray reports its origin");
        assert!(miss.hit_actor.is_none());

        // Direction is scale-invariant: huge and tiny finite vectors resolve
        // exactly like the unit vector instead of rescaling the range.
        let unit = hitscan(&level, origin, forward, &spec, &targets).expect("unit hit");
        for scale in [1e-30f32, 1e30, f32::MAX] {
            let scaled = hitscan(&level, origin, forward * scale, &spec, &targets)
                .unwrap_or_else(|| panic!("scaled hit at {scale}"));
            assert_eq!(scaled.actor, unit.actor);
            assert_eq!(scaled.point, unit.point);
            assert!((scaled.distance - unit.distance).abs() < 1e-4);
            assert!((scaled.damage - unit.damage).abs() < 1e-4);
        }

        // Huge-but-finite origin and range saturate the tracer instead of
        // overflowing it to infinity.
        let mut huge = spec;
        huge.range = f32::MAX;
        let huge_origin = Vec3::new(f32::MAX, f32::MAX, f32::MAX);
        let outcome = fire(&level, huge_origin, forward, &huge, &targets);
        assert!(
            is_finite_vec(outcome.end),
            "huge finite inputs leaked a non-finite end: {:?}",
            outcome.end
        );

        // A non-finite (or zero) normal is replaced deterministically, and a
        // huge finite one is normalized, never returned as-is.
        assert_eq!(
            sanitized_normal(Vec3::new(f32::NAN, 0.0, 0.0), forward),
            -forward
        );
        assert_eq!(sanitized_normal(Vec3::ZERO, forward), -forward);
        assert_eq!(
            sanitized_normal(Vec3::new(f32::MAX, 0.0, 0.0), forward),
            Vec3::RIGHT
        );
    }

    /// Boundary policy (QA-W06): spread is clamped to the documented range,
    /// rejections consume no randomness, and a normal spread is unchanged.
    #[test]
    fn spread_dir_clamps_enormous_spread_and_rejects_hostile_values() {
        let forward = Vec3::new(0.0, 0.0, 1.0);

        // Hostile spread values return the aim unchanged and draw nothing.
        let mut rng = Rng::new(7);
        let mut reference = Rng::new(7);
        for hostile in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 0.0] {
            assert_eq!(spread_dir(forward, hostile, &mut rng), forward);
            assert_eq!(
                rng.next_u32(),
                reference.next_u32(),
                "spread {hostile} consumed a draw"
            );
        }

        // Enormous spread is clamped: same seed, same sample as MAX_SPREAD.
        let mut capped_rng = Rng::new(11);
        let mut huge_rng = Rng::new(11);
        let capped = spread_dir(forward, MAX_SPREAD, &mut capped_rng);
        let huge = spread_dir(forward, f32::MAX, &mut huge_rng);
        assert_eq!(huge, capped);
        assert!(is_finite_vec(huge));
        assert!((huge.length() - 1.0).abs() < 1e-5);
        assert!(
            huge.dot(&forward) >= 0.7,
            "the clamped sample escaped the 45° cone: {:?}",
            huge
        );

        // A normal spread still samples a finite unit direction.
        let mut rng = Rng::default();
        let normal = spread_dir(forward, 0.03, &mut rng);
        assert!(is_finite_vec(normal));
        assert!((normal.length() - 1.0).abs() < 1e-5);
    }

    /// Boundary policy (QA-W06): a hostile kick is capped, rejections leave the
    /// spring (including the alternation) untouched, and the spring always
    /// settles again with finite intermediates.
    #[test]
    fn hostile_kicks_are_capped_and_cannot_wedge_the_spring() {
        let mut r = Recoil::new();
        // Rejections are no-ops, including the deterministic alternation.
        let before = (r.pitch, r.yaw, r.pitch_vel, r.yaw_vel, r.swing);
        for (pitch, yaw) in [
            (f32::NAN, f32::NAN),
            (f32::INFINITY, f32::NEG_INFINITY),
            (-1.0, -1.0),
            (0.0, 0.0),
        ] {
            r.kick(pitch, yaw);
            assert_eq!(
                (r.pitch, r.yaw, r.pitch_vel, r.yaw_vel, r.swing),
                before,
                "kick({pitch}, {yaw}) must be a no-op"
            );
        }

        // A legitimate impulse is applied exactly, uncapped.
        r.kick(0.42, 0.14);
        assert_eq!(r.pitch_vel, 0.42);
        assert_eq!(r.yaw_vel, -0.14, "the first yaw kick uses the initial swing");

        // A hostile but finite kick is capped, and every intermediate stays
        // finite while the spring settles again.
        r.kick(f32::MAX, f32::MAX);
        assert!(r.pitch_vel.is_finite() && r.yaw_vel.is_finite());
        assert!(r.pitch_vel.abs() <= Recoil::MAX_KICK);
        assert!(r.yaw_vel.abs() <= Recoil::MAX_KICK);
        let mut settled_at = None;
        for step in 0..600 {
            r.tick(1.0 / 60.0);
            assert!(
                r.pitch.is_finite()
                    && r.yaw.is_finite()
                    && r.pitch_vel.is_finite()
                    && r.yaw_vel.is_finite(),
                "step {step}: the spring left the finite range"
            );
            assert!(
                r.pitch.abs() <= 1.0 && r.yaw.abs() <= 1.0,
                "step {step}: a capped kick produced an absurd aim offset {:?}",
                (r.pitch, r.yaw)
            );
            if settled_at.is_none() && r.is_settled() {
                settled_at = Some(step);
            }
        }
        assert!(settled_at.is_some(), "the spring never settled");
        assert!(r.is_settled());

        // Direct writes to the public fields are contained too.
        r.pitch = f32::MAX;
        r.pitch_vel = f32::NEG_INFINITY;
        r.tick(1.0 / 60.0);
        assert!(r.pitch.is_finite() && r.pitch_vel.is_finite());
        assert!(r.pitch.abs() <= Recoil::MAX_OFFSET);
        assert!(r.pitch_vel.abs() <= Recoil::MAX_KICK);
    }

    #[test]
    fn capsule_normal_points_outward_on_degenerate_hits() {
        let feet = Vec3::ZERO;
        let (radius, height) = (0.35, 1.8);

        // On-axis point past the top segment: the normal must point up.
        let n = capsule_normal(Vec3::new(0.0, height, 0.0), feet, radius, height, Vec3::UP);
        assert!(n.y > 0.9, "top pole should face up, got {n:?}");

        // On-axis point below the bottom segment: the normal must point down.
        let n = capsule_normal(Vec3::new(0.0, 0.0, 0.0), feet, radius, height, Vec3::DOWN);
        assert!(n.y < -0.9, "bottom pole should face down, got {n:?}");

        // Mid-axis fallback faces the shooter instead of into the capsule.
        let n = capsule_normal(Vec3::new(0.0, 0.9, 0.0), feet, radius, height, Vec3::UP);
        assert!(n.y < -0.9, "mid-axis fallback should reverse the ray, got {n:?}");

        // A legitimate side hit on a hair-thin capsule still resolves radially.
        let n = capsule_normal(Vec3::new(0.001, 0.9, 0.0), feet, 1e-4, height, Vec3::UP);
        assert!(n.x > 0.9, "thin capsule should use the radial normal, got {n:?}");
    }

    /// A hit on `actor`, so a test can queue a known number of events.
    fn hit_on(actor: usize) -> Option<Hit> {
        Some(Hit {
            actor: Some(actor),
            point: Vec3::new(actor as f32, 1.0, 0.0),
            normal: Vec3::UP,
            distance: actor as f32,
            headshot: false,
            damage: 1.0,
        })
    }

    /// The per-frame drain must not hand the queue's allocation away: a weapon
    /// that fires on every frame would reallocate its queue on every shot.
    ///
    /// `Weapon::take_events` used to do exactly that through `mem::take`, so
    /// the queue's capacity and address are pinned here across frames that
    /// carry no events and frames that carry several.
    #[test]
    fn draining_events_keeps_the_weapon_queue_allocation() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        let mut out: Vec<WeaponEvent> = Vec::new();

        // An empty frame must not touch either buffer.
        w.drain_events_into(&mut out);
        assert!(out.is_empty());
        assert_eq!(w.events().len(), 0);

        // A frame carrying several events must deliver all of them.
        for actor in 0..3 {
            w.record_hit(hit_on(actor));
        }
        w.drain_events_into(&mut out);
        assert_eq!(out.len(), 3, "every queued event is drained");

        let queue_capacity = w.events.capacity();
        let queue_start = w.events.as_ptr();
        let out_capacity = out.capacity();
        let out_start = out.as_ptr();
        assert!(
            queue_capacity > 0,
            "the first burst must have grown the queue once"
        );

        for frame in 0..120 {
            out.clear();
            let queued = usize::from(frame % 3 != 0);
            if queued == 1 {
                w.record_hit(hit_on(frame));
            }
            w.drain_events_into(&mut out);
            assert_eq!(out.len(), queued, "frame {frame} lost or gained events");
            assert_eq!(
                w.events.capacity(),
                queue_capacity,
                "frame {frame} reallocated the weapon queue"
            );
            assert_eq!(
                w.events.as_ptr(),
                queue_start,
                "frame {frame} replaced the weapon queue's buffer"
            );
        }
        assert_eq!(
            out.capacity(),
            out_capacity,
            "the caller's buffer must not reallocate either"
        );
        assert_eq!(out.as_ptr(), out_start);
    }

    /// The inventory drain must stay equivalent to `take_events` while reusing
    /// the caller's buffer and leaving both weapon queues' capacity intact.
    #[test]
    fn draining_the_inventory_matches_take_events_and_keeps_both_buffers() {
        fn armed() -> Inventory {
            let inv = Inventory::new();
            let mut inv = inv;
            for weapon in inv.slots.iter_mut().flatten() {
                for actor in 0..3 {
                    weapon.record_hit(hit_on(actor));
                }
            }
            inv
        }

        let mut owned = armed();
        let taken = owned.take_events();
        assert_eq!(taken.len(), 6, "two carried weapons with three events each");
        assert!(owned.take_events().is_empty());

        let mut inv = armed();
        let mut buffer: Vec<WeaponEvent> = Vec::new();
        inv.drain_events_into(&mut buffer);
        assert_eq!(buffer, taken, "drain must yield what take_events yielded");
        assert!(!buffer.is_empty(), "the drain path must not drop events");

        let slot_capacity = |inv: &Inventory| -> Vec<usize> {
            inv.slots
                .iter()
                .flatten()
                .map(|weapon| weapon.events.capacity())
                .collect()
        };
        let slot_caps = slot_capacity(&inv);
        assert!(
            slot_caps.iter().all(|capacity| *capacity > 0),
            "both queues grew once while the events were queued"
        );
        let capacity = buffer.capacity();
        let start = buffer.as_ptr();

        for frame in 0..60 {
            buffer.clear();
            let queued = usize::from(frame % 2 == 0);
            if queued == 1 {
                let weapon = inv.slots.iter_mut().flatten().next().expect("sidearm");
                weapon.record_hit(hit_on(frame));
            }
            inv.drain_events_into(&mut buffer);
            assert_eq!(buffer.len(), queued, "frame {frame} lost or gained events");
            // A `mem::take` drain empties the queue's `Vec` along with its
            // allocation, so the next queued event reallocates it; that is
            // invisible in a capacity comparison taken on the *next* frame
            // (the growth repeats exactly), so the post-drain state is pinned.
            assert!(
                inv.slots
                    .iter()
                    .flatten()
                    .all(|weapon| weapon.events.capacity() > 0),
                "frame {frame}: a drain must leave every queue's allocation in place"
            );
            assert_eq!(
                buffer.capacity(),
                capacity,
                "frame {frame} reallocated the caller's event buffer"
            );
            assert_eq!(
                buffer.as_ptr(),
                start,
                "frame {frame} replaced the caller's event buffer"
            );
            assert_eq!(
                slot_capacity(&inv),
                slot_caps,
                "frame {frame} reallocated a weapon queue"
            );
        }
    }

    #[test]
    fn event_queue_drops_oldest_and_counts_drops() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        let total = Weapon::MAX_QUEUED_EVENTS + 8;
        for actor in 0..total {
            w.record_hit(Some(Hit {
                actor: Some(actor),
                point: Vec3::new(actor as f32, 1.0, 0.0),
                normal: Vec3::UP,
                distance: actor as f32,
                headshot: false,
                damage: 1.0,
            }));
        }
        assert_eq!(w.events().len(), Weapon::MAX_QUEUED_EVENTS);
        assert_eq!(w.events_dropped(), 8);
        let events = w.take_events();
        assert!(
            matches!(events.first(), Some(WeaponEvent::ActorHit { actor: 8, .. })),
            "the oldest events are the ones dropped"
        );
        assert!(matches!(
            events.last(),
            Some(WeaponEvent::ActorHit { actor: 39, .. })
        ));
        assert!(w.take_events().is_empty());
    }

    #[test]
    fn record_hit_is_the_one_hit_to_event_conversion() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.record_hit(None);
        assert!(w.events().is_empty(), "a clean miss queues nothing");

        let actor_hit = Hit {
            actor: Some(2),
            point: Vec3::new(1.0, 2.0, 3.0),
            normal: Vec3::UP,
            distance: 4.0,
            headshot: true,
            damage: 7.0,
        };
        let wall_hit = Hit {
            actor: None,
            point: Vec3::new(0.0, 1.0, 5.0),
            normal: Vec3::new(0.0, 0.0, -1.0),
            distance: 5.0,
            headshot: false,
            damage: 0.0,
        };
        w.record_hit(Some(actor_hit));
        w.record_hit(Some(wall_hit));
        assert_eq!(
            w.take_events(),
            vec![actor_hit.event(), wall_hit.event()],
            "the queue carries exactly the converted hits, in order"
        );
    }

    #[test]
    fn recoil_settle_requires_zero_velocity() {
        let mut r = Recoil::new();
        r.pitch = 0.0;
        r.pitch_vel = 1.0;
        assert!(!r.is_settled(), "a moving spring is not settled");
        r.tick(1.0 / 60.0);
        assert!(r.pitch > 0.0, "the spring should start moving");
    }

    #[test]
    fn zero_yaw_kick_does_not_consume_alternation() {
        let mut r = Recoil::new();
        r.kick(0.2, 0.0);
        r.kick(0.2, 0.0);
        r.kick(0.0, 0.1);
        r.tick(1.0 / 240.0);
        assert!(
            r.yaw < 0.0,
            "the first real yaw kick should use the initial swing side, got {}",
            r.yaw
        );
    }

    #[test]
    fn first_shot_accuracy_only_from_zero_bloom() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        assert_eq!(w.bloom, 0.0);
        assert!((w.current_spread(false) - w.first_shot_spread(false)).abs() < 1e-6);
        assert!(w.consume_shot(false).is_some());
        w.tick(0.05);
        assert!(w.bloom > 0.0);
        assert!(
            w.current_spread(false) > w.first_shot_spread(false),
            "residual bloom widens the next tap"
        );
    }

    #[test]
    fn legacy_fire_keeps_full_damage_while_hitscan_falls_off() {
        let level = test_level(Vec::new());
        let spec = WeaponKind::Rifle.spec();
        let origin = Vec3::new(0.0, 1.0, 0.0);
        let dir = Vec3::new(0.0, 0.0, 1.0);
        let targets = [(Vec3::new(0.0, 0.0, 120.0), 0.35, 1.8, true)];
        let legacy = fire(&level, origin, dir, &spec, &targets);
        let hit = hitscan(&level, origin, dir, &spec, &targets).expect("actor hit");
        assert_eq!(legacy.hit_actor, Some(0));
        assert!(
            (legacy.damage - spec.damage).abs() < 1e-6,
            "fire() has no falloff by contract"
        );
        assert!(hit.damage < legacy.damage, "hitscan() applies falloff");
    }

    // -- Inventory and pickups --------------------------------------------

    #[test]
    fn inventory_slots_keep_their_own_ammo() {
        let mut inv = Inventory::new();
        let pistol_mag = inv.slot(WeaponSlot::Pistol).unwrap().in_magazine;
        let carbine_mag = inv.slot(WeaponSlot::Carbine).unwrap().in_magazine;

        assert!(inv.current_mut().consume_shot(false).is_some());
        assert_eq!(
            inv.slot(WeaponSlot::Pistol).unwrap().in_magazine,
            pistol_mag - 1
        );

        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        assert_eq!(inv.current_slot(), WeaponSlot::Carbine);
        assert_eq!(
            inv.current().in_magazine,
            carbine_mag,
            "switching must not share the pistol's magazine"
        );
        assert_eq!(
            inv.slot(WeaponSlot::Pistol).unwrap().in_magazine,
            pistol_mag - 1,
            "the pistol keeps its own magazine"
        );

        let carbine_reserve = inv.current().reserve;
        assert_eq!(
            inv.give_ammo(WeaponKind::Pistol, 10),
            Some((WeaponSlot::Pistol, 10))
        );
        assert_eq!(
            inv.slot(WeaponSlot::Pistol).unwrap().reserve,
            WeaponKind::Pistol.spec().reserve + 10
        );
        assert_eq!(
            inv.slot(WeaponSlot::Carbine).unwrap().reserve,
            carbine_reserve,
            "ammo goes only to the matching weapon"
        );
    }

    #[test]
    fn switching_has_a_cooldown() {
        let mut inv = Inventory::new();
        assert_eq!(inv.switch_to(WeaponSlot::Pickup), SwitchResult::Empty);
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        assert_eq!(inv.switch_cooldown(), Inventory::SWITCH_COOLDOWN);

        match inv.switch_to(WeaponSlot::Pistol) {
            SwitchResult::CoolingDown { remaining } => {
                assert!((remaining - Inventory::SWITCH_COOLDOWN).abs() < 1e-6);
            }
            other => panic!("expected the cooldown to block, got {other:?}"),
        }
        assert_eq!(
            inv.current_slot(),
            WeaponSlot::Carbine,
            "a blocked switch changes nothing"
        );

        inv.tick(Inventory::SWITCH_COOLDOWN * 0.5);
        assert!(inv.switch_cooldown() > 0.0);
        assert!(!inv.can_switch());
        inv.tick(Inventory::SWITCH_COOLDOWN);
        assert_eq!(inv.switch_cooldown(), 0.0);
        assert!(inv.can_switch());
        assert!(inv.switch_to(WeaponSlot::Pistol).switched());
    }

    #[test]
    fn cannot_switch_while_reloading_unless_cancelled() {
        let mut inv = Inventory::new();
        inv.current_mut().in_magazine = 1;
        inv.current_mut().begin_reload();
        assert!(inv.current().is_reloading());

        assert_eq!(inv.switch_to(WeaponSlot::Carbine), SwitchResult::Reloading);
        assert_eq!(inv.next_weapon(), SwitchResult::Reloading);
        assert_eq!(inv.current_slot(), WeaponSlot::Pistol);
        assert_eq!(
            inv.switch_cooldown(),
            0.0,
            "a refused switch must not start the cooldown"
        );

        assert!(inv
            .switch_to_cancelling_reload(WeaponSlot::Carbine)
            .switched());
        assert!(!inv.slot(WeaponSlot::Pistol).unwrap().is_reloading());
        assert_eq!(
            inv.slot(WeaponSlot::Pistol).unwrap().in_magazine,
            1,
            "cancelling a reload loads nothing"
        );
    }

    #[test]
    fn cycling_follows_the_fixed_slot_order() {
        let mut inv = Inventory::with_only(WeaponKind::Pistol);
        assert_eq!(inv.current_slot(), WeaponSlot::Pistol);
        assert_eq!(inv.next_weapon(), SwitchResult::AlreadyCurrent);
        assert_eq!(inv.previous_weapon(), SwitchResult::AlreadyCurrent);

        assert_eq!(
            inv.give_weapon(WeaponKind::Rifle),
            Some(WeaponSlot::Carbine)
        );
        assert_eq!(
            inv.give_weapon(WeaponKind::Shotgun),
            Some(WeaponSlot::Pickup)
        );

        assert_eq!(
            inv.next_weapon(),
            SwitchResult::Switched {
                from: WeaponSlot::Pistol,
                to: WeaponSlot::Carbine
            }
        );
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert_eq!(
            inv.next_weapon(),
            SwitchResult::Switched {
                from: WeaponSlot::Carbine,
                to: WeaponSlot::Pickup
            }
        );
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert_eq!(
            inv.next_weapon(),
            SwitchResult::Switched {
                from: WeaponSlot::Pickup,
                to: WeaponSlot::Pistol
            },
            "next wraps around"
        );
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert_eq!(
            inv.previous_weapon(),
            SwitchResult::Switched {
                from: WeaponSlot::Pistol,
                to: WeaponSlot::Pickup
            },
            "previous wraps backwards"
        );

        // Empty slots are skipped: with only pistol and carbine, next from
        // the carbine wraps straight to the pistol.
        let mut two = Inventory::new();
        assert!(two.switch_to(WeaponSlot::Carbine).switched());
        two.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert_eq!(
            two.next_weapon(),
            SwitchResult::Switched {
                from: WeaponSlot::Carbine,
                to: WeaponSlot::Pistol
            }
        );

        // The same inputs produce exactly the same cycling sequence.
        let run = || {
            let mut inv = Inventory::with_only(WeaponKind::Pistol);
            inv.give_weapon(WeaponKind::Rifle);
            inv.give_weapon(WeaponKind::Shotgun);
            let mut seen = vec![inv.current_slot()];
            for _ in 0..6 {
                inv.next_weapon();
                seen.push(inv.current_slot());
                inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
            }
            seen
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn pickup_grants_weapon_then_ammo_and_respawns() {
        let mut inv = Inventory::with_only(WeaponKind::Pistol);
        let mut pickup = WeaponPickup::new(WeaponKind::Shotgun, Vec3::new(4.0, 0.0, 0.0))
            .with_radius(2.0)
            .with_ammo(12)
            .with_respawn(5.0);

        assert_eq!(pickup.try_collect(&mut inv, Vec3::new(4.0, 0.0, 2.5)), None);
        assert!(pickup.is_available(), "an out-of-range pass keeps it");
        assert!(!inv.has_kind(WeaponKind::Shotgun));
        assert_eq!(inv.give_ammo(WeaponKind::Shotgun, 5), None, "not carried");

        let event = pickup
            .try_collect(&mut inv, Vec3::new(4.0, 0.0, 1.0))
            .expect("inside the radius");
        assert_eq!(
            event,
            WeaponEvent::Pickup {
                kind: WeaponKind::Shotgun,
                slot: WeaponSlot::Pickup,
                ammo: 0
            }
        );
        assert!(inv.has_kind(WeaponKind::Shotgun));
        assert!(
            inv.take_events().contains(&event),
            "the pickup event rides the weapon event stream"
        );
        assert!(!pickup.is_available());

        // While respawning it cannot be collected again.
        assert_eq!(pickup.try_collect(&mut inv, Vec3::new(4.0, 0.0, 0.0)), None);
        pickup.tick(4.9);
        assert!(!pickup.is_available(), "the respawn timer is still running");
        pickup.tick(0.2);
        assert!(pickup.is_available());

        // The shotgun is carried now, so the same pickup gives ammo.
        let reserve = inv.slot(WeaponSlot::Pickup).unwrap().reserve;
        let event = pickup
            .try_collect(&mut inv, Vec3::new(4.0, 0.0, 0.0))
            .expect("second collect");
        assert_eq!(
            event,
            WeaponEvent::Pickup {
                kind: WeaponKind::Shotgun,
                slot: WeaponSlot::Pickup,
                ammo: 12
            }
        );
        assert_eq!(
            inv.slot(WeaponSlot::Pickup).unwrap().reserve,
            reserve + 12
        );
    }

    #[test]
    fn pickup_radius_is_ground_plane_and_sanitized() {
        let pickup = WeaponPickup::new(WeaponKind::Rifle, Vec3::new(1.0, 0.0, 0.0));
        assert!(pickup.in_range(Vec3::new(1.0, 50.0, 0.0)), "height is ignored");
        assert!(!pickup.in_range(Vec3::new(4.0, 0.0, 0.0)));

        assert!(!pickup.with_radius(f32::NAN).in_range(Vec3::ZERO));
        assert!(!pickup.with_radius(-1.0).in_range(Vec3::ZERO));
        assert!(!pickup.with_radius(0.0).in_range(Vec3::new(2.0, 0.0, 0.0)));
        assert!(!WeaponPickup::new(WeaponKind::Rifle, Vec3::new(f32::NAN, 0.0, 0.0))
            .in_range(Vec3::ZERO));
    }

    #[test]
    fn inventory_keeps_bloom_recoil_and_fire_rate_per_weapon() {
        let mut inv = Inventory::new();
        assert!(inv.current_mut().consume_shot(false).is_some());
        let pistol_bloom = inv.slot(WeaponSlot::Pistol).unwrap().bloom;
        assert!(pistol_bloom > 0.0);

        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        assert_eq!(inv.current().bloom, 0.0, "the carbine starts settled");
        assert_eq!(inv.current().recoil_offset(), (0.0, 0.0));
        assert_eq!(
            inv.slot(WeaponSlot::Pistol).unwrap().bloom,
            pistol_bloom,
            "the pistol keeps its own bloom"
        );
        assert!(
            inv.current().fire_interval() < inv.slot(WeaponSlot::Pistol).unwrap().fire_interval(),
            "each weapon keeps its own rate of fire"
        );

        // Holstered weapons still recover while stowed.
        inv.tick(1.0);
        assert!(inv.slot(WeaponSlot::Pistol).unwrap().bloom < pistol_bloom);
    }

    #[test]
    fn inventory_and_pickup_ignore_hostile_dt() {
        let mut inv = Inventory::new();
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        inv.tick(f32::NAN);
        inv.tick(f32::INFINITY);
        inv.tick(-1.0);
        assert_eq!(
            inv.switch_cooldown(),
            Inventory::SWITCH_COOLDOWN,
            "hostile frame times must not advance the cooldown"
        );

        let mut pickup = WeaponPickup::new(WeaponKind::Shotgun, Vec3::ZERO);
        pickup.tick(f32::NAN);
        pickup.tick(f32::INFINITY);
        assert!(pickup.is_available());
    }

    #[test]
    fn give_ammo_saturates_and_requires_the_weapon() {
        let mut inv = Inventory::with_only(WeaponKind::Pistol);
        assert_eq!(inv.give_ammo(WeaponKind::Rifle, 10), None, "not carried");
        inv.slot_mut(WeaponSlot::Pistol).unwrap().reserve = u32::MAX - 5;
        assert_eq!(
            inv.give_ammo(WeaponKind::Pistol, 100),
            Some((WeaponSlot::Pistol, 5))
        );
        assert_eq!(inv.slot(WeaponSlot::Pistol).unwrap().reserve, u32::MAX);
    }

    // -- Inventory residuals (qa-inventory F1/F2/F6/F7/F10) ----------------

    #[test]
    fn switching_drops_a_buffered_press() {
        let mut inv = Inventory::new();
        inv.current_mut().in_magazine = 5;
        inv.current_mut().begin_reload();
        assert!(
            inv.current_mut().try_fire(false, true).is_none(),
            "the press is buffered while the reload runs"
        );
        assert!(inv
            .switch_to_cancelling_reload(WeaponSlot::Carbine)
            .switched());
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert!(inv.switch_to(WeaponSlot::Pistol).switched());
        assert!(
            inv.current_mut().try_fire(false, true).is_none(),
            "the buffered press survived the switch"
        );
        assert!(inv.current_mut().try_fire(false, false).is_none());
        assert!(inv.current_mut().try_fire(false, true).is_some());
    }

    #[test]
    fn held_trigger_through_a_switch_is_not_a_fresh_press() {
        let mut inv = Inventory::new();
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert!(inv.current_mut().try_fire(false, true).is_some(), "auto fires");
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);

        // The semi pistol has never seen the trigger, but the still-held
        // trigger must not count as a fresh press for it.
        assert!(inv.switch_to(WeaponSlot::Pistol).switched());
        inv.tick(inv.current().fire_interval() + 0.01);
        assert!(
            inv.current_mut().try_fire(false, true).is_none(),
            "a held trigger refired the semi after the switch"
        );
        assert!(inv.current_mut().try_fire(false, false).is_none());
        assert!(inv.current_mut().try_fire(false, true).is_some());
    }

    #[test]
    fn held_trigger_through_a_switch_does_not_fire_auto() {
        let mut inv = Inventory::new();
        // Hold the trigger on the semi pistol so the switch carries "held".
        assert!(inv.current_mut().try_fire(false, true).is_some());
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());

        // The carbine is automatic, but the trigger was already down: it must
        // wait for a release instead of firing on the stale hold.
        assert!(
            inv.current_mut().try_fire(false, true).is_none(),
            "a held trigger fired the incoming auto weapon"
        );
        inv.tick(inv.current().fire_interval() + 0.01);
        assert!(
            inv.current_mut().try_fire(false, true).is_none(),
            "the auto weapon must stay blocked while the trigger is held"
        );
        assert!(inv.current_mut().try_fire(false, false).is_none(), "release");
        inv.tick(inv.current().fire_interval() + 0.01);
        assert!(
            inv.current_mut().try_fire(false, true).is_some(),
            "release + press fires the auto weapon"
        );
    }

    #[test]
    fn first_press_after_a_switch_fires_semi() {
        let mut inv = Inventory::new();
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        // Trigger up on the carbine when switching back.
        assert!(inv.current_mut().try_fire(false, false).is_none());
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert!(inv.switch_to(WeaponSlot::Pistol).switched());

        // No released poll on the pistol after the switch: the first press is
        // a real press and must fire, not be eaten by the re-base.
        assert!(
            inv.current_mut().try_fire(false, true).is_some(),
            "the first press after a trigger-up switch was eaten"
        );
    }

    #[test]
    fn first_press_after_a_switch_fires_auto() {
        let mut inv = Inventory::new();
        assert!(
            inv.current_mut().try_fire(false, false).is_none(),
            "trigger up"
        );
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        assert!(
            inv.current_mut().try_fire(false, true).is_some(),
            "the first press after a trigger-up switch must fire auto"
        );
    }

    #[test]
    fn cancelling_a_reload_drops_the_buffered_press() {
        let mut w = Weapon::new(WeaponKind::Pistol);
        w.in_magazine = 5;
        w.begin_reload();
        assert!(w.try_fire(false, true).is_none(), "buffered during reload");
        assert!(w.cancel_reload());
        assert!(
            w.try_fire(false, true).is_none(),
            "the buffered press must not survive the cancel"
        );
        assert!(w.try_fire(false, true).is_none());
        assert!(w.try_fire(false, false).is_none());
        assert!(w.try_fire(false, true).is_some(), "a fresh press fires");
    }

    #[test]
    fn holstered_weapons_bank_at_most_one_shot() {
        let mut inv = Inventory::new();
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        // Fire once with the trigger held: the carbine's latch stays true.
        assert!(inv.current_mut().try_fire(false, true).is_some());
        assert!(inv.switch_to(WeaponSlot::Pistol).switched());
        // Ten seconds holstered with the stale latch.
        for _ in 0..600 {
            inv.tick(1.0 / 60.0);
        }
        inv.tick(Inventory::SWITCH_COOLDOWN + 0.01);
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());

        let mut shots = 0u32;
        for _ in 0..30 {
            if inv.current_mut().try_fire(false, true).is_some() {
                shots += 1;
            }
            inv.tick(1.0 / 60.0);
        }
        let bound = 0.5 / inv.current().fire_interval() + 2.0;
        assert!(
            shots as f32 <= bound,
            "holstered fire debt burst: {shots} shots in 0.5 s (RPM bound {bound})"
        );
    }

    #[test]
    fn give_weapon_never_replaces_a_carried_weapon() {
        let mut inv = Inventory::new();
        assert_eq!(
            inv.give_weapon(WeaponKind::Shotgun),
            Some(WeaponSlot::Pickup)
        );
        // Break the unique-kind invariant through the public escape hatch so
        // every slot is full and the requested kind is absent.
        inv.slot_mut(WeaponSlot::Pickup).unwrap().kind = WeaponKind::Pistol;
        inv.current_mut().in_magazine = 3;

        assert_eq!(inv.give_weapon(WeaponKind::Shotgun), None);
        assert_eq!(inv.current_slot(), WeaponSlot::Pistol);
        assert_eq!(
            inv.slot(WeaponSlot::Pistol).unwrap().in_magazine,
            3,
            "the equipped weapon keeps its state"
        );
        assert!(inv.slot(WeaponSlot::Pickup).is_some(), "nothing was dropped");

        // A pickup the inventory cannot take is not consumed either.
        let mut pickup = WeaponPickup::new(WeaponKind::Shotgun, Vec3::ZERO);
        assert_eq!(pickup.try_collect(&mut inv, Vec3::ZERO), None);
        assert!(pickup.is_available(), "a refused pickup stays on the ground");
    }

    #[test]
    fn pickup_event_rides_the_receiving_weapon_and_drops_are_aggregated() {
        let mut inv = Inventory::new();
        let mut pickup = WeaponPickup::new(WeaponKind::Shotgun, Vec3::ZERO);
        let event = pickup.try_collect(&mut inv, Vec3::ZERO).expect("granted");
        assert!(matches!(
            event,
            WeaponEvent::Pickup {
                slot: WeaponSlot::Pickup,
                ammo: 0,
                ..
            }
        ));
        assert!(
            inv.slot(WeaponSlot::Pickup).unwrap().events().contains(&event),
            "the event belongs to the weapon that received it"
        );
        assert!(
            !inv.slot(WeaponSlot::Pistol).unwrap().events().contains(&event),
            "the equipped weapon's queue must not carry it"
        );

        // Overflow the holstered carbine's bounded queue.
        let total = Weapon::MAX_QUEUED_EVENTS + 3;
        for actor in 0..total {
            inv.slot_mut(WeaponSlot::Carbine)
                .unwrap()
                .record_hit(Some(Hit {
                    actor: Some(actor),
                    point: Vec3::new(actor as f32, 1.0, 0.0),
                    normal: Vec3::UP,
                    distance: actor as f32,
                    headshot: false,
                    damage: 1.0,
                }));
        }
        assert_eq!(inv.events_dropped(), 3);
        let _ = inv.take_events();
        assert_eq!(
            inv.events_dropped(),
            3,
            "the drop count survives a drain"
        );
    }

    #[test]
    fn cancelling_a_reload_reports_it_and_discards_progress() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        assert!(w.consume_shot(false).is_some());
        w.begin_reload();
        let _ = w.take_events();
        w.tick(w.spec().reload_time * 0.5);
        let progress = w.reload_progress();
        assert!(progress > 0.4 && progress < 0.6, "progress {progress}");

        assert!(w.cancel_reload());
        assert!(w.take_events().contains(&WeaponEvent::ReloadCancelled));
        assert!(!w.is_reloading());
        assert_eq!(
            w.in_magazine,
            w.spec().magazine - 1,
            "cancelling loads nothing"
        );

        w.begin_reload();
        assert!(
            w.reload_progress() < 1e-6,
            "a cancelled reload must start over, got {}",
            w.reload_progress()
        );
        assert!(w.cancel_reload());
        assert!(!w.cancel_reload(), "nothing left to cancel");
    }

    // -- Reload/fire-debt, pickup and cooldown regressions ------------------

    #[test]
    fn holding_auto_through_a_reload_banks_at_most_one_shot() {
        let mut w = Weapon::new(WeaponKind::Rifle);
        w.in_magazine = 1;
        assert!(w.try_fire(false, true).is_some(), "last round");
        assert!(w.is_reloading(), "the empty magazine starts a reload");

        // The trigger stays held for the whole reload.
        w.tick(w.spec().reload_time);
        assert!(!w.is_reloading());
        assert!(
            w.try_fire(false, true).is_some(),
            "the weapon is ready right after the reload"
        );
        assert!(
            w.try_fire(false, true).is_none(),
            "reload time must not bank extra shots for a post-reload burst"
        );
    }

    #[test]
    fn a_saturated_pickup_is_not_consumed() {
        let mut inv = Inventory::with_only(WeaponKind::Pistol);
        inv.slot_mut(WeaponSlot::Pistol).unwrap().reserve = u32::MAX;
        let mut pickup =
            WeaponPickup::new(WeaponKind::Pistol, Vec3::ZERO).with_ammo(WeaponPickup::DEFAULT_AMMO);

        assert_eq!(pickup.try_collect(&mut inv, Vec3::ZERO), None);
        assert!(
            pickup.is_available(),
            "a zero-grant pickup must stay on the ground"
        );
        assert!(
            inv.take_events().is_empty(),
            "no misleading Pickup {{ ammo: 0 }} event"
        );

        // With room in the reserve the same pickup is collected normally.
        inv.slot_mut(WeaponSlot::Pistol).unwrap().reserve = 0;
        let event = pickup.try_collect(&mut inv, Vec3::ZERO).expect("granted");
        assert_eq!(
            event,
            WeaponEvent::Pickup {
                kind: WeaponKind::Pistol,
                slot: WeaponSlot::Pistol,
                ammo: WeaponPickup::DEFAULT_AMMO,
            }
        );
    }

    #[test]
    fn a_hostile_respawn_time_cannot_make_a_pickup_farmable() {
        let mut inv = Inventory::with_only(WeaponKind::Pistol);
        let mut pickup =
            WeaponPickup::new(WeaponKind::Pistol, Vec3::ZERO).with_respawn(f32::NAN);
        assert_eq!(
            pickup.respawn_time,
            WeaponPickup::DEFAULT_RESPAWN,
            "the builder sanitizes a NaN respawn"
        );
        assert!(pickup.try_collect(&mut inv, Vec3::ZERO).is_some());
        assert!(!pickup.is_available(), "a NaN respawn must not be instant");
        pickup.tick(WeaponPickup::DEFAULT_RESPAWN - 0.1);
        assert!(!pickup.is_available());
        pickup.tick(0.2);
        assert!(pickup.is_available());

        // A direct field write is sanitized by the collector too.
        let mut inv = Inventory::with_only(WeaponKind::Pistol);
        let mut pickup = WeaponPickup::new(WeaponKind::Pistol, Vec3::ZERO);
        pickup.respawn_time = f32::INFINITY;
        assert!(pickup.try_collect(&mut inv, Vec3::ZERO).is_some());
        assert!(
            !pickup.is_available(),
            "an infinite respawn must not be instant"
        );
    }

    #[test]
    fn switch_cooldown_is_partition_independent() {
        let mut inv = Inventory::new();
        assert!(inv.switch_to(WeaponSlot::Carbine).switched());
        // 0.30 s as three 0.1 s frames leaves an f32 residue of ~1.5e-8; the
        // switch must be free exactly as after one 0.3 s frame.
        for _ in 0..3 {
            inv.tick(0.1);
        }
        assert_eq!(inv.switch_cooldown(), 0.0);
        assert!(inv.can_switch());
        assert!(inv.switch_to(WeaponSlot::Pistol).switched());
    }

    #[test]
    fn has_los_rejects_non_finite_endpoints() {
        let level = test_level(Vec::new());
        let origin = Vec3::new(0.0, 1.0, 0.0);
        assert!(!has_los(&level, Vec3::new(f32::NAN, 1.0, 0.0), origin));
        assert!(!has_los(&level, origin, Vec3::new(0.0, f32::INFINITY, 0.0)));
        assert!(
            has_los(&level, origin, Vec3::new(0.0, 1.0, 5.0)),
            "finite endpoints on an empty level still see each other"
        );
    }

    // -- Weapon class catalog ---------------------------------------------

    #[test]
    fn class_catalog_is_complete_indexed_and_finite() {
        assert_eq!(WeaponClass::ALL.len(), WeaponClass::COUNT);
        for (i, class) in WeaponClass::ALL.into_iter().enumerate() {
            assert_eq!(class.index(), i);
            assert_eq!(WeaponClass::from_index(i), Some(class));

            let spec = class.spec();
            assert!(spec.damage.is_finite() && spec.damage > 0.0, "{class:?}");
            assert!(spec.rpm.is_finite() && spec.rpm > 0.0, "{class:?}");
            assert!(spec.magazine > 0, "{class:?}");
            assert!(
                spec.reload_time.is_finite() && spec.reload_time >= 0.0,
                "{class:?}"
            );
            assert!(spec.range.is_finite() && spec.range > 0.0, "{class:?}");

            // The boundary cap stays above every shipped impulse.
            let (pitch, yaw) = class.recoil_impulse();
            assert!(
                pitch.is_finite() && (0.0..=Recoil::MAX_KICK).contains(&pitch),
                "{class:?} pitch {pitch}"
            );
            assert!(
                yaw.is_finite() && (0.0..=Recoil::MAX_KICK).contains(&yaw),
                "{class:?} yaw {yaw}"
            );
            assert!(class.bloom_per_shot().is_finite() && class.bloom_per_shot() >= 0.0);
            assert!(class.bloom_decay().is_finite() && class.bloom_decay() > 0.0);
            assert!(class.max_bloom_mult().is_finite() && class.max_bloom_mult() >= 1.0);

            match class.delivery() {
                Delivery::Hitscan => assert!(matches!(
                    class,
                    WeaponClass::Pistol
                        | WeaponClass::Smg
                        | WeaponClass::Rifle
                        | WeaponClass::Sniper
                        | WeaponClass::Shotgun
                )),
                Delivery::Explosive { radius } => {
                    assert_eq!(class, WeaponClass::Explosive);
                    assert!(radius.is_finite() && radius > 0.0);
                }
                Delivery::Melee { reach } => {
                    assert_eq!(class, WeaponClass::Melee);
                    assert!(reach.reach.is_finite() && reach.reach > 0.0);
                }
            }
        }
        assert_eq!(WeaponClass::from_index(WeaponClass::COUNT), None);

        // Every class has its own display name.
        for a in WeaponClass::ALL {
            for b in WeaponClass::ALL {
                if a != b {
                    assert_ne!(a.spec().name, b.spec().name, "{a:?} and {b:?}");
                }
            }
        }
    }

    /// The class catalog is now the single source of the weapon numbers: pin
    /// the three shipped weapons field by field so the move cannot drift one.
    #[test]
    fn legacy_kinds_keep_their_exact_catalog_spec() {
        let pistol = WeaponKind::Pistol.spec();
        assert_eq!(pistol.name, "COMBAT PISTOL");
        assert_eq!((pistol.damage, pistol.headshot_mult), (34.0, 2.0));
        assert_eq!(
            (pistol.rpm, pistol.magazine, pistol.reserve),
            (260.0, 12, 120)
        );
        assert_eq!((pistol.spread_hip, pistol.spread_aim), (0.030, 0.007));
        assert_eq!((pistol.recoil_pitch, pistol.recoil_yaw), (0.030, 0.008));
        assert_eq!((pistol.range, pistol.reload_time), (90.0, 1.45));

        let rifle = WeaponKind::Rifle.spec();
        assert_eq!(rifle.name, "CARBINE RIFLE");
        assert_eq!((rifle.damage, rifle.headshot_mult), (25.0, 2.0));
        assert_eq!((rifle.rpm, rifle.magazine, rifle.reserve), (620.0, 30, 240));
        assert_eq!((rifle.spread_hip, rifle.spread_aim), (0.022, 0.0045));
        assert_eq!((rifle.recoil_pitch, rifle.recoil_yaw), (0.014, 0.005));
        assert_eq!((rifle.range, rifle.reload_time), (140.0, 2.1));

        let shotgun = WeaponKind::Shotgun.spec();
        assert_eq!(shotgun.name, "PUMP SHOTGUN");
        assert_eq!((shotgun.damage, shotgun.headshot_mult), (55.0, 1.5));
        assert_eq!(
            (shotgun.rpm, shotgun.magazine, shotgun.reserve),
            (75.0, 6, 36)
        );
        assert_eq!((shotgun.spread_hip, shotgun.spread_aim), (0.055, 0.040));
        assert_eq!((shotgun.recoil_pitch, shotgun.recoil_yaw), (0.060, 0.020));
        assert_eq!((shotgun.range, shotgun.reload_time), (40.0, 2.6));

        // The mission's scripted weapon is the rifle: same VM, same mode.
        let mut mission_rifle = Weapon::new(WeaponKind::Rifle);
        assert_eq!(mission_rifle.class(), WeaponClass::Rifle);
        assert_eq!(mission_rifle.mode, FireMode::Auto);
        assert!(mission_rifle.try_fire(false, true).is_some());
    }

    #[test]
    fn every_class_fires_with_its_fire_mode_and_ammo_policy() {
        for class in WeaponClass::ALL {
            let mut w = Weapon::of_class(class);
            assert_eq!(w.class(), class);
            assert_eq!(w.mode, class.fire_mode(), "{class:?}");

            let magazine = w.in_magazine;
            let spread = w.try_fire(false, true).expect("first shot");
            assert!(spread.is_finite(), "{class:?}");
            assert_eq!(w.shots_fired, 1);
            if class.uses_ammo() {
                assert_eq!(w.in_magazine, magazine - 1, "{class:?}");
            } else {
                assert_eq!(w.in_magazine, magazine, "{class:?} melee keeps its round");
            }
            let (pitch, yaw) = w.recoil_offset();
            assert!(pitch.is_finite() && yaw.is_finite(), "{class:?}");

            // A second shot needs the interval back; a spent magazine that
            // started a reload needs that reload to finish first.
            assert!(
                w.try_fire(false, true).is_none(),
                "{class:?} fired during cooldown"
            );
            let wait = if w.is_reloading() {
                w.spec().reload_time + 0.01
            } else {
                w.fire_interval() + 0.01
            };
            w.tick(wait);
            match class.fire_mode() {
                FireMode::Auto => assert!(
                    w.try_fire(false, true).is_some(),
                    "{class:?} auto resumes on a held trigger"
                ),
                FireMode::Semi => {
                    assert!(
                        w.try_fire(false, true).is_none(),
                        "{class:?} semi refired on a held trigger"
                    );
                    assert!(w.try_fire(false, false).is_none());
                    assert!(
                        w.try_fire(false, true).is_some(),
                        "{class:?} semi refires on release + press"
                    );
                }
            }
        }
    }

    #[test]
    fn every_class_reloads_or_documents_a_no_reload() {
        for class in WeaponClass::ALL {
            let mut w = Weapon::of_class(class);
            w.begin_reload();
            if !class.uses_ammo() {
                assert!(!w.is_reloading(), "{class:?} has no reload");
                assert!(
                    !w.take_events().contains(&WeaponEvent::ReloadStarted),
                    "{class:?} queued a reload event"
                );
                // The swing is gated by the interval, not by a magazine.
                assert!(w.try_fire(false, true).is_some(), "{class:?}");
                w.tick(w.fire_interval() + 0.01);
                assert!(w.try_fire(false, false).is_none());
                assert!(w.try_fire(false, true).is_some(), "{class:?}");
                continue;
            }

            w.in_magazine = 0;
            w.reserve = w.spec().reserve.max(1);
            let reserve = w.reserve;
            w.begin_reload();
            assert!(w.is_reloading(), "{class:?} did not start a reload");
            assert!(
                w.try_fire(false, false).is_none(),
                "{class:?} fired while reloading"
            );
            w.tick(w.spec().reload_time + 0.01);
            assert!(!w.is_reloading(), "{class:?}");
            assert_eq!(w.in_magazine, w.spec().magazine, "{class:?} magazine");
            assert!(w.reserve < reserve, "{class:?} reserve");
            let events = w.take_events();
            assert!(events.contains(&WeaponEvent::ReloadStarted), "{class:?}");
            assert!(events.contains(&WeaponEvent::ReloadFinished), "{class:?}");
            assert!(
                w.try_fire(false, true).is_some(),
                "{class:?} cannot fire after reload"
            );
        }
    }

    #[test]
    fn every_class_switches_in_the_loadout_and_keeps_its_state() {
        let mut loadout = Loadout::new();
        for class in WeaponClass::ALL {
            loadout.give_weapon(class);
        }
        assert_eq!(
            loadout.slots.iter().flatten().count(),
            WeaponClass::COUNT,
            "every class is carried"
        );
        assert_eq!(loadout.give_weapon(WeaponClass::Smg), None, "no duplicates");

        for class in WeaponClass::ALL {
            if loadout.current_class() == class {
                assert_eq!(loadout.switch_to(class), LoadoutSwitch::AlreadyCurrent);
            } else {
                assert!(loadout.switch_to(class).switched(), "{class:?} did not switch");
            }
            loadout.tick(Loadout::SWITCH_COOLDOWN + 0.01);
            assert_eq!(loadout.current_class(), class);

            let (magazine, bloom) = {
                let w = loadout.current_mut();
                assert!(w.try_fire(false, true).is_some(), "{class:?} could not fire");
                let state = (w.in_magazine, w.bloom);
                // Release before switching: a held trigger deliberately blocks
                // the incoming weapon until it is released.
                assert!(w.try_fire(false, false).is_none(), "{class:?} release");
                state
            };
            let other = WeaponClass::ALL[(class.index() + 1) % WeaponClass::COUNT];
            let result = loadout.switch_to(other);
            if result == LoadoutSwitch::Reloading {
                assert!(loadout.current().is_reloading(), "{class:?}");
                assert!(
                    loadout.switch_to_cancelling_reload(other).switched(),
                    "{class:?} did not switch after cancelling"
                );
            } else {
                assert!(result.switched(), "{class:?} did not switch");
            }
            loadout.tick(Loadout::SWITCH_COOLDOWN + 0.01);
            assert!(loadout.switch_to(class).switched());
            loadout.tick(Loadout::SWITCH_COOLDOWN + 0.01);

            let w = loadout.slot(class).expect("class carried");
            assert_eq!(w.in_magazine, magazine, "{class:?} lost its magazine");
            assert!(
                w.bloom <= bloom + 1e-6,
                "{class:?} gained bloom while holstered"
            );
        }
    }

    #[test]
    fn loadout_switch_rebases_the_trigger() {
        let mut loadout = Loadout::with_only(WeaponClass::Pistol);
        loadout.give_weapon(WeaponClass::Smg);
        // Hold the trigger on the pistol so the switch carries "held".
        assert!(loadout.current_mut().try_fire(false, true).is_some());
        assert!(loadout.switch_to(WeaponClass::Smg).switched());
        let interval = loadout.current().fire_interval();
        loadout.tick(interval + 0.01);
        assert!(
            loadout.current_mut().try_fire(false, true).is_none(),
            "a held trigger fired the incoming auto weapon"
        );
        assert!(loadout.current_mut().try_fire(false, false).is_none());
        loadout.tick(interval + 0.01);
        assert!(loadout.current_mut().try_fire(false, true).is_some());
    }

    #[test]
    fn loadout_switch_cooldown_is_partition_independent() {
        let mut loadout = Loadout::new();
        assert!(loadout.switch_to(WeaponClass::Rifle).switched());
        // 0.30 s as three 0.1 s frames must free the switch exactly.
        for _ in 0..3 {
            loadout.tick(0.1);
        }
        assert_eq!(loadout.switch_cooldown(), 0.0);
        assert!(loadout.can_switch());
        assert!(loadout.switch_to(WeaponClass::Pistol).switched());
    }

    #[test]
    fn class_pickups_grant_weapons_then_ammo_and_respawn() {
        for class in [WeaponClass::Smg, WeaponClass::Sniper, WeaponClass::Explosive] {
            let mut loadout = Loadout::with_only(WeaponClass::Pistol);
            let mut pickup = ClassPickup::new(class, Vec3::new(4.0, 0.0, 0.0))
                .with_radius(2.0)
                .with_ammo(12)
                .with_respawn(5.0);

            assert_eq!(
                pickup.try_collect(&mut loadout, Vec3::new(4.0, 0.0, 2.5)),
                None
            );
            assert!(pickup.is_available(), "an out-of-range pass keeps it");
            let event = pickup
                .try_collect(&mut loadout, Vec3::new(4.0, 0.0, 1.0))
                .expect("inside the radius");
            assert_eq!(event, ClassPickupEvent { class, ammo: 0 });
            assert!(loadout.has_class(class));
            assert!(!pickup.is_available());

            // While respawning it cannot be collected again.
            assert_eq!(pickup.try_collect(&mut loadout, Vec3::new(4.0, 0.0, 0.0)), None);
            pickup.tick(4.9);
            assert!(!pickup.is_available());
            pickup.tick(0.2);
            assert!(pickup.is_available());

            // The class is carried now, so the same pickup gives ammo.
            let reserve = loadout.slot(class).unwrap().reserve;
            let event = pickup
                .try_collect(&mut loadout, Vec3::new(4.0, 0.0, 0.0))
                .expect("second collect");
            assert_eq!(event, ClassPickupEvent { class, ammo: 12 });
            assert_eq!(loadout.slot(class).unwrap().reserve, reserve + 12);
        }

        // A carried melee weapon has no reserve: its pickup stays on the
        // ground instead of being consumed for nothing.
        let mut loadout = Loadout::with_only(WeaponClass::Melee);
        let mut pickup = ClassPickup::new(WeaponClass::Melee, Vec3::ZERO);
        assert_eq!(pickup.try_collect(&mut loadout, Vec3::ZERO), None);
        assert!(pickup.is_available());
    }

    #[test]
    fn melee_is_a_reach_and_cone_with_no_ray() {
        // Only the melee class has a reach, and it comes from the catalog.
        for class in WeaponClass::ALL {
            assert_eq!(
                class.melee_reach().is_some(),
                class == WeaponClass::Melee,
                "{class:?}"
            );
        }
        let reach = WeaponClass::Melee.melee_reach().expect("melee reach");
        assert_eq!(reach, MELEE_REACH);
        assert_eq!(WeaponClass::Melee.spec().range, reach.reach);

        let attacker = Vec3::ZERO;
        let forward = Vec3::new(0.0, 0.0, 1.0);
        let target = |x: f32, y: f32, z: f32| (Vec3::new(x, y, z), 0.35, 1.8, true);

        // In front, inside reach: hit with full damage.
        let hit = melee_strike(attacker, forward, reach, 20.0, &[target(0.0, 0.0, 1.0)])
            .expect("front hit");
        assert_eq!(hit.actor, 0);
        assert!((hit.distance - 1.0).abs() < 1e-6);
        assert_eq!(hit.damage, 20.0, "melee damage has no distance falloff");

        // Behind: miss.
        assert!(melee_strike(attacker, forward, reach, 20.0, &[target(0.0, 0.0, -1.0)]).is_none());

        // Reach is inclusive, pinned on an exact axis.
        let exact = MeleeReach {
            reach: 2.0,
            half_angle: MELEE_REACH.half_angle,
            vertical: MELEE_REACH.vertical,
        };
        assert!(melee_strike(attacker, forward, exact, 20.0, &[target(0.0, 0.0, 2.0)]).is_some());
        assert!(melee_strike(attacker, forward, exact, 20.0, &[target(0.0, 0.0, 2.001)]).is_none());

        // Cone: just outside misses, just inside hits.
        let angle = reach.half_angle;
        let outside = Vec3::new((angle + 0.05).sin(), 0.0, (angle + 0.05).cos());
        assert!(
            melee_strike(attacker, forward, reach, 20.0, &[target(outside.x, 0.0, outside.z)])
                .is_none()
        );
        let inside = Vec3::new((angle - 0.05).sin(), 0.0, (angle - 0.05).cos());
        assert!(
            melee_strike(attacker, forward, reach, 20.0, &[target(inside.x, 0.0, inside.z)])
                .is_some()
        );

        // Vertical band is feet-to-feet and inclusive.
        assert!(
            melee_strike(attacker, forward, reach, 20.0, &[target(0.0, reach.vertical, 1.0)])
                .is_some()
        );
        assert!(melee_strike(
            attacker,
            forward,
            reach,
            20.0,
            &[target(0.0, reach.vertical + 0.01, 1.0)]
        )
        .is_none());

        // Nearest wins; ties keep slice order.
        let hit = melee_strike(
            attacker,
            forward,
            reach,
            20.0,
            &[target(0.0, 0.0, 1.5), target(0.0, 0.0, 0.5)],
        )
        .expect("nearest");
        assert_eq!(hit.actor, 1);
        let hit = melee_strike(
            attacker,
            forward,
            reach,
            20.0,
            &[target(0.0, 0.0, 0.5), target(0.0, 0.0, 0.5)],
        )
        .expect("tie");
        assert_eq!(hit.actor, 0);

        // Dead or invalid capsules are skipped.
        assert!(melee_strike(
            attacker,
            forward,
            reach,
            20.0,
            &[(Vec3::new(0.0, 0.0, 1.0), 0.35, 1.8, false)]
        )
        .is_none());
        assert!(melee_strike(
            attacker,
            forward,
            reach,
            20.0,
            &[(Vec3::new(0.0, 0.0, 1.0), f32::NAN, 1.8, true)]
        )
        .is_none());

        // Hostile parameters resolve to no hit instead of a bogus one.
        let good = [target(0.0, 0.0, 1.0)];
        assert!(melee_strike(Vec3::new(f32::NAN, 0.0, 0.0), forward, reach, 20.0, &good).is_none());
        assert!(melee_strike(attacker, Vec3::new(f32::NAN, 0.0, 0.0), reach, 20.0, &good).is_none());
        assert!(
            melee_strike(attacker, Vec3::new(0.0, 1.0, 0.0), reach, 20.0, &good).is_none(),
            "a purely vertical forward has no ground-plane direction"
        );
        assert!(melee_strike(
            attacker,
            forward,
            MeleeReach { reach: f32::NAN, ..reach },
            20.0,
            &good
        )
        .is_none());
        assert!(melee_strike(
            attacker,
            forward,
            MeleeReach { reach: -1.0, ..reach },
            20.0,
            &good
        )
        .is_none());
        assert!(melee_strike(
            attacker,
            forward,
            MeleeReach { half_angle: f32::NAN, ..reach },
            20.0,
            &good
        )
        .is_none());
        assert!(melee_strike(attacker, forward, reach, f32::NAN, &good).is_none());
        assert!(melee_strike(attacker, forward, reach, -1.0, &good).is_none());
    }

    #[test]
    fn blast_is_deterministic_and_respects_walls_falloff_and_bounds() {
        // Only the explosive class delivers a blast, with catalog numbers.
        for class in WeaponClass::ALL {
            match class.blast(Vec3::ZERO) {
                Some(blast) => {
                    assert_eq!(class, WeaponClass::Explosive);
                    assert_eq!(blast.radius, BLAST_RADIUS);
                    assert_eq!(blast.damage, class.spec().damage);
                }
                None => assert_ne!(class, WeaponClass::Explosive),
            }
        }

        let level = test_level(Vec::new());
        let blast = Blast {
            center: Vec3::new(0.0, 1.0, 0.0),
            radius: 6.0,
            damage: 100.0,
        };
        let near = (Vec3::new(0.0, 0.0, 1.0), 0.35, 1.8, true);
        let far = (Vec3::new(0.0, 0.0, 5.0), 0.35, 1.8, true);
        let outside = (Vec3::new(0.0, 0.0, 8.0), 0.35, 1.8, true);
        let dead = (Vec3::new(0.0, 0.0, 0.5), 0.35, 1.8, false);
        let hits = blast.resolve(&level, &[near, far, outside, dead]);
        assert_eq!(hits.len(), 2, "outside the radius and the dead are skipped");
        assert_eq!((hits[0].actor, hits[1].actor), (0, 1), "slice order is kept");
        assert!(
            hits[0].damage > hits[1].damage,
            "damage falls off with distance"
        );
        assert!(hits
            .iter()
            .all(|h| h.damage.is_finite() && h.damage > 0.0 && h.damage <= 100.0));
        assert!(hits.iter().all(|h| h.distance.is_finite() && h.distance <= 6.0));
        assert_eq!(
            hits,
            blast.resolve(&level, &[near, far, outside, dead]),
            "same input, same output"
        );

        // A wall between the center and the far actor shields it; the near one
        // in front of the wall is still hit.
        let walled = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 3.0),
            Vec3::new(4.0, 2.0, 0.5),
        )]);
        let hits = blast.resolve(&walled, &[near, far]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].actor, 0);

        // Boundary policy: hostile fields resolve to no hits.
        let good = [near];
        for center in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(f32::INFINITY, 0.0, 0.0),
        ] {
            assert!(Blast {
                center,
                radius: 6.0,
                damage: 50.0
            }
            .resolve(&level, &good)
            .is_empty());
        }
        for hostile in [
            Blast {
                center: blast.center,
                radius: f32::NAN,
                damage: 50.0,
            },
            Blast {
                center: blast.center,
                radius: -1.0,
                damage: 50.0,
            },
            Blast {
                center: blast.center,
                radius: 6.0,
                damage: f32::NAN,
            },
            Blast {
                center: blast.center,
                radius: 6.0,
                damage: -5.0,
            },
        ] {
            assert!(hostile.resolve(&level, &good).is_empty());
        }
        // A hostile capsule is skipped, never propagated.
        assert!(blast
            .resolve(&level, &[(Vec3::new(f32::NAN, 0.0, 0.0), 0.35, 1.8, true)])
            .is_empty());
    }
}
