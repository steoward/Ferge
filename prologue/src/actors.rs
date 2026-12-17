//! Actors: the player, companions, hostages and police.
//!
//! Each actor owns a capsule, a pose (for procedural limb animation when no
//! skinned model is available) and a small behaviour state machine.

use std::cell::RefCell;

use ow_math::{Quat, Vec3, Vec4};

use crate::assets::AssetLibrary;
use crate::collision::{self, Capsule};
use crate::geom::MeshBuf;
use crate::render::TexturedBatch;
use crate::level::{BoxCollider, ColliderTag, Level, MarkerKind};
use crate::skinned::{
    clip_for_actor, ped_parameters, pose_as_clip, AnimState, LayeredPose, PedAnimator,
};
use crate::weapons::{has_los, Rng};

/// Clip name used to hand the layered machine's composite pose to the
/// weight-based retarget path for one draw. Never part of the real bank.
const PED_MACHINE_CLIP: &str = "__ped_machine";

pub const PLAYER_RADIUS: f32 = 0.35;
pub const PLAYER_HEIGHT: f32 = 1.80;
pub const PLAYER_MAX_HEALTH: f32 = 100.0;

/// Cap on the speed that advances the procedural animation clocks.
///
/// Real actors move at a few metres per second; the cap only exists so a
/// hostile huge (but finite) velocity cannot overflow the phase/clock into
/// `∞` (and then into `NaN` through `∞ × 0`), without changing normal cadence.
const MAX_ANIM_SPEED: f32 = 100.0;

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
    /// Layered ped machine for the shipped player ped.
    ///
    /// The clip bank lives in the asset library, so the machine is created on
    /// the first draw ([`Self::try_build_animated`]) and advanced from
    /// [`Self::tick`] afterwards. Interior mutability keeps the draw path
    /// (`&self`, fixed by the mission renderer) able to own it.
    ped_machine: RefCell<Option<PedAnimator>>,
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
            ped_machine: RefCell::new(None),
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
        // `hypot` instead of `sqrt(x² + z²)`: the squares of huge finite
        // velocities overflow to `∞`, which the animation clocks would then
        // turn into `NaN` (`∞ × 0`).
        self.vel.x.hypot(self.vel.z)
    }

    pub fn damage(&mut self, amount: f32) -> bool {
        // A hostile amount must not flip the actor dead (`NaN`), kill it
        // through `∞`, or overheal it (negative): damage is a finite,
        // non-negative quantity by contract.
        if !self.is_alive() || !amount.is_finite() || amount < 0.0 {
            return false;
        }
        self.health = (self.health - amount).max(0.0);
        self.hits = self.hits.saturating_add(1);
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
        let dt = sanitize_dt(dt);
        // Bound the speed feeding the clocks and wrap the phase: a hostile
        // huge velocity (or a very long session) must not lose sine precision
        // or reach `∞`/`NaN`. Real cadence is unchanged below the cap.
        let speed = self.speed();
        let anim_speed = if speed.is_finite() { speed.min(MAX_ANIM_SPEED) } else { 0.0 };
        let phase = if self.phase.is_finite() { self.phase } else { 0.0 };
        self.phase = (phase + anim_speed * dt * 2.4).rem_euclid(std::f32::consts::TAU);
        let clock = if self.anim_clock.is_finite() { self.anim_clock } else { 0.0 };
        self.anim_clock = clock + dt * (0.35 + anim_speed * 0.35);
        if let Some(clip) = clip_for_actor(self) {
            self.anim.set_target(clip);
            self.anim.update(dt);
        }
        // Advance the layered ped machine once the draw path has created it
        // from the clip bank. It keeps its own state, clock and fades, so the
        // shipped ped's animation is a function of this actor's history.
        if self.ped_machine.get_mut().is_some() {
            let params = ped_parameters(
                self.speed(),
                matches!(self.state, ActorState::Aim | ActorState::Shoot),
                self.state == ActorState::Shoot,
            );
            if let Some(animator) = self.ped_machine.get_mut() {
                animator.update(dt, &params);
            }
        }
        let aim_target = if matches!(self.state, ActorState::Aim | ActorState::Shoot) {
            1.0
        } else {
            0.0
        };
        self.aim_blend += (aim_target - self.aim_blend) * (1.0 - (-10.0 * dt).exp());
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
    ///
    /// A non-finite destination stops the actor instead of poisoning its
    /// position, and the timestep is sanitised like every other actor update.
    pub fn steer_to(&mut self, level: &Level, dest: Vec3, speed: f32, dt: f32) -> bool {
        if !vec3_finite(dest) {
            self.vel = Vec3::ZERO;
            self.state = ActorState::Idle;
            return false;
        }
        let dt = sanitize_dt(dt);
        let speed = if speed.is_finite() { speed.max(0.0) } else { 0.0 };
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
    ///
    /// The timestep is sanitised (non-finite or negative becomes zero) and a
    /// poisoned velocity is cleared, so hostile input cannot write NaN into the
    /// capsule.
    pub fn integrate(&mut self, level: &Level, dt: f32) {
        let dt = sanitize_dt(dt);
        if !vec3_finite(self.vel) {
            self.vel = Vec3::ZERO;
        }
        let delta = Vec3::new(self.vel.x * dt, self.vel.y * dt, self.vel.z * dt);
        let mut cap = self.capsule();
        let res = collision::move_capsule(level, &mut cap, delta);
        // A huge finite velocity can overflow the position sum inside the
        // sweep. Keep the last good pose instead of storing ∞/NaN.
        if !vec3_finite(cap.feet) {
            self.vel = Vec3::ZERO;
            return;
        }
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
            // The player's shipped ped is driven by the layered machine.
            if self.faction == Faction::Player
                && self.append_ped_machine(out, textured, library) == Some(true)
            {
                return true;
            }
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

    /// Appends the shipped player ped from the layered [`PedAnimator`].
    ///
    /// The machine is created on first use from the source clip bank (the only
    /// place the clips are available), advanced by [`Self::tick`], and its
    /// composite pose is handed to the weight-based retarget path as a
    /// constant clip, so the GTA ped stays the mesh that is drawn. When no GTA
    /// ped can be retargeted, the same pose is appended to the source model.
    ///
    /// Returns `None` when there is no machine or clip bank to run, and
    /// `Some(false)` when one ran but the model rejected the pose.
    fn append_ped_machine(
        &self,
        out: &mut MeshBuf,
        textured: &mut TexturedBatch,
        library: &mut AssetLibrary,
    ) -> Option<bool> {
        let params = ped_parameters(
            self.speed(),
            matches!(self.state, ActorState::Aim | ActorState::Shoot),
            self.state == ActorState::Shoot,
        );
        let pose = {
            let mut machine = self.ped_machine.borrow_mut();
            if machine.is_none() {
                let model = library.skinned_character_mut()?;
                *machine = Some(PedAnimator::from_model(model));
            }
            let animator = machine.as_mut()?;
            if animator.is_empty() {
                return None;
            }
            // First draw happens before any tick could advance the machine.
            if animator.last_pose().is_none() {
                animator.update(0.0, &params);
            }
            animator.last_pose()?.clone()
        };

        if pose.locals.len() != library.skinned_character_mut()?.skeleton.len() {
            return None;
        }
        // The retarget path plays weighted clip names, so expose the machine's
        // exact composite as a one-frame constant clip and remove it again so
        // the real bank is untouched.
        let clip = pose_as_clip(PED_MACHINE_CLIP, &pose);
        library
            .skinned_character_mut()?
            .clips
            .insert(PED_MACHINE_CLIP.to_string(), clip);
        let retargeted = library.retarget_actor(
            textured,
            self.feet,
            self.yaw,
            self.tint,
            0.0,
            &[(PED_MACHINE_CLIP, 1.0)],
        );
        if let Some(model) = library.skinned_character_mut() {
            model.clips.remove(PED_MACHINE_CLIP);
        }
        if retargeted {
            return Some(true);
        }
        // No GTA ped available: draw the source model with the same pose.
        Some(
            library
                .skinned_character_mut()
                .is_some_and(|model| model.append_pose(out, self.feet, self.yaw, self.tint, &pose)),
        )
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

/// Steps `current` toward `target` by at most `max_step`, wrapped to `-π..=π`.
///
/// Non-finite targets keep the current heading (a hostile aim point must not
/// poison the yaw), and non-finite state or step sizes are repaired first.
pub fn approach_angle(current: f32, target: f32, max_step: f32) -> f32 {
    let current = if current.is_finite() { current } else { 0.0 };
    if !target.is_finite() {
        return current;
    }
    let max_step = if max_step.is_finite() { max_step.max(0.0) } else { 0.0 };
    let d = crate::camera::wrap_angle(target - current);
    if d.abs() <= max_step {
        current + d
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
        // Same contract as `Actor::damage`: a hostile amount is not a hit.
        if !self.alive || !amount.is_finite() || amount < 0.0 {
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
        // Healing is finite and non-negative: a negative amount must not hurt
        // and `NaN` must not saturate the bar. `min`/`max` (not `clamp`) so a
        // hostile public `max_health` cannot panic.
        if !amount.is_finite() || amount < 0.0 {
            return;
        }
        self.health = (self.health + amount).max(0.0).min(self.max_health);
        self.actor.health = self.health;
    }

    pub fn tick(&mut self, dt: f32) {
        let dt = sanitize_dt(dt);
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
    /// Wounded: break off to cover for a short hold before re-engaging.
    Retreat,
    Dead,
}

// -- Combat AI tuning -------------------------------------------------------

/// Range at which a cop notices the player.
const DETECT_RANGE: f32 = 34.0;
/// Range at which a cop keeps shooting.
const FIRE_RANGE: f32 = 30.0;
/// Beyond this a cop prefers a lateral approach over a straight line.
const FLANK_RANGE: f32 = 20.0;
/// Suppression above this counts as pinned.
const SUPPRESSED_LEVEL: f32 = 0.5;
/// Suppression lost per second once incoming fire stops.
const SUPPRESSION_DECAY: f32 = 0.35;
/// Suppression added by one bullet hit.
const HIT_SUPPRESSION: f32 = 0.6;
/// Health fraction below which a cop retreats to cover.
const RETREAT_HEALTH: f32 = 0.30;
/// Delay between target acquisition and the first shot.
const AIM_DELAY: f32 = 0.45;
/// Time between shots inside one burst.
const BURST_SHOT_INTERVAL: f32 = 0.13;
const BURST_MIN_SHOTS: u32 = 2;
const BURST_MAX_SHOTS: u32 = 4;
/// Pause between bursts (stretched while suppressed).
const BURST_SETTLE_MIN: f32 = 1.2;
const BURST_SETTLE_MAX: f32 = 2.0;
/// Damage of one police round. The burst cadence fires more rounds than the
/// old single-shot AI, so each round hits for less to keep the scripted
/// shootout survivable.
const COP_SHOT_DAMAGE: f32 = 6.0;
/// Search radius for usable cover colliders.
const COVER_SEARCH_RADIUS: f32 = 16.0;
/// Lateral offset of a flanking approach.
const FLANK_OFFSET: f32 = 3.5;
/// Minimum collider height above the feet to count as cover.
const COVER_MIN_HEIGHT: f32 = 0.6;

#[derive(Clone, Debug)]
pub struct Cop {
    pub actor: Actor,
    pub state: CopState,
    pub cover: Vec3,
    pub fire_timer: f32,
    pub aim_timer: f32,
    pub reaction: f32,
    /// Suppression 0..1 from hits and near misses; decays over time.
    pub suppression: f32,
    /// Score of the current `cover`, higher is better.
    pub cover_score: f32,
    /// Shots left in the current burst (0 between bursts).
    burst_left: u32,
    /// Deterministic flanking side, -1 or +1.
    flank_sign: f32,
    /// How long the current retreat hold lasts.
    retreat_timer: f32,
    /// Grace period before low health can trigger another retreat.
    retreat_cooldown: f32,
    /// Time until cover is re-evaluated.
    cover_refresh: f32,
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
            suppression: 0.0,
            cover_score: 0.0,
            burst_left: 0,
            // A stable side from the spawn position keeps mirror-image cops
            // symmetrical and replays identical.
            flank_sign: if pos.x + pos.z >= 0.0 { 1.0 } else { -1.0 },
            retreat_timer: 0.0,
            retreat_cooldown: 0.0,
            cover_refresh: 0.0,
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

    /// Current combat pressure 0..1: suppression plus the flinch of a fresh
    /// hit. Drives both accuracy loss and the urge to seek cover.
    pub fn pressure(&self) -> f32 {
        let flinch = (self.actor.flinch / 0.22).clamp(0.0, 1.0) * 0.6;
        self.suppression.max(flinch)
    }

    /// Adds suppression from incoming fire, saturating at 1.
    pub fn suppress(&mut self, amount: f32) {
        if amount.is_finite() && amount > 0.0 {
            self.suppression = (self.suppression + amount).min(1.0);
        }
    }

    /// Records a round passing `miss_distance` metres from the chest. Close
    /// rounds pin harder; anything past a few metres is just noise.
    pub fn near_miss(&mut self, miss_distance: f32) {
        if !miss_distance.is_finite() {
            return;
        }
        let closeness = 1.0 - (miss_distance.max(0.0) / 3.0).clamp(0.0, 1.0);
        self.suppress(0.4 * closeness);
    }

    /// Lateral approach point around `base`: perpendicular to the
    /// threat->base line, on this cop's deterministic side.
    fn flank_target(&self, threat: Vec3, base: Vec3) -> Vec3 {
        let to_base = Vec3::new(base.x - threat.x, 0.0, base.z - threat.z);
        let len = to_base.length();
        if len < 1e-3 {
            return base;
        }
        let dir = to_base / len;
        let lateral = Vec3::new(dir.z, 0.0, -dir.x) * (FLANK_OFFSET * self.flank_sign);
        base + lateral
    }

    /// Scores `collider` as cover from `threat_eye`. Returns the standing spot
    /// and its score, or `None` when the collider is too low, too far, or does
    /// not actually block the threat's line of fire.
    fn cover_candidate(
        &self,
        level: &Level,
        collider: &BoxCollider,
        threat_eye: Vec3,
    ) -> Option<(Vec3, f32)> {
        if collider.tag != ColliderTag::Solid {
            return None;
        }
        let feet = self.actor.feet;
        let (cmin, cmax) = (collider.min(), collider.max());
        if cmax.y < feet.y + COVER_MIN_HEIGHT {
            return None;
        }
        let to_cop = Vec3::new(feet.x - threat_eye.x, 0.0, feet.z - threat_eye.z);
        let len = to_cop.length();
        if len < 1e-3 {
            return None;
        }
        let away = to_cop / len;
        // Far face of the box along the threat->cop line, plus a capsule
        // radius and a margin so the cop stands beside it, not inside it.
        let side_x = if away.x >= 0.0 { 1.0 } else { -1.0 };
        let side_z = if away.z >= 0.0 { 1.0 } else { -1.0 };
        let face = Vec3::new(
            collider.center.x + side_x * collider.half.x,
            feet.y,
            collider.center.z + side_z * collider.half.z,
        );
        let mut spot = face + away * (PLAYER_RADIUS + 0.3);
        let d_cop = collision::dist_xz(feet, spot);
        if !(0.3..=COVER_SEARCH_RADIUS).contains(&d_cop) {
            return None;
        }
        if let Some(ground) = level.ground_height(spot, 0.6) {
            spot.y = ground;
        } else if let Some(ground) =
            collision::ground_below(level, spot + Vec3::new(0.0, 1.0, 0.0), 1.6)
        {
            spot.y = ground;
        }
        // The spot must be hidden from the threat's eye.
        let chest = spot + Vec3::new(0.0, 1.2, 0.0);
        let ray = chest - threat_eye;
        let dist = ray.length();
        if dist < 0.5
            || collision::raycast_level(level, threat_eye, ray / dist, dist - 0.15).is_none()
        {
            return None;
        }
        // Closer cover is quicker to reach, taller cover hides more, and
        // keeping the threat at a working distance beats a point-blank corner.
        let d_threat = collision::dist_xz(threat_eye, spot);
        let height = (cmax.y - cmin.y).min(3.0);
        let score = 100.0 - d_cop * 2.2 - (d_threat - 12.0).abs() * 0.6 + height * 2.0;
        Some((spot, score))
    }

    /// Best cover spot against `threat_eye`, with its score. Ties keep the
    /// earlier collider, so the choice is deterministic.
    fn best_cover(&self, level: &Level, threat_eye: Vec3) -> Option<(Vec3, f32)> {
        let mut best: Option<(Vec3, f32)> = None;
        for collider in &level.colliders {
            if let Some((spot, score)) = self.cover_candidate(level, collider, threat_eye) {
                if best.is_none_or(|(_, b)| score > b) {
                    best = Some((spot, score));
                }
            }
        }
        best
    }

    /// Re-picks `cover` when a scored spot exists; otherwise keeps the old one.
    fn refresh_cover(&mut self, level: &Level, threat_eye: Vec3) {
        if let Some((spot, score)) = self.best_cover(level, threat_eye) {
            self.cover = spot;
            self.cover_score = score;
        }
    }

    /// Returns `Some((origin, dir, damage))` when the cop fires this frame.
    pub fn update(
        &mut self,
        dt: f32,
        level: &Level,
        player_feet: Vec3,
        rng: &mut Rng,
    ) -> Option<(Vec3, Vec3, f32)> {
        let dt = sanitize_dt(dt);
        self.actor.tick(dt);
        if !self.actor.is_alive() {
            self.state = CopState::Dead;
            return None;
        }

        // Suppression bleeds off when no fresh rounds come in, and a retreat
        // has a cooldown so a wounded cop does not cower forever.
        self.suppression = (self.suppression - dt * SUPPRESSION_DECAY).max(0.0);
        self.retreat_cooldown = (self.retreat_cooldown - dt).max(0.0);

        let eye = self.actor.eye();
        // A hostile player or a previously poisoned pose is ignored for this
        // frame: aiming at NaN would poison yaw and fire NaN directions.
        if !vec3_finite(player_feet) || !vec3_finite(eye) {
            return None;
        }
        let chest = player_feet + Vec3::new(0.0, 1.1, 0.0);
        let dist = collision::dist_xz(eye, player_feet);
        let pressure = self.pressure();

        if self.state != CopState::Retreat
            && self.state != CopState::Dead
            && self.retreat_cooldown <= 0.0
            && self.actor.health <= self.actor.max_health * RETREAT_HEALTH
        {
            self.state = CopState::Retreat;
            self.retreat_timer = rng.range(1.2, 2.2);
            self.aim_timer = 0.0;
            self.burst_left = 0;
            self.cover_refresh = 0.0;
        }

        match self.state {
            CopState::Idle => {
                if dist < DETECT_RANGE && self.line_of_sight(level, eye, chest) {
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
                self.fire_timer -= dt;

                // Aim, then a burst of N shots, then settle. The burst length
                // and the settle pause come from the seeded RNG, so a fixed
                // seed replays the exact cadence.
                if los && dist < FIRE_RANGE && self.aim_timer > AIM_DELAY && self.fire_timer <= 0.0
                {
                    if self.burst_left == 0 {
                        self.burst_left = BURST_MIN_SHOTS
                            + rng.next_u32() % (BURST_MAX_SHOTS - BURST_MIN_SHOTS + 1);
                    }
                    self.burst_left -= 1;
                    if self.burst_left > 0 {
                        self.fire_timer = BURST_SHOT_INTERVAL;
                    } else {
                        self.fire_timer =
                            rng.range(BURST_SETTLE_MIN, BURST_SETTLE_MAX) * (1.0 + pressure);
                    }
                    self.actor.state = ActorState::Shoot;
                    self.actor.flash = 0.09;
                    let origin = eye + forward(self.actor.yaw) * 0.55;
                    // Base accuracy degrades with distance and further with
                    // suppression from recent hits and near misses.
                    let base = (0.62 - dist * 0.0075).clamp(0.18, 0.62);
                    let acc = (base * (1.0 - 0.45 * pressure)).clamp(0.05, 0.62);
                    let aim = if rng.chance(acc) {
                        (chest - origin).normalize()
                    } else {
                        let miss = Vec3::new(
                            rng.range(-0.9, 0.9),
                            rng.range(-0.35, 0.6),
                            rng.range(-0.9, 0.9),
                        );
                        (chest + miss - origin).normalize()
                    };
                    return Some((origin, aim, COP_SHOT_DAMAGE));
                }

                // A pinned cop breaks for cover; otherwise the old
                // restlessness applies. Never abandon a burst half-fired.
                let pinned = pressure > SUPPRESSED_LEVEL && self.aim_timer > 0.8;
                if !los
                    || dist > DETECT_RANGE
                    || (self.burst_left == 0
                        && ((pinned && rng.chance(dt * 0.9)) || rng.chance(dt * 0.18)))
                {
                    self.state = CopState::Reposition;
                    self.aim_timer = 0.0;
                    self.burst_left = 0;
                    self.fire_timer = 0.0;
                    self.cover_refresh = 0.0;
                }
            }
            CopState::Reposition => {
                self.actor.state = ActorState::Run;
                self.aim_timer += dt;
                self.cover_refresh -= dt;
                if self.cover_refresh <= 0.0 {
                    self.cover_refresh = 0.5;
                    self.refresh_cover(level, chest);
                }
                // Suppressed or far cops swing wide instead of walking the
                // straight line to cover.
                let flanking = pressure > SUPPRESSED_LEVEL || dist > FLANK_RANGE;
                let target = if flanking {
                    self.flank_target(chest, self.cover)
                } else {
                    self.cover
                };
                let arrived = self.actor.steer_to(level, target, 3.6, dt);
                if arrived || self.aim_timer > 2.6 {
                    self.state = CopState::Engage;
                    self.aim_timer = 0.0;
                }
                if self.line_of_sight(level, eye, chest) && dist < 26.0 && rng.chance(dt * 0.5) {
                    self.state = CopState::Engage;
                    self.aim_timer = 0.0;
                }
            }
            CopState::Retreat => {
                self.retreat_timer -= dt;
                self.cover_refresh -= dt;
                if self.cover_refresh <= 0.0 {
                    self.cover_refresh = 0.6;
                    self.refresh_cover(level, chest);
                }
                let arrived = self.actor.steer_to(level, self.cover, 4.2, dt);
                if arrived {
                    // Hold cover until the hold timer runs out.
                    self.actor.state = ActorState::Crouch;
                    self.actor.vel = Vec3::ZERO;
                    self.actor.yaw = approach_angle(self.actor.yaw, angle_to(eye, chest), 6.0 * dt);
                } else {
                    self.actor.state = ActorState::Run;
                }
                if self.retreat_timer <= 0.0 {
                    self.state = CopState::Engage;
                    self.retreat_cooldown = 8.0;
                    self.aim_timer = 0.0;
                    self.fire_timer = 0.0;
                    self.burst_left = 0;
                }
            }
            CopState::Dead => {}
        }
        None
    }

    pub fn damage(&mut self, amount: f32) -> bool {
        // A rejected hostile amount is not a hit: it must not suppress or
        // alert the cop either.
        if !amount.is_finite() || amount < 0.0 {
            return false;
        }
        let killed = self.actor.damage(amount);
        if self.actor.is_alive() {
            self.suppress(HIT_SUPPRESSION);
            self.state = if self.actor.health <= self.actor.max_health * RETREAT_HEALTH {
                CopState::Retreat
            } else {
                CopState::Engage
            };
            if self.state == CopState::Retreat {
                self.retreat_timer = 1.8;
                self.retreat_cooldown = 0.0;
                self.aim_timer = 0.0;
                self.burst_left = 0;
            }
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
        let dt = sanitize_dt(dt);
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
        let dt = sanitize_dt(dt);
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

/// Clamps a frame timestep for the actor simulation: non-finite or negative
/// steps become zero and absurd steps are capped, mirroring the camera's
/// [`crate::camera`] handling. One hostile frame must not poison the
/// animation clocks or integrate the actor to infinity.
fn sanitize_dt(dt: f32) -> f32 {
    if dt.is_finite() {
        dt.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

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
        // A hostile marker position would spawn a permanently inert cop
        // (NaN eye) instead of failing visibly.
        .filter(|m| vec3_finite(m.pos))
        .map(|m| m.pos)
        .collect();

    covers
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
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
                // Grounding is a second vertical move after the resolve loop:
                // it can lower the capsule into a solid (or lift it under
                // one), so resolve again before accepting the spawn.
                c.actor.feet = collision::resolve_spawn(level, c.actor.feet);
            }
            c.actor.health = 100.0;
            // A hostile collider can still leave the resolve non-finite; such
            // a cop would be permanently inert, so skip it like a hostile
            // marker instead of spawning it.
            vec3_finite(c.actor.feet).then_some(c)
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
    use crate::level::{BoxCollider, ColliderTag, GroundField, LevelSource, Marker, MarkerKind};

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

    /// The locomotion thresholds read planar speed only: falling or riding a
    /// lift must not select walk.
    #[test]
    fn actor_speed_is_planar() {
        let mut actor = Actor::new("TEST", Faction::Player, Vec3::ZERO, 0.0, "michael");
        actor.vel = Vec3::new(3.0, 0.0, 4.0);
        assert_eq!(actor.speed(), 5.0);
        actor.vel = Vec3::new(0.0, 9.0, 0.0);
        assert_eq!(actor.speed(), 0.0);
    }

    /// A huge but finite velocity squares to `∞` in the naive planar speed,
    /// and `∞ × 0` is `NaN`: one zero frame used to poison both animation
    /// clocks. The clocks must stay finite and the phase wrapped.
    #[test]
    fn huge_finite_velocity_keeps_the_animation_clocks_finite() {
        let mut actor = Actor::new("TEST", Faction::Player, Vec3::ZERO, 0.0, "michael");
        actor.vel = Vec3::new(3.0e38, 0.0, 0.0);
        assert!(
            actor.speed().is_finite(),
            "planar speed overflowed on a finite velocity: {}",
            actor.speed()
        );
        actor.tick(1.0);
        assert!(
            actor.phase.is_finite() && actor.anim_clock.is_finite(),
            "clocks after a huge speed: phase {} clock {}",
            actor.phase,
            actor.anim_clock
        );
        actor.vel = Vec3::new(3.0e38, 0.0, 3.0e38);
        actor.tick(0.0);
        assert!(
            actor.phase.is_finite() && actor.anim_clock.is_finite(),
            "a zero frame turned a huge speed into NaN"
        );
        assert!(
            (0.0..std::f32::consts::TAU).contains(&actor.phase),
            "phase is not wrapped: {}",
            actor.phase
        );
        // A poisoned velocity must freeze the clocks, not advance them at the
        // cap (`NaN.min(cap)` returns the cap).
        let phase = actor.phase;
        actor.vel = Vec3::new(f32::NAN, 0.0, 0.0);
        actor.tick(1.0);
        assert_eq!(actor.phase, phase, "a NaN velocity advanced the phase");
        assert!(actor.anim_clock.is_finite());
    }

    /// A finite velocity can still overflow the position sum inside the
    /// collision sweep; the actor must keep its last good pose instead of
    /// storing `∞`.
    #[test]
    fn integrate_keeps_the_last_good_pose_when_the_move_overflows() {
        let level = test_level(Vec::new());
        let start = Vec3::new(3.0e38, 0.0, 0.0);
        let mut actor = Actor::new("TEST", Faction::Player, start, 0.0, "michael");
        actor.vel = Vec3::new(3.0e38, 0.0, 0.0);
        actor.integrate(&level, 1.0);
        assert!(
            actor.feet.x.is_finite() && actor.feet.y.is_finite() && actor.feet.z.is_finite(),
            "an overflowing move stored a non-finite pose: {:?}",
            actor.feet
        );
        assert_eq!(actor.feet, start, "the last good pose must be kept");
        assert_eq!(actor.vel, Vec3::ZERO, "the overflowing velocity is dropped");
    }

    /// `damage` takes a quantity from another subsystem (weapon damage), so a
    /// hostile one must not be a kill (`NaN`/`∞`) or a heal (negative) switch.
    #[test]
    fn damage_ignores_hostile_amounts() {
        let mut actor = Actor::new("TEST", Faction::Police, Vec3::ZERO, 0.0, "police_trooper");
        for amount in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -25.0] {
            assert!(!actor.damage(amount), "hostile amount {amount} counted as a kill");
            assert_eq!(actor.health, 100.0, "amount {amount} changed health");
            assert!(actor.is_alive(), "amount {amount} killed the actor");
            assert_eq!(actor.hits, 0, "amount {amount} counted as a hit");
            assert_eq!(actor.flinch, 0.0);
        }
        assert!(actor.damage(150.0), "real lethal damage must still report the kill");
        assert_eq!(actor.health, 0.0);
        assert_eq!(actor.state, ActorState::Dead);
        assert!(!actor.damage(10.0), "a dead actor takes no further damage");
        assert_eq!(actor.health, 0.0);

        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        assert!(!cop.damage(f32::NAN));
        assert!(cop.is_alive());
        assert_eq!(cop.actor.health, 100.0);
        assert_eq!(cop.suppression, 0.0, "a rejected hit must not suppress");
        assert!(!cop.damage(-40.0));
        assert_eq!(cop.actor.health, 100.0, "negative damage must not heal a cop");
    }

    #[test]
    fn hit_counter_saturates_instead_of_overflowing() {
        let mut actor = Actor::new("TEST", Faction::Hostage, Vec3::ZERO, 0.0, "hostage");
        actor.hits = u32::MAX;
        actor.damage(1.0);
        assert_eq!(actor.hits, u32::MAX, "the hit counter must saturate");
        assert!(actor.is_alive());
    }

    /// The player mirrors `Actor::damage`/`heal` with its own health field, so
    /// the same hostile amounts must not kill, heal or desync the two copies.
    #[test]
    fn player_damage_and_heal_reject_hostile_amounts() {
        let mut player = Player::new(Vec3::ZERO, 0.0);
        assert!(!player.damage(f32::NAN));
        assert_eq!(player.health, PLAYER_MAX_HEALTH);
        assert!(player.alive);
        assert!(!player.damage(-40.0));
        assert_eq!(player.health, PLAYER_MAX_HEALTH, "negative damage must not heal");
        player.heal(f32::NAN);
        assert_eq!(player.health, PLAYER_MAX_HEALTH);
        player.heal(f32::INFINITY);
        assert_eq!(player.health, PLAYER_MAX_HEALTH);

        assert!(!player.damage(30.0));
        assert_eq!(player.health, 70.0);
        player.heal(-20.0);
        assert_eq!(player.health, 70.0, "negative heal must not hurt");
        player.heal(15.0);
        assert_eq!(player.health, 85.0);
        assert_eq!(player.actor.health, player.health);

        assert!(player.damage(1000.0));
        assert_eq!(player.health, 0.0);
        assert!(!player.alive);
    }

    /// The aim ease is frame-rate independent: the old `(dt * 10).min(1)`
    /// snapped 0 → 1 in one frame on any hitch of 100 ms or more.
    #[test]
    fn aim_easing_does_not_snap_on_a_hitch() {
        let mut actor = Actor::new("TEST", Faction::Player, Vec3::ZERO, 0.0, "michael");
        actor.state = ActorState::Aim;
        actor.tick(0.2);
        assert!(
            actor.aim_blend > 0.5 && actor.aim_blend < 1.0,
            "aim snapped on a hitch: {}",
            actor.aim_blend
        );
        for _ in 0..60 {
            actor.tick(1.0 / 60.0);
        }
        assert!(actor.aim_blend > 0.99, "aim did not converge: {}", actor.aim_blend);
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

    // -- Combat AI ---------------------------------------------------------

    #[test]
    fn cover_selection_prefers_the_better_collider() {
        // Threat to the south, cop at the origin, two walls in the shot line.
        let near = BoxCollider::solid(Vec3::new(0.0, 1.0, -3.0), Vec3::new(3.0, 1.5, 0.5));
        let far = BoxCollider::solid(Vec3::new(0.0, 1.0, -6.0), Vec3::new(3.0, 1.5, 0.5));
        let level = test_level(vec![far.clone(), near.clone()]);
        let cop = Cop::new(Vec3::ZERO, 0.0, Vec3::new(0.0, 0.0, -2.0));
        let threat_eye = Vec3::new(0.0, 1.66, -12.0);

        let (near_spot, near_score) = cop
            .cover_candidate(&level, &near, threat_eye)
            .expect("near wall is cover");
        let (far_spot, far_score) = cop
            .cover_candidate(&level, &far, threat_eye)
            .expect("far wall is cover");
        assert!(
            near_score > far_score,
            "near cover should score higher: {near_score} vs {far_score}"
        );

        let (spot, score) = cop.best_cover(&level, threat_eye).expect("cover exists");
        assert_eq!(score, near_score);
        assert!(
            collision::dist_xz(spot, near_spot) < collision::dist_xz(spot, far_spot),
            "the higher scoring wall should win, got {spot:?}"
        );

        // A wall off to the side does not block the threat's line of fire.
        let side = test_level(vec![BoxCollider::solid(
            Vec3::ZERO,
            Vec3::new(1.0, 1.5, 1.0),
        )]);
        let offset = Cop::new(Vec3::new(10.0, 0.0, 0.0), 0.0, Vec3::ZERO);
        assert!(offset.best_cover(&side, threat_eye).is_none());
    }

    #[test]
    fn flanking_offset_is_lateral_and_deterministic() {
        let threat = Vec3::new(0.0, 1.1, 0.0);
        let base = Vec3::new(4.0, 0.0, 6.0);
        let cop = Cop::new(Vec3::new(5.0, 0.0, 0.0), 0.0, base);
        let first = cop.flank_target(threat, base);
        let second = cop.flank_target(threat, base);
        assert_eq!(first, second, "the flank point must not depend on call order");

        let offset = first - base;
        let approach = base - threat;
        assert!(
            offset.dot(&approach).abs() < 1e-3,
            "the offset must be purely lateral"
        );
        assert!((offset.length() - FLANK_OFFSET).abs() < 1e-3);
        assert!(offset.x.abs() > 1e-3, "a Z approach must move along X");

        // Mirrored spawns get mirrored sides.
        let mirrored = Cop::new(Vec3::new(-5.0, 0.0, 0.0), 0.0, base);
        let other = mirrored.flank_target(threat, base) - base;
        assert!((other + offset).length() < 1e-3);
    }

    #[test]
    fn far_cops_approach_laterally_instead_of_straight() {
        let level = test_level(Vec::new());
        let mut rng = Rng::new(7);

        // Player far behind the cover: the approach swings wide.
        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::new(0.0, 0.0, 10.0));
        cop.state = CopState::Reposition;
        cop.update(1.0 / 60.0, &level, Vec3::new(0.0, 0.0, 30.0), &mut rng);
        assert!(
            cop.actor.vel.x.abs() > 0.1,
            "expected a lateral step, got {:?}",
            cop.actor.vel
        );

        // Player close: walk the straight line to cover.
        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::new(0.0, 0.0, 10.0));
        cop.state = CopState::Reposition;
        cop.update(1.0 / 60.0, &level, Vec3::new(0.0, 0.0, 8.0), &mut rng);
        assert!(
            cop.actor.vel.x.abs() < 1e-3,
            "close approach should be straight, got {:?}",
            cop.actor.vel
        );
    }

    #[test]
    fn burst_fire_cadence_is_seeded_and_clustered() {
        let level = test_level(Vec::new());
        let player = Vec3::new(0.0, 0.0, 10.0);

        // (shot time, burst shots left after the shot, fire timer after it).
        let run = || {
            let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
            cop.state = CopState::Engage;
            cop.aim_timer = 1.0;
            let mut rng = Rng::new(0xB0A7);
            let dt = 1.0 / 60.0;
            let mut shots: Vec<(f32, u32, f32)> = Vec::new();
            for frame in 0..900 {
                if cop.update(dt, &level, player, &mut rng).is_some() {
                    shots.push((frame as f32 * dt, cop.burst_left, cop.fire_timer));
                }
            }
            shots
        };
        let shots = run();
        assert_eq!(shots, run(), "a fixed seed must replay the same cadence");
        assert!(shots.len() > 8, "expected several bursts, got {}", shots.len());

        // Shots inside a burst are evenly spaced; a burst ends on a settle.
        for (_, left, timer) in &shots {
            if *left > 0 {
                assert!((timer - BURST_SHOT_INTERVAL).abs() < 1e-6);
            } else {
                assert!(
                    (BURST_SETTLE_MIN..=BURST_SETTLE_MAX).contains(timer),
                    "settle timer {timer} outside the burst pause"
                );
            }
        }

        // Group shots into bursts and bound each one.
        let mut bursts: Vec<Vec<f32>> = vec![vec![shots[0].0]];
        for pair in shots.windows(2) {
            if pair[1].0 - pair[0].0 > 0.3 {
                bursts.push(vec![pair[1].0]);
            } else {
                bursts.last_mut().unwrap().push(pair[1].0);
            }
        }
        bursts.pop(); // the last one may be cut by the simulation end
        assert!(!bursts.is_empty());
        for burst in &bursts {
            assert!(
                (BURST_MIN_SHOTS as usize..=BURST_MAX_SHOTS as usize).contains(&burst.len()),
                "burst of {} shots: {burst:?}",
                burst.len()
            );
        }
    }

    #[test]
    fn suppression_decays_and_near_misses_scale_with_distance() {
        let level = test_level(Vec::new());
        let far = Vec3::new(0.0, 0.0, 120.0);
        let mut rng = Rng::new(99);
        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        cop.suppress(1.0);
        assert!((cop.pressure() - 1.0).abs() < 1e-6);

        let mut previous = cop.suppression;
        for _ in 0..120 {
            cop.update(1.0 / 60.0, &level, far, &mut rng);
            assert!(cop.suppression < previous + 1e-6);
            previous = cop.suppression;
        }
        let expected = 1.0 - 2.0 * SUPPRESSION_DECAY;
        assert!(
            (cop.suppression - expected).abs() < 0.02,
            "after 2 s: {} vs {expected}",
            cop.suppression
        );
        for _ in 0..300 {
            cop.update(1.0 / 60.0, &level, far, &mut rng);
        }
        assert_eq!(cop.suppression, 0.0, "suppression bottoms out at zero");

        // Near misses suppress by proximity; a far crack barely registers.
        let mut close = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        let mut wide = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        close.near_miss(0.2);
        wide.near_miss(2.9);
        assert!(close.suppression > wide.suppression);
        assert!(close.suppression > 0.3);
        // Hostile values are ignored rather than poisoning the meter.
        close.near_miss(f32::NAN);
        assert!(close.suppression.is_finite());
    }

    #[test]
    fn wounded_cops_retreat_then_re_engage() {
        let level = test_level(Vec::new());
        let player = Vec3::new(0.0, 0.0, 10.0);
        let mut rng = Rng::new(5);
        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::new(0.0, 0.0, -2.0));
        cop.state = CopState::Engage;

        cop.actor.health = 50.0;
        cop.update(1.0 / 60.0, &level, player, &mut rng);
        assert_ne!(cop.state, CopState::Retreat, "half health still fights");

        cop.actor.health = 30.0;
        cop.update(1.0 / 60.0, &level, player, &mut rng);
        assert_eq!(cop.state, CopState::Retreat, "low health breaks off");

        // The hold ends and the cop re-engages with a cooldown before the next
        // retreat, so low health cannot pin it in cover forever.
        let mut frames = 0;
        while cop.state == CopState::Retreat && frames < 400 {
            cop.update(1.0 / 60.0, &level, player, &mut rng);
            frames += 1;
        }
        assert_eq!(cop.state, CopState::Engage);
        assert!(cop.retreat_cooldown > 0.0);

        // A hit both suppresses and can trigger the retreat directly.
        let mut hit = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        hit.damage(70.0);
        assert!(hit.suppression >= HIT_SUPPRESSION);
        assert_eq!(hit.state, CopState::Retreat);
    }

    #[test]
    fn old_alert_states_keep_their_reaction_and_aim_delay() {
        let level = test_level(Vec::new());
        let player = Vec3::new(0.0, 0.0, 10.0);
        let mut rng = Rng::new(11);
        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);

        // Idle spots the player and arms a reaction delay in the old range.
        cop.update(1.0 / 60.0, &level, player, &mut rng);
        assert_eq!(cop.state, CopState::Alert);
        assert!((0.35..=0.8).contains(&cop.reaction), "reaction {}", cop.reaction);
        assert!(cop.actor.alerted);

        // Alert turns to face and hands over to Engage once it elapses.
        let mut elapsed = 0.0;
        while cop.state == CopState::Alert && elapsed < 2.0 {
            cop.update(1.0 / 60.0, &level, player, &mut rng);
            elapsed += 1.0 / 60.0;
        }
        assert_eq!(cop.state, CopState::Engage);

        // No shot before the aim delay, exactly like the old AI.
        let mut shots = 0;
        for _ in 0..((AIM_DELAY * 60.0) as usize - 1) {
            if cop.update(1.0 / 60.0, &level, player, &mut rng).is_some() {
                shots += 1;
            }
        }
        assert_eq!(shots, 0, "fired before the aim delay");

        // A blocked Idle cop stays unaware, as before; a dead one stays down.
        let blocked = test_level(vec![BoxCollider::solid(
            Vec3::new(0.0, 1.0, 5.0),
            Vec3::new(4.0, 2.0, 0.5),
        )]);
        let mut blind = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        blind.update(1.0 / 60.0, &blocked, player, &mut rng);
        assert_eq!(blind.state, CopState::Idle);

        let mut dead = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        dead.actor.health = 0.0;
        assert!(dead.update(1.0 / 60.0, &level, player, &mut rng).is_none());
        assert_eq!(dead.state, CopState::Dead);
    }

    // -- Hostile inputs ----------------------------------------------------

    #[test]
    fn actor_updates_ignore_hostile_timesteps() {
        let level = test_level(Vec::new());
        let mut actor = Actor::new("TEST", Faction::Player, Vec3::ZERO, 0.0, "michael");
        actor.vel = Vec3::new(2.0, 0.0, 0.0);
        actor.tick(f32::NAN);
        actor.tick(f32::INFINITY);
        actor.tick(-1.0);
        assert!(
            actor.phase.is_finite() && actor.anim_clock.is_finite(),
            "a hostile dt poisoned the animation clocks"
        );
        assert_eq!(actor.phase, 0.0, "negative/non-finite steps must not advance");

        actor.integrate(&level, f32::NAN);
        assert_eq!(actor.feet, Vec3::ZERO, "a NaN step moved the capsule");

        actor.vel = Vec3::new(f32::NAN, 0.0, 0.0);
        actor.integrate(&level, 1.0 / 60.0);
        assert_eq!(actor.vel, Vec3::ZERO);
        assert_eq!(actor.feet, Vec3::ZERO);
    }

    #[test]
    fn approach_angle_ignores_hostile_targets_and_steps() {
        assert_eq!(approach_angle(0.5, f32::NAN, 0.1), 0.5);
        assert_eq!(approach_angle(f32::NAN, 0.5, 1.0), 0.5);
        assert_eq!(approach_angle(0.5, 1.0, f32::NAN), 0.5);
        // Within the step the result is the wrapped offset, never an
        // unwrapped target (which would grow the yaw without bound).
        let turned = approach_angle(0.0, std::f32::consts::TAU + 0.25, 1.0);
        assert!((turned - 0.25).abs() < 1e-5, "turned {turned}");
    }

    #[test]
    fn steer_to_rejects_a_non_finite_destination() {
        let level = test_level(Vec::new());
        let mut actor = Actor::new("TEST", Faction::Police, Vec3::ZERO, 0.0, "police_trooper");
        assert!(!actor.steer_to(&level, Vec3::new(f32::NAN, 0.0, 0.0), 3.0, 1.0 / 60.0));
        assert_eq!(actor.vel, Vec3::ZERO);
        assert_eq!(actor.feet, Vec3::ZERO);
        assert_eq!(actor.state, ActorState::Idle);
    }

    #[test]
    fn cop_update_ignores_hostile_dt_and_player_position() {
        let level = test_level(Vec::new());
        let mut rng = Rng::new(3);
        let mut cop = Cop::new(Vec3::ZERO, 0.0, Vec3::ZERO);
        cop.state = CopState::Engage;
        cop.aim_timer = 1.0;
        cop.fire_timer = 1.0;
        let yaw = cop.actor.yaw;

        assert!(cop
            .update(f32::NAN, &level, Vec3::new(0.0, 0.0, 10.0), &mut rng)
            .is_none());
        assert!(cop.aim_timer.is_finite(), "NaN dt poisoned the aim timer");
        assert!(cop.actor.anim_clock.is_finite());
        assert_eq!(cop.actor.yaw, yaw);

        assert!(cop
            .update(
                1.0 / 60.0,
                &level,
                Vec3::new(f32::NAN, f32::NAN, f32::NAN),
                &mut rng
            )
            .is_none());
        assert_eq!(cop.actor.yaw, yaw, "a NaN player poisoned the cop yaw");
        assert_eq!(cop.actor.feet, Vec3::ZERO);
    }

    #[test]
    fn cop_spawn_skips_non_finite_markers() {
        let mut level = test_level(Vec::new());
        level.markers.push(Marker::new(
            "bad",
            MarkerKind::CopSpawn,
            Vec3::new(f32::NAN, 0.0, 0.0),
            0.5,
        ));
        level.markers.push(Marker::new(
            "good",
            MarkerKind::CopSpawn,
            Vec3::new(2.0, 0.0, 3.0),
            0.5,
        ));
        let cops = spawn_cops(&level);
        assert_eq!(cops.len(), 1, "the hostile marker must be skipped");
        let feet = cops[0].actor.feet;
        assert!(
            feet.x.is_finite() && feet.y.is_finite() && feet.z.is_finite(),
            "non-finite spawn {feet:?}"
        );
    }

    /// `spawn_cops` is the production spawn path: every cop it builds must end
    /// up finite, clear of solids and standing on the terrain — including a cop
    /// whose marker sits inside a wall and whose marker Y is nowhere near the
    /// ground under it.
    ///
    /// The scene is hand-built (no mocks): rising ground on a 9×9 field plus one
    /// `Solid` box straddling the first marker. `spawn_cops` jitters each spawn
    /// by up to 0.35 m, so the assertions are the invariants rather than exact
    /// coordinates.
    #[test]
    fn spawn_cops_lands_every_cop_clear_of_solids_and_on_terrain() {
        let res = 9usize;
        let origin = Vec3::new(-4.0, 0.0, -4.0);
        let mut heights = Vec::with_capacity(res * res);
        for _iz in 0..res {
            for ix in 0..res {
                heights.push(ix as f32 * 0.5);
            }
        }
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::new(2.5, 3.0, 0.0),
            Vec3::new(1.0, 3.0, 1.5),
        )]);
        level.set_terrain(Some(GroundField::new(ow_physics::Heightfield::new(
            origin, res, 1.0, heights,
        ))));
        level.markers.push(Marker::new(
            "cop_in_wall",
            MarkerKind::CopSpawn,
            Vec3::new(2.5, 0.0, 0.0),
            0.5,
        ));
        level.markers.push(Marker::new(
            "cop_on_slope",
            MarkerKind::CopSpawn,
            Vec3::new(-2.0, 0.0, 2.0),
            0.5,
        ));

        let cops = spawn_cops(&level);
        assert_eq!(cops.len(), 2, "both markers should spawn a cop");
        for cop in &cops {
            let feet = cop.actor.feet;
            assert!(
                feet.x.is_finite() && feet.y.is_finite() && feet.z.is_finite(),
                "non-finite cop spawn {feet:?}"
            );
            assert!(
                !collision::point_in_solid(&level, feet),
                "cop spawned inside geometry: {feet:?}"
            );
            let ground = level
                .terrain_height(feet.x, feet.z)
                .expect("every spawned cop stands over terrain");
            assert!(
                feet.y >= ground - 1.0e-3,
                "cop spawned below the terrain: {feet:?} < {ground}"
            );
            assert!(ground.is_finite(), "terrain under a cop is not finite");
        }
    }

    /// Grounding is a second vertical move after `resolve_spawn`'s loop, so it
    /// can lower a cop into a solid the earlier resolve never saw. The spawn
    /// path must re-resolve before accepting the pose.
    #[test]
    fn spawn_cops_re_resolves_after_grounding() {
        use ow_physics::Heightfield;
        // Flat ground at 0, with a solid slab over it that the marker floats
        // above: resolving at the marker Y misses the slab, then grounding at
        // Y = 0 lowers the cop straight into it.
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::ZERO,
            Vec3::new(2.0, 1.0, 2.0),
        )]);
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::new(-20.0, 0.0, -20.0),
            41,
            1.0,
            0.0,
        ))));
        level.markers.push(Marker::new(
            "cop_above_slab",
            MarkerKind::CopSpawn,
            Vec3::new(0.0, 10.0, 0.0),
            0.5,
        ));

        let cops = spawn_cops(&level);
        assert_eq!(cops.len(), 1);
        let feet = cops[0].actor.feet;
        assert!(feet.y.is_finite());
        assert!(
            !collision::point_in_solid(&level, feet),
            "grounding put the cop inside the slab: {feet:?}"
        );
    }

    /// A collider with non-finite extents can leave `resolve_spawn` with a
    /// non-finite point. A cop that can never be posed is skipped like a
    /// hostile marker rather than spawned permanently inert.
    #[test]
    fn spawn_cops_skips_a_spawn_that_resolves_non_finite() {
        let mut level = test_level(vec![BoxCollider::solid(
            Vec3::ZERO,
            Vec3::new(f32::INFINITY, 1.0, f32::INFINITY),
        )]);
        level.markers.push(Marker::new(
            "hostile_collider",
            MarkerKind::CopSpawn,
            Vec3::ZERO,
            0.5,
        ));
        let cops = spawn_cops(&level);
        assert!(
            cops.is_empty(),
            "a cop with a non-finite pose must be skipped: {:?}",
            cops.first().map(|c| c.actor.feet)
        );
    }

    #[test]
    fn companion_and_player_ignore_hostile_dt() {
        let level = test_level(Vec::new());
        let mut rng = Rng::new(2);
        let mut companion = Companion::new(
            "COMPANION",
            "trooper",
            Vec4::ONE,
            Vec3::ZERO,
            0.0,
        );
        companion.fire_timer = 0.4;
        companion.update(f32::NAN, &level, &[], &mut rng);
        assert!(companion.fire_timer.is_finite(), "NaN dt poisoned the fire timer");

        let mut player = Player::new(Vec3::ZERO, 0.0);
        player.tick(f32::NAN);
        assert!(player.last_hit_time.is_finite());
        assert!(player.actor.anim_clock.is_finite());
    }

    // -- Layered ped machine ----------------------------------------------

    use ow_animation::{AnimationClip, Skeleton};

    /// An actor carrying a minimal layered machine (Mixamo-named rig, named
    /// but empty clips) as the draw path would have created it.
    fn machine_actor() -> Actor {
        let mut skeleton = Skeleton::new();
        let hips = skeleton.add_root("mixamorig:Hips");
        let spine = skeleton.add_child("mixamorig:Spine", hips);
        skeleton.add_child("mixamorig:LeftArm", spine);
        let clips = [
            "michael_walk",
            "michael_sprint",
            "trooper_stance",
            "trevor_combat",
        ]
        .into_iter()
        .map(AnimationClip::new)
        .collect();
        let mut actor = Actor::new("TEST", Faction::Player, Vec3::ZERO, 0.0, "michael");
        *actor.ped_machine.get_mut() = Some(PedAnimator::from_clips(clips, &skeleton));
        actor
    }

    #[test]
    fn actor_tick_drives_the_layered_ped_machine() {
        // Without a clip bank, tick cannot invent a machine.
        let mut plain = Actor::new("TEST", Faction::Player, Vec3::ZERO, 0.0, "michael");
        plain.tick(1.0 / 60.0);
        assert!(plain.ped_machine.borrow().is_none());

        let mut actor = machine_actor();
        actor.vel = Vec3::new(6.0, 0.0, 0.0);
        actor.state = ActorState::Shoot;
        for _ in 0..20 {
            actor.tick(1.0 / 60.0);
        }
        let machine = actor.ped_machine.borrow();
        let animator = machine.as_ref().expect("machine kept across ticks");
        assert_eq!(animator.locomotion_state(), "run");
        assert_eq!(animator.upper_state(), "fire");
        assert!(
            animator.aim_weight() > 0.5,
            "aim layer eased in: {}",
            animator.aim_weight()
        );
    }

    #[test]
    fn player_draw_runs_the_ped_machine_on_the_shipped_ped() {
        let roots = crate::assets::AssetRoots::resolve(None);
        let mut library = AssetLibrary::load(roots);
        if library.skinned_character_mut().is_none() {
            return;
        }
        let mut actor = Actor::new("MICHAEL", Faction::Player, Vec3::ZERO, 0.0, "michael");
        actor.state = ActorState::Aim;
        actor.tick(1.0 / 60.0);

        let mut out = MeshBuf::new();
        let mut textured = TexturedBatch::default();
        let drew = {
            let mut skinned = Some(&mut library);
            actor.try_build_animated(&mut out, &mut textured, &mut skinned, 1.8)
        };
        assert!(drew, "the shipped ped should draw through the machine");
        assert!(
            actor.ped_machine.borrow().is_some(),
            "the layered machine must be the driver"
        );
        // Exactly one output path ran: the retargeted GTA ped (textured) or
        // the source model (plain mesh).
        assert!(
            out.verts.is_empty() != textured.verts.is_empty(),
            "expected exactly one of the two append paths"
        );
        // The bridge clip is transient: the real bank must not keep it.
        assert!(
            !library
                .skinned_character_mut()
                .expect("source model")
                .clips
                .contains_key(PED_MACHINE_CLIP),
            "the synthetic machine clip leaked into the bank"
        );
    }
}
