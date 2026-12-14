//! Rockstar Advanced Game Engine (RAGE) Clean-Room Subsystems & Native Architecture.
//!
//! Replicates RAGE runtime structures, execution model, and native APIs:
//! - `rage::sys`: Resource memory pools, dependency tracking (`[RAGE] Dependency %d`).
//! - `rage::scr`: Script virtual machine, `scrThread` fibers, and GTA 5 64-bit native dispatch.
//! - `rage::ph`: Collision bounds (`RAGEBOUND`), materials (`__rage_physmtl`), raycast collision.
//! - `rage::cam`: Follow camera with terrain collision sweep to prevent underground clipping.
//! - `rage::aud`: Procedural audio synthesis (vehicle engine RPM harmonics, gunshot discharge).
//! - `rage::ai`: Behavior tasks (`TASK_COMBAT_PED`, `TASK_WANDER_STANDARD`, vehicle pursuit).

use ow_math::Vec3;

// ============================================================================
// 1. rage::sys - Core Memory Pools & Dependency Graph
// ============================================================================

pub mod sys {
    use std::collections::HashMap;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PoolType {
        Entity,
        Ped,
        Vehicle,
        ColModel,
        Drawable,
        Script,
    }

    #[derive(Debug, Clone)]
    pub struct MemoryPool {
        pub pool_type: PoolType,
        pub entry_size: usize,
        pub capacity: usize,
        pub active_count: usize,
    }

    impl MemoryPool {
        pub fn new(pool_type: PoolType, entry_size: usize, capacity: usize) -> Self {
            Self {
                pool_type,
                entry_size,
                capacity,
                active_count: 0,
            }
        }

        pub fn allocate(&mut self) -> Option<usize> {
            if self.active_count < self.capacity {
                let idx = self.active_count;
                self.active_count += 1;
                Some(idx)
            } else {
                None
            }
        }

        pub fn deallocate(&mut self) {
            if self.active_count > 0 {
                self.active_count -= 1;
            }
        }

        pub fn free_count(&self) -> usize {
            self.capacity.saturating_sub(self.active_count)
        }
    }

    /// RAGE Subsystem Dependency Tracker (`[RAGE] Dependency %d`).
    pub struct DependencyRegistry {
        dependencies: HashMap<u32, String>,
        initialized: Vec<u32>,
    }

    impl Default for DependencyRegistry {
        fn default() -> Self {
            Self::new()
        }
    }

    impl DependencyRegistry {
        pub fn new() -> Self {
            let mut reg = Self {
                dependencies: HashMap::new(),
                initialized: Vec::new(),
            };
            reg.register(1, "sysMem");
            reg.register(2, "phPhysics");
            reg.register(3, "grcGraphics");
            reg.register(4, "strStreaming");
            reg.register(5, "audAudio");
            reg.register(6, "crAnimation");
            reg.register(7, "aiTask");
            reg.register(8, "scrScriptEngine");
            reg
        }

        pub fn register(&mut self, id: u32, name: &str) {
            self.dependencies.insert(id, name.to_string());
        }

        pub fn mark_initialized(&mut self, id: u32) {
            if !self.initialized.contains(&id) {
                self.initialized.push(id);
            }
        }

        pub fn is_all_ready(&self) -> bool {
            self.dependencies.keys().all(|k| self.initialized.contains(k))
        }
    }
}

// ============================================================================
// 2. rage::scr - GTA 5 Script VM & Canonical Native Hash Registry
// ============================================================================

