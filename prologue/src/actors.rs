//! Actors: the player, companions, hostages and police.
//!
//! Each actor owns a capsule, a pose (for procedural limb animation when no
//! skinned model is available) and a small behaviour state machine.

use ow_math::{Quat, Vec3, Vec4};

use crate::assets::AssetLibrary;
use crate::collision::{self, Capsule};
use crate::geom::MeshBuf;
use crate::render::TexturedBatch;
use crate::level::{Level, MarkerKind};
use crate::skinned::{clip_for_actor, AnimState, LayeredPose};
use crate::weapons::{has_los, Rng};

pub const PLAYER_RADIUS: f32 = 0.35;
pub const PLAYER_HEIGHT: f32 = 1.80;
pub const PLAYER_MAX_HEALTH: f32 = 100.0;

// ---------------------------------------------------------------------------
// Shared actor
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Faction {
    Player,
    Companion,
    Hostage,
    Police,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorState {
    Idle,
    Walk,
    Run,
    Aim,
    Shoot,
    Crouch,
    Down,
    Dead,
}

#[derive(Clone, Debug)]
pub struct Actor {
    pub name: &'static str,
    pub faction: Faction,
    pub feet: Vec3,
    pub yaw: f32,
    pub vel: Vec3,
    pub health: f32,
    pub max_health: f32,
    pub state: ActorState,
    pub model: &'static str,
    pub tint: Vec4,
    /// Animation clock, advanced by speed.
    pub phase: f32,
    /// Independent clock for skinned clips (seconds).
    pub anim_clock: f32,
    /// Cross-fade between the previous and the desired skinned clip.
    pub anim: AnimState,
    /// 0..1 fade of the additive aim overlay.
    pub aim_blend: f32,
    /// Time until the next AI decision / shot.
    pub cooldown: f32,
    /// Where this actor is trying to go (AI).
    pub target: Option<Vec3>,
    /// Where this actor looks (aim direction), independent of movement.
    pub aim_yaw: f32,
    /// Muzzle flash timer.
    pub flash: f32,
    /// Hit reaction timer.
    pub flinch: f32,
    /// Whether the actor is currently engaged.
    pub alerted: bool,
    /// Path index for scripted movement.
    pub path_index: usize,
    /// Whether the actor is playing a death animation.
    pub death_time: f32,
    /// Hostage hands-up pose amount 0..1.
    pub surrender: f32,
    /// Body yaw offset applied by death fall.
    pub fall: f32,
    /// Bullet hits taken (for HUD/feedback).
    pub hits: u32,
}

impl Actor {
    pub fn new(name: &'static str, faction: Faction, feet: Vec3, yaw: f32, model: &'static str) -> Self {
        Self {
            name,
            faction,
            feet,
            yaw,
            vel: Vec3::ZERO,
            health: 100.0,
            max_health: 100.0,
            state: ActorState::Idle,
            model,
            tint: Vec4::ONE,
            phase: 0.0,
            anim_clock: 0.0,
            anim: AnimState::default(),
            aim_blend: 0.0,
            cooldown: 0.0,
            target: None,
            aim_yaw: yaw,
            flash: 0.0,
            flinch: 0.0,
            alerted: false,
            path_index: 0,
            death_time: 0.0,
            surrender: 0.0,
            fall: 0.0,
            hits: 0,
        }
    }

    pub fn capsule(&self) -> Capsule {
        Capsule::new(self.feet, PLAYER_RADIUS, PLAYER_HEIGHT)
    }

    pub fn eye(&self) -> Vec3 {
        self.capsule().eye()
    }

    pub fn chest(&self) -> Vec3 {
        self.capsule().chest()
    }

    pub fn is_alive(&self) -> bool {
        self.health > 0.0
    }

    pub fn is_down(&self) -> bool {
        self.state == ActorState::Dead || self.state == ActorState::Down
    }

    pub fn speed(&self) -> f32 {
        (self.vel.x * self.vel.x + self.vel.z * self.vel.z).sqrt()
    }

    pub fn damage(&mut self, amount: f32) -> bool {
        if !self.is_alive() {
            return false;
        }
        self.health = (self.health - amount).max(0.0);
        self.hits += 1;
        self.flinch = 0.22;
        self.alerted = true;
        if self.health <= 0.0 {
            self.state = ActorState::Dead;
            self.death_time = 0.0;
            self.vel = Vec3::ZERO;
            return true;
        }
        false
    }

    pub fn tick(&mut self, dt: f32) {
        self.phase += self.speed() * dt * 2.4;
        self.anim_clock += dt * (0.35 + self.speed() * 0.35);
        if let Some(clip) = clip_for_actor(self) {
            self.anim.set_target(clip);
            self.anim.update(dt);
        }
        let aim_target = if matches!(self.state, ActorState::Aim | ActorState::Shoot) {
            1.0
        } else {
            0.0
        };
        self.aim_blend += (aim_target - self.aim_blend) * (dt * 10.0).min(1.0);
        self.flash = (self.flash - dt).max(0.0);
        self.flinch = (self.flinch - dt).max(0.0);
        self.cooldown = (self.cooldown - dt).max(0.0);
        if self.state == ActorState::Dead {
            self.death_time += dt;
            self.fall = (self.fall + dt * 2.6).min(1.0);
        }
        if !self.is_alive() {
            self.vel = Vec3::ZERO;
        }
    }

    /// Simple steering toward `dest` using level collision.
    pub fn steer_to(&mut self, level: &Level, dest: Vec3, speed: f32, dt: f32) -> bool {
        let to = Vec3::new(dest.x - self.feet.x, 0.0, dest.z - self.feet.z);
        let dist = to.length();
        if dist < 0.35 {
            self.vel = Vec3::ZERO;
            self.state = ActorState::Idle;
            return true;
        }
        let dir = to / dist;
        self.vel = dir * speed.min(dist * 4.0);
        self.yaw = approach_angle(self.yaw, dir.x.atan2(dir.z), 7.5 * dt);
        if self.state != ActorState::Aim && self.state != ActorState::Shoot {
            self.state = if speed > 4.5 { ActorState::Run } else { ActorState::Walk };
        }
        self.integrate(level, dt);
        false
    }

    /// Applies velocity through collision.
    pub fn integrate(&mut self, level: &Level, dt: f32) {
        let delta = Vec3::new(self.vel.x * dt, self.vel.y * dt, self.vel.z * dt);
        let mut cap = self.capsule();
        let res = collision::move_capsule(level, &mut cap, delta);
        self.feet = cap.feet;
        // Keep on the ground only when it is within a step of the feet: a floor
        // far below is a fall, not a snap (the probe is already windowed, this
        // guard keeps the assignment honest on its own).
        if let Some(g) = res.ground {
            if (g - self.feet.y).abs() <= 0.7 {
                self.feet.y = g;
            }
        }
    }

    /// Tries to draw the actor with a skinned GLB clip. Returns `false` when
    /// no clip/model is available, in which case the caller should fall back
    /// to [`Self::build_body`]. Down/dead actors always fall back because the
    /// clips have no death pose.
    pub fn try_build_animated(
        &self,
        out: &mut MeshBuf,
        textured: &mut TexturedBatch,
        skinned: &mut Option<&mut AssetLibrary>,
        model_bounds_height: f32,
    ) -> bool {
        if self.is_down() {
            return false;
        }
        if let Some(library) = skinned.as_mut() {
            let base = self.anim.weights();
            // Prefer the real GTA ped mesh, driven by the retargeted clips.
            if library.retarget_actor(
                textured,
                self.feet,
                self.yaw,
                self.tint,
                self.anim_clock,
                &base,
            ) {
                return true;
            }
            if let Some(model) = library.skinned_character_mut() {
                // Aim is an additive upper-body overlay on top of locomotion;
                // the trooper's base clip already *is* the stance.
                let additive = if self.aim_blend > 0.01
                    && self.model != "police_trooper"
                    && model.has_clip("trooper_stance")
                {
                    Some(("trooper_stance", self.aim_blend))
                } else {
                    None
                };
                let pose = LayeredPose {
                    base: &base,
                    upper: &[],
                    upper_weight: 0.0,
                    additive,
                };
                if model.append_layered(
                    out,
                    self.feet,
                    self.yaw,
                    self.tint,
                    self.anim_clock,
                    &pose,
                ) {
                    return true;
                }
            }
        }
        let _ = model_bounds_height;
        false
    }

    /// Procedural humanoid pose built from the capsule + phase.
    pub fn build_body(&self, out: &mut MeshBuf, model_bounds_height: f32) {        let _ = model_bounds_height;
        let tint = self.tint;
        let h = PLAYER_HEIGHT;

        if self.state == ActorState::Dead {
            // Fallen: lay the body along the facing direction.
            let fall = self.fall;
            let pitch = fall * std::f32::consts::FRAC_PI_2;
            let rot = Quat::from_axis_angle(Vec3::UP, self.yaw)
                * Quat::from_axis_angle(Vec3::RIGHT, pitch);
            let center = self.feet + Vec3::new(0.0, 0.30 * (1.0 - fall * 0.55), 0.0);
            let body = crate::geom::build_fallback_humanoid([
                tint,
                tint * 0.75,
                Vec4::new(0.76, 0.60, 0.48, 1.0),
                Vec4::new(0.18, 0.14, 0.11, 1.0),
            ]);
            let mat = ow_math::Mat4::IDENTITY
                .translate(center)
                .rotate(rot)
                .scale(Vec3::new(1.0, 1.0, 1.0));
            out.append_transformed(&body, &mat, Vec4::ONE);
            return;
        }

        let walk = (self.speed() / 4.5).clamp(0.0, 1.0);
        let swing = (self.phase).sin() * 0.55 * walk;
        let aim = matches!(self.state, ActorState::Aim | ActorState::Shoot);

        // Legs
        for (i, s) in [-1.0f32, 1.0].iter().enumerate() {
            let dir = if i == 0 { 1.0 } else { -1.0 };
            let leg_swing = swing * dir;
            let hip = self.feet + Vec3::new(s * 0.12, h * 0.48, 0.0);
            let knee = hip + Vec3::new(0.0, -h * 0.24, leg_swing * 0.26);
            let foot = knee + Vec3::new(0.0, -h * 0.22, -leg_swing * 0.20);
            limb(out, hip, knee, 0.085, tint * 0.72);
            limb(out, knee, foot, 0.075, tint * 0.72);
            // boot
            out.aabb(
                foot + Vec3::new(0.0, 0.06, 0.05),
                Vec3::new(0.09, 0.06, 0.14),
                Vec4::new(0.08, 0.07, 0.06, 1.0),
                1.0,
            );
        }

        // Torso
        let torso_col = tint;
        let torso_center = self.feet + Vec3::new(0.0, h * 0.66, 0.0);
        out.aabb(torso_center, Vec3::new(0.23, h * 0.17, 0.14), torso_col, 1.0);
        // Shoulders
        out.aabb(
            self.feet + Vec3::new(0.0, h * 0.79, 0.0),
            Vec3::new(0.28, 0.07, 0.15),
            torso_col * 0.94,
            1.0,
        );

        // Head + neck
        let head = self.feet + Vec3::new(0.0, h * 0.905, 0.0);
        out.aabb(head, Vec3::new(0.105, 0.115, 0.105), Vec4::new(0.78, 0.62, 0.50, 1.0), 1.0);
        out.aabb(
            head + Vec3::new(0.0, 0.09, -0.01),
            Vec3::new(0.112, 0.05, 0.11),
            Vec4::new(0.16, 0.12, 0.09, 1.0),
            1.0,
        );

        // Arms
        for s in [-1.0f32, 1.0] {
            let shoulder = self.feet + Vec3::new(s * 0.27, h * 0.77, 0.0);
            let (elbow, hand) = if aim {
                (
                    shoulder + Vec3::new(s * 0.03, -0.10, 0.30),
                    shoulder + Vec3::new(s * 0.02, -0.02, 0.62),
                )
            } else {
                let a = swing * -s;
                (
                    shoulder + Vec3::new(s * 0.02, -0.26, a * 0.16),
                    shoulder + Vec3::new(s * 0.01, -0.52, a * 0.24),
                )
            };
            limb(out, shoulder, elbow, 0.075, torso_col * 0.92);
            limb(out, elbow, hand, 0.065, Vec4::new(0.78, 0.62, 0.50, 1.0));
        }

        // Surrender pose (hostages): hands above the head.
        if self.surrender > 0.01 {
            let s_amount = self.surrender;
            for s in [-1.0f32, 1.0] {
                let shoulder = self.feet + Vec3::new(s * 0.27, h * 0.77, 0.0);
                let hand = shoulder + Vec3::new(s * 0.12, 0.34 * s_amount, -0.05);
                limb(out, shoulder, hand, 0.07, torso_col * 0.92);
            }
        }

        // Weapon in hand when aiming
        if aim {
            let hand = self.feet + Vec3::new(0.02, h * 0.75, 0.62);
            let rot = Quat::from_axis_angle(Vec3::UP, self.yaw);
            let gun = gun_mesh();
            let mat = ow_math::Mat4::IDENTITY
                .translate(hand)
                .rotate(rot)
                .scale(Vec3::ONE);
            out.append_transformed(&gun, &mat, Vec4::ONE);
        }

        // Muzzle flash
        if self.flash > 0.01 {
            let hand = self.feet + Vec3::new(0.02, h * 0.75, 0.95);
            out.aabb(
                hand,
                Vec3::new(0.07, 0.07, 0.16) * self.flash,
                Vec4::new(1.0, 0.92, 0.55, 1.0),
                1.0,
            );
        }
    }
}

fn limb(out: &mut MeshBuf, a: Vec3, b: Vec3, r: f32, color: Vec4) {
    out.cylinder(a, b, r, r * 0.88, 6, color);
}

fn gun_mesh() -> MeshBuf {
    let mut m = MeshBuf::new();
    let dark = Vec4::new(0.10, 0.10, 0.11, 1.0);
    let metal = Vec4::new(0.22, 0.22, 0.24, 1.0);
    m.aabb(Vec3::new(0.0, 0.0, 0.18), Vec3::new(0.035, 0.045, 0.24), dark, 1.0);
    m.aabb(Vec3::new(0.0, -0.07, 0.02), Vec3::new(0.030, 0.075, 0.05), metal, 1.0);
    m.aabb(Vec3::new(0.0, 0.03, 0.42), Vec3::new(0.018, 0.018, 0.10), metal, 1.0);
    m
}

pub fn approach_angle(current: f32, target: f32, max_step: f32) -> f32 {
    let d = crate::camera::wrap_angle(target - current);
    if d.abs() <= max_step {
        target
    } else {
        current + d.signum() * max_step
    }
}

// ---------------------------------------------------------------------------
// Player
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Player {
    pub actor: Actor,
    pub health: f32,
    pub max_health: f32,
    pub alive: bool,
    pub last_hit_time: f32,
    pub kills: u32,
}

impl Player {
    pub fn new(feet: Vec3, yaw: f32) -> Self {
        let mut a = Actor::new("MICHAEL", Faction::Player, feet, yaw, "michael");
        a.tint = Vec4::new(0.24, 0.26, 0.30, 1.0);
        Self {
            actor: a,
            health: PLAYER_MAX_HEALTH,
            max_health: PLAYER_MAX_HEALTH,
            alive: true,
            last_hit_time: 0.0,
            kills: 0,
        }
    }

    pub fn position(&self) -> Vec3 {
        self.actor.feet
    }

    pub fn eye(&self) -> Vec3 {
        self.actor.eye()
    }

    pub fn damage(&mut self, amount: f32) -> bool {
        if !self.alive {
            return false;
        }
        self.health = (self.health - amount).max(0.0);
        self.actor.health = self.health;
        self.last_hit_time = 0.0;
        if self.health <= 0.0 {
            self.alive = false;
            self.actor.state = ActorState::Dead;
            return true;
        }
        false
    }

    pub fn heal(&mut self, amount: f32) {
        self.health = (self.health + amount).min(self.max_health);
        self.actor.health = self.health;
    }

    pub fn tick(&mut self, dt: f32) {
        self.actor.tick(dt);
        self.last_hit_time += dt;
        // Slow regeneration after 6 s without damage.
        if self.alive && self.last_hit_time > 6.0 && self.health < self.max_health {
            self.heal(dt * 3.0);
        }
    }
}

// ---------------------------------------------------------------------------
// Police AI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopState {
    Idle,
    Alert,
    Engage,
    Reposition,
    Dead,
}

