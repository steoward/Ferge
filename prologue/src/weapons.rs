//! Hitscan weapons: spread, recoil, ammunition and damage resolution.
//!
//! Damage is resolved by raycasting the level and every actor capsule, picking
//! the nearest hit. There is no projectile simulation — GTA's firearms in the
//! mission range are hitscan, and it keeps the 60 Hz loop deterministic.
//!
//! Feel is layered on top of the raw numbers:
//! - [`Recoil`] is a deterministic spring-damper fed by a per-shot impulse, so
//!   aim punch recovers smoothly instead of snapping back.
//! - Bloom grows while the trigger is down and decays over time, widening the
//!   cone between shots while the first shot keeps full base accuracy.
//! - [`WeaponEvent`] turns shots and impacts into a small enum the mission and
//!   FX layer can consume without knowing about the weapon internals.

use ow_math::Vec3;

use crate::collision::{dist_xz, ray_capsule, raycast_level};
use crate::level::Level;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponKind {
    Pistol,
    Rifle,
}

impl WeaponKind {
    pub fn spec(self) -> WeaponSpec {
        match self {
            WeaponKind::Pistol => WeaponSpec {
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
            WeaponKind::Rifle => WeaponSpec {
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
        }
    }

    /// Per-shot recoil impulse `(pitch, yaw)` in radians per second, fed into
    /// the spring-damper. The carbine kicks harder per shot than the pistol.
    pub fn recoil_impulse(self) -> (f32, f32) {
        match self {
            WeaponKind::Pistol => (0.30, 0.10),
            WeaponKind::Rifle => (0.42, 0.14),
        }
    }

    /// Bloom gained per shot, in 0..1 units.
    pub fn bloom_per_shot(self) -> f32 {
        match self {
            WeaponKind::Pistol => 0.20,
            WeaponKind::Rifle => 0.12,
        }
    }

    /// Bloom units recovered per second.
    pub fn bloom_decay(self) -> f32 {
        match self {
            WeaponKind::Pistol => 0.70,
            WeaponKind::Rifle => 0.80,
        }
    }

    /// Spread multiplier at full bloom.
    pub fn max_bloom_mult(self) -> f32 {
        match self {
            WeaponKind::Pistol => 2.2,
            WeaponKind::Rifle => 2.6,
        }
    }

    /// Fire mode the weapon ships with.
    pub fn default_fire_mode(self) -> FireMode {
        match self {
            WeaponKind::Pistol => FireMode::Semi,
            WeaponKind::Rifle => FireMode::Auto,
        }
    }
}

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
    pub fn damage_at(&self, distance: f32) -> f32 {
        let d = distance.max(0.0);
        let start = self.range * 0.4;
        if d <= start || self.range <= start {
            return self.damage;
        }
        let t = ((d - start) / (self.range - start)).clamp(0.0, 1.0);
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
    /// Largest integration step; keeps the spring stable on long frames.
    const MAX_STEP: f32 = 1.0 / 30.0;

    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one shot's angular impulse (radians per second).
    pub fn kick(&mut self, pitch: f32, yaw: f32) {
        self.pitch_vel += pitch.max(0.0);
        self.swing = -self.swing;
        self.yaw_vel += yaw.max(0.0) * self.swing;
    }

    /// Advances the spring-damper recovery.
    pub fn tick(&mut self, dt: f32) {
        let mut left = dt.max(0.0);
        while left > 1e-6 {
            let step = left.min(Self::MAX_STEP);
            left -= step;

            let pitch_accel = -Self::STIFFNESS * self.pitch - Self::DAMPING * self.pitch_vel;
            self.pitch_vel += pitch_accel * step;
            self.pitch += self.pitch_vel * step;

            let yaw_accel = -Self::STIFFNESS * self.yaw - Self::DAMPING * self.yaw_vel;
            self.yaw_vel += yaw_accel * step;
            self.yaw += self.yaw_vel * step;
        }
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
        self.pitch == 0.0 && self.yaw == 0.0
    }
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
    pub in_magazine: u32,
    pub reserve: u32,
    /// Time accumulated toward the next shot. At most one interval is stored
    /// while idle; the remainder after each shot is kept so sustained fire
    /// matches the exact RPM.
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
    events: Vec<WeaponEvent>,
    pub shots_fired: u32,
    pub shots_hit: u32,
}

impl Weapon {
    /// Upper bound on queued events, so a session that never drains the queue
    /// cannot grow it without limit.
    const MAX_QUEUED_EVENTS: usize = 32;

    pub fn new(kind: WeaponKind) -> Self {
        let spec = kind.spec();
        Self {
            kind,
            in_magazine: spec.magazine,
            reserve: spec.reserve,
            fire_accum: spec.fire_interval(),
            reload_left: 0.0,
            bloom: 0.0,
            recoil: Recoil::new(),
            mode: kind.default_fire_mode(),
            trigger_latch: false,
            events: Vec::new(),
            shots_fired: 0,
            shots_hit: 0,
        }
    }

    pub fn spec(&self) -> WeaponSpec {
        self.kind.spec()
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
            && self.in_magazine > 0
    }

    pub fn begin_reload(&mut self) {
        if self.is_reloading() || self.in_magazine >= self.spec().magazine || self.reserve == 0 {
            return;
        }
        self.reload_left = self.spec().reload_time;
        self.push_event(WeaponEvent::ReloadStarted);
    }

    pub fn tick(&mut self, dt: f32) {
        let dt = dt.max(0.0);
        // Keep at most one interval of stored credit while idle, then add the
        // frame time. The overshoot past the interval survives the shot in
        // `consume_shot`, which is what keeps sustained fire at the exact RPM.
        let interval = self.fire_interval();
        self.fire_accum = self.fire_accum.min(interval) + dt;
        self.bloom = (self.bloom - dt * self.kind.bloom_decay()).max(0.0);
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
    pub fn consume_shot(&mut self, aiming: bool) -> Option<f32> {
        if !self.can_fire() {
            return None;
        }
        self.in_magazine -= 1;
        self.fire_accum = (self.fire_accum - self.fire_interval()).max(0.0);
        // Spread is sampled before the shot's bloom is added: the first shot
        // out of a settled weapon is exactly base accuracy.
        let spread = self.current_spread(aiming);
        self.bloom = (self.bloom + self.kind.bloom_per_shot()).min(1.0);
        self.shots_fired += 1;
        let (pitch, yaw) = self.kind.recoil_impulse();
        self.recoil.kick(pitch, yaw);
        self.push_event(WeaponEvent::MuzzleFlash);
        if self.in_magazine == 0 && self.reserve > 0 {
            self.begin_reload();
        }
        Some(spread)
    }

    /// Fires respecting the selected [`FireMode`]. `trigger` is the held state:
    /// semi-auto needs a fresh press, automatic keeps firing while held.
    pub fn try_fire(&mut self, aiming: bool, trigger: bool) -> Option<f32> {
        let pressed = trigger && !self.trigger_latch;
        let wants = match self.mode {
            FireMode::Semi => pressed,
            FireMode::Auto => trigger,
        };
        self.trigger_latch = trigger;
        if !wants {
            return None;
        }
        let shot = self.consume_shot(aiming);
        if shot.is_none() && pressed {
            self.push_event(WeaponEvent::DryFire);
        }
        shot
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
        let bloom = self.bloom.clamp(0.0, 1.0);
        let mult = 1.0 + bloom * (self.kind.max_bloom_mult() - 1.0);
        (base * mult).min(base * self.kind.max_bloom_mult())
    }

    /// Queued events, oldest first.
    pub fn events(&self) -> &[WeaponEvent] {
        &self.events
    }

    /// Removes and returns the queued events.
    pub fn take_events(&mut self) -> Vec<WeaponEvent> {
        std::mem::take(&mut self.events)
    }

    fn push_event(&mut self, event: WeaponEvent) {
        if self.events.len() >= Self::MAX_QUEUED_EVENTS {
            self.events.remove(0);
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

/// Ray against level colliders plus every live actor capsule, keeping only
/// the nearest hit. Actors behind a wall are never considered.
fn nearest_hit(
    level: &Level,
    origin: Vec3,
    dir: Vec3,
    max_range: f32,
    targets: &[(Vec3, f32, f32, bool)],
) -> Option<NearestHit> {
    let world_hit = raycast_level(level, origin, dir, max_range);
    let world_t = world_hit.map(|h| h.t).unwrap_or(max_range);
    let mut best = world_hit.map(|h| NearestHit {
        actor: None,
        point: h.point,
        normal: h.normal,
        distance: h.t,
        headshot: false,
    });

    for (i, (feet, radius, height, alive)) in targets.iter().enumerate() {
        if !*alive {
            continue;
        }
        if let Some(t) = ray_capsule(origin, dir, *feet, *radius, *height, world_t) {
            if best.as_ref().is_none_or(|b| t < b.distance) {
                let point = origin + dir * t;
                // Headshot if the impact is in the top 18% of the capsule.
                let headshot = point.y >= feet.y + height * 0.86;
                best = Some(NearestHit {
                    actor: Some(i),
                    point,
                    normal: capsule_normal(point, *feet, *radius, *height, dir),
                    distance: t,
                    headshot,
                });
            }
        }
    }
    best
}

/// Outward normal of a capsule at `point`, falling back to the reverse ray
/// direction for degenerate (axis-aligned) hits.
fn capsule_normal(point: Vec3, feet: Vec3, radius: f32, height: f32, dir: Vec3) -> Vec3 {
    let bottom = feet.y + radius;
    let top = (feet.y + height - radius).max(bottom);
    let axis = Vec3::new(feet.x, point.y.clamp(bottom, top), feet.z);
    let n = point - axis;
    if n.length() > 1e-4 {
        n.normalize()
    } else {
        -dir
    }
}

/// Resolves one hitscan shot.
///
/// `targets` is indexed so the caller can apply damage itself; this function
/// only reports what was hit and where the tracer should end.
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
                spec.damage * if hit.headshot { spec.headshot_mult } else { 1.0 }
            } else {
                0.0
            },
            hit_world: hit.actor.is_none(),
        },
        None => ShotOutcome {
            end: origin + dir * spec.range,
            hit_actor: None,
            headshot: false,
            damage: 0.0,
            hit_world: false,
        },
    }
}

/// Resolves one hitscan shot into a typed [`Hit`] with distance falloff.
///
/// Only the nearest hit is returned. `damage` is non-zero only for actor hits
/// and already includes falloff and the headshot multiplier, so the caller can
/// apply it exactly once.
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
            falloff * if hit.headshot { spec.headshot_mult } else { 1.0 }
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

/// Builds a direction inside a cone around `forward`.
pub fn spread_dir(forward: Vec3, spread: f32, rng: &mut Rng) -> Vec3 {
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
pub fn has_los(level: &Level, from: Vec3, to: Vec3) -> bool {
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
}