/// True when every component of `value` is finite.
///
/// Script natives copy raw 64-bit slots, so a script can hand a native any
/// float bit pattern, including `NaN` and `±inf`; a `RAGE` bound can likewise
/// be built from non-finite extents. Everything that either writes such a value
/// into world state or tests rays against it gates on this first, because a
/// poisoned `Vec3` is inherited by every consumer downstream (physics,
/// streaming, rendering) and cannot be repaired once stored.
fn finite_vec3(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

pub mod scr {
    use super::*;
    use std::collections::HashMap;

    /// RAGE 64-bit Script Native Command Hash.
    pub type NativeHash = u64;

    /// Canonical GTA 5 Native Hashes (PC build standard).
    pub mod hashes {
        use super::NativeHash;
        // PLAYER
        pub const PLAYER_ID: NativeHash = 0x4F8644AF03D0E0D6;
        pub const PLAYER_PED_ID: NativeHash = 0x43A66C31C6849DA7;
        pub const GET_PLAYER_WANTED_LEVEL: NativeHash = 0xE2A76978486986F9;
        pub const SET_PLAYER_WANTED_LEVEL: NativeHash = 0x39FF19C64EF7DA5B;

        // ENTITY
        pub const DOES_ENTITY_EXIST: NativeHash = 0x723975207C16F05D;
        pub const GET_ENTITY_COORDS: NativeHash = 0x3FEF770D40960D5A;
        pub const SET_ENTITY_COORDS: NativeHash = 0x06843DA7060A026B;
        pub const GET_ENTITY_HEADING: NativeHash = 0xE83D4F9BA2A3851E;
        pub const SET_ENTITY_HEADING: NativeHash = 0x8E2530AA8ADA980E;
        pub const GET_ENTITY_VELOCITY: NativeHash = 0x4805D2B1D8CF94A4;
        pub const SET_ENTITY_VELOCITY: NativeHash = 0x1C99BB7B6E96D16F;
        pub const GET_ENTITY_HEALTH: NativeHash = 0xEEF1067E63CE2BED;
        pub const SET_ENTITY_HEALTH: NativeHash = 0x6B76DC1F36C6E12A;

        // PED
        pub const CREATE_PED: NativeHash = 0xD49F9B0955C31077;
        pub const IS_PED_IN_ANY_VEHICLE: NativeHash = 0x997ABD67138C4742;
        pub const GET_VEHICLE_PED_IS_IN: NativeHash = 0x6094AD011A216630;
        pub const TASK_COMBAT_PED: NativeHash = 0xF166E48407BAC484;
        pub const TASK_WANDER_STANDARD: NativeHash = 0xBB9CE077274F61B5;

        // VEHICLE
        pub const CREATE_VEHICLE: NativeHash = 0xAF35D0D2583051B0;
        pub const SET_VEHICLE_FORWARD_SPEED: NativeHash = 0xAB54A438726D25D5;
        pub const SET_VEHICLE_LIGHTS: NativeHash = 0x1FD09E7390A74D54;
        pub const SET_VEHICLE_ENGINE_ON: NativeHash = 0x2497C47507D7D52E;

        // WEAPON
        pub const GIVE_WEAPON_TO_PED: NativeHash = 0xBF0FD6E41C96DD53;
        pub const SET_CURRENT_PED_WEAPON: NativeHash = 0xADF692F254977C0C;
        pub const GET_AMMO_IN_PED_WEAPON: NativeHash = 0x015A522136D7F951;
        pub const SHOOT_SINGLE_BULLET_BETWEEN_COORDS: NativeHash = 0x867654CBC7606F2C;

        // SYSTEM / MISC
        pub const WAIT: NativeHash = 0x4EDE34FB88F40F30;
        pub const GET_GAME_TIMER: NativeHash = 0x9CD27B0045628463;
        pub const DRAW_RECT: NativeHash = 0x3A618A217E5154F0;
    }

    /// RAGE Native Call Context (`scrNativeCallContext`).
    pub struct NativeCallContext {
        pub args: [u64; 32],
        pub arg_count: usize,
        pub return_value: u64,
        pub out_vector: Vec3,
    }

    impl Default for NativeCallContext {
        fn default() -> Self {
            Self::new()
        }
    }

    impl NativeCallContext {
        pub fn new() -> Self {
            Self {
                args: [0; 32],
                arg_count: 0,
                return_value: 0,
                out_vector: Vec3::ZERO,
            }
        }

        /// Natives exchange values through 64-bit slots, so `T` must fit one.
        fn assert_slot_sized<T>() {
            assert!(
                std::mem::size_of::<T>() <= 8,
                "native values must fit a 64-bit slot"
            );
        }

        pub fn push_arg<T: Copy>(&mut self, val: T) {
            Self::assert_slot_sized::<T>();
            if self.arg_count < self.args.len() {
                let size = std::mem::size_of::<T>();
                let mut slot = 0u64;
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        &val as *const T as *const u8,
                        &mut slot as *mut u64 as *mut u8,
                        size,
                    );
                }
                self.args[self.arg_count] = slot;
                self.arg_count += 1;
            }
        }

        pub fn get_arg<T: Copy>(&self, index: usize) -> T {
            Self::assert_slot_sized::<T>();
            assert!(index < self.arg_count);
            let mut out = std::mem::MaybeUninit::<T>::uninit();
            let size = std::mem::size_of::<T>();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    &self.args[index] as *const u64 as *const u8,
                    out.as_mut_ptr() as *mut u8,
                    size,
                );
                out.assume_init()
            }
        }

        pub fn set_return<T: Copy>(&mut self, val: T) {
            Self::assert_slot_sized::<T>();
            let size = std::mem::size_of::<T>();
            let mut slot = 0u64;
            unsafe {
                std::ptr::copy_nonoverlapping(
                    &val as *const T as *const u8,
                    &mut slot as *mut u64 as *mut u8,
                    size,
                );
            }
            self.return_value = slot;
        }

        pub fn get_return<T: Copy>(&self) -> T {
            Self::assert_slot_sized::<T>();
            let mut out = std::mem::MaybeUninit::<T>::uninit();
            let size = std::mem::size_of::<T>();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    &self.return_value as *const u64 as *const u8,
                    out.as_mut_ptr() as *mut u8,
                    size,
                );
                out.assume_init()
            }
        }
    }

    /// World state accessible during native script execution.
    pub struct RageWorldState {
        pub player_entity_id: u32,
        pub wanted_level: i32,
        pub game_timer_ms: u64,
        pub entity_positions: HashMap<u32, Vec3>,
        pub entity_headings: HashMap<u32, f32>,
        pub entity_velocities: HashMap<u32, Vec3>,
        pub entity_healths: HashMap<u32, f32>,
        pub ped_vehicles: HashMap<u32, u32>,
        pub next_entity_id: u32,
    }

    impl Default for RageWorldState {
        fn default() -> Self {
            Self::new()
        }
    }

    impl RageWorldState {
        pub fn new() -> Self {
            let mut s = Self {
                player_entity_id: 1,
                wanted_level: 0,
                game_timer_ms: 0,
                entity_positions: HashMap::new(),
                entity_headings: HashMap::new(),
                entity_velocities: HashMap::new(),
                entity_healths: HashMap::new(),
                ped_vehicles: HashMap::new(),
                next_entity_id: 100,
            };
            s.entity_positions.insert(1, Vec3::new(0.0, 0.0, 0.0));
            s.entity_headings.insert(1, 0.0);
            s.entity_velocities.insert(1, Vec3::ZERO);
            s.entity_healths.insert(1, 200.0);
            s
        }
    }

    pub type NativeHandler = Box<dyn Fn(&mut NativeCallContext, &mut RageWorldState) + Send + Sync>;

    /// Central RAGE Native Dispatcher Table.
    pub struct NativeDispatcher {
        handlers: HashMap<NativeHash, NativeHandler>,
    }

    impl Default for NativeDispatcher {
        fn default() -> Self {
            Self::new()
        }
    }

    impl NativeDispatcher {
        pub fn new() -> Self {
            let mut dispatcher = Self {
                handlers: HashMap::new(),
            };
            dispatcher.register_defaults();
            dispatcher
        }

        pub fn register<F>(&mut self, hash: NativeHash, handler: F)
        where
            F: Fn(&mut NativeCallContext, &mut RageWorldState) + Send + Sync + 'static,
        {
            self.handlers.insert(hash, Box::new(handler));
        }

        pub fn invoke(&self, hash: NativeHash, ctx: &mut NativeCallContext, world: &mut RageWorldState) -> bool {
            if let Some(handler) = self.handlers.get(&hash) {
                handler(ctx, world);
                true
            } else {
                false
            }
        }

        fn register_defaults(&mut self) {
            // PLAYER_PED_ID
            self.register(hashes::PLAYER_PED_ID, |ctx, world| {
                ctx.set_return(world.player_entity_id);
            });

            // GET_PLAYER_WANTED_LEVEL
            self.register(hashes::GET_PLAYER_WANTED_LEVEL, |ctx, world| {
                ctx.set_return(world.wanted_level);
            });

            // SET_PLAYER_WANTED_LEVEL
            self.register(hashes::SET_PLAYER_WANTED_LEVEL, |ctx, world| {
                let level: i32 = ctx.get_arg(1);
                world.wanted_level = level.clamp(0, 5);
            });

            // GET_ENTITY_COORDS
            self.register(hashes::GET_ENTITY_COORDS, |ctx, world| {
                let ent: u32 = ctx.get_arg(0);
                let pos = world.entity_positions.get(&ent).copied().unwrap_or(Vec3::ZERO);
                ctx.out_vector = pos;
            });

            // SET_ENTITY_COORDS
            self.register(hashes::SET_ENTITY_COORDS, |ctx, world| {
                let ent: u32 = ctx.get_arg(0);
                let x: f32 = ctx.get_arg(1);
                let y: f32 = ctx.get_arg(2);
                let z: f32 = ctx.get_arg(3);
                let target = Vec3::new(x, y, z);
                // A rejected write is a silent no-op: the entity keeps its
                // previous position instead of being moved to a poisoned one.
                // A world position has no meaningful bounded range, so there is
                // nothing to clamp to; this matches the fail-closed rule the
                // `ph` raycast uses for a non-finite origin rather than the
                // 0..=5 clamp of `SET_PLAYER_WANTED_LEVEL`, which only applies
                // because that value has a documented range.
                if finite_vec3(target) {
                    world.entity_positions.insert(ent, target);
                }
            });

            // GET_ENTITY_HEADING
            self.register(hashes::GET_ENTITY_HEADING, |ctx, world| {
                let ent: u32 = ctx.get_arg(0);
                let h = world.entity_headings.get(&ent).copied().unwrap_or(0.0);
                ctx.set_return(h);
            });

            // SET_ENTITY_HEADING
            self.register(hashes::SET_ENTITY_HEADING, |ctx, world| {
                let ent: u32 = ctx.get_arg(0);
                let h: f32 = ctx.get_arg(1);
                // Same rule as SET_ENTITY_COORDS: a non-finite heading is
                // refused so the stored heading stays finite.
                if h.is_finite() {
                    world.entity_headings.insert(ent, h);
                }
            });

            // GET_ENTITY_HEALTH
            self.register(hashes::GET_ENTITY_HEALTH, |ctx, world| {
                let ent: u32 = ctx.get_arg(0);
                let hp = world.entity_healths.get(&ent).copied().unwrap_or(100.0);
                ctx.set_return(hp as i32);
            });

            // SET_ENTITY_HEALTH
            self.register(hashes::SET_ENTITY_HEALTH, |ctx, world| {
                let ent: u32 = ctx.get_arg(0);
                let hp: i32 = ctx.get_arg(1);
                // `i32` cannot carry NaN, but a negative health has no meaning
                // in this dispatcher, so it is refused rather than clamped:
                // clamping to zero would silently kill the entity, and there is
                // no defined maximum to clamp a large positive value against, so
                // that value lands as given.
                if hp >= 0 {
                    world.entity_healths.insert(ent, hp as f32);
                }
            });

            // DOES_ENTITY_EXIST
            self.register(hashes::DOES_ENTITY_EXIST, |ctx, world| {
                let ent: u32 = ctx.get_arg(0);
                let exists = world.entity_positions.contains_key(&ent);
                ctx.set_return(if exists { 1u32 } else { 0u32 });
            });

            // CREATE_VEHICLE
            self.register(hashes::CREATE_VEHICLE, |ctx, world| {
                let x: f32 = ctx.get_arg(1);
                let y: f32 = ctx.get_arg(2);
                let z: f32 = ctx.get_arg(3);
                let heading: f32 = ctx.get_arg(4);
                let origin = Vec3::new(x, y, z);
                if !finite_vec3(origin) || !heading.is_finite() {
                    // Refuse to create a poisoned entity: answer with the
                    // invalid handle 0 (`DOES_ENTITY_EXIST(0)` is false) and do
                    // not consume an entity id, exactly as a failed RAGE create
                    // returns an invalid handle.
                    ctx.set_return(0u32);
                    return;
                }
                let id = world.next_entity_id;
                world.next_entity_id += 1;
                world.entity_positions.insert(id, origin);
                world.entity_headings.insert(id, heading);
                world.entity_velocities.insert(id, Vec3::ZERO);
                world.entity_healths.insert(id, 1000.0);
                ctx.set_return(id);
            });

            // GET_GAME_TIMER
            self.register(hashes::GET_GAME_TIMER, |ctx, world| {
                ctx.set_return(world.game_timer_ms);
            });
        }
    }

    /// RAGE Script Thread container (`scrThread`).
    pub struct ScrThread {
        pub id: u32,
        pub name: String,
        pub pc: u32,
        pub is_active: bool,
    }

    impl ScrThread {
        pub fn new(id: u32, name: &str) -> Self {
            Self {
                id,
                name: name.to_string(),
                pc: 0,
                is_active: true,
            }
        }

        pub fn kill(&mut self) {
            self.is_active = false;
        }
    }
}