#[derive(Clone, Debug)]
pub struct Cop {
    pub actor: Actor,
    pub state: CopState,
    pub cover: Vec3,
    pub fire_timer: f32,
    pub aim_timer: f32,
    pub reaction: f32,
    /// Last line-of-sight answer, reused while the endpoints and the level
    /// collider set are unchanged.
    los_cache: Option<LosCache>,
}

/// Memoised line-of-sight result for one cop.
#[derive(Clone, Copy, Debug)]
struct LosCache {
    eye: Vec3,
    chest: Vec3,
    revision: u64,
    visible: bool,
}

impl Cop {
    pub fn new(pos: Vec3, yaw: f32, cover: Vec3) -> Self {
        let mut a = Actor::new("N.Y.S.P.", Faction::Police, pos, yaw, "police_trooper");
        a.tint = Vec4::new(0.11, 0.15, 0.32, 1.0);
        a.health = 100.0;
        a.max_health = 100.0;
        Self {
            actor: a,
            state: CopState::Idle,
            cover,
            fire_timer: 0.0,
            aim_timer: 0.0,
            reaction: 0.0,
            los_cache: None,
        }
    }

    pub fn is_alive(&self) -> bool {
        self.actor.is_alive()
    }

    /// Line of sight from `eye` to `chest`, memoised on the exact endpoints
    /// and the collision-index revision.
    ///
    /// `has_los` is a pure function of the level and the two points, so a
    /// cache hit returns exactly what a fresh raycast would. The revision
    /// changes whenever a collider is added, removed, moved or re-tagged, so
    /// stale answers cannot survive a level change.
    fn line_of_sight(&mut self, level: &Level, eye: Vec3, chest: Vec3) -> bool {
        let revision = collision::level_collision_revision(level);
        if let Some(cache) = self.los_cache {
            if cache.eye == eye && cache.chest == chest && cache.revision == revision {
                return cache.visible;
            }
        }
        let visible = has_los(level, eye, chest);
        self.los_cache = Some(LosCache {
            eye,
            chest,
            revision,
            visible,
        });
        visible
    }

