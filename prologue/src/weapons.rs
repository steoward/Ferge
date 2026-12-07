//! Hitscan weapons: spread, recoil, ammunition and damage resolution.
//!
//! Damage is resolved by raycasting the level and every actor capsule, picking
//! the nearest hit. There is no projectile simulation — GTA's firearms in the
//! mission range are hitscan, and it keeps the 60 Hz loop deterministic.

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

#[derive(Clone, Debug)]
pub struct Weapon {
    pub kind: WeaponKind,
    pub in_magazine: u32,
    pub reserve: u32,
    cooldown: f32,
    reload_left: f32,
    /// Bloom from sustained fire, 0..1.
    pub bloom: f32,
    pub shots_fired: u32,
    pub shots_hit: u32,
}

impl Weapon {
    pub fn new(kind: WeaponKind) -> Self {
        let spec = kind.spec();
        Self {
            kind,
            in_magazine: spec.magazine,
            reserve: spec.reserve,
            cooldown: 0.0,
            reload_left: 0.0,
            bloom: 0.0,
            shots_fired: 0,
            shots_hit: 0,
        }
    }

    pub fn spec(&self) -> WeaponSpec {
        self.kind.spec()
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
        self.cooldown <= 0.0 && self.reload_left <= 0.0 && self.in_magazine > 0
    }

    pub fn begin_reload(&mut self) {
        if self.is_reloading() || self.in_magazine >= self.spec().magazine || self.reserve == 0 {
            return;
        }
        self.reload_left = self.spec().reload_time;
    }

    pub fn tick(&mut self, dt: f32) {
        self.cooldown = (self.cooldown - dt).max(0.0);
        self.bloom = (self.bloom - dt * 1.4).max(0.0);
        if self.reload_left > 0.0 {
            self.reload_left -= dt;
            if self.reload_left <= 0.0 {
                self.reload_left = 0.0;
                let spec = self.spec();
                let need = spec.magazine.saturating_sub(self.in_magazine);
                let take = need.min(self.reserve);
                self.in_magazine += take;
                self.reserve -= take;
            }
        }
    }

    /// Consumes a round and returns the cone half-angle to fire with.
    pub fn consume_shot(&mut self, aiming: bool) -> Option<f32> {
        if !self.can_fire() {
            return None;
        }
        let spec = self.spec();
        self.in_magazine -= 1;
        self.cooldown = 60.0 / spec.rpm.max(1.0);
        let base = if aiming { spec.spread_aim } else { spec.spread_hip };
        let spread = base * (1.0 + self.bloom * 1.9);
        self.bloom = (self.bloom + 0.11).min(1.0);
        self.shots_fired += 1;
        if self.in_magazine == 0 && self.reserve > 0 {
            self.begin_reload();
        }
        Some(spread)
    }

    pub fn recoil(&self) -> (f32, f32) {
        let spec = self.spec();
        let s = 1.0 + self.bloom * 1.4;
        (spec.recoil_pitch * s, spec.recoil_yaw * s)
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

#[derive(Clone, Copy, Debug)]
pub struct ShotOutcome {
    pub end: Vec3,
    pub hit_actor: Option<usize>,
    pub headshot: bool,
    pub damage: f32,
    pub hit_world: bool,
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
    let world_hit = raycast_level(level, origin, dir, spec.range);
    let world_t = world_hit.map(|h| h.t).unwrap_or(spec.range);

    let mut best: Option<(usize, f32, bool)> = None;
    for (i, (feet, radius, height, alive)) in targets.iter().enumerate() {
        if !*alive {
            continue;
        }
        if let Some(t) = ray_capsule(origin, dir, *feet, *radius, *height, world_t) {
            if best.map_or(true, |b| t < b.1) {
                // Headshot if the impact is in the top 18% of the capsule.
                let p = origin + dir * t;
                let head_y = feet.y + height * 0.86;
                let headshot = p.y >= head_y;
                best = Some((i, t, headshot));
            }
        }
    }

    match best {
        Some((idx, t, headshot)) => ShotOutcome {
            end: origin + dir * t,
            hit_actor: Some(idx),
            headshot,
            damage: spec.damage * if headshot { spec.headshot_mult } else { 1.0 },
            hit_world: false,
        },
        None => {
            let t = world_t.min(spec.range);
            ShotOutcome {
                end: origin + dir * t,
                hit_actor: None,
                headshot: false,
                damage: 0.0,
                hit_world: world_hit.is_some(),
            }
        }
    }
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