// ============================================================================
// 3. rage::ph - RAGE Physics Bounds & Collision Materials
// ============================================================================

pub mod ph {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RageBoundType {
        Box,
        Sphere,
        Capsule,
        BVH,
        Composite,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SurfaceMaterialType {
        Asphalt,
        Concrete,
        Metal,
        Glass,
        Dirt,
        Flesh,
    }

    /// RAGE Physics Material (`__rage_physmtl`).
    #[derive(Debug, Clone, Copy)]
    pub struct PhysMaterial {
        pub mat_type: SurfaceMaterialType,
        pub friction: f32,
        pub restitution: f32,
        pub penetration_depth: f32,
    }

    impl PhysMaterial {
        pub fn new(mat_type: SurfaceMaterialType) -> Self {
            match mat_type {
                SurfaceMaterialType::Asphalt => Self {
                    mat_type,
                    friction: 0.88,
                    restitution: 0.12,
                    penetration_depth: 0.01,
                },
                SurfaceMaterialType::Concrete => Self {
                    mat_type,
                    friction: 0.82,
                    restitution: 0.20,
                    penetration_depth: 0.005,
                },
                SurfaceMaterialType::Metal => Self {
                    mat_type,
                    friction: 0.65,
                    restitution: 0.35,
                    penetration_depth: 0.002,
                },
                SurfaceMaterialType::Glass => Self {
                    mat_type,
                    friction: 0.40,
                    restitution: 0.10,
                    penetration_depth: 0.001,
                },
                SurfaceMaterialType::Dirt => Self {
                    mat_type,
                    friction: 0.72,
                    restitution: 0.05,
                    penetration_depth: 0.05,
                },
                SurfaceMaterialType::Flesh => Self {
                    mat_type,
                    friction: 0.60,
                    restitution: 0.05,
                    penetration_depth: 0.02,
                },
            }
        }
    }