    /// Returns `Some((origin, dir, damage))` when the cop fires this frame.
    pub fn update(&mut self, dt: f32, level: &Level, player_feet: Vec3, rng: &mut Rng) -> Option<(Vec3, Vec3, f32)> {
        self.actor.tick(dt);
        if !self.actor.is_alive() {
            self.state = CopState::Dead;
            return None;
        }

        let eye = self.actor.eye();
        let chest = player_feet + Vec3::new(0.0, 1.1, 0.0);
        let dist = collision::dist_xz(eye, player_feet);

        match self.state {
            CopState::Idle => {
                if dist < 34.0 && self.line_of_sight(level, eye, chest) {
                    self.state = CopState::Alert;
                    self.reaction = rng.range(0.35, 0.8);
                    self.actor.alerted = true;
                }
            }
            CopState::Alert => {
                self.reaction -= dt;
                self.actor.yaw = approach_angle(self.actor.yaw, angle_to(eye, chest), 6.0 * dt);
                self.actor.state = ActorState::Aim;
                if self.reaction <= 0.0 {
                    self.state = CopState::Engage;
                    self.aim_timer = 0.0;
                }
            }
            CopState::Engage => {
                let los = self.line_of_sight(level, eye, chest);
                self.actor.state = ActorState::Aim;
                self.actor.yaw = approach_angle(self.actor.yaw, angle_to(eye, chest), 8.0 * dt);
                self.aim_timer += dt;

                // Fire in bursts, with a reaction delay on acquisition.
                self.fire_timer -= dt;
                if los && dist < 30.0 && self.aim_timer > 0.45 && self.fire_timer <= 0.0 {
                    self.fire_timer = rng.range(0.62, 1.05);
                    self.actor.state = ActorState::Shoot;
                    self.actor.flash = 0.09;
                    let origin = eye + forward(self.actor.yaw) * 0.55;
                    // 55% base accuracy, degrading with distance.
                    let acc = (0.62 - dist * 0.0075).clamp(0.18, 0.62);
                    let aim = if rng.chance(acc) {
                        (chest - origin).normalize()
                    } else {
                        let miss = Vec3::new(rng.range(-0.9, 0.9), rng.range(-0.35, 0.6), rng.range(-0.9, 0.9));
                        (chest + miss - origin).normalize()
                    };
                    return Some((origin, aim, 11.0));
                }

                if !los || dist > 34.0 || rng.chance(dt * 0.18) {
                    self.state = CopState::Reposition;
                    self.aim_timer = 0.0;
                }
            }
            CopState::Reposition => {
                self.actor.state = ActorState::Run;
                let arrived = self.actor.steer_to(level, self.cover, 3.6, dt);
                if arrived || self.aim_timer > 2.6 {
                    self.state = CopState::Engage;
                    self.aim_timer = 0.0;
                } else {
                    self.aim_timer += dt;
                }
                if self.line_of_sight(level, eye, chest) && dist < 26.0 && rng.chance(dt * 0.5) {
                    self.state = CopState::Engage;
                    self.aim_timer = 0.0;
                }
            }
            CopState::Dead => {}
        }
        None
    }