    /// RAGE Collision Bound (`RAGEBOUND`).
    #[derive(Debug, Clone)]
    pub struct RageBound {
        pub bound_type: RageBoundType,
        pub center: Vec3,
        pub extents: Vec3,
        pub radius: f32,
        pub material: PhysMaterial,
    }

    impl RageBound {
        pub fn new_box(center: Vec3, extents: Vec3, mat: PhysMaterial) -> Self {
            Self {
                bound_type: RageBoundType::Box,
                center,
                extents,
                radius: extents.length(),
                material: mat,
            }
        }

        pub fn new_sphere(center: Vec3, radius: f32, mat: PhysMaterial) -> Self {
            Self {
                bound_type: RageBoundType::Sphere,
                center,
                extents: Vec3::splat(radius),
                radius,
                material: mat,
            }
        }

        /// Tests raycast against this bound. Returns hit distance `t` if hit.
        ///
        /// `dir` need not be unit length: it is normalized here (both the
        /// sphere and slab tests assume a unit direction). A zero, non-finite
        /// or NaN direction, a non-finite origin, a non-finite bound (centre,
        /// extents or radius) or a NaN `max_dist` is reported as a miss: the
        /// slab test would otherwise drop a poisoned axis and report hits on
        /// geometry the ray never comes near.
        pub fn raycast(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
            let origin_finite = origin.x.is_finite() && origin.y.is_finite() && origin.z.is_finite();
            if !origin_finite
                || max_dist.is_nan()
                || !finite_vec3(self.center)
                || !finite_vec3(self.extents)
                || !self.radius.is_finite()
            {
                return None;
            }
            let dir = dir.normalize();
            let dir_len_sq = dir.length_squared();
            if dir_len_sq <= 0.0 || !dir_len_sq.is_finite() {
                return None;
            }

            match self.bound_type {
                RageBoundType::Sphere => {
                    let m = origin - self.center;
                    let b = m.dot(&dir);
                    let c = m.dot(&m) - self.radius * self.radius;
                    if c > 0.0 && b > 0.0 {
                        return None;
                    }
                    let discr = b * b - c;
                    if discr < 0.0 {
                        return None;
                    }
                    let root = discr.sqrt();
                    let near = -b - root;
                    let far = -b + root;
                    // When the origin is inside the sphere the near root is
                    // negative; the first real hit is the exit at the far root.
                    let t = if near >= 0.0 { near } else { far };
                    if t >= 0.0 && t <= max_dist {
                        Some(t)
                    } else {
                        None
                    }
                }
                RageBoundType::Box | RageBoundType::Capsule | RageBoundType::BVH | RageBoundType::Composite => {
                    // Standard slab test AABB
                    let min = self.center - self.extents;
                    let max = self.center + self.extents;

                    let mut tmin = (min.x - origin.x) / dir.x.copysign(1e-6);
                    let mut tmax = (max.x - origin.x) / dir.x.copysign(1e-6);
                    if tmin > tmax { std::mem::swap(&mut tmin, &mut tmax); }

                    let mut tymin = (min.y - origin.y) / dir.y.copysign(1e-6);
                    let mut tymax = (max.y - origin.y) / dir.y.copysign(1e-6);
                    if tymin > tymax { std::mem::swap(&mut tymin, &mut tymax); }

                    if tmin > tymax || tymin > tmax {
                        return None;
                    }
                    tmin = tmin.max(tymin);
                    tmax = tmax.min(tymax);

                    let mut tzmin = (min.z - origin.z) / dir.z.copysign(1e-6);
                    let mut tzmax = (max.z - origin.z) / dir.z.copysign(1e-6);
                    if tzmin > tzmax { std::mem::swap(&mut tzmin, &mut tzmax); }

                    if tmin > tzmax || tzmin > tmax {
                        return None;
                    }
                    tmin = tmin.max(tzmin);
                    tmax = tmax.min(tzmax);

                    if tmax < 0.0 || tmin > max_dist {
                        None
                    } else {
                        Some(tmin.max(0.0))
                    }
                }
            }
        }
    }
}

// ============================================================================
// 4. rage::cam - RAGE Collision-Safe Third Person Follow Camera
// ============================================================================

pub mod cam {
    use super::*;

    pub struct RageFollowCamera {
        pub pos: Vec3,
        pub target: Vec3,
        pub yaw: f32,
        pub pitch: f32,
        pub target_pitch: f32,
        pub target_yaw: f32,
        pub distance: f32,
        pub current_fov: f32,
        pub min_elevation: f32,
    }

    impl Default for RageFollowCamera {
        fn default() -> Self {
            Self::new()
        }
    }

    impl RageFollowCamera {
        pub fn new() -> Self {
            Self {
                pos: Vec3::new(0.0, 2.0, -4.2),
                target: Vec3::new(0.0, 1.35, 0.0),
                yaw: 0.0,
                pitch: 0.18,
                target_pitch: 0.18,
                target_yaw: 0.0,
                distance: 4.2,
                current_fov: 62.0,
                min_elevation: 0.45, // Absolute minimum height above ground plane to prevent clipping
            }
        }

        pub fn on_mouse_delta(&mut self, dx: f32, dy: f32, sens: f32) {
            self.target_yaw -= dx * sens;
            // Clamped pitch range: strictly prevents camera flipping or gimbal lock
            self.target_pitch = (self.target_pitch - dy * sens).clamp(-0.28, 1.05);
        }

        pub fn update(&mut self, focus_pos: Vec3, dt: f32, bounds: &[ph::RageBound]) {
            // Smooth yaw & pitch spring interpolation
            self.yaw += (self.target_yaw - self.yaw) * (dt * 18.0).min(1.0);
            self.pitch += (self.target_pitch - self.pitch) * (dt * 18.0).min(1.0);

            // Pivot at player head / upper torso
            let look_at = focus_pos + Vec3::new(0.0, 1.35, 0.0);
            self.target += (look_at - self.target) * (dt * 16.0).min(1.0);

            let cy = self.yaw.cos();
            let sy = self.yaw.sin();
            let cp = self.pitch.cos();
            let sp = self.pitch.sin();

            // Compute ideal unoccluded camera placement
            let back_dir = Vec3::new(-sy * cp, sp, -cy * cp).normalize();
            let mut safe_dist = self.distance;

            // Camera Collision Sweep Test: Raycast backward from target to ideal pos
            for b in bounds {
                if let Some(t) = b.raycast(self.target, back_dir, self.distance) {
                    safe_dist = safe_dist.min((t - 0.25).max(0.6));
                }
            }

            let mut desired_pos = self.target + back_dir * safe_dist;

            // Strict ground clamp: Camera will NEVER pass beneath street surface
            if desired_pos.y < self.min_elevation {
                desired_pos.y = self.min_elevation;
            }

            self.pos += (desired_pos - self.pos) * (dt * 18.0).min(1.0);
        }
    }
}

// ============================================================================
// 5. rage::aud - Procedural Acoustic Synthesis Engine
// ============================================================================

pub mod aud {
    use std::f32::consts::TAU;

    /// Procedural vehicle engine acoustic synthesizer based on RPM harmonics.
    pub struct VehicleEngineAcoustic {
        phase: f32,
    }

    impl Default for VehicleEngineAcoustic {
        fn default() -> Self {
            Self::new()
        }
    }

    impl VehicleEngineAcoustic {
        pub fn new() -> Self {
            Self { phase: 0.0 }
        }

        /// Generates mono audio sample buffer for current RPM and throttle.
        pub fn generate_samples(
            &mut self,
            rpm: f32,
            throttle: f32,
            sample_rate: u32,
            buffer: &mut [f32],
        ) {
            if sample_rate == 0 {
                buffer.fill(0.0);
                return;
            }
            let rpm = if rpm.is_finite() { rpm.max(0.0) } else { 0.0 };
            let throttle = if throttle.is_finite() {
                throttle.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let base_freq = 38.0 + rpm * 180.0; // 38 Hz idle to 218 Hz redline
            let dt = 1.0 / sample_rate as f32;

            for sample in buffer.iter_mut() {
                // `rem_euclid` keeps the phase in `0.0..1.0` even when one
                // sample advances more than a full cycle (high RPM), which the
                // single subtraction used to leak.
                let advance = base_freq * dt;
                self.phase = if advance.is_finite() {
                    (self.phase + advance).rem_euclid(1.0)
                } else {
                    0.0
                };

                // Fundamental + V8/W16 engine exhaust harmonics
                let p = self.phase * TAU;
                let h1 = p.sin();
                let h2 = (p * 2.0).sin() * 0.55;
                let h3 = (p * 4.0).sin() * 0.35;
                let h4 = (p * 8.0).sin() * 0.18;

                let wave = (h1 + h2 + h3 + h4) / 2.08;
                let distortion = (wave * (1.2 + throttle * 0.8)).tanh();
                *sample = distortion * (0.45 + throttle * 0.55);
            }
        }
    }

    /// Procedural gunshot discharge synthesizer (Carbine M4A1 sound).
    pub struct GunshotAcoustic {
        time_elapsed: f32,
        duration: f32,
        seed: u32,
    }

    impl GunshotAcoustic {
        pub fn trigger() -> Self {
            Self {
                time_elapsed: 0.0,
                duration: 0.42,
                seed: 1337,
            }
        }

        pub fn is_playing(&self) -> bool {
            self.time_elapsed < self.duration
        }