    pub fn damage(&mut self, amount: f32) -> bool {
        let killed = self.actor.damage(amount);
        if self.actor.is_alive() {
            self.state = CopState::Engage;
            self.actor.alerted = true;
        }
        killed
    }
}

// ---------------------------------------------------------------------------
// Companions
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Companion {
    pub actor: Actor,
    pub fire_timer: f32,
    pub fighting: bool,
    pub follow_target: Vec3,
    pub last_shot: f32,
}

impl Companion {
    pub fn new(name: &'static str, model: &'static str, tint: Vec4, pos: Vec3, yaw: f32) -> Self {
        let mut a = Actor::new(name, Faction::Companion, pos, yaw, model);
        a.tint = tint;
        Self {
            actor: a,
            fire_timer: 0.0,
            fighting: false,
            follow_target: pos,
            last_shot: 0.0,
        }
    }

    /// Follows `follow_target`; when `fighting`, engages the nearest cop.
    pub fn update(
        &mut self,
        dt: f32,
        level: &Level,
        cops: &[(Vec3, bool)],
        rng: &mut Rng,
    ) -> Option<(Vec3, Vec3, f32)> {
        self.actor.tick(dt);
        if !self.actor.is_alive() {
            return None;
        }

        let eye = self.actor.eye();

        // Combat takes priority.
        let mut best: Option<(Vec3, f32)> = None;
        if self.fighting {
            for (feet, alive) in cops {
                if !alive {
                    continue;
                }
                let d = collision::dist_xz(eye, *feet);
                if d < 30.0 && has_los(level, eye, *feet + Vec3::new(0.0, 1.1, 0.0))
                    && best.is_none_or(|b| d < b.1) {
                        best = Some((*feet, d));
                    }
            }
        }

        if let Some((target, _)) = best {
            self.actor.state = ActorState::Aim;
            self.actor.yaw = approach_angle(self.actor.yaw, angle_to(eye, target + Vec3::new(0.0, 1.1, 0.0)), 9.0 * dt);
            self.actor.vel = Vec3::ZERO;
            self.fire_timer -= dt;
            self.last_shot += dt;
            if self.fire_timer <= 0.0 {
                self.fire_timer = rng.range(0.42, 0.85);
                self.actor.state = ActorState::Shoot;
                self.actor.flash = 0.08;
                let origin = eye + forward(self.actor.yaw) * 0.55;
                let aim_point = target + Vec3::new(0.0, 1.05, 0.0);
                let acc = 0.58;
                let dir = if rng.chance(acc) {
                    (aim_point - origin).normalize()
                } else {
                    let miss = Vec3::new(rng.range(-1.1, 1.1), rng.range(-0.5, 0.7), rng.range(-1.1, 1.1));
                    (aim_point + miss - origin).normalize()
                };
                return Some((origin, dir, 16.0));
            }
        } else {
            // Follow the player at a loose offset.
            let dist = collision::dist_xz(self.actor.feet, self.follow_target);
            if dist > 2.6 {
                self.actor.steer_to(level, self.follow_target, if dist > 8.0 { 5.4 } else { 3.4 }, dt);
            } else {
                self.actor.vel = Vec3::ZERO;
                self.actor.state = ActorState::Idle;
                self.actor.yaw = approach_angle(self.actor.yaw, angle_to(self.actor.feet, self.follow_target), 4.0 * dt);
            }
        }
        None
    }