        pub fn generate_samples(&mut self, sample_rate: u32, buffer: &mut [f32]) {
            let dt = 1.0 / sample_rate as f32;
            for sample in buffer.iter_mut() {
                if self.time_elapsed >= self.duration {
                    *sample = 0.0;
                    continue;
                }

                // White noise generator
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = ((self.seed >> 16) as f32 / 32768.0) - 1.0;

                // Sharp explosive transient envelope + low rumble decay
                let env = (-self.time_elapsed * 24.0).exp();
                let rumble = (self.time_elapsed * 120.0 * TAU).sin() * (-self.time_elapsed * 8.0).exp();

                *sample = (noise * 0.75 + rumble * 0.45) * env;
                self.time_elapsed += dt;
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn engine_phase_stays_wrapped_and_output_finite() {
            let mut engine = VehicleEngineAcoustic::new();
            let mut buffer = [0.0f32; 512];

            engine.generate_samples(800.0, 0.5, 44_100, &mut buffer);
            assert!(buffer.iter().all(|sample| sample.is_finite()));
            assert!((0.0..1.0).contains(&engine.phase));

            // High RPM advances the phase by several cycles per sample.
            for _ in 0..8 {
                engine.generate_samples(12_000.0, 1.0, 44_100, &mut buffer);
                assert!((0.0..1.0).contains(&engine.phase));
                assert!(buffer.iter().all(|sample| sample.is_finite()));
            }
        }

        #[test]
        fn engine_handles_invalid_input() {
            let mut engine = VehicleEngineAcoustic::new();
            let mut buffer = [1.0f32; 64];
            engine.generate_samples(f32::NAN, f32::NAN, 44_100, &mut buffer);
            assert!(buffer.iter().all(|sample| sample.is_finite()));

            let mut silence = [1.0f32; 8];
            engine.generate_samples(800.0, 1.0, 0, &mut silence);
            assert_eq!(silence, [0.0; 8]);
        }
    }
}

// ============================================================================
// 6. rage::ai - Autonomous Pedestrian & Vehicle Pursuit Task Subsystem
// ============================================================================

pub mod ai {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TaskType {
        CombatTarget,
        WanderBoulevard,
        VehiclePursuit,
        FleeDanger,
    }

    pub struct PedestrianAgent {
        pub id: u32,
        pub pos: Vec3,
        pub heading: f32,
        pub velocity: Vec3,
        pub active_task: TaskType,
        pub health: f32,
        pub is_hostile: bool,
    }

    impl PedestrianAgent {
        pub fn new(id: u32, pos: Vec3, task: TaskType) -> Self {
            Self {
                id,
                pos,
                heading: 0.0,
                velocity: Vec3::ZERO,
                active_task: task,
                health: 100.0,
                is_hostile: false,
            }
        }

        /// Advances the agent by one step towards `target_pos`.
        ///
        /// A non-finite `target_pos` or `dt` makes the whole step a no-op: the
        /// guards are on the inputs, so `pos`, `heading` and `velocity` keep
        /// their previous values instead of being poisoned for the rest of the
        /// agent's life (`NaN` propagates through every later step).
        pub fn update(&mut self, target_pos: Vec3, dt: f32) {
            if !finite_vec3(target_pos) || !dt.is_finite() {
                return;
            }
            match self.active_task {
                TaskType::CombatTarget => {
                    // Turn towards target and advance in tactical combat posture
                    let diff = target_pos - self.pos;
                    let dist = diff.length();
                    self.heading = diff.x.atan2(diff.z);

                    if dist > 6.0 {
                        let forward = Vec3::new(self.heading.sin(), 0.0, self.heading.cos());
                        self.velocity = forward * 3.8; // Combat sprint
                    } else {
                        self.velocity = Vec3::ZERO; // In firing range
                    }
                }
                TaskType::WanderBoulevard => {
                    // Stroll along boulevard (+Z direction)
                    self.heading = 0.0;
                    self.velocity = Vec3::new(0.0, 0.0, 1.4);
                }
                TaskType::VehiclePursuit => {
                    let diff = target_pos - self.pos;
                    self.heading = diff.x.atan2(diff.z);
                    let forward = Vec3::new(self.heading.sin(), 0.0, self.heading.cos());
                    self.velocity = forward * 24.0; // High-speed intercept
                }
                TaskType::FleeDanger => {
                    let diff = self.pos - target_pos;
                    self.heading = diff.x.atan2(diff.z);
                    let forward = Vec3::new(self.heading.sin(), 0.0, self.heading.cos());
                    self.velocity = forward * 5.2; // Panicked sprint
                }
            }

            self.pos += self.velocity * dt;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn material() -> ph::PhysMaterial {
        ph::PhysMaterial::new(ph::SurfaceMaterialType::Asphalt)
    }

    fn assert_close(actual: Option<f32>, expected: f32) {
        let actual = actual.expect("expected a hit");
        assert!(
            (actual - expected).abs() < 1e-5,
            "hit distance {actual} != {expected}"
        );
    }

    #[test]
    fn raycast_normalizes_arbitrary_directions() {
        // The sphere test assumes |dir| == 1.
        let sphere = ph::RageBound::new_sphere(Vec3::ZERO, 2.0, material());
        assert_close(
            sphere.raycast(Vec3::new(0.0, 0.0, -5.0), Vec3::new(0.0, 0.0, 10.0), 10.0),
            3.0,
        );

        // The slab test compared per-axis `t` values, so a non-unit direction
        // on one axis used to produce a false miss.
        let bound = ph::RageBound::new_box(Vec3::new(0.0, 0.0, 5.0), Vec3::splat(1.0), material());
        assert_close(
            bound.raycast(Vec3::ZERO, Vec3::new(0.0, 0.0, 10.0), 10.0),
            4.0,
        );
    }

    #[test]
    fn raycast_from_inside_a_sphere_reports_the_exit() {
        let sphere = ph::RageBound::new_sphere(Vec3::ZERO, 2.0, material());
        assert_close(
            sphere.raycast(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 10.0),
            2.0,
        );
    }

    #[test]
    fn raycast_rejects_degenerate_input() {
        let bound = ph::RageBound::new_box(Vec3::ZERO, Vec3::splat(1.0), material());
        assert_eq!(bound.raycast(Vec3::ZERO, Vec3::ZERO, 10.0), None);
        assert_eq!(
            bound.raycast(Vec3::ZERO, Vec3::new(f32::NAN, 0.0, 0.0), 10.0),
            None
        );
        assert_eq!(bound.raycast(Vec3::ZERO, Vec3::FORWARD, f32::NAN), None);
        assert_eq!(
            bound.raycast(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::FORWARD, 10.0),
            None
        );
    }

    #[test]
    #[should_panic(expected = "64-bit")]
    fn native_push_arg_rejects_types_wider_than_a_slot() {
        let mut ctx = scr::NativeCallContext::new();
        ctx.push_arg([0u8; 16]);
    }

    #[test]
    #[should_panic(expected = "64-bit")]
    fn native_get_arg_rejects_types_wider_than_a_slot() {
        let mut ctx = scr::NativeCallContext::new();
        ctx.push_arg(7u64);
        let _ = ctx.get_arg::<u128>(0);
    }

    #[test]
    #[should_panic(expected = "64-bit")]
    fn native_get_return_rejects_types_wider_than_a_slot() {
        let ctx = scr::NativeCallContext::new();
        let _ = ctx.get_return::<u128>();
    }

    /// Every stored world value must be finite: the dispatcher's writes are the
    /// only way script operands become entity state.
    fn assert_world_state_is_finite(world: &scr::RageWorldState) {
        for (id, position) in &world.entity_positions {
            assert!(
                position.x.is_finite() && position.y.is_finite() && position.z.is_finite(),
                "entity {id} has a poisoned position {position:?}"
            );
        }
        for (id, heading) in &world.entity_headings {
            assert!(heading.is_finite(), "entity {id} has a poisoned heading {heading}");
        }
        for (id, velocity) in &world.entity_velocities {
            assert!(
                velocity.x.is_finite() && velocity.y.is_finite() && velocity.z.is_finite(),
                "entity {id} has a poisoned velocity {velocity:?}"
            );
        }
        for (id, health) in &world.entity_healths {
            assert!(health.is_finite(), "entity {id} has a poisoned health {health}");
        }
    }

    /// A script pushes raw 64-bit slots, so any float bit pattern can arrive.
    /// A rejected write is a silent no-op: the entity keeps its previous value,
    /// and no non-finite value ever reaches world state.
    #[test]
    fn non_finite_script_operands_never_reach_world_state() {
        let dispatcher = scr::NativeDispatcher::new();
        let mut world = scr::RageWorldState::new();
        let player = world.player_entity_id;
        let poisoned = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];

        for (slot, bad) in poisoned.into_iter().enumerate() {
            // SET_ENTITY_COORDS: poison one axis at a time.
            let mut args = [0.0f32; 3];
            args[slot] = bad;
            let mut ctx = scr::NativeCallContext::new();
            ctx.push_arg(player);
            ctx.push_arg(args[0]);
            ctx.push_arg(args[1]);
            ctx.push_arg(args[2]);
            assert!(dispatcher.invoke(scr::hashes::SET_ENTITY_COORDS, &mut ctx, &mut world));
            assert_eq!(
                world.entity_positions.get(&player).copied(),
                Some(Vec3::ZERO),
                "a non-finite coordinate on axis {slot} reached entity_positions"
            );

            // SET_ENTITY_HEADING: same rule for the scalar heading.
            let mut ctx = scr::NativeCallContext::new();
            ctx.push_arg(player);
            ctx.push_arg(bad);
            assert!(dispatcher.invoke(scr::hashes::SET_ENTITY_HEADING, &mut ctx, &mut world));
            assert_eq!(
                world.entity_headings.get(&player).copied(),
                Some(0.0),
                "a non-finite heading reached entity_headings"
            );

            // CREATE_VEHICLE: refuse to create, answer the invalid handle 0 and
            // do not consume an entity id.
            let next_id = world.next_entity_id;
            let mut ctx = scr::NativeCallContext::new();
            ctx.push_arg(0x9D2C1F2Au32);
            ctx.push_arg(args[0]);
            ctx.push_arg(args[1]);
            ctx.push_arg(args[2]);
            ctx.push_arg(bad);
            assert!(dispatcher.invoke(scr::hashes::CREATE_VEHICLE, &mut ctx, &mut world));
            assert_eq!(
                ctx.get_return::<u32>(),
                0,
                "CREATE_VEHICLE with a non-finite operand must return the invalid handle 0"
            );
            assert_eq!(
                world.next_entity_id, next_id,
                "a refused CREATE_VEHICLE consumed an entity id"
            );
            assert!(!world.entity_positions.contains_key(&next_id));
            assert!(!world.entity_headings.contains_key(&next_id));
            assert!(!world.entity_velocities.contains_key(&next_id));
            assert!(!world.entity_healths.contains_key(&next_id));
        }

        assert_world_state_is_finite(&world);
        // The guard must not behave like a blanket refusal.
        assert_eq!(world.entity_positions.len(), 1);
        assert_eq!(world.entity_headings.len(), 1);
    }

    /// The guard rejects only non-finite operands: finite writes still land.
    #[test]
    fn finite_script_operands_reach_world_state() {
        let dispatcher = scr::NativeDispatcher::new();
        let mut world = scr::RageWorldState::new();
        let player = world.player_entity_id;

        let mut ctx = scr::NativeCallContext::new();
        ctx.push_arg(player);
        ctx.push_arg(1.5f32);
        ctx.push_arg(-2.25f32);
        ctx.push_arg(3.75f32);
        assert!(dispatcher.invoke(scr::hashes::SET_ENTITY_COORDS, &mut ctx, &mut world));
        assert_eq!(
            world.entity_positions.get(&player).copied(),
            Some(Vec3::new(1.5, -2.25, 3.75))
        );

        let mut ctx = scr::NativeCallContext::new();
        ctx.push_arg(player);
        ctx.push_arg(1.25f32);
        assert!(dispatcher.invoke(scr::hashes::SET_ENTITY_HEADING, &mut ctx, &mut world));
        assert_eq!(world.entity_headings.get(&player).copied(), Some(1.25));

        let mut ctx = scr::NativeCallContext::new();
        ctx.push_arg(0x9D2C1F2Au32);
        ctx.push_arg(10.0f32);
        ctx.push_arg(20.0f32);
        ctx.push_arg(30.0f32);
        ctx.push_arg(0.5f32);
        assert!(dispatcher.invoke(scr::hashes::CREATE_VEHICLE, &mut ctx, &mut world));
        let vehicle = ctx.get_return::<u32>();
        assert_eq!(vehicle, 100, "the first created entity keeps id 100");
        assert_eq!(
            world.entity_positions.get(&vehicle).copied(),
            Some(Vec3::new(10.0, 20.0, 30.0))
        );
        assert_eq!(world.entity_headings.get(&vehicle).copied(), Some(0.5));
        assert_eq!(world.entity_velocities.get(&vehicle).copied(), Some(Vec3::ZERO));
        assert_eq!(world.entity_healths.get(&vehicle).copied(), Some(1000.0));
        assert_world_state_is_finite(&world);
    }