    pub fn damage(&mut self, amount: f32) -> bool {
        self.actor.damage(amount)
    }
}

// ---------------------------------------------------------------------------
// Hostages
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Hostage {
    pub actor: Actor,
    pub scared: f32,
    pub flee_target: Vec3,
}

impl Hostage {
    pub fn new(pos: Vec3, yaw: f32) -> Self {
        let mut a = Actor::new("HOSTAGE", Faction::Hostage, pos, yaw, "hostage");
        a.tint = Vec4::new(0.62, 0.60, 0.55, 1.0);
        a.health = 60.0;
        a.max_health = 60.0;
        Self {
            actor: a,
            scared: 0.0,
            flee_target: pos,
        }
    }

    pub fn update(&mut self, dt: f32, level: &Level, player: Vec3) {
        self.actor.tick(dt);
        if !self.actor.is_alive() {
            return;
        }
        self.scared = (self.scared + dt * 0.8).min(1.0);
        self.actor.surrender = self.scared;
        self.actor.state = ActorState::Idle;
        self.actor.yaw = approach_angle(self.actor.yaw, angle_to(self.actor.feet, player), 2.5 * dt);

        // After the vault opens, hostages scatter toward the back of the lobby.
        if self.scared > 0.85 {
            let d = collision::dist_xz(self.actor.feet, self.flee_target);
            if d > 1.2 {
                self.actor.steer_to(level, self.flee_target, 2.2, dt);
                self.actor.surrender = (self.actor.surrender - dt).max(0.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub fn forward(yaw: f32) -> Vec3 {
    Vec3::new(yaw.sin(), 0.0, yaw.cos())
}

pub fn angle_to(from: Vec3, to: Vec3) -> f32 {
    (to.x - from.x).atan2(to.z - from.z)
}

/// Populates actors for the police shootout from the level's markers.
pub fn spawn_cops(level: &Level) -> Vec<Cop> {
    let covers: Vec<Vec3> = level
        .markers_of(MarkerKind::CopSpawn)
        .filter(|m| !m.name.starts_with("police_car"))
        .map(|m| m.pos)
        .collect();

    covers
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let yaw = angle_to(*p, Vec3::new(0.0, 0.0, 0.0));
            let mut c = Cop::new(*p + Vec3::new(0.0, 0.02, 0.0), yaw, *p);
            // Slight per-cop jitter so the line is not perfectly regular.
            c.actor.feet.x += ((i as f32) * 1.7).sin() * 0.35;
            c.actor.feet.z += ((i as f32) * 2.3).cos() * 0.35;
            // Stand on the terrain surface rather than the marker's flat Y.
            c.actor.feet = collision::resolve_spawn(level, c.actor.feet);
            let feet = c.actor.feet;
            let ground = level
                .terrain_height(feet.x, feet.z)
                .or_else(|| {
                    // No terrain sample here: fall back to the point probe,
                    // bounded so a marker never snaps to a floor below it.
                    level
                        .ground_height(feet, 0.5)
                        .filter(|h| (h - feet.y).abs() <= 0.5)
                })
                .filter(|h| h.is_finite());
            if let Some(h) = ground {
                c.actor.feet.y = h;
            }
            c.actor.health = 100.0;
            c
        })
        .collect()
}

/// Creates the three hostages behind the teller counter.
pub fn spawn_hostages() -> Vec<Hostage> {
    let base = Vec3::new(0.0, 0.0, 18.6);
    [(-2.4f32, 0.2f32), (0.0, -0.1), (2.4, 0.15)]
        .iter()
        .map(|(dx, dz)| {
            let mut h = Hostage::new(base + Vec3::new(*dx, 0.0, *dz), std::f32::consts::PI);
            h.flee_target = base + Vec3::new(*dx * 1.8, 0.0, 14.0);
            h
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{BoxCollider, ColliderTag, GroundField, LevelSource};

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

    #[test]
    fn cop_line_of_sight_cache_tracks_endpoints_and_level() {
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 5.0),
            Vec3::new(2.0, 1.0, 0.5),
        )]);
        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::new(0.0, 0.0, -2.0));
        let eye = cop.actor.eye();
        let chest = Vec3::new(0.0, 1.1, 10.0);

        assert!(!cop.line_of_sight(&level, eye, chest), "the wall should block");
        // The same query is served from the cache and stays correct.
        assert!(!cop.line_of_sight(&level, eye, chest));

        // Moving a collider is picked up through the collision revision.
        level.colliders[0].center.z = -5.0;
        assert!(cop.line_of_sight(&level, eye, chest), "the moved wall should clear the shot");
        assert!(cop.line_of_sight(&level, eye, chest));

        // A different target invalidates the endpoint key: the wall now sits
        // behind the cop, so shooting backwards is blocked.
        let behind = Vec3::new(0.0, 1.1, -10.0);
        assert!(!cop.line_of_sight(&level, eye, behind));

        // Moving the wall in front again flips the forward answer back.
        level.colliders[0].center.z = 5.0;
        assert!(!cop.line_of_sight(&level, eye, chest));

        // Tag changes are part of the fingerprint as well.
        level.colliders[0].tag = ColliderTag::Door;
        assert!(collision::ground_below(&level, Vec3::new(0.0, 5.0, 5.0), 0.5).is_none());
    }

    #[test]
    fn cops_spawn_on_solid_ground() {
        let level = Level::procedural();
        let cops = spawn_cops(&level);
        assert!(!cops.is_empty(), "no cops spawned");
        for cop in &cops {
            let expected = level
                .terrain_height(cop.actor.feet.x, cop.actor.feet.z)
                .expect("terrain covers the street");
            assert!(
                (cop.actor.feet.y - expected).abs() < 1.0e-3,
                "cop at {:?} floats above terrain {expected}",
                cop.actor.feet
            );
            assert!(
                !collision::point_in_solid(&level, cop.actor.feet + Vec3::new(0.0, 0.9, 0.0)),
                "cop spawned inside solid geometry at {:?}",
                cop.actor.feet
            );
        }
    }

    #[test]
    fn actor_integrates_onto_a_terrain_slope() {
        use ow_physics::Heightfield;
        // Ramp rising 0.5 m per metre towards +X over [-10, 10]².
        let res = 21usize;
        let mut heights = Vec::with_capacity(res * res);
        for _z in 0..res {
            for ix in 0..res {
                heights.push(ix as f32 * 0.5);
            }
        }
        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::new(
            Vec3::new(-10.0, 0.0, -10.0),
            res,
            1.0,
            heights,
        ))));

        let mut actor = Actor::new(
            "TEST",
            Faction::Player,
            Vec3::new(0.0, 5.0, 0.0),
            0.0,
            "michael",
        );
        actor.vel = Vec3::new(2.0, 0.0, 0.0);
        let mut previous = actor.feet.y;
        for _ in 0..120 {
            actor.integrate(&level, 1.0 / 60.0);
            assert!(
                actor.feet.y + 1.0e-3 >= previous,
                "actor sank from {previous} to {}",
                actor.feet.y
            );
            previous = actor.feet.y;
        }
        // Four metres travelled: the ramp is at 7.0 there.
        assert!(actor.feet.y > 5.5, "actor did not climb the ramp: {}", actor.feet.y);
        let terrain = level.terrain_height(actor.feet.x, actor.feet.z).unwrap();
        assert!(
            (actor.feet.y - terrain).abs() < 0.7,
            "actor at {} is not riding the terrain {terrain}",
            actor.feet.y
        );
    }

    #[test]
    fn cop_los_cache_tracks_terrain_changes() {
        use ow_physics::Heightfield;
        let res = 11usize;
        let origin = Vec3::new(-5.0, 0.0, -5.0);
        let hill: Vec<f32> = (0..res * res)
            .map(|i| if i / res >= 5 { 3.0 } else { 0.0 })
            .collect();

        let mut level = test_level(Vec::new());
        level.set_terrain(Some(GroundField::new(Heightfield::new(
            origin, res, 1.0, hill,
        ))));

        let mut cop = Cop::new(Vec3::new(0.0, 0.0, -3.0), 0.0, Vec3::ZERO);
        let eye = cop.actor.eye();
        let chest = Vec3::new(0.0, 1.1, 10.0);
        assert!(!cop.line_of_sight(&level, eye, chest), "the hill should block");

        // Replacing the terrain bumps the revision, so the cached answer dies.
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            origin, res, 1.0, 0.0,
        ))));
        assert!(cop.line_of_sight(&level, eye, chest), "flat ground should clear");
    }

    #[test]
    fn cop_spawns_stay_finite_over_terrain_holes() {
        use ow_physics::Heightfield;
        let mut level = Level::procedural();
        // Tiny field: everywhere else is a hole and falls back to colliders.
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::ZERO,
            4,
            2.0,
            0.5,
        ))));
        for cop in spawn_cops(&level) {
            let f = cop.actor.feet;
            assert!(
                f.x.is_finite() && f.y.is_finite() && f.z.is_finite(),
                "non-finite spawn {f:?}"
            );
        }
    }
}