    /// A negative health has no meaning in this dispatcher, so the write is
    /// refused and the previous health survives; there is no defined maximum, so
    /// a large positive value lands as given.
    #[test]
    fn negative_health_is_refused_and_large_positive_health_lands() {
        let dispatcher = scr::NativeDispatcher::new();
        let mut world = scr::RageWorldState::new();
        let player = world.player_entity_id;
        assert_eq!(world.entity_healths.get(&player).copied(), Some(200.0));

        for bad in [-1i32, i32::MIN, -1000] {
            let mut ctx = scr::NativeCallContext::new();
            ctx.push_arg(player);
            ctx.push_arg(bad);
            assert!(dispatcher.invoke(scr::hashes::SET_ENTITY_HEALTH, &mut ctx, &mut world));
            assert_eq!(
                world.entity_healths.get(&player).copied(),
                Some(200.0),
                "health {bad} reached entity_healths"
            );
        }

        for good in [0i32, 150, i32::MAX] {
            let mut ctx = scr::NativeCallContext::new();
            ctx.push_arg(player);
            ctx.push_arg(good);
            assert!(dispatcher.invoke(scr::hashes::SET_ENTITY_HEALTH, &mut ctx, &mut world));
            assert_eq!(
                world.entity_healths.get(&player).copied(),
                Some(good as f32),
                "health {good} must land unchanged"
            );
        }
        assert_world_state_is_finite(&world);
    }

    /// A non-finite target or `dt` must cost the pedestrian one step and nothing
    /// more: its state stays finite and unchanged, and the next clean step still
    /// moves it. Sanitising after the fact would not be enough — a `NaN` written
    /// into `pos` poisons every later step.
    #[test]
    fn pedestrian_ignores_non_finite_inputs_without_poisoning_its_state() {
        let mut agent = ai::PedestrianAgent::new(7, Vec3::new(1.0, 2.0, 3.0), ai::TaskType::CombatTarget);
        let clean_target = Vec3::new(9.0, 2.0, 3.0);
        agent.update(clean_target, 0.1);
        let pos = agent.pos;
        let heading = agent.heading;
        let velocity = agent.velocity;
        assert!(pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite());
        assert!(heading.is_finite() && velocity.x.is_finite() && velocity.z.is_finite());

        let poisoned_targets = [
            (Vec3::new(f32::NAN, 0.0, 0.0), 0.1f32),
            (Vec3::new(0.0, f32::INFINITY, 0.0), 0.1),
            (Vec3::new(0.0, 0.0, f32::NEG_INFINITY), 0.1),
            (Vec3::new(9.0, 2.0, 3.0), f32::NAN),
            (Vec3::new(9.0, 2.0, 3.0), f32::INFINITY),
        ];
        for (target, dt) in poisoned_targets {
            agent.update(target, dt);
            assert_eq!(agent.pos, pos, "target {target:?} dt {dt} moved the agent");
            assert_eq!(agent.heading, heading, "target {target:?} dt {dt} changed the heading");
            assert_eq!(agent.velocity, velocity, "target {target:?} dt {dt} changed the velocity");
        }

        // The agent is still functional afterwards.
        agent.update(clean_target, 0.5);
        assert_ne!(agent.pos, pos, "a clean step after a poisoned one must still move");
        assert!(agent.pos.x.is_finite() && agent.pos.y.is_finite() && agent.pos.z.is_finite());
        assert!(agent.heading.is_finite());
    }

    /// A bound built from a non-finite centre, extent or radius must report a
    /// miss for every ray, the same fail-closed rule `raycast` applies to a
    /// non-finite origin.
    #[test]
    fn non_finite_bounds_report_no_hit() {
        let nan = f32::NAN;
        let bounds = [
            ph::RageBound::new_box(Vec3::ZERO, Vec3::new(nan, 1.0, 1.0), material()),
            ph::RageBound::new_box(Vec3::ZERO, Vec3::new(1.0, f32::INFINITY, 1.0), material()),
            ph::RageBound::new_box(Vec3::ZERO, Vec3::new(1.0, 1.0, f32::NEG_INFINITY), material()),
            ph::RageBound::new_box(Vec3::new(nan, 0.0, 0.0), Vec3::splat(1.0), material()),
            ph::RageBound::new_sphere(Vec3::ZERO, nan, material()),
        ];
        let rays = [
            (Vec3::new(0.0, 0.0, -10.0), Vec3::new(0.0, 0.0, 1.0)),
            (Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0)),
            (Vec3::new(10.0, 0.0, 0.0), Vec3::new(-1.0, 0.0, 0.0)),
            // Passes a unit box at the origin 100 units away on x: an unguarded
            // slab test that drops the poisoned axis calls this a hit.
            (Vec3::new(100.0, 0.0, -10.0), Vec3::new(0.0, 0.0, 1.0)),
        ];
        for (i, bound) in bounds.iter().enumerate() {
            for (origin, dir) in rays {                assert_eq!(
                    bound.raycast(origin, dir, 100.0),
                    None,
                    "bound {i} built from a non-finite input reported a hit"
                );
            }
        }
    }
}
