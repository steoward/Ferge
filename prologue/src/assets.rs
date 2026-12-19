//! Asset library: GTA-derived meshes when available, procedural fallbacks always.
//!
//! Clean-room policy: nothing here is shipped. The game reads user-owned local
//! files at runtime when they exist and silently falls back to engine-authored
//! geometry when they do not, so CI and machines without GTA V behave identically
//! from the mission's point of view.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Condvar, Mutex, MutexGuard, OnceLock};

use ow_asset::async_streamer::{AsyncStreamer, ReadPriority, ReadRequest};
use ow_asset::gta::GtaVehicleModel;
use ow_asset::ped_assembler::PedTextureMap;
use ow_asset::rage::{RageDrawableDictionary, RageImage, RageTextureDictionary};
use ow_asset::{load_glb, TargetPath, TextureRgba};
use ow_animation::{
    AnimationClip, BoneMapping, Interpolation as AnimInterpolation, Keyframe as AnimKeyframe,
    MorphTrack, Pose, VisemeMap, VisemeTrack, WrapMode,
};
use ow_gameplay::handling::HandlingConfig;
use ow_gameplay::handling_data::HandlingData;
use ow_math::{Mat4, Quat, Vec2, Vec3, Vec4};
use ow_platform::gl;
use ow_render::mesh::Vertex;

use crate::geom::{self, MeshBuf};
use crate::level::{self, TextureSlot};
use crate::skinned::{self, SkinnedModel};

// ---------------------------------------------------------------------------
// Model asset
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct ModelAsset {
    pub name: String,
    pub mesh: MeshBuf,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    /// `Some(path)` when the geometry came from a real local asset file.
    pub source: Option<String>,
    /// True when this is engine-authored fallback geometry.
    pub procedural: bool,
}

impl ModelAsset {
    pub fn triangle_count(&self) -> usize {
        self.mesh.tri_count()
    }

    pub fn height(&self) -> f32 {
        (self.bounds_max.y - self.bounds_min.y).abs()
    }

    /// Reads the source geometry, applying a rotation, uniform scale and tint.
    pub fn append(&self, dst: &mut MeshBuf, pos: Vec3, yaw: f32, scale: f32, tint: Vec4) {
        let mat = Mat4::IDENTITY
            .translate(pos)
            .rotate(Quat::from_axis_angle(Vec3::UP, yaw))
            .scale(Vec3::new(scale, scale, scale));
        dst.append_transformed(&self.mesh, &mat, tint);
    }

    pub fn append_raw(&self, dst: &mut MeshBuf, mat: &Mat4, tint: Vec4) {
        dst.append_transformed(&self.mesh, mat, tint);
    }
}

// ---------------------------------------------------------------------------
// Texture asset
// ---------------------------------------------------------------------------

pub struct TextureAsset {
    pub name: String,
    pub texture: TextureRgba,
    pub gl_id: u32,
    pub source: Option<String>,
}

/// Material maps of one ped component: diffuse, normal, specular, detail and
/// wrinkle.
pub struct GtaMaterial {
    pub diffuse: Option<TextureAsset>,
    pub normal: Option<TextureAsset>,
    pub specular: Option<TextureAsset>,
    pub detail: Option<TextureAsset>,
    pub wrinkle: Option<TextureAsset>,
    /// UV multiplier applied to the detail map by the deferred shader.
    ///
    /// No RAGE drawable carries a numeric value for it today, so ped
    /// materials keep the neutral default; the consumer sanitises whatever a
    /// future source supplies.
    pub detail_scale: Vec2,
    /// Wrinkle blend weight in `0..=1` for the deferred shader.
    ///
    /// Same as [`Self::detail_scale`]: not authored from RAGE data yet, so it
    /// stays at the neutral default.
    pub wrinkle_strength: f32,
}

impl Default for GtaMaterial {
    fn default() -> Self {
        Self {
            diffuse: None,
            normal: None,
            specular: None,
            detail: None,
            wrinkle: None,
            // Neutral values matching `GpuMaterial::default`.
            detail_scale: Vec2::ONE,
            wrinkle_strength: 1.0,
        }
    }
}

impl GtaMaterial {
    /// Mutable map for `slot`.
    fn map_mut(&mut self, slot: PedTextureMap) -> &mut Option<TextureAsset> {
        match slot {
            PedTextureMap::Diffuse => &mut self.diffuse,
            PedTextureMap::Normal => &mut self.normal,
            PedTextureMap::Specular => &mut self.specular,
            PedTextureMap::Detail => &mut self.detail,
            PedTextureMap::Wrinkle => &mut self.wrinkle,
        }
    }

    /// Stores `asset` in `slot`.
    ///
    /// An existing diffuse map is kept (the sibling `<prefix>_diff*.ytd` is
    /// the primary source), and GTA's specular map is converted to the engine
    /// surface convention (`r` = roughness, `g` = metallic, `b` = specular
    /// mask) on the way in.
    pub fn set_map(&mut self, slot: PedTextureMap, mut asset: TextureAsset) {
        match slot {
            PedTextureMap::Diffuse => {
                if self.diffuse.is_none() {
                    self.diffuse = Some(asset);
                }
            }
            PedTextureMap::Normal => self.normal = Some(asset),
            PedTextureMap::Specular => {
                let (pixels, _trailing) = asset.texture.data.as_chunks_mut::<4>();
                for pixel in pixels {
                    let (r, g, b) = (pixel[0], pixel[1], pixel[2]);
                    pixel[0] = 255 - g;
                    pixel[1] = b;
                    pixel[2] = r;
                    pixel[3] = 255;
                }
                self.specular = Some(asset);
            }
            PedTextureMap::Detail => self.detail = Some(asset),
            PedTextureMap::Wrinkle => self.wrinkle = Some(asset),
        }
    }

    /// Ensures a diffuse map exists, inserting the 1x1 white placeholder that
    /// stands in for both a missing `<prefix>_diff*.ytd` and a drawable with no
    /// embedded diffuse.
    ///
    /// Applied after every real map is stored so the placeholder can never
    /// shadow a decoded texture.
    fn ensure_diffuse_fallback(&mut self, prefix: &str) {
        if self.diffuse.is_none() {
            self.diffuse = Some(TextureAsset {
                name: format!("{prefix}_fallback"),
                texture: TextureRgba {
                    width: 1,
                    height: 1,
                    data: vec![255, 255, 255, 255],
                },
                gl_id: 0,
                source: None,
            });
        }
    }

    /// GL texture id bound to `slot` (`0` when absent).
    pub fn gl_texture(&self, slot: PedTextureMap) -> u32 {
        match slot {
            PedTextureMap::Diffuse => &self.diffuse,
            PedTextureMap::Normal => &self.normal,
            PedTextureMap::Specular => &self.specular,
            PedTextureMap::Detail => &self.detail,
            PedTextureMap::Wrinkle => &self.wrinkle,
        }
        .as_ref()
        .map(|texture| texture.gl_id)
        .unwrap_or(0)
    }

    fn upload(&mut self) {
        for slot in PedTextureMap::ALL {
            if let Some(texture) = self.map_mut(slot) {
                let uploaded = upload_texture_gl(&texture.texture, true);
                if let Some(stale) = store_uploaded_texture(&mut texture.gl_id, uploaded) {
                    unsafe { gl::glDeleteTextures(1, &stale) };
                }
            }
        }
    }

    fn gl_textures(&self) -> crate::render::MaterialTextures {
        crate::render::MaterialTextures {
            diffuse: self.gl_texture(PedTextureMap::Diffuse),
            normal: self.gl_texture(PedTextureMap::Normal),
            specular: self.gl_texture(PedTextureMap::Specular),
            detail: self.gl_texture(PedTextureMap::Detail),
            wrinkle: self.gl_texture(PedTextureMap::Wrinkle),
            detail_scale: self.detail_scale,
            wrinkle_strength: self.wrinkle_strength,
        }
    }
}

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

/// Where the game looks for assets, in priority order.
pub struct AssetRoots {
    /// Prologue asset root (`prologue/assets` unless overridden).
    pub base: PathBuf,
    /// Engine-authored procedural textures/models are generated here.
    pub generated: PathBuf,
    /// Blender output: `level.json`, `level_*.glb`.
    pub authored: PathBuf,
    /// User-owned local files (gitignored).
    pub local: PathBuf,
    /// The repository's converted GTA-derived asset pool (`game/assets`).
    pub legacy: PathBuf,
}

impl AssetRoots {
    pub fn resolve(explicit: Option<&Path>) -> Self {
        // Without an explicit root, accept being launched from the repository
        // root (`prologue/assets`), from the crate directory (`assets`) or from
        // a test binary one level deeper. The first existing candidate wins so
        // `cargo run -p ferge-prologue` and `cargo test` agree.
        let base = match explicit {
            Some(p) => p.to_path_buf(),
            None => [
                PathBuf::from("prologue/assets"),
                PathBuf::from("assets"),
                PathBuf::from("../prologue/assets"),
                PathBuf::from("../../prologue/assets"),
            ]
            .iter()
            .find(|p| p.is_dir())
            .cloned()
            .unwrap_or_else(|| PathBuf::from("prologue/assets")),
        };

        // Legacy pool: converted GTA-derived models and PNG textures that the
        // prologue reuses read-only, never copied.
        let legacy_candidates = [
            PathBuf::from("game/assets"),
            PathBuf::from("../game/assets"),
            PathBuf::from("../../game/assets"),
        ];
        let legacy = legacy_candidates
            .iter()
            .find(|p| p.exists())
            .cloned()
            .unwrap_or_else(|| PathBuf::from("game/assets"));

        Self {
            generated: base.join("generated"),
            authored: base.join("generated"),
            local: base.join("local"),
            legacy,
            base,
        }
    }

    pub fn models_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.authored.clone(),
            self.local.join("models"),
            self.legacy.join("models"),
        ]
    }

    pub fn textures_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.authored.clone(),
            self.local.join("textures"),
            self.legacy.join("textures"),
        ]
    }
}

// ---------------------------------------------------------------------------
// Ped animation bank
// ---------------------------------------------------------------------------

/// Every animation state the Prologue resolves clips for.
///
/// The first five are the states the layered ped machine
/// ([`crate::skinned::PedAnimator`]) owns; the rest are bank states around it:
/// reload, hit reaction, death, cover and vehicle transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PedClipState {
    Idle,
    Walk,
    Run,
    Sprint,
    Aim,
    Fire,
    Reload,
    Hit,
    Death,
    Cover,
    VehicleEnter,
    VehicleExit,
}

impl PedClipState {
    /// Every state, in declaration order.
    pub const ALL: [Self; 12] = [
        Self::Idle,
        Self::Walk,
        Self::Run,
        Self::Sprint,
        Self::Aim,
        Self::Fire,
        Self::Reload,
        Self::Hit,
        Self::Death,
        Self::Cover,
        Self::VehicleEnter,
        Self::VehicleExit,
    ];

    /// States the layered ped machine drives.
    pub const MACHINE: [Self; 5] = [Self::Idle, Self::Walk, Self::Run, Self::Aim, Self::Fire];

    /// Stable name, matching `PedAnimator`'s state names for machine states.
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Walk => "walk",
            Self::Run => "run",
            Self::Sprint => "sprint",
            Self::Aim => "aim",
            Self::Fire => "fire",
            Self::Reload => "reload",
            Self::Hit => "hit",
            Self::Death => "death",
            Self::Cover => "cover",
            Self::VehicleEnter => "vehicle_enter",
            Self::VehicleExit => "vehicle_exit",
        }
    }

    /// True when the layered ped machine owns this state.
    pub fn is_machine_state(self) -> bool {
        Self::MACHINE.contains(&self)
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// The ped roles the Prologue resolves animation for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PedRole {
    /// The shipped player ped (the layered machine's owner).
    Player,
    /// Police foot units.
    Cop,
}

impl PedRole {
    pub const ALL: [Self; 2] = [Self::Player, Self::Cop];

    pub fn name(self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Cop => "cop",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// How a bank slot's clip came to exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipOrigin {
    /// Loaded from its own animation GLB.
    Authored,
    /// Procedurally derived from another clip in the pool.
    Synthesised {
        /// Clip the synthesis sampled.
        source: String,
        /// What the synthesis did.
        method: &'static str,
    },
}

impl ClipOrigin {
    /// True when the clip was loaded from its own file.
    pub fn is_authored(&self) -> bool {
        matches!(self, Self::Authored)
    }
}

/// One resolved `(role, state)` slot of the animation bank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipSlot {
    /// Clip name, as looked up in the bank.
    pub clip: String,
    /// Where that clip came from.
    pub origin: ClipOrigin,
    /// Preferred names the pool lacked before `clip` resolved, in chain order.
    /// Empty when the state's first preference resolved.
    pub skipped: Vec<&'static str>,
}

impl ClipSlot {
    /// True when the state's first preference resolved, i.e. this slot is not
    /// a fallback.
    pub fn is_preferred(&self) -> bool {
        self.skipped.is_empty()
    }
}

/// Role-resolved animation bank over the clips the Prologue loaded.
///
/// Resolution walks a documented preference chain per `(role, state)` and
/// records every name it skipped, so a fallback is visible instead of silent
/// ([`ClipSlot::skipped`]). The chains are:
///
/// | state | player | cop |
/// |-------|--------|-----|
/// | idle | `michael_idle` -> walk -> aim | `trooper_stance` -> idle -> walk |
/// | walk | `michael_walk` -> run -> idle | same |
/// | run, sprint | `michael_sprint` -> walk | same |
/// | aim | `trooper_stance` -> fire -> walk | same |
/// | fire | `trevor_combat` -> aim -> walk | same |
/// | reload | fire -> aim -> walk | aim -> fire -> walk |
/// | hit, death | `guard_react` -> aim -> walk | same |
/// | cover | aim -> fire -> walk | same |
/// | vehicle enter/exit | walk -> run -> idle | same |
///
/// The machine states use the same canonical names for both roles because
/// there is one shared humanoid bank; a role only reorders the sources a state
/// prefers (a cop stands and reloads from its stance, the player from idle and
/// the fire pose). The layered machine itself always resolves the canonical
/// `PED_CLIP_*` names, which [`complete_ped_bank`] guarantees exist. A `death`
/// slot is a reaction clip: the consumer plays it once, the bank only names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PedClipBank {
    role: PedRole,
    slots: [Option<ClipSlot>; PedClipState::ALL.len()],
}

impl PedClipBank {
    /// An unresolved bank for `role`.
    pub fn empty(role: PedRole) -> Self {
        Self {
            role,
            slots: std::array::from_fn(|_| None),
        }
    }

    pub fn role(&self) -> PedRole {
        self.role
    }

    /// Resolves every state against `available` clip names.
    ///
    /// `origins` labels clips that were synthesised instead of loaded; a clip
    /// absent from the map is [`ClipOrigin::Authored`]. A non-empty pool never
    /// leaves a state empty: the last resort is the first available clip,
    /// exactly like the machine's own `clips[0]` fallback, with the whole
    /// chain recorded as skipped.
    pub fn resolve<'a>(
        role: PedRole,
        available: impl IntoIterator<Item = &'a str>,
        origins: &HashMap<String, ClipOrigin>,
    ) -> Self {
        let names: Vec<&str> = available.into_iter().collect();
        let mut slots: [Option<ClipSlot>; PedClipState::ALL.len()] =
            std::array::from_fn(|_| None);
        for state in PedClipState::ALL {
            let mut skipped = Vec::new();
            let mut chosen = None;
            for preferred in clip_chain(role, state).iter().copied() {
                match names.iter().copied().find(|name| *name == preferred) {
                    Some(name) => {
                        chosen = Some(name);
                        break;
                    }
                    None => skipped.push(preferred),
                }
            }
            let chosen = chosen.or_else(|| names.first().copied());
            slots[state.index()] = chosen.map(|clip| ClipSlot {
                clip: clip.to_string(),
                origin: origins.get(clip).cloned().unwrap_or(ClipOrigin::Authored),
                skipped,
            });
        }
        Self { role, slots }
    }

    /// The slot of `state`, or `None` when the pool was empty.
    pub fn slot(&self, state: PedClipState) -> Option<&ClipSlot> {
        self.slots[state.index()].as_ref()
    }

    /// True when every state resolved to some clip.
    pub fn is_complete(&self) -> bool {
        self.slots.iter().all(Option::is_some)
    }

    /// States that resolved to nothing (empty pool only).
    pub fn missing(&self) -> Vec<PedClipState> {
        PedClipState::ALL
            .into_iter()
            .filter(|state| self.slots[state.index()].is_none())
            .collect()
    }

    /// States that resolved through a fallback instead of their first
    /// preference.
    pub fn fallback_states(&self) -> Vec<PedClipState> {
        PedClipState::ALL
            .into_iter()
            .filter(|state| {
                self.slots[state.index()]
                    .as_ref()
                    .is_some_and(|slot| !slot.is_preferred())
            })
            .collect()
    }
}

/// Preference chain for one `(role, state)`; the first entry is the
/// non-fallback target.
fn clip_chain(role: PedRole, state: PedClipState) -> &'static [&'static str] {
    use PedClipState::*;
    const IDLE: &str = skinned::PED_CLIP_IDLE;
    const WALK: &str = skinned::PED_CLIP_WALK;
    const RUN: &str = skinned::PED_CLIP_RUN;
    const AIM: &str = skinned::PED_CLIP_AIM;
    const FIRE: &str = skinned::PED_CLIP_FIRE;
    match (role, state) {
        (PedRole::Cop, Idle) => &[AIM, IDLE, WALK],
        (_, Idle) => &[IDLE, WALK, AIM],
        (_, Walk) => &[WALK, RUN, IDLE],
        (_, Run | Sprint) => &[RUN, WALK],
        (_, Aim) => &[AIM, FIRE, WALK],
        (_, Fire) => &[FIRE, AIM, WALK],
        (PedRole::Cop, Reload) => &[AIM, FIRE, WALK],
        (PedRole::Player, Reload) => &[FIRE, AIM, WALK],
        (_, Hit | Death) => &["guard_react", AIM, WALK],
        (_, Cover) => &[AIM, FIRE, WALK],
        (_, VehicleEnter | VehicleExit) => &[WALK, RUN, IDLE],
    }
}

/// Samples averaged into a synthesised stance.
const STANCE_SAMPLES: usize = 16;

/// Constant stance clip holding `source`'s loop average.
///
/// Samples [`STANCE_SAMPLES`] evenly spaced phases and blends them with
/// [`Pose::blend`] (slerp keeps rotations in one hemisphere), then bakes the
/// result with [`crate::skinned::pose_as_clip`] so sampling any time returns
/// the stance. Morph weights are averaged too and carried as constant tracks.
fn loop_average_clip(source: &AnimationClip, name: &str, bone_count: usize) -> AnimationClip {
    let average = loop_average_pose(source, bone_count);
    let mut clip = crate::skinned::pose_as_clip(name, &average);
    for (target, weight) in average.morphs.iter() {
        clip.add_morph_channel(MorphTrack::constant(target, weight));
    }
    clip.wrap_mode = WrapMode::Loop;
    clip
}

/// Incremental average of `source` over one loop.
fn loop_average_pose(source: &AnimationClip, bone_count: usize) -> Pose {
    let mut pose = Pose::identity(bone_count);
    if bone_count == 0 {
        return pose;
    }
    let duration = if source.duration.is_finite() && source.duration > 0.0 {
        source.duration
    } else {
        0.0
    };
    for index in 0..STANCE_SAMPLES {
        let time = duration * index as f32 / STANCE_SAMPLES as f32;
        let sample = Pose::from_clip(&source.sample(time, bone_count));
        pose = if index == 0 {
            sample
        } else {
            pose.blend(&sample, 1.0 / (index as f32 + 1.0))
        };
    }
    pose
}

/// `source` renamed and re-timed, keeping its bone and morph channels.
fn derived_clip(source: &AnimationClip, name: &str, speed: f32, wrap: WrapMode) -> AnimationClip {
    let mut clip = source.clone();
    clip.name = name.to_string();
    clip.speed = if source.speed.is_finite() { source.speed } else { 1.0 }
        * if speed.is_finite() && speed > 0.0 { speed } else { 1.0 };
    clip.wrap_mode = wrap;
    clip
}

/// Ensures the layered ped machine's five named clips exist in `clips`,
/// synthesising the missing ones from the closest state already present.
///
/// Idle is filled first with [`loop_average_clip`] (a held stance, not a
/// marching walk cycle), then walk/run/aim/fire are re-timed or reused from
/// their nearest state. Returns the `(name, origin)` pairs installed so callers
/// can keep authored and synthesised clips apart. An empty pool installs
/// nothing: there is nothing to derive from.
pub fn complete_ped_bank(
    clips: &mut HashMap<String, AnimationClip>,
    bone_count: usize,
) -> Vec<(String, ClipOrigin)> {
    let mut installed = Vec::new();

    if !clips.contains_key(skinned::PED_CLIP_IDLE) {
        if let Some(source) = [
            skinned::PED_CLIP_WALK,
            skinned::PED_CLIP_RUN,
            skinned::PED_CLIP_AIM,
            skinned::PED_CLIP_FIRE,
        ]
        .into_iter()
        .find(|name| clips.contains_key(*name))
        .map(str::to_string)
        {
            let idle = loop_average_clip(&clips[&source], skinned::PED_CLIP_IDLE, bone_count);
            clips.insert(skinned::PED_CLIP_IDLE.to_string(), idle);
            installed.push((
                skinned::PED_CLIP_IDLE.to_string(),
                ClipOrigin::Synthesised {
                    source,
                    method: "held the loop-average stance",
                },
            ));
        }
    }

    let steps: [(&str, &[&str], f32, &str); 4] = [
        (
            skinned::PED_CLIP_WALK,
            &[skinned::PED_CLIP_IDLE, skinned::PED_CLIP_RUN],
            0.75,
            "re-timed the locomotion cycle",
        ),
        (
            skinned::PED_CLIP_RUN,
            &[skinned::PED_CLIP_WALK, skinned::PED_CLIP_IDLE],
            1.6,
            "sped up the locomotion cycle",
        ),
        (
            skinned::PED_CLIP_AIM,
            &[skinned::PED_CLIP_FIRE, skinned::PED_CLIP_WALK],
            1.0,
            "reused the upper-body stance",
        ),
        (
            skinned::PED_CLIP_FIRE,
            &[skinned::PED_CLIP_AIM, skinned::PED_CLIP_WALK],
            1.0,
            "reused the upper-body stance",
        ),
    ];
    for (name, sources, speed, method) in steps {
        if clips.contains_key(name) {
            continue;
        }
        let Some(source) = sources
            .iter()
            .find(|candidate| clips.contains_key(**candidate))
            .map(|candidate| candidate.to_string())
        else {
            continue;
        };
        let wrap = clips[&source].wrap_mode;
        let derived = derived_clip(&clips[&source], name, speed, wrap);
        clips.insert(name.to_string(), derived);
        installed.push((
            name.to_string(),
            ClipOrigin::Synthesised { source, method },
        ));
    }
    installed
}

/// Morph and viseme tracks recovered from one GLB animation.
struct GlbMorphs {
    morphs: Vec<MorphTrack>,
    visemes: Option<VisemeTrack>,
}

/// Conventional viseme keys the animation crate documents.
const PHONEME_KEYS: [&str; 5] = ["AA", "E", "IH", "OH", "U"];

/// The conventional phoneme key a morph track name carries, if any.
///
/// A track is named after the mesh's authored morph-target name when the
/// document supplied one, otherwise `<node>_morph<index>`; a phoneme is
/// recognised as a whole token (`FACE_AA_morph0` and `FACIAL_Viseme_AA` both
/// yield `AA`), never as a substring.
fn phoneme_key(target: &str) -> Option<&'static str> {
    target
        .split(['_', '.', ':', '/'])
        .find_map(|token| {
            let token = token.to_ascii_uppercase();
            PHONEME_KEYS.into_iter().find(|key| *key == token.as_str())
        })
}

/// Extracts morph-target weight channels from a GLB animation.
///
/// Only `weights` channels are read; bone channels belong to
/// [`SkinnedModel::add_clip_from_glb`]. A track takes the mesh's authored
/// morph-target name (`extras.targetNames`, retained by the asset parser) when
/// one is available, and falls back to `<node>_morph<index>` for an absent,
/// short or ambiguous list. Cubic keys are read at their value offset
/// (in-tangent, value, out-tangent). Non-finite times or weights are dropped,
/// a channel whose output is not a whole multiple of its key count is
/// ignored, and a document that does not parse yields `None`: hostile GLB
/// input stays total. Phoneme-named tracks are also grouped into a viseme
/// track: a named target binds its phoneme to the real facial target, while an
/// ordinal fallback keeps an identity entry (a caller with a facial-target
/// table re-maps it).
fn morph_tracks_from_glb(bytes: &[u8]) -> Option<GlbMorphs> {
    let loaded = load_glb(bytes).ok()?;
    let animation = loaded.document.animations.first()?;
    let mut morphs = Vec::new();
    let mut phoneme_tracks = Vec::new();
    let mut phoneme_targets = Vec::new();

    for channel in &animation.channels {
        if channel.target_path != TargetPath::Weights {
            continue;
        }
        let Some(node) = channel.target_node else {
            continue;
        };
        let Some(sampler) = animation.samplers.get(channel.sampler) else {
            continue;
        };
        let Some(times) = loaded.accessor_f32(sampler.input) else {
            continue;
        };
        let Some(values) = loaded.accessor_f32(sampler.output) else {
            continue;
        };
        let cubic = matches!(
            sampler.interpolation,
            ow_asset::model::Interpolation::CubicSpline
        );
        // Cubic keys carry (in-tangent, value, out-tangent) per target.
        let per_key = if cubic { 3 } else { 1 };
        let Some(denominator) = times.len().checked_mul(per_key) else {
            continue;
        };
        if denominator == 0 || !values.len().is_multiple_of(denominator) {
            continue;
        }
        let stride = values.len() / denominator;
        if stride == 0 {
            continue;
        }
        let interpolation = match sampler.interpolation {
            ow_asset::model::Interpolation::Step => AnimInterpolation::Step,
            ow_asset::model::Interpolation::CubicSpline => AnimInterpolation::Cubic,
            _ => AnimInterpolation::Linear,
        };
        let node_name = loaded
            .document
            .nodes
            .get(node)
            .and_then(|node| node.name.clone())
            .unwrap_or_else(|| format!("node{node}"));
        // Morph-target names live on the mesh the animated node references;
        // a node without a mesh keeps the ordinal fallback.
        let mesh = loaded.document.nodes.get(node).and_then(|node| node.mesh);

        for target in 0..stride {
            let mut keys = Vec::with_capacity(times.len());
            for (key, time) in times.iter().enumerate() {
                let slot = if cubic {
                    (key * 3 + 1) * stride + target
                } else {
                    key * stride + target
                };
                let Some(value) = values.get(slot) else {
                    continue;
                };
                if !time.is_finite() || !value.is_finite() {
                    continue;
                }
                keys.push(AnimKeyframe::new(*time, *value));
            }
            if keys.is_empty() {
                continue;
            }
            let authored = mesh.and_then(|mesh| loaded.morph_target_name(mesh, target));
            let track = MorphTrack::new(
                authored
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{node_name}_morph{target}")),
                interpolation,
            )
            .with_keys(keys);
            if let Some(phoneme) = phoneme_key(&track.target) {
                let mut phoneme_track = track.clone();
                phoneme_track.target = phoneme.to_string();
                phoneme_tracks.push(phoneme_track);
                // A named target binds its phoneme to the real facial target;
                // the ordinal fallback has no facial-target name to bind, so
                // it keeps the identity entry a caller can re-map.
                let mapped = if authored.is_some() {
                    track.target.clone()
                } else {
                    phoneme.to_string()
                };
                phoneme_targets.push((phoneme.to_string(), mapped));
            }
            morphs.push(track);
        }
    }

    let visemes = if phoneme_tracks.is_empty() {
        None
    } else {
        let map = VisemeMap::from_pairs(phoneme_targets);
        Some(VisemeTrack::new(map).with_phonemes(phoneme_tracks))
    };
    Some(GlbMorphs { morphs, visemes })
}

pub struct AssetLibrary {
    pub roots: AssetRoots,
    models: HashMap<String, ModelAsset>,
    textures: HashMap<String, TextureAsset>,
    skinned_character: Option<SkinnedModel>,
    /// Real GTA ped mesh bound to the recovered GTA skeleton.
    gta_character: Option<SkinnedModel>,
    /// Diffuse, normal and specular maps of the ped components, in
    /// material-slot order.
    gta_materials: Vec<GtaMaterial>,
    /// Mixamo -> GTA bone mapping for retargeting.
    gta_mapping: Option<BoneMapping>,
    /// Reused per-actor material list for retargeting (no per-frame alloc).
    material_scratch: Vec<crate::render::MaterialTextures>,
    /// Number of ped component files that contributed to the GTA body.
    pub gta_components: usize,
    /// Parsed `handling.dat` table, when a local copy exists.
    handling: Option<HandlingData>,
    /// Role-resolved animation bank over the loaded clips.
    ped_banks: [PedClipBank; 2],
    /// Honest origin labels for loaded and synthesised clips.
    clip_origins: HashMap<String, ClipOrigin>,
    /// Viseme tracks recovered from GLB animation weights, per clip.
    visemes: HashMap<String, VisemeTrack>,
    /// Counts for the startup report.
    pub real_models: usize,
    pub procedural_models: usize,
    pub real_textures: usize,
    pub procedural_textures: usize,
    pub skinned_clips: usize,
}

impl AssetLibrary {
    pub fn load(roots: AssetRoots) -> Self {
        let mut lib = Self {
            roots,
            models: HashMap::new(),
            textures: HashMap::new(),
            skinned_character: None,
            gta_character: None,
            gta_materials: Vec::new(),
            gta_mapping: None,
            material_scratch: Vec::new(),
            gta_components: 0,
            handling: None,
            ped_banks: [PedClipBank::empty(PedRole::Player), PedClipBank::empty(PedRole::Cop)],
            clip_origins: HashMap::new(),
            visemes: HashMap::new(),
            real_models: 0,
            procedural_models: 0,
            real_textures: 0,
            procedural_textures: 0,
            skinned_clips: 0,
        };

        lib.load_models();
        lib.load_handling();
        lib.load_skinned();
        lib.load_gta_character();
        lib.load_textures();
        lib
    }

    // -- models -----------------------------------------------------------

    fn load_models(&mut self) {
        // name -> (file stem candidates, procedural fallback)
        let roster: Vec<(&str, &[&str])> = vec![
            ("michael", &["michael", "player_zero"]),
            ("trevor", &["trevor", "player_two"]),
            ("brad", &["brad", "cs_brad"]),
            ("guard", &["guard"]),
            ("police_trooper", &["police_trooper", "snowcop"]),
            ("hostage", &["hostage"]),
            ("rancherxl", &["rancherxl"]),
            ("policeold1", &["policeold1"]),
            ("policeold2", &["policeold2"]),
            ("carbine", &["carbine_rifle", "carbine"]),
            ("pistol", &["combat_pistol", "pistol"]),
            ("vault_door", &["bank_vault_door", "vault_door"]),
            ("cash_pile", &["cash_pile"]),
            ("bank_building", &["prologue_bank_building", "bank_building"]),
        ];

        let dirs = self.roots.models_dirs();
        for (name, stems) in roster {
            let mut found = None;
            'outer: for dir in &dirs {
                for stem in stems {
                    for ext in ["bin", "glb"] {
                        let p = dir.join(format!("{}.{}", stem, ext));
                        if !p.exists() {
                            continue;
                        }
                        match Self::read_model(name, &p, ext) {
                            Ok(m) => {
                                found = Some(m);
                                break 'outer;
                            }
                            Err(e) => {
                                eprintln!("[ASSETS] {}: {} ({})", name, e, p.display());
                            }
                        }
                    }
                }
            }
            match found {
                Some(m) => {
                    self.real_models += 1;
                    self.models.insert(name.to_string(), m);
                }
                None => {
                    self.procedural_models += 1;
                    self.models.insert(name.to_string(), Self::fallback_model(name));
                }
            }
        }

        // These have no plausible GTA source — always procedural unless authored.
        for extra in ["train", "police_car", "road_gate"] {
            if !self.models.contains_key(extra) {
                self.procedural_models += 1;
                self.models.insert(extra.to_string(), Self::fallback_model(extra));
            }
        }
    }

    // -- handling ---------------------------------------------------------

    /// Loads the classic RAGE `handling.dat` when one is available locally.
    fn load_handling(&mut self) {
        self.handling = crate::handling::load(&self.roots);
    }

    /// Handling tuning for `model`, with the chassis estimated from its
    /// parsed model asset.
    ///
    /// A loaded `handling.dat` row overlays its documented tuning columns;
    /// the chassis always comes from the parsed model (a procedural fallback,
    /// including the empty asset returned for an unknown name, keeps the
    /// default chassis). The chassis is geometry, not tuning, so it does not
    /// require a table: with no `handling.dat` (or no row for `model`) a
    /// parsed model still returns the SUV baseline carrying its model-derived
    /// chassis, so the drawn body and the simulated wheel mounts agree.
    ///
    /// Returns `None` only when there is neither a row nor parsed geometry,
    /// so the caller can keep its engine-authored defaults.
    pub fn vehicle_handling(&self, model: &str) -> Option<HandlingConfig> {
        crate::handling::handling_for_model(self.handling.as_ref(), model, Some(self.model(model)))
    }

    /// Loads the skinned character and every available clip from the
    /// animation pool. Missing or unreadable files are skipped: actors keep
    /// their procedural pose.
    fn load_skinned(&mut self) {
        let roster: [(&str, &str); 6] = [
            ("michael_walk", "michael_walk_mixamo.glb"),
            ("michael_sprint", "michael_snow_sprint.glb"),
            ("trevor_combat", "trevor_combat_advance.glb"),
            ("brad_march", "brad_snow_march.glb"),
            ("guard_react", "guard_hostage_reaction.glb"),
            ("trooper_stance", "trooper_shoot_stance.glb"),
        ];
        let dirs = skinned::animation_dirs(&self.roots.local, &self.roots.legacy);
        for (clip, file) in roster {
            let Some(path) = dirs.iter().map(|dir| dir.join(file)).find(|p| p.is_file()) else {
                continue;
            };
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    eprintln!("[ASSETS] skinned {}: {}", path.display(), e);
                    continue;
                }
            };
            let result = match self.skinned_character.as_mut() {
                Some(model) => model.add_clip_from_glb(clip, &bytes),
                None => match SkinnedModel::from_glb("humanoid", clip, &bytes) {
                    Ok(model) => {
                        self.skinned_character = Some(model);
                        Ok(())
                    }
                    Err(e) => Err(e),
                },
            };
            match result {
                Ok(()) => {
                    self.skinned_clips += 1;
                    self.clip_origins
                        .insert(clip.to_string(), ClipOrigin::Authored);
                    // Morph/viseme channels are the one part of a GLB
                    // animation the bone clip builder does not carry.
                    if let Some(morphs) = morph_tracks_from_glb(&bytes) {
                        if let Some(model) = self.skinned_character.as_mut() {
                            if let Some(loaded_clip) = model.clips.get_mut(clip) {
                                for track in morphs.morphs {
                                    loaded_clip.add_morph_channel(track);
                                }
                            }
                        }
                        if let Some(visemes) = morphs.visemes {
                            self.visemes.insert(clip.to_string(), visemes);
                        }
                    }
                }
                Err(e) => eprintln!("[ASSETS] skinned {} rejected: {}", path.display(), e),
            }
        }

        // Fill the machine's named bank from what the pool has, then resolve
        // the per-role view over the final pool. Without local clips there is
        // nothing to derive and the banks stay empty.
        if let Some(model) = self.skinned_character.as_mut() {
            let bone_count = model.skeleton.len();
            for (name, origin) in complete_ped_bank(&mut model.clips, bone_count) {
                self.clip_origins.insert(name, origin);
            }
            let names: Vec<String> = model.clips.keys().cloned().collect();
            self.ped_banks = PedRole::ALL
                .map(|role| PedClipBank::resolve(role, names.iter().map(String::as_str), &self.clip_origins));
        }
    }

    pub fn skinned_character_mut(&mut self) -> Option<&mut SkinnedModel> {
        self.skinned_character.as_mut()
    }

    /// Role-resolved animation bank (player or cop).
    ///
    /// The bank is resolved once at load from the final clip pool; an empty
    /// pool leaves every state unresolved.
    pub fn ped_bank(&self, role: PedRole) -> &PedClipBank {
        &self.ped_banks[role.index()]
    }

    /// Origin of a loaded or synthesised clip.
    pub fn clip_origin(&self, clip: &str) -> Option<&ClipOrigin> {
        self.clip_origins.get(clip)
    }

    /// Viseme track wired from a clip's morph-target weights, when the
    /// document named its targets with conventional phoneme keys.
    pub fn viseme_track(&self, clip: &str) -> Option<&VisemeTrack> {
        self.visemes.get(clip)
    }

    /// Loads the most complete GTA ped available on disk.
    ///
    /// The retail `streamedpeds` archive is AES-encrypted and cannot be read
    /// here, so the engine uses the pre-extracted loose components. The ped
    /// with the largest component set wins: a full cutscene ped carries hands,
    /// feet, teeth, hair and accessories, while the extracted story player has
    /// only head/upper/lower.
    fn load_gta_character(&mut self) {
        let legacy = &self.roots.legacy;
        let candidates = [
            (
                legacy.join("extracted/peds_loose/player_zero.yft"),
                legacy.join("extracted/peds_loose/player_zero"),
            ),
            (
                legacy.join(
                    "extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad.yft",
                ),
                legacy.join(
                    "extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad",
                ),
            ),
            (
                legacy.join(
                    "extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02.yft",
                ),
                legacy.join(
                    "extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02",
                ),
            ),
        ];

        let mut best: Option<(Vec<std::path::PathBuf>, &std::path::Path)> = None;
        for (skeleton, directory) in &candidates {
            let mut components: Vec<std::path::PathBuf> = std::fs::read_dir(directory)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("ydd"))
                        .filter(|path| {
                            // Task components are attached props, not body parts.
                            !path
                                .file_stem()
                                .and_then(|stem| stem.to_str())
                                .unwrap_or("")
                                .starts_with("task_")
                        })
                        .collect()
                })
                .unwrap_or_default();
            components.sort();
            if components.is_empty() {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|(current, _)| components.len() > current.len())
            {
                best = Some((components, skeleton.as_path()));
            }
        }
        let Some((components, skeleton_path)) = best else {
            return;
        };
        let Some(skeleton) = crate::gta_rig::load_gta_skeleton_from(skeleton_path) else {
            return;
        };

        // The component drawables and their sibling diffuse textures are the
        // largest ped reads, so resolve the whole set and fetch it concurrently
        // instead of reading one component at a time.
        let diffuse_paths: Vec<Option<PathBuf>> = components
            .iter()
            .map(|path| {
                // The component's diffuse texture is a sibling `<prefix>_diff*.ytd`.
                let prefix = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("")
                    .split('_')
                    .next()
                    .unwrap_or("");
                std::fs::read_dir(path.parent().unwrap_or(Path::new(".")))
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|candidate| {
                        let name = candidate
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("");
                        candidate.extension().and_then(|e| e.to_str()) == Some("ytd")
                            && name.starts_with(&format!("{prefix}_diff"))
                    })
                    .min()
            })
            .collect();

        let mut reads: Vec<(u64, PathBuf, f32)> = Vec::new();
        for (index, path) in components.iter().enumerate() {
            let base = index as u64 * 2;
            reads.push((base, path.clone(), ReadPriority::High.as_f32()));
            if let Some(diffuse) = &diffuse_paths[index] {
                reads.push((base + 1, diffuse.clone(), ReadPriority::Normal.as_f32()));
            }
        }
        let mut fetched: HashMap<u64, Result<Vec<u8>, String>> = read_many(&reads)
            .into_iter()
            .map(|(id, _, result)| (id, result))
            .collect();

        let mut geometries = Vec::new();
        let mut loaded = 0usize;
        for (index, path) in components.iter().enumerate() {
            let base = index as u64 * 2;
            let Ok(bytes) = fetched
                .remove(&base)
                .unwrap_or(Err("component read missing".to_string()))
            else {
                continue;
            };
            let Ok(image) = RageImage::decode(&bytes) else {
                continue;
            };
            let Ok(dictionary) = RageDrawableDictionary::parse(&image) else {
                continue;
            };

            let prefix = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("")
                .split('_')
                .next()
                .unwrap_or("")
                .to_string();
            let texture_path = diffuse_paths[index].clone();
            let mut material = GtaMaterial::default();
            if let Some(asset) = texture_path.and_then(|texture_path| {
                let bytes = fetched.remove(&(base + 1))?.ok()?;
                let image = RageImage::decode(&bytes).ok()?;
                let dictionary = RageTextureDictionary::parse(&image).ok()?;
                let (texture, rgba) = dictionary
                    .textures
                    .iter()
                    .find_map(|texture| texture.decode_rgba().map(|rgba| (texture, rgba)))?;
                Some(TextureAsset {
                    name: texture
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("{prefix}_diffuse")),
                    texture: TextureRgba {
                        width: texture.width as u32,
                        height: texture.height as u32,
                        data: rgba,
                    },
                    gl_id: 0,
                    source: Some(texture_path.display().to_string()),
                })
            }) {
                material.set_map(PedTextureMap::Diffuse, asset);
            }

            // Normal, specular, detail and wrinkle maps are embedded in the
            // drawable's shader group texture dictionary.
            for drawable in &dictionary.drawables {
                for texture in &drawable.textures {
                    let name = texture
                        .name
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let Some(slot) = PedTextureMap::from_texture_name(&name) else {
                        continue;
                    };
                    let Some(rgba) = texture.decode_rgba() else {
                        continue;
                    };
                    let asset = TextureAsset {
                        name: texture
                            .name
                            .clone()
                            .unwrap_or_else(|| format!("{prefix}_map")),
                        texture: TextureRgba {
                            width: texture.width as u32,
                            height: texture.height as u32,
                            data: rgba,
                        },
                        gl_id: 0,
                        source: Some(path.display().to_string()),
                    };
                    material.set_map(slot, asset);
                }
            }
            material.ensure_diffuse_fallback(&prefix);

            let material_index = self.gta_materials.len() as u16;
            self.gta_materials.push(material);

            let before = geometries.len();
            for drawable in dictionary.drawables {
                for geometry in drawable.geometries {
                    geometries.push((geometry, material_index));
                }
            }
            if geometries.len() > before {
                loaded += 1;
            }
        }
        if geometries.is_empty() {
            return;
        }
        match SkinnedModel::from_rage("gta_player", &geometries, skeleton) {
            Ok(model) => {
                if let Some(source) = &self.skinned_character {
                    self.gta_mapping =
                        Some(BoneMapping::humanoid(&source.skeleton, &model.skeleton));
                }
                self.gta_character = Some(model);
                self.gta_components = loaded;
            }
            Err(e) => eprintln!("[ASSETS] GTA ped rejected: {e}"),
        }
    }

    /// Renders the GTA ped mesh with clips retargeted from the Mixamo source.
    pub fn retarget_actor(
        &mut self,
        out: &mut crate::render::TexturedBatch,
        feet: Vec3,
        yaw: f32,
        tint: Vec4,
        time: f32,
        weights: &[(&str, f32)],
    ) -> bool {
        let (Some(target), Some(source), Some(mapping)) = (
            self.gta_character.as_mut(),
            self.skinned_character.as_ref(),
            self.gta_mapping.as_ref(),
        ) else {
            return false;
        };
        // Only built after the miss-path early-out. This runs per actor per
        // frame, so the list is reused from the scratch buffer instead of
        // allocated fresh each call.
        let mut textures = std::mem::take(&mut self.material_scratch);
        textures.clear();
        textures.extend(self.gta_materials.iter().map(GtaMaterial::gl_textures));
        let appended = target.append_retargeted_textured(
            out, feet, yaw, tint, time, source, weights, mapping, &textures,
        );
        self.material_scratch = textures;
        appended
    }

    pub fn gta_character_loaded(&self) -> bool {
        self.gta_character.is_some()
    }

    /// Counts of (diffuse, normal, specular) maps among the loaded ped
    /// materials.
    pub fn gta_material_map_counts(&self) -> (usize, usize, usize) {
        let mut counts = (0, 0, 0);
        for material in &self.gta_materials {
            if material.diffuse.is_some() {
                counts.0 += 1;
            }
            if material.normal.is_some() {
                counts.1 += 1;
            }
            if material.specular.is_some() {
                counts.2 += 1;
            }
        }
        counts
    }

    fn read_model(name: &str, path: &Path, ext: &str) -> Result<ModelAsset, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        match ext {
            "bin" => {
                let (m, replaced) = GtaVehicleModel::from_binary_with_uv_fallback(name, &bytes)?;
                if replaced != 0 {
                    eprintln!(
                        "[ASSETS] {name}: replaced {replaced} non-finite UV components with zero ({})",
                        path.display()
                    );
                }
                Ok(Self::from_gta(m, path))
            }
            "glb" => {
                let loaded = load_glb(&bytes).map_err(|e| format!("{:?}", e))?;
                let doc = &loaded.document;
                let mut mesh = MeshBuf::new();
                let (mut bmin, mut bmax) =
                    (Vec3::new(f32::MAX, f32::MAX, f32::MAX), Vec3::new(f32::MIN, f32::MIN, f32::MIN));

                for md in &doc.meshes {
                    for prim in &md.primitives {
                        let pos_idx = match prim.positions() {
                            Some(i) => i,
                            None => continue,
                        };
                        let positions = match loaded.accessor_f32(pos_idx) {
                            Some(v) => v,
                            None => continue,
                        };
                        let vcount = positions.len() / 3;
                        // A malformed file can give an attribute accessor a
                        // different element count than POSITION; indexing it
                        // per position would panic, so short attributes fall
                        // back to the defaults below. Non-finite values are
                        // rejected the same way: they would poison the shader.
                        let all_finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
                        let normals = prim
                            .normals()
                            .and_then(|i| loaded.accessor_f32(i))
                            .filter(|normals| normals.len() >= vcount * 3 && all_finite(normals));
                        let uvs = prim
                            .uvs()
                            .and_then(|i| loaded.accessor_f32(i))
                            .filter(|uvs| uvs.len() >= vcount * 2 && all_finite(uvs));
                        let colors = prim.attributes.iter()
                            .find(|(k, _)| k == "COLOR_0")
                            .and_then(|(_, i)| loaded.accessor_f32(*i))
                            .filter(|colors| colors.len() >= vcount * 4 && all_finite(colors));

                        let base = mesh.verts.len() as u32;
                        for i in 0..vcount {
                            let p = Vec3::new(positions[i * 3], positions[i * 3 + 1], positions[i * 3 + 2]);
                            // A non-finite position would poison the bounds and
                            // every transform derived from them, so the file is
                            // rejected rather than silently mis-placed.
                            if !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite()) {
                                return Err(format!(
                                    "GLB POSITION {i} is not finite ({}, {}, {})",
                                    p.x, p.y, p.z
                                ));
                            }
                            bmin = Vec3::new(bmin.x.min(p.x), bmin.y.min(p.y), bmin.z.min(p.z));
                            bmax = Vec3::new(bmax.x.max(p.x), bmax.y.max(p.y), bmax.z.max(p.z));
                            let n = normals
                                .as_ref()
                                .map(|nf| Vec3::new(nf[i * 3], nf[i * 3 + 1], nf[i * 3 + 2]))
                                .unwrap_or(Vec3::UP);
                            let uv = uvs
                                .as_ref()
                                .map(|uf| Vec2::new(uf[i * 2], uf[i * 2 + 1]))
                                .unwrap_or(Vec2::ZERO);
                            let col = colors
                                .as_ref()
                                .map(|cf| {
                                    Vec4::new(cf[i * 4], cf[i * 4 + 1], cf[i * 4 + 2], cf[i * 4 + 3])
                                })
                                .unwrap_or(Vec4::ONE);
                            mesh.verts.push(Vertex::new(p).with_normal(n).with_uv(uv).with_color(col));
                        }
                        if let Some(ii) = prim.indices {
                            // A declared index accessor that cannot be decoded
                            // (wrong component type, external buffer, truncated
                            // data) is a malformed file, not an empty
                            // primitive: rejecting matches the index bound
                            // below instead of silently drawing nothing.
                            let Some(idx) = loaded.accessor_u32(ii) else {
                                return Err(format!(
                                    "GLB primitive index accessor {ii} could not be decoded"
                                ));
                            };
                            // Indices past the primitive's vertices would
                            // make the GPU read outside the vertex buffer.
                            if let Some(bad) = idx.iter().find(|i| **i >= vcount as u32) {
                                return Err(format!(
                                    "GLB primitive index {bad} exceeds its {vcount} vertices"
                                ));
                            }
                            mesh.indices.extend(idx.iter().map(|i| i + base));
                        } else {
                            mesh.indices.extend((0..vcount as u32).map(|i| i + base));
                        }
                    }
                }

                if mesh.verts.is_empty() {
                    return Err("GLB contained no primitives".into());
                }
                if bmin.x > bmax.x {
                    bmin = Vec3::ZERO;
                    bmax = Vec3::ZERO;
                }
                Ok(ModelAsset {
                    name: name.to_string(),
                    mesh,
                    bounds_min: bmin,
                    bounds_max: bmax,
                    source: Some(path.display().to_string()),
                    procedural: false,
                })
            }
            _ => Err("unknown model extension".into()),
        }
    }

    fn from_gta(m: GtaVehicleModel, path: &Path) -> ModelAsset {
        let mut mesh = MeshBuf::with_capacity(m.vertices.len(), m.indices.len());
        for v in &m.vertices {
            mesh.verts.push(
                Vertex::new(v.position)
                    .with_normal(v.normal)
                    .with_uv(v.uv)
                    .with_color(v.color),
            );
        }
        mesh.indices = m.indices;
        ModelAsset {
            name: m.name,
            mesh,
            bounds_min: m.bounding_box_min,
            bounds_max: m.bounding_box_max,
            source: Some(path.display().to_string()),
            procedural: false,
        }
    }

    pub fn fallback_model(name: &str) -> ModelAsset {
        let (mesh, tint, h) = match name {
            "michael" => (
                geom::build_fallback_humanoid([
                    Vec4::new(0.22, 0.24, 0.28, 1.0), // dark suit coat
                    Vec4::new(0.16, 0.17, 0.20, 1.0), // trousers
                    Vec4::new(0.78, 0.62, 0.50, 1.0), // skin
                    Vec4::new(0.18, 0.14, 0.11, 1.0), // hair
                ]),
                Vec4::ONE,
                1.8,
            ),
            "trevor" => (
                geom::build_fallback_humanoid([
                    Vec4::new(0.55, 0.52, 0.42, 1.0), // dirty parka
                    Vec4::new(0.28, 0.26, 0.30, 1.0),
                    Vec4::new(0.74, 0.58, 0.46, 1.0),
                    Vec4::new(0.42, 0.30, 0.18, 1.0),
                ]),
                Vec4::ONE,
                1.8,
            ),
            "brad" => (
                geom::build_fallback_humanoid([
                    Vec4::new(0.46, 0.20, 0.18, 1.0), // red hoodie
                    Vec4::new(0.20, 0.22, 0.28, 1.0),
                    Vec4::new(0.80, 0.65, 0.53, 1.0),
                    Vec4::new(0.30, 0.20, 0.12, 1.0),
                ]),
                Vec4::ONE,
                1.78,
            ),
            "guard" => (
                geom::build_fallback_humanoid([
                    Vec4::new(0.16, 0.18, 0.26, 1.0), // security blue
                    Vec4::new(0.12, 0.13, 0.18, 1.0),
                    Vec4::new(0.76, 0.60, 0.48, 1.0),
                    Vec4::new(0.10, 0.09, 0.08, 1.0),
                ]),
                Vec4::ONE,
                1.82,
            ),
            "police_trooper" | "police_car" => (
                geom::build_fallback_humanoid([
                    Vec4::new(0.10, 0.14, 0.30, 1.0), // N.Y.S.P. navy
                    Vec4::new(0.09, 0.12, 0.26, 1.0),
                    Vec4::new(0.78, 0.62, 0.50, 1.0),
                    Vec4::new(0.08, 0.08, 0.10, 1.0),
                ]),
                Vec4::ONE,
                1.80,
            ),
            "hostage" => (
                geom::build_fallback_humanoid([
                    Vec4::new(0.62, 0.60, 0.55, 1.0), // teller uniform
                    Vec4::new(0.24, 0.24, 0.28, 1.0),
                    Vec4::new(0.82, 0.66, 0.54, 1.0),
                    Vec4::new(0.26, 0.18, 0.12, 1.0),
                ]),
                Vec4::ONE,
                1.72,
            ),
            "rancherxl" => (geom::build_fallback_suv(Vec4::new(0.72, 0.70, 0.66, 1.0)), Vec4::ONE, 1.9),
            "policeold1" | "policeold2" => (level::build_police_car_mesh(), Vec4::ONE, 1.5),
            "train" => (level::build_train_mesh(), Vec4::ONE, 4.0),
            "road_gate" => (level::build_road_gate_mesh(), Vec4::ONE, 6.0),
            "cash_pile" => {
                let mut m = MeshBuf::new();
                let note = Vec4::new(0.42, 0.56, 0.30, 1.0);
                for row in 0..3 {
                    for col in 0..3 {
                        m.aabb(
                            Vec3::new(-0.5 + col as f32 * 0.5, 0.11, -0.4 + row as f32 * 0.4),
                            Vec3::new(0.24, 0.11, 0.19),
                            note,
                            1.0,
                        );
                    }
                }
                (m, Vec4::ONE, 0.4)
            }
            "vault_door" => {
                let mut m = MeshBuf::new();
                m.aabb(Vec3::ZERO, Vec3::new(1.7, 1.8, 0.22), Vec4::new(0.34, 0.35, 0.38, 1.0), 1.0);
                m.cylinder(
                    Vec3::new(0.0, 0.0, -0.3),
                    Vec3::new(0.0, 0.0, -0.42),
                    0.42,
                    0.42,
                    14,
                    Vec4::new(0.72, 0.60, 0.30, 1.0),
                );
                (m, Vec4::ONE, 3.6)
            }
            // Fallback for the bank building: the exterior block only. The
            // interior is always built procedurally so shootouts have cover.
            "bank_building" => {
                let mut m = MeshBuf::new();
                m.aabb(
                    Vec3::new(0.0, 4.5, 23.0),
                    Vec3::new(13.0, 4.5, 24.0),
                    Vec4::new(0.40, 0.33, 0.27, 1.0),
                    0.5,
                );
                (m, Vec4::ONE, 9.0)
            }
            _ => (geom::build_fallback_humanoid([Vec4::ONE; 4]), Vec4::ONE, 1.8),
        };

        let _ = tint;
        let mut bounds_max = Vec3::new(0.6, h, 0.6);
        let mut bounds_min = Vec3::new(-0.6, 0.0, -0.6);
        if matches!(name, "rancherxl" | "policeold1" | "policeold2" | "train" | "road_gate" | "bank_building") {
            bounds_min = Vec3::new(-2.4, 0.0, -14.0);
            bounds_max = Vec3::new(2.4, h, 14.0);
        }

        ModelAsset {
            name: name.to_string(),
            mesh,
            bounds_min,
            bounds_max,
            source: None,
            procedural: true,
        }
    }

    pub fn model(&self, name: &str) -> &ModelAsset {
        self.models.get(name).unwrap_or_else(|| {
            static EMPTY: std::sync::OnceLock<ModelAsset> = std::sync::OnceLock::new();
            EMPTY.get_or_init(|| ModelAsset {
                name: "empty".into(),
                mesh: MeshBuf::new(),
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                source: None,
                procedural: true,
            })
        })
    }

    pub fn has_real_model(&self, name: &str) -> bool {
        self.models.get(name).map(|m| !m.procedural).unwrap_or(false)
    }

    // -- textures ---------------------------------------------------------

    fn load_textures(&mut self) {
        let dirs = self.roots.textures_dirs();

        // Slots the PBR passes bind. Each tries a real file first.
        let slots: [(&str, &[&str], TextureSlot); 3] = [
            (
                "bank",
                &[
                    "prologue_vault_suite_2048.bmp",
                    "bank_atlas_2048.bmp",
                    "atlas_bank_2048.bmp",
                ],
                TextureSlot::Bank,
            ),
            (
                "snow",
                &[
                    "ludendorff_snow_suite_2048.bmp",
                    "north_yankton_2048.bmp",
                    "atlas_vehicle_2048.bmp",
                ],
                TextureSlot::Snow,
            ),
            (
                "realbank",
                &["realbank_atlas.bmp"],
                TextureSlot::RealBank,
            ),
        ];

        // Resolve every existing candidate first, then fetch the whole set in
        // one concurrent batch: the atlases are the largest startup reads.
        let mut reads: Vec<(u64, PathBuf, f32)> = Vec::new();
        for (_, names, _) in &slots {
            for dir in &dirs {
                for cand in *names {
                    let path = dir.join(cand);
                    if path.exists() {
                        let id = reads.len() as u64;
                        reads.push((id, path, ReadPriority::Critical.as_f32()));
                    }
                }
            }
        }
        let prefetched: HashMap<PathBuf, Result<Vec<u8>, String>> = if reads.is_empty() {
            HashMap::new()
        } else {
            read_many(&reads)
                .into_iter()
                .map(|(_, path, result)| (path, result))
                .collect()
        };

        for (name, candidates, slot) in slots {
            let mut loaded = None;
            'search: for dir in &dirs {
                for cand in candidates {
                    let p = dir.join(cand);
                    if !p.exists() {
                        continue;
                    }
                    let bytes = match prefetched.get(&p) {
                        Some(Ok(bytes)) => bytes,
                        Some(Err(e)) => {
                            eprintln!("[ASSETS] texture {} rejected: {}", p.display(), e);
                            continue;
                        }
                        None => continue,
                    };
                    match decode_bmp(bytes) {
                        Ok(t) => {
                            loaded = Some((t, p.display().to_string()));
                            break 'search;
                        }
                        Err(e) => eprintln!("[ASSETS] texture {} rejected: {}", p.display(), e),
                    }
                }
            }

            let (tex, src, procedural) = match loaded {
                Some((t, s)) => (t, Some(s), false),
                None => (Self::procedural_texture(slot), None, true),
            };

            if procedural {
                self.procedural_textures += 1;
            } else {
                self.real_textures += 1;
            }
            self.textures.insert(
                name.to_string(),
                TextureAsset {
                    name: name.to_string(),
                    texture: tex,
                    gl_id: 0,
                    source: src,
                },
            );
        }
    }

    /// Engine-authored stand-in that still gives the PBR pass something to sample.
    pub fn procedural_texture(slot: TextureSlot) -> TextureRgba {
        match slot {
            TextureSlot::Bank => ow_asset::generate_prologue_vault_suite_2048(),
            TextureSlot::Snow => ow_asset::generate_ludendorff_snow_suite_2048(),
            TextureSlot::RealBank => ow_asset::generate_prologue_vault_suite_2048(),
        }
    }

    pub fn texture(&self, name: &str) -> Option<&TextureAsset> {
        self.textures.get(name)
    }

    // -- water ------------------------------------------------------------

    /// Tileable procedural water normal map, generated in code so the water
    /// pass needs no binary asset.
    ///
    /// The height field is a sum of integer-frequency directional sines, which
    /// repeats exactly every `size` texels. The returned tangent-space normals
    /// point mostly along +B (up out of the water) with the red/green channels
    /// carrying the horizontal slope. `strength` scales the slope.
    pub fn water_normal_texture(size: u32, strength: f32) -> TextureRgba {
        let size = size.max(2);
        // (amplitude, cycles along u, cycles along v, phase). The amplitudes
        // are tuned so a strength of 1.0 stays a believable ripple instead of
        // an extreme facet.
        const WAVES: [(f32, f32, f32, f32); 4] = [
            (0.035, 2.0, 1.0, 0.0),
            (0.020, 3.0, -2.0, 1.3),
            (0.011, 5.0, 3.0, 2.6),
            (0.006, -7.0, 4.0, 4.1),
        ];
        let tau = std::f32::consts::TAU;
        let encode = |component: f32| -> u8 {
            ((component * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
        };

        let mut tex = TextureRgba::new(size, size);
        for y in 0..size {
            let v = y as f32 / size as f32;
            for x in 0..size {
                let u = x as f32 / size as f32;
                let mut slope_u = 0.0;
                let mut slope_v = 0.0;
                for (amplitude, cycles_u, cycles_v, phase) in WAVES {
                    let angle = tau * (cycles_u * u + cycles_v * v) + phase;
                    let derivative = amplitude * angle.cos() * tau;
                    slope_u += derivative * cycles_u;
                    slope_v += derivative * cycles_v;
                }
                let normal =
                    Vec3::new(-slope_u * strength, -slope_v * strength, 1.0).normalize();
                tex.set_pixel(
                    x,
                    y,
                    [
                        encode(normal.x),
                        encode(normal.y),
                        encode(normal.z),
                        255,
                    ],
                );
            }
        }
        tex
    }

    /// Uploads every texture and records the GL handle.
    ///
    /// Re-uploading replaces the handle and deletes the old texture, so a
    /// second call cannot leak the first set.
    pub fn upload_textures(&mut self) {
        for entry in self.textures.values_mut() {
            let uploaded = upload_texture_gl(&entry.texture, true);
            if let Some(stale) = store_uploaded_texture(&mut entry.gl_id, uploaded) {
                unsafe { gl::glDeleteTextures(1, &stale) };
            }
        }
        for material in &mut self.gta_materials {
            material.upload();
        }
    }

    /// Deletes every GL texture this library uploaded and zeroes the handles.
    ///
    /// `App` owns the GL context through its window, declared after this
    /// library, so field drops release these while the context is still
    /// current. A caller that can outlive its context must call this first:
    /// afterwards the handles are gone and a second call is a no-op.
    pub fn release_gl_resources(&mut self) {
        for id in self.take_gl_texture_ids() {
            unsafe { gl::glDeleteTextures(1, &id) };
        }
    }

    /// Zeroes and returns every distinct non-zero texture handle.
    ///
    /// Split from [`Self::release_gl_resources`] so the ownership bookkeeping
    /// is testable without a GL context.
    fn take_gl_texture_ids(&mut self) -> Vec<u32> {
        let mut ids = Vec::new();
        let mut take = |slot: &mut u32| {
            let id = std::mem::take(slot);
            if id != 0 && !ids.contains(&id) {
                ids.push(id);
            }
        };
        for texture in self.textures.values_mut() {
            take(&mut texture.gl_id);
        }
        for material in &mut self.gta_materials {
            for slot in PedTextureMap::ALL {
                if let Some(texture) = material.map_mut(slot) {
                    take(&mut texture.gl_id);
                }
            }
        }
        ids
    }

    pub fn report(&self) {
        println!(
            "[ASSETS] models: {} real / {} procedural | textures: {} real / {} procedural | skinned: {}",
            self.real_models,
            self.procedural_models,
            self.real_textures,
            self.procedural_textures,
            self.skinned_clips
        );
        println!(
            "[ASSETS] GTA ped: {} components, {} vertices, {} bones",
            self.gta_components,
            self.gta_character
                .as_ref()
                .map(|model| model.vertex_count())
                .unwrap_or(0),
            self.gta_character
                .as_ref()
                .map(|model| model.bone_count())
                .unwrap_or(0)
        );
    }
}

impl Drop for AssetLibrary {
    fn drop(&mut self) {
        self.release_gl_resources();
    }
}

/// Reads `paths` concurrently through the process-wide [`ReadPool`].
///
/// Every `(id, path, priority)` request is submitted and completed reads are
/// drained until all of them arrived. The pool and its worker threads are
/// created once per process and reused by every call, so a second batch pays
/// no thread-spawn cost. Results come back in submission order; ids are
/// caller-chosen and need not be unique.
fn read_many(paths: &[(u64, PathBuf, f32)]) -> Vec<(u64, PathBuf, Result<Vec<u8>, String>)> {
    shared_read_pool().read_many(paths)
}

/// Worker count for the process-wide pool.
fn default_worker_count() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |count| count.get())
        .clamp(1, 8)
}

/// How many times the process-wide pool has been built (test-only).
///
/// `OnceLock` runs its initializer at most once, so after the first
/// [`read_many`] this can never change: a second call that incremented it
/// would have spawned a second streamer and its worker threads.
#[cfg(test)]
static SHARED_POOL_INITS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The one read pool shared by every load-time [`read_many`] call.
///
/// Spawning a fresh [`AsyncStreamer`] (and its worker threads) per batch was
/// pure overhead: load-time reads are already batched, and the workers are
/// idle between batches. The pool lives for the whole process and is
/// deliberately never shut down; the `OnceLock` has no drop, so the workers
/// run until the process exits.
fn shared_read_pool() -> &'static ReadPool {
    static POOL: OnceLock<ReadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        #[cfg(test)]
        SHARED_POOL_INITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ReadPool::new(default_worker_count())
    })
}

/// Locks a mutex, recovering from poisoning.
///
/// The guarded state is a counter, a routing table and a drain token; a
/// panicked holder does not justify turning one fault into a cascading failure
/// across every caller and reader.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A `(slot index, result)` completion routed to the call that submitted it.
type RoutedRead = (usize, Result<Vec<u8>, String>);

/// One call's outstanding requests, kept in submission order.
struct PendingReads {
    /// Completions handed over by whichever call is draining the streamer.
    receiver: mpsc::Receiver<RoutedRead>,
    /// `(id, path)` per slot, echoed in the results.
    requests: Vec<(u64, PathBuf)>,
    /// Results by slot; duplicates are disambiguated by slot, not by id.
    slots: Vec<Option<Result<Vec<u8>, String>>>,
    /// Submission sequences still owned by this call, for cleanup on shutdown.
    sequences: Vec<u64>,
    outstanding: usize,
}

/// A reusable [`AsyncStreamer`] plus the routing that lets calls share it.
///
/// The streamer has a single completion stream in finish order. Each
/// submission gets a unique sequence number, echoed in its [`CompletedRead`],
/// and the router maps that sequence to the owning call's slot. Concurrent
/// calls therefore never steal or drop each other's reads, even when they use
/// the same ids and paths.
///
/// [`CompletedRead`]: ow_asset::async_streamer::CompletedRead
struct ReadPool {
    streamer: AsyncStreamer,
    /// Next submission sequence. Held across a submission together with
    /// `routes`, so it stays exactly in lockstep with the streamer's counter.
    next_sequence: Mutex<u64>,
    /// Pending completions by submission sequence, with their owner.
    routes: Mutex<HashMap<u64, (usize, mpsc::Sender<RoutedRead>)>>,
    /// True while a caller is blocked in [`AsyncStreamer::wait`].
    ///
    /// Exactly one caller waits at a time: it pops one completion and routes
    /// it before clearing the flag, so no completion can be lost between
    /// waiters. The mutex is released across the blocking wait itself, and a
    /// caller whose completions are already delivered never touches it.
    drain: Mutex<bool>,
    /// Signaled when the waiting caller has routed a completion (or the
    /// stream closed), so callers parked for their own result re-check.
    drained: Condvar,
}

impl ReadPool {
    fn new(workers: usize) -> Self {
        Self {
            streamer: AsyncStreamer::new(workers),
            next_sequence: Mutex::new(0),
            routes: Mutex::new(HashMap::new()),
            drain: Mutex::new(false),
            drained: Condvar::new(),
        }
    }

    fn read_many(
        &self,
        paths: &[(u64, PathBuf, f32)],
    ) -> Vec<(u64, PathBuf, Result<Vec<u8>, String>)> {
        self.collect(self.submit(paths))
    }

    /// Submits every request, registering its routing slot first.
    fn submit(&self, paths: &[(u64, PathBuf, f32)]) -> PendingReads {
        let (sender, receiver) = mpsc::channel();
        let mut pending = PendingReads {
            receiver,
            requests: paths.iter().map(|(id, path, _)| (*id, path.clone())).collect(),
            slots: paths.iter().map(|_| None).collect(),
            sequences: Vec::new(),
            outstanding: 0,
        };

        let mut next_sequence = lock(&self.next_sequence);
        let mut routes = lock(&self.routes);
        for (index, (id, path, priority)) in paths.iter().enumerate() {
            let sequence = *next_sequence;
            // Register before submitting: a worker may finish the read before
            // `submit` returns, and that completion must already have an owner
            // or the drainer would have to drop it.
            routes.insert(sequence, (index, sender.clone()));
            if self
                .streamer
                .submit(ReadRequest::new(*id, path.clone(), *priority))
            {
                *next_sequence = next_sequence.wrapping_add(1);
                pending.sequences.push(sequence);
                pending.outstanding += 1;
            } else {
                routes.remove(&sequence);
                pending.slots[index] = Some(Err("async streamer rejected the request".to_string()));
            }
        }
        pending
    }

    /// Waits for this call's completions, routing other calls' completions to
    /// their channels instead of dropping them.
    fn collect(&self, pending: PendingReads) -> Vec<(u64, PathBuf, Result<Vec<u8>, String>)> {
        let PendingReads {
            receiver,
            requests,
            mut slots,
            sequences,
            outstanding,
        } = pending;
        let mut received = 0usize;
        while received < outstanding {
            // Take what is already routed to this call first: a delivered
            // completion must not queue behind another caller's blocking read.
            while let Ok((index, result)) = receiver.try_recv() {
                slots[index] = Some(result);
                received += 1;
            }
            if received == outstanding {
                break;
            }

            // One caller waits on the streamer at a time. The flag's mutex is
            // released across the blocking wait and the waiter routes the one
            // completion it popped before clearing it again, so a parked
            // caller can never miss a completion routed to it.
            let mut waiting = lock(&self.drain);
            if *waiting {
                // Another caller is in `wait`: it will route our completion
                // and signal us. Park instead of queueing behind its read.
                drop(self.drained.wait(waiting));
                continue;
            }
            *waiting = true;
            drop(waiting);

            // Park on the completion condvar instead of sleep-polling: `wait`
            // blocks until the next read finishes (or the stream is shut down
            // and drained), so there is no fixed sleep and no busy retry.
            let completed = self.streamer.wait();
            let stream_closed = completed.is_none();
            if let Some(completed) = completed {
                if let Some((index, owner)) = lock(&self.routes).remove(&completed.sequence) {
                    let _ = owner.send((index, completed.result));
                }
            }
            *lock(&self.drain) = false;
            self.drained.notify_all();
            if stream_closed {
                // Only reachable after shutdown; the unmet slots become errors
                // in the mapping below instead of hanging forever.
                break;
            }
        }

        // Shutdown can close the stream with routes still registered; drop the
        // senders so a dead call's channel does not stay alive in the table.
        if received < outstanding {
            let mut routes = lock(&self.routes);
            for sequence in sequences {
                routes.remove(&sequence);
            }
        }

        requests
            .into_iter()
            .zip(slots)
            .map(|((id, path), result)| {
                (
                    id,
                    path,
                    result.unwrap_or_else(|| Err("read did not complete".to_string())),
                )
            })
            .collect()
    }

    fn shutdown(&self) {
        self.streamer.shutdown();
    }

    #[cfg(test)]
    fn routes_are_empty(&self) -> bool {
        lock(&self.routes).is_empty()
    }
}

/// [`read_many`] with an explicit worker count (tests pin it).
///
/// The worker count of the shared pool is fixed at first use, so tests that
/// need an exact count build a private pool; it is dropped (and its workers
/// shut down) when the call returns.
#[cfg(test)]
fn read_many_with_workers(
    paths: &[(u64, PathBuf, f32)],
    workers: usize,
) -> Vec<(u64, PathBuf, Result<Vec<u8>, String>)> {
    ReadPool::new(workers).read_many(paths)
}

/// Decodes a 24/32-bit BMP from memory.
///
/// Mirrors [`TextureRgba::load_from_bmp`] so prefetched bytes can feed the same
/// texture slots without touching disk twice: the same header fields are
/// validated, and the same pixel-data bound is enforced before anything is
/// allocated. This is the decoder fed untrusted local files, so it must not be
/// more permissive than the disk decoder.
fn decode_bmp(bytes: &[u8]) -> Result<TextureRgba, String> {
    if bytes.len() < 54 {
        return Err("Failed to read BMP header: file too short".into());
    }
    let header = &bytes[..54];
    if &header[0..2] != b"BM" {
        return Err("Not a valid BMP file (missing 'BM' signature)".into());
    }

    let data_offset = u32::from_le_bytes([header[10], header[11], header[12], header[13]]) as usize;
    let width = i32::from_le_bytes([header[18], header[19], header[20], header[21]]).unsigned_abs();
    let height_raw = i32::from_le_bytes([header[22], header[23], header[24], header[25]]);
    let height = height_raw.unsigned_abs();
    let planes = u16::from_le_bytes([header[26], header[27]]);
    let bpp = u16::from_le_bytes([header[28], header[29]]);
    let compression = u32::from_le_bytes([header[30], header[31], header[32], header[33]]);
    let top_down = height_raw < 0;

    if bpp != 24 && bpp != 32 {
        return Err(format!(
            "Unsupported BMP bpp: {} (only 24 and 32 supported)",
            bpp
        ));
    }
    if planes != 1 {
        return Err(format!("Unsupported BMP plane count: {planes}"));
    }
    if compression != 0 {
        return Err(format!(
            "Unsupported BMP compression: {compression} (only uncompressed BI_RGB is supported)"
        ));
    }
    // A zero dimension decodes nothing but would still drive the row loop
    // (a zero-width, huge-height header loops billions of times doing no
    // work), and the disk decoder rejects it too.
    if width == 0 || height == 0 {
        return Err("Invalid BMP: zero width or height".into());
    }

    let bytes_per_pixel = (bpp / 8) as usize;
    // All sizing is checked and done in `usize`, exactly like the disk
    // decoder: a hostile header must never overflow the stride.
    let row_stride = (width as usize)
        .checked_mul(bytes_per_pixel)
        .and_then(|n| n.checked_add(3))
        .map(|n| n & !3)
        .ok_or("Invalid BMP: row stride overflows")?;
    let row_bytes = (width as usize)
        .checked_mul(bytes_per_pixel)
        .ok_or("Invalid BMP: row size overflows")?;
    // The final scanline may omit its padding, matching `load_from_bmp`.
    let required = row_stride
        .checked_mul(height as usize - 1)
        .and_then(|n| n.checked_add(row_bytes))
        .ok_or("Invalid BMP: image size overflows")?;

    // `TextureRgba` sizes its buffer with checked arithmetic, but a crafted or
    // corrupt header must still not request an absurd allocation: the pixel
    // count has to fit the 32-bit texture budget this engine uploads.
    let pixel_bytes = (width as u64)
        .checked_mul(height as u64)
        .and_then(|pixels| pixels.checked_mul(4));
    if pixel_bytes.is_none_or(|bytes| bytes > u32::MAX as u64) {
        return Err(format!(
            "BMP dimensions {width}x{height} overflow the texture buffer"
        ));
    }

    let file_rest = &bytes[54..];
    let pixels = if data_offset > 54 {
        let skip = (data_offset - 54).min(file_rest.len());
        &file_rest[skip..]
    } else {
        file_rest
    };
    // Bound the work and the allocation by the bytes actually present: the
    // header alone must never make the decoder allocate its declared size.
    if pixels.len() < required {
        return Err(format!(
            "Truncated BMP pixel data: header needs {} bytes, file has {}",
            required,
            pixels.len()
        ));
    }

    let mut tex = TextureRgba::new(width, height);
    for row in 0..height as usize {
        let y = if top_down {
            row as u32
        } else {
            height - 1 - row as u32
        };
        let row_start = row * row_stride;
        // The last scanline is only guaranteed to hold its pixel bytes.
        let row_end = if row + 1 == height as usize {
            row_start + row_bytes
        } else {
            row_start + row_stride
        };
        let row_slice = &pixels[row_start..row_end];
        for col in 0..width as usize {
            let px = col * bytes_per_pixel;
            let b = row_slice[px];
            let g = row_slice[px + 1];
            let r = row_slice[px + 2];
            let a = if bytes_per_pixel == 4 {
                row_slice[px + 3]
            } else {
                255
            };
            tex.set_pixel(col as u32, y, [r, g, b, a]);
        }
    }
    Ok(tex)
}

/// The GL entry points a texture upload needs.
///
/// Real uploads go through [`RealGl`]; the unit tests substitute a recorder so
/// the state save/restore contract is asserted without a GL context.
trait TextureUploadGl {
    fn gen_texture(&mut self) -> u32;
    fn bind_texture(&mut self, id: u32);
    fn bound_texture(&mut self) -> u32;
    fn tex_parameter(&mut self, pname: u32, param: i32);
    fn pixel_store(&mut self, pname: u32, param: i32);
    fn pixel_store_value(&mut self, pname: u32) -> i32;
    fn tex_image_2d(&mut self, tex: &TextureRgba);
    fn generate_mipmap(&mut self);
}

/// `GL_TEXTURE_BINDING_2D`: the texture bound on the active unit.
const GL_TEXTURE_BINDING_2D: u32 = 0x8069;

/// Real GL implementation of [`TextureUploadGl`].
struct RealGl;

impl TextureUploadGl for RealGl {
    fn gen_texture(&mut self) -> u32 {
        let mut id = 0u32;
        unsafe { gl::glGenTextures(1, &mut id) };
        id
    }

    fn bind_texture(&mut self, id: u32) {
        unsafe { gl::glBindTexture(gl::GL_TEXTURE_2D, id) };
    }

    fn bound_texture(&mut self) -> u32 {
        let mut id = 0i32;
        unsafe { gl::glGetIntegerv(GL_TEXTURE_BINDING_2D, &mut id) };
        id.max(0) as u32
    }

    fn tex_parameter(&mut self, pname: u32, param: i32) {
        unsafe { gl::glTexParameteri(gl::GL_TEXTURE_2D, pname, param) };
    }

    fn pixel_store(&mut self, pname: u32, param: i32) {
        unsafe { gl::glPixelStorei(pname, param) };
    }

    fn pixel_store_value(&mut self, pname: u32) -> i32 {
        let mut value = 0i32;
        unsafe { gl::glGetIntegerv(pname, &mut value) };
        value
    }

    fn tex_image_2d(&mut self, tex: &TextureRgba) {
        unsafe {
            gl::glTexImage2D(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_RGBA as i32,
                tex.width as i32,
                tex.height as i32,
                0,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                tex.data.as_ptr() as *const std::ffi::c_void,
            );
        }
    }

    fn generate_mipmap(&mut self) {
        unsafe { gl::glGenerateMipmap(gl::GL_TEXTURE_2D) };
    }
}

pub fn upload_texture_gl(tex: &TextureRgba, repeat: bool) -> u32 {
    upload_texture(&mut RealGl, tex, repeat)
}

/// Stores a freshly uploaded handle in `slot`.
///
/// A failed upload (`uploaded == 0`) keeps the previous handle: a GL failure
/// must not turn a working texture into "absent". When a live handle was
/// replaced it is returned so the caller can delete it instead of leaking it
/// on a re-upload.
fn store_uploaded_texture(slot: &mut u32, uploaded: u32) -> Option<u32> {
    if uploaded == 0 {
        return None;
    }
    let previous = std::mem::replace(slot, uploaded);
    (previous != 0 && previous != uploaded).then_some(previous)
}

/// Uploads `tex` and returns its GL handle, or `0` when nothing was uploaded.
///
/// The caller's state is restored: the texture previously bound on the active
/// unit is rebound and the unpack alignment is put back. A mip chain is
/// generated so minification samples it (otherwise the tiling water normal and
/// distant atlas reads shimmer); `GL_LINEAR` remains the magnification filter.
///
/// `TextureRgba`'s fields are public, so a malformed texture is possible:
/// zero dimensions or a buffer shorter than `width * height * 4` would make
/// `glTexImage2D` read past `data` (or fail and leave an incomplete texture
/// that callers treat as present). Such a texture is rejected up front, as is
/// a failed `glGenTextures`, which would otherwise write the default texture
/// object owned by the caller.
fn upload_texture(gl: &mut impl TextureUploadGl, tex: &TextureRgba, repeat: bool) -> u32 {
    // GL takes signed sizes and reads exactly `width * height * 4` bytes.
    if tex.width == 0 || tex.height == 0 {
        return 0;
    }
    if tex.width > i32::MAX as u32 || tex.height > i32::MAX as u32 {
        return 0;
    }
    let Some(expected) = (tex.width as usize)
        .checked_mul(tex.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return 0;
    };
    if tex.data.len() < expected {
        return 0;
    }

    let previous_texture = gl.bound_texture();
    let previous_unpack = gl.pixel_store_value(gl::GL_UNPACK_ALIGNMENT);

    let id = gl.gen_texture();
    if id == 0 {
        // Binding 0 and issuing parameter/image calls would mutate the
        // default texture object, which belongs to the caller.
        return 0;
    }
    gl.bind_texture(id);
    let wrap = if repeat {
        gl::GL_REPEAT
    } else {
        gl::GL_CLAMP_TO_EDGE
    };
    gl.tex_parameter(
        gl::GL_TEXTURE_MIN_FILTER,
        gl::GL_LINEAR_MIPMAP_LINEAR as i32,
    );
    gl.tex_parameter(gl::GL_TEXTURE_MAG_FILTER, gl::GL_LINEAR as i32);
    gl.tex_parameter(gl::GL_TEXTURE_WRAP_S, wrap as i32);
    gl.tex_parameter(gl::GL_TEXTURE_WRAP_T, wrap as i32);
    // Upload rows are tightly packed; GL defaults to four-byte alignment.
    gl.pixel_store(gl::GL_UNPACK_ALIGNMENT, 1);
    gl.tex_image_2d(tex);
    gl.generate_mipmap();

    gl.bind_texture(previous_texture);
    // A failed query reads back as 0, which is not a legal alignment: only
    // restore a value GL actually reported.
    if previous_unpack > 0 {
        gl.pixel_store(gl::GL_UNPACK_ALIGNMENT, previous_unpack);
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Unique scratch directory removed on drop.
    ///
    /// Creation failure is fatal on purpose: a test that returned early when
    /// the temp directory is unavailable would pass without exercising
    /// anything, which is worse than a red run.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "ferge-prologue-assets-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap_or_else(|error| {
                panic!(
                    "a temp dir is required for this test: cannot create {}: {error}",
                    path.display()
                )
            });
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The environment variable that opts a test into skipping when the
    /// shipped assets are absent.
    const ALLOW_MISSING_ASSETS: &str = "FERGE_ALLOW_MISSING_ASSETS";

    /// Handles a test that needs assets which may not be present locally.
    ///
    /// Returning silently would make the pin pass without testing anything, so
    /// the default is a failure naming the missing input.
    /// `FERGE_ALLOW_MISSING_ASSETS=1` opts into the skip and prints why.
    fn missing_assets(test: &str, what: &str) {
        let opted_out = std::env::var(ALLOW_MISSING_ASSETS)
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if opted_out {
            println!("SKIP: {test}: {what} is absent and {ALLOW_MISSING_ASSETS} is set");
            return;
        }
        panic!(
            "{test}: {what} is absent. Provide the assets, or set \
             {ALLOW_MISSING_ASSETS}=1 to skip (a skip proves nothing)"
        );
    }

    fn empty_library(roots: AssetRoots) -> AssetLibrary {
        AssetLibrary {
            roots,
            models: HashMap::new(),
            textures: HashMap::new(),
            skinned_character: None,
            gta_character: None,
            gta_materials: Vec::new(),
            gta_mapping: None,
            material_scratch: Vec::new(),
            gta_components: 0,
            handling: None,
            ped_banks: [PedClipBank::empty(PedRole::Player), PedClipBank::empty(PedRole::Cop)],
            clip_origins: HashMap::new(),
            visemes: HashMap::new(),
            real_models: 0,
            procedural_models: 0,
            real_textures: 0,
            procedural_textures: 0,
            skinned_clips: 0,
        }
    }

    #[test]
    fn read_many_delivers_every_file_exactly_once_in_submission_order() {
        let dir = TempDir::new();

        let sizes = [1usize, 7, 64, 1024, 4096];
        let mut reads = Vec::new();
        let mut expected = Vec::new();
        for (id, size) in sizes.into_iter().enumerate() {
            let path = dir.path().join(format!("part-{id}.bin"));
            let data: Vec<u8> = (0..size).map(|offset| (id * 37 + offset) as u8).collect();
            std::fs::write(&path, &data).unwrap();
            // Descending priorities: completion order may differ, result order
            // must not.
            reads.push((id as u64, path, 1.0 - id as f32 * 0.1));
            expected.push(data);
        }

        let results = read_many(&reads);
        assert_eq!(results.len(), expected.len());

        let mut seen = std::collections::HashSet::new();
        for (id, ((result_id, result_path, result), data)) in
            results.iter().zip(&expected).enumerate()
        {
            assert_eq!(*result_id, id as u64, "results must follow submission order");
            assert!(
                seen.insert(*result_id),
                "id {result_id} arrived more than once"
            );
            assert_eq!(result_path, &reads[id].1, "path for id {id}");
            assert_eq!(
                result.as_deref().unwrap(),
                data.as_slice(),
                "bytes for id {id}"
            );
        }
        assert_eq!(seen.len(), expected.len());
    }

    #[test]
    fn decode_bmp_matches_the_disk_decoder() {
        let dir = TempDir::new();
        let source = TextureRgba {
            width: 3,
            height: 2,
            data: (0..24u8).map(|value| value * 7).collect(),
        };
        let path = dir.path().join("probe.bmp");
        source.save_to_bmp(&path).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            decode_bmp(&bytes).unwrap(),
            TextureRgba::load_from_bmp(&path).unwrap()
        );
    }

    #[test]
    fn missing_files_still_fall_back() {
        let dir = TempDir::new();

        // A missing file is reported as an error, never a hang, so callers keep
        // their synchronous fallback behaviour.
        let missing = dir.path().join("does-not-exist.bin");
        let results = read_many(&[(0, missing.clone(), 1.0), (1, missing.clone(), 0.5)]);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].1, missing);
        assert!(results.iter().all(|(_, _, result)| result.is_err()));

        // With no ped components on disk the loader leaves the procedural
        // fallback in place.
        let roots = AssetRoots {
            base: dir.path().to_path_buf(),
            generated: dir.path().join("generated"),
            authored: dir.path().join("generated"),
            local: dir.path().join("local"),
            legacy: dir.path().join("legacy"),
        };
        let mut library = empty_library(roots);
        library.load_gta_character();
        assert!(!library.gta_character_loaded());
        assert_eq!(library.gta_components, 0);
        assert!(library.gta_materials.is_empty());
    }

    /// One synthetic `handling.dat` row for the SUV, with the mass, drive
    /// bias, gear, brake, steering and traction columns present.
    const SUV_HANDLING_ROW: &str =
        "RANCHERXL 2600.0 1.0 85 0.0 0.0 -0.1 0.5 6 0.5 1.0 150.0 1.2 0.35 1.0 32.0 1.6\n";

    /// Parsed body bounds of the prologue SUV (2.3047 m wide, 1.8022 m tall,
    /// 5.2773 m long), the fixture the handling and chassis tests use.
    fn suv_model_asset() -> ModelAsset {
        ModelAsset {
            name: "rancherxl".into(),
            mesh: MeshBuf::new(),
            bounds_min: Vec3::new(-1.15235, 0.0, -2.63865),
            bounds_max: Vec3::new(1.15235, 1.8022, 2.63865),
            source: Some("rancherxl.yft".into()),
            procedural: false,
        }
    }

    #[test]
    fn production_vehicle_handling_uses_the_parsed_model_chassis() {
        use ow_gameplay::handling::ChassisGeometry;

        let mut library = empty_library(AssetRoots::resolve(None));
        library.handling =
            Some(HandlingData::parse(SUV_HANDLING_ROW).expect("SUV row should parse"));

        // No model under that name: the historical fixed chassis is kept.
        let missing = library.vehicle_handling("rancherxl").expect("rancherxl row");
        assert_eq!(missing.chassis, ChassisGeometry::default());
        // No row at all: the caller keeps its engine-authored defaults.
        assert!(library.vehicle_handling("not_a_vehicle").is_none());

        let model = suv_model_asset();
        let expected = ChassisGeometry::from_model_bounds(model.bounds_min, model.bounds_max);
        let default = ChassisGeometry::default();
        assert_ne!(expected, default);
        library.models.insert("rancherxl".into(), model);

        // The production lookup now derives the chassis from the parsed body.
        let handling = library.vehicle_handling("rancherxl").expect("rancherxl row");
        assert_eq!(handling.chassis, expected);
        assert_ne!(handling.chassis.track, default.track);
        assert_ne!(handling.chassis.wheelbase, default.wheelbase);
        assert_ne!(handling.chassis.wheel_radius, default.wheel_radius);
        // The row still overlays its own columns on that baseline.
        assert_eq!(handling.mass, 2600.0);
        assert_eq!(handling.gear_count, 6);
    }

    #[test]
    fn production_vehicle_handling_derives_the_chassis_without_a_handling_table() {
        use ow_gameplay::handling::ChassisGeometry;

        let mut library = empty_library(AssetRoots::resolve(None));
        let model = suv_model_asset();
        let expected = ChassisGeometry::from_model_bounds(model.bounds_min, model.bounds_max);
        assert_ne!(expected, ChassisGeometry::default());
        library.models.insert("rancherxl".into(), model);

        // No handling.dat on this install: the parsed model alone still
        // decides the chassis instead of leaving the historical fixed one.
        assert!(library.handling.is_none());
        let handling = library
            .vehicle_handling("rancherxl")
            .expect("parsed model geometry without a table");
        assert_eq!(handling.chassis, expected);
        // Exact SUV baseline tuning, the same Car::suv() builds.
        assert_eq!(handling.mass, 2100.0);
        assert_eq!(handling.drive_force, 8200.0);
        assert_eq!(handling.brake_force, 12000.0);
        assert_eq!(handling.gear_count, 6);

        // Without a parsed model there is nothing to add: the caller keeps
        // Car::suv()'s historical chassis.
        let empty = empty_library(AssetRoots::resolve(None));
        assert!(empty.vehicle_handling("rancherxl").is_none());
    }

    #[test]
    fn retarget_actor_miss_path_leaves_the_batch_untouched() {
        // Nothing to retarget onto: the call reports the miss and the
        // per-material texture list is never built (it is allocated only
        // after the early-out).
        let mut library = empty_library(AssetRoots::resolve(None));
        let mut out = crate::render::TexturedBatch::default();
        assert!(!library.retarget_actor(
            &mut out,
            Vec3::ZERO,
            0.0,
            Vec4::new(1.0, 1.0, 1.0, 1.0),
            0.0,
            &[],
        ));
        assert!(out.verts.is_empty());
        assert!(out.indices.is_empty());
        assert!(out.ranges.is_empty());
    }

    #[test]
    fn water_normal_texture_is_tileable_and_up_facing() {
        let size = 128;
        let tex = AssetLibrary::water_normal_texture(size, 0.6);
        assert_eq!((tex.width, tex.height), (size, size));
        assert_eq!(tex.data.len(), (size * size * 4) as usize);

        let mut blue_sum = 0u64;
        let mut distinct = std::collections::HashSet::new();
        let (pixels, _trailing) = tex.data.as_chunks::<4>();
        for pixel in pixels {
            assert_eq!(pixel[3], 255, "normal map must be opaque");
            blue_sum += pixel[2] as u64;
            distinct.insert([pixel[0], pixel[1], pixel[2]]);
        }
        let average_blue = blue_sum as f32 / (size * size) as f32;
        assert!(
            average_blue > 200.0,
            "normals should point mostly up, average blue = {average_blue}"
        );
        assert!(distinct.len() > 64, "normal map is too uniform");

        // Integer wave numbers make the field periodic: the last column is one
        // texel away from wrapping onto the first, so they must nearly match.
        for y in 0..size {
            let left = tex.get_pixel(0, y);
            let right = tex.get_pixel(size - 1, y);
            for channel in 0..3 {
                let delta = (left[channel] as i32 - right[channel] as i32).abs();
                assert!(
                    delta <= 24,
                    "column discontinuity at row {y}, channel {channel}: {delta}"
                );
            }
        }

        assert_eq!(
            tex,
            AssetLibrary::water_normal_texture(size, 0.6),
            "generation must be deterministic"
        );
    }

    fn texture_asset(name: &str, gl_id: u32) -> TextureAsset {
        TextureAsset {
            name: name.to_string(),
            texture: TextureRgba::new(1, 1),
            gl_id,
            source: None,
        }
    }

    #[test]
    fn gta_material_exposes_every_map_to_the_gpu_binding() {
        let mut material = GtaMaterial::default();
        for (index, slot) in PedTextureMap::ALL.into_iter().enumerate() {
            assert_eq!(material.gl_texture(slot), 0, "{slot:?} starts absent");
            material.set_map(slot, texture_asset("map", index as u32 + 1));
            assert_eq!(material.gl_texture(slot), index as u32 + 1, "{slot:?}");
        }
        let textures = material.gl_textures();
        assert_eq!(textures.diffuse, 1);
        assert_eq!(textures.normal, 2);
        assert_eq!(textures.specular, 3);
        // Every uploaded slot, including detail and wrinkle, reaches the
        // deferred material binding.
        assert_eq!(textures.detail, 4);
        assert_eq!(textures.wrinkle, 5);
        assert_eq!(textures.detail_scale, Vec2::ONE);
        assert_eq!(textures.wrinkle_strength, 1.0);
    }

    #[test]
    fn gta_material_carries_detail_scale_and_wrinkle_strength() {
        let mut material = GtaMaterial::default();
        // Neutral defaults match the GPU material so an unconfigured ped does
        // not drop or over-apply its detail/wrinkle maps.
        assert_eq!(material.detail_scale, Vec2::ONE);
        assert_eq!(material.wrinkle_strength, 1.0);

        material.detail_scale = Vec2::new(4.0, 2.0);
        material.wrinkle_strength = 0.5;
        let textures = material.gl_textures();
        assert_eq!(textures.detail_scale, Vec2::new(4.0, 2.0));
        assert_eq!(textures.wrinkle_strength, 0.5);
    }

    /// Records the GL calls [`upload_texture`] makes.
    struct RecordingGl {
        next_texture: u32,
        /// Simulates a failed `glGenTextures` (returns 0).
        gen_fails: bool,
        bound: u32,
        unpack_alignment: i32,
        mipmaps: usize,
        uploads: usize,
        parameters: Vec<(u32, i32)>,
        stores: Vec<(u32, i32)>,
    }

    impl RecordingGl {
        fn new(bound: u32, unpack_alignment: i32) -> Self {
            Self {
                next_texture: 0,
                gen_fails: false,
                bound,
                unpack_alignment,
                mipmaps: 0,
                uploads: 0,
                parameters: Vec::new(),
                stores: Vec::new(),
            }
        }
    }

    impl TextureUploadGl for RecordingGl {
        fn gen_texture(&mut self) -> u32 {
            if self.gen_fails {
                return 0;
            }
            self.next_texture += 1;
            self.next_texture
        }

        fn bind_texture(&mut self, id: u32) {
            self.bound = id;
        }

        fn bound_texture(&mut self) -> u32 {
            self.bound
        }

        fn tex_parameter(&mut self, pname: u32, param: i32) {
            self.parameters.push((pname, param));
        }

        fn pixel_store(&mut self, pname: u32, param: i32) {
            self.stores.push((pname, param));
            if pname == gl::GL_UNPACK_ALIGNMENT {
                self.unpack_alignment = param;
            }
        }

        fn pixel_store_value(&mut self, pname: u32) -> i32 {
            if pname == gl::GL_UNPACK_ALIGNMENT {
                self.unpack_alignment
            } else {
                0
            }
        }

        fn tex_image_2d(&mut self, _tex: &TextureRgba) {
            self.uploads += 1;
        }

        fn generate_mipmap(&mut self) {
            self.mipmaps += 1;
        }
    }

    #[test]
    fn texture_upload_restores_gl_state_and_generates_mipmaps() {
        let mut gl = RecordingGl::new(42, 8);
        let tex = TextureRgba {
            width: 2,
            height: 2,
            data: vec![255; 16],
        };
        let id = upload_texture(&mut gl, &tex, true);

        assert_eq!(id, 1);
        assert_eq!(
            gl.bound, 42,
            "the previously bound texture must be restored"
        );
        assert_eq!(
            gl.unpack_alignment, 8,
            "the unpack alignment must be restored"
        );
        assert_eq!(gl.uploads, 1);
        assert_eq!(gl.mipmaps, 1, "minification needs a generated mip chain");
        assert!(
            gl.parameters.contains(&(
                gl::GL_TEXTURE_MIN_FILTER,
                gl::GL_LINEAR_MIPMAP_LINEAR as i32
            )),
            "min filter must sample the mip chain: {:?}",
            gl.parameters
        );
        assert!(gl
            .parameters
            .contains(&(gl::GL_TEXTURE_MAG_FILTER, gl::GL_LINEAR as i32)));
        assert!(gl
            .parameters
            .contains(&(gl::GL_TEXTURE_WRAP_S, gl::GL_REPEAT as i32)));
        assert!(gl
            .parameters
            .contains(&(gl::GL_TEXTURE_WRAP_T, gl::GL_REPEAT as i32)));
    }

    #[test]
    fn texture_upload_rejects_invalid_textures_before_touching_gl() {
        let valid = TextureRgba {
            width: 2,
            height: 2,
            data: vec![255; 16],
        };

        // Generation failure: never bind or write the default texture object.
        let mut gl = RecordingGl::new(42, 8);
        gl.gen_fails = true;
        assert_eq!(upload_texture(&mut gl, &valid, true), 0);
        assert_eq!(gl.bound, 42, "a failed generation must not rebind");
        assert!(gl.parameters.is_empty());
        assert_eq!((gl.uploads, gl.mipmaps), (0, 0));

        // Zero-sized and short-buffered textures never reach GL either: the
        // public fields allow them, and GL would read past `data`.
        for (name, tex) in [
            (
                "zero width",
                TextureRgba {
                    width: 0,
                    height: 2,
                    data: vec![0; 8],
                },
            ),
            (
                "zero height",
                TextureRgba {
                    width: 2,
                    height: 0,
                    data: vec![0; 8],
                },
            ),
            (
                "short data",
                TextureRgba {
                    width: 2,
                    height: 2,
                    data: vec![0; 15],
                },
            ),
        ] {
            let mut gl = RecordingGl::new(42, 8);
            assert_eq!(upload_texture(&mut gl, &tex, true), 0, "{name}");
            assert_eq!(gl.bound, 42, "{name}");
            assert!(gl.parameters.is_empty(), "{name}");
            assert_eq!((gl.uploads, gl.mipmaps), (0, 0), "{name}");
        }
    }

    #[test]
    fn texture_upload_does_not_restore_an_unqueried_unpack_alignment() {
        // A failed glGetIntegerv reads back as 0, which GL rejects as an
        // alignment: restoring it would leave a fresh error flag behind.
        let mut gl = RecordingGl::new(0, 0);
        let tex = TextureRgba {
            width: 1,
            height: 1,
            data: vec![255; 4],
        };
        assert_eq!(upload_texture(&mut gl, &tex, false), 1);
        // The upload's own tightly-packed alignment stays in place: it is a
        // legal value, unlike the 0 a failed query reports.
        assert_eq!(gl.unpack_alignment, 1);
        assert!(
            !gl.stores
                .iter()
                .any(|(pname, value)| *pname == gl::GL_UNPACK_ALIGNMENT && *value == 0),
            "must not write an invalid alignment: {:?}",
            gl.stores
        );
    }

    #[test]
    fn replaced_texture_handles_are_reported_for_deletion() {
        let mut slot = 0u32;
        assert_eq!(store_uploaded_texture(&mut slot, 5), None);
        assert_eq!(slot, 5);

        // A failed re-upload keeps the working texture.
        assert_eq!(store_uploaded_texture(&mut slot, 0), None);
        assert_eq!(slot, 5);

        // A real replacement hands the stale handle back exactly once.
        assert_eq!(store_uploaded_texture(&mut slot, 9), Some(5));
        assert_eq!(slot, 9);
        assert_eq!(store_uploaded_texture(&mut slot, 9), None);
        assert_eq!(slot, 9);
    }

    #[test]
    fn uploaded_texture_handles_are_released_exactly_once() {
        let mut library = empty_library(AssetRoots::resolve(None));
        library.textures.insert("a".into(), texture_asset("a", 5));
        library.textures.insert("b".into(), texture_asset("b", 7));
        let mut material = GtaMaterial::default();
        material.set_map(PedTextureMap::Diffuse, texture_asset("head", 9));
        // Two slots sharing one handle are deleted once.
        material.set_map(PedTextureMap::Normal, texture_asset("head_n", 9));
        library.gta_materials.push(material);

        let mut ids = library.take_gl_texture_ids();
        ids.sort_unstable();
        assert_eq!(ids, vec![5, 7, 9]);
        assert!(library.textures.values().all(|texture| texture.gl_id == 0));
        assert!(library.gta_materials.iter().all(|material| {
            PedTextureMap::ALL
                .into_iter()
                .all(|slot| material.gl_texture(slot) == 0)
        }));
        // The second release finds nothing left, so `Drop` after this test
        // issues no GL call.
        assert!(library.take_gl_texture_ids().is_empty());
    }

    #[test]
    fn gta_material_keeps_the_primary_diffuse_and_converts_specular() {
        let mut material = GtaMaterial::default();
        material.set_map(PedTextureMap::Diffuse, texture_asset("sibling_diff", 1));
        material.set_map(PedTextureMap::Diffuse, texture_asset("embedded_diff", 2));
        assert_eq!(material.gl_texture(PedTextureMap::Diffuse), 1);

        let mut specular = texture_asset("head_s", 0);
        specular.texture = TextureRgba {
            width: 1,
            height: 1,
            data: vec![10, 20, 30, 0],
        };
        material.set_map(PedTextureMap::Specular, specular);
        let stored = &material.specular.as_ref().unwrap().texture.data;
        // (r, g, b) -> (255 - g, b, r), opaque.
        assert_eq!(stored, &[235, 30, 10, 255]);
    }

    #[test]
    fn diffuse_fallback_only_fills_an_empty_slot() {
        let mut material = GtaMaterial::default();
        material.ensure_diffuse_fallback("head");
        let fallback = material.diffuse.as_ref().expect("fallback inserted");
        assert_eq!(fallback.name, "head_fallback");
        assert_eq!(fallback.texture.data, vec![255, 255, 255, 255]);
        assert!(fallback.source.is_none());

        // A decoded embedded diffuse is never shadowed by the placeholder.
        let mut material = GtaMaterial::default();
        material.set_map(PedTextureMap::Diffuse, texture_asset("head_diff", 7));
        material.ensure_diffuse_fallback("head");
        assert_eq!(material.gl_texture(PedTextureMap::Diffuse), 7);
        assert_eq!(material.diffuse.as_ref().unwrap().name, "head_diff");
    }

    #[test]
    fn decode_bmp_rejects_dimensions_that_overflow_the_texture_buffer() {
        // A 65536x65536 header: `width * height * 4` wraps the u32 buffer
        // arithmetic inside TextureRgba - a debug panic here, and in release
        // an empty allocation that a huge GL upload would read past.
        let mut header = [0u8; 54];
        header[0..2].copy_from_slice(b"BM");
        header[10..14].copy_from_slice(&54u32.to_le_bytes());
        header[18..22].copy_from_slice(&65_536i32.to_le_bytes());
        header[22..26].copy_from_slice(&65_536i32.to_le_bytes());
        header[26..28].copy_from_slice(&1u16.to_le_bytes());
        header[28..30].copy_from_slice(&24u16.to_le_bytes());
        let error = decode_bmp(&header).unwrap_err();
        assert!(error.contains("overflow"), "{error}");

        // A small header with no pixel data is truncated: the disk decoder
        // rejects it, and this copy (the one fed untrusted local files) now
        // agrees instead of allocating and returning a partial texture.
        header[18..22].copy_from_slice(&1i32.to_le_bytes());
        header[22..26].copy_from_slice(&1i32.to_le_bytes());
        let error = decode_bmp(&header).unwrap_err();
        assert!(error.contains("Truncated"), "{error}");
    }

    #[test]
    fn decode_bmp_matches_the_disk_decoder_on_malformed_headers() {
        let dir = TempDir::new();
        let mut base = [0u8; 54];
        base[0..2].copy_from_slice(b"BM");
        base[10..14].copy_from_slice(&54u32.to_le_bytes());
        base[18..22].copy_from_slice(&2i32.to_le_bytes());
        base[22..26].copy_from_slice(&2i32.to_le_bytes());
        base[26..28].copy_from_slice(&1u16.to_le_bytes());
        base[28..30].copy_from_slice(&24u16.to_le_bytes());

        let mut zero_width = base;
        zero_width[18..22].copy_from_slice(&0i32.to_le_bytes());
        let mut bad_planes = base;
        bad_planes[26..28].copy_from_slice(&2u16.to_le_bytes());
        let mut compressed = base;
        compressed[30..34].copy_from_slice(&1u32.to_le_bytes());

        for (name, header) in [
            ("zero_width", zero_width),
            ("bad_planes", bad_planes),
            ("compressed", compressed),
            ("truncated", base),
        ] {
            let path = dir.path().join(format!("{name}.bmp"));
            std::fs::write(&path, header).unwrap();
            assert!(
                decode_bmp(&header).is_err(),
                "{name}: the memory decoder accepted a header the disk decoder rejects"
            );
            assert!(
                TextureRgba::load_from_bmp(&path).is_err(),
                "{name}: the disk decoder accepted it"
            );
        }
    }

    #[test]
    fn decode_bmp_matches_the_disk_decoder_for_32_bit_top_down_data() {
        let dir = TempDir::new();
        let (width, height) = (2u32, 2u32);
        let mut bmp = Vec::new();
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u16.to_le_bytes());
        bmp.extend_from_slice(&0u16.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(width as i32).to_le_bytes());
        bmp.extend_from_slice(&(-(height as i32)).to_le_bytes()); // top-down
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&(width * height * 4).to_le_bytes());
        bmp.extend_from_slice(&2835i32.to_le_bytes());
        bmp.extend_from_slice(&2835i32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        for value in 0..(width * height * 4) as u8 {
            bmp.push(value);
        }

        let path = dir.path().join("probe32.bmp");
        std::fs::write(&path, &bmp).unwrap();
        let decoded = decode_bmp(&bmp).unwrap();
        assert_eq!((decoded.width, decoded.height), (width, height));
        assert_eq!(decoded, TextureRgba::load_from_bmp(&path).unwrap());
    }

    #[test]
    fn read_many_routes_duplicate_ids_by_path() {
        let dir = TempDir::new();
        let present = dir.path().join("present.bin");
        let data = vec![0xABu8; 64 * 1024];
        std::fs::write(&present, &data).unwrap();
        let missing = dir.path().join("missing.bin");

        // One worker serves the higher priority first, so the missing file
        // completes before the present one: FIFO-per-id routing would hand
        // its error to the present file's slot.
        let paths = [
            (7u64, present.clone(), 0.0f32),
            (7u64, missing.clone(), 1.0f32),
        ];
        let results = read_many_with_workers(&paths, 1);
        assert_eq!(results[0].1, present);
        assert_eq!(results[0].2.as_deref().unwrap(), data.as_slice());
        assert_eq!(results[1].1, missing);
        assert!(results[1].2.is_err());
    }

    /// Regression for the blocking drain in [`read_many_with_workers`]: a
    /// single worker delivers a long burst of completions while the consumer is
    /// parked on the streamer's completion condvar, and every result still lands
    /// in its submission slot with the exact bytes.
    #[test]
    fn read_many_blocks_on_completions_for_a_single_worker_burst() {
        let dir = TempDir::new();

        let count = 48u64;
        let mut reads = Vec::new();
        let mut expected = Vec::new();
        for id in 0..count {
            let path = dir.path().join(format!("burst-{id}.bin"));
            let data: Vec<u8> = (0..(id as usize * 13 + 1))
                .map(|offset| (id as usize + offset) as u8)
                .collect();
            std::fs::write(&path, &data).unwrap();
            // Highest priority first, so finish order is the reverse of
            // submission order and slot matching cannot rely on it.
            reads.push((id, path, id as f32));
            expected.push(data);
        }

        let results = read_many_with_workers(&reads, 1);
        assert_eq!(results.len(), expected.len());
        for (id, ((result_id, result_path, result), data)) in
            results.iter().zip(&expected).enumerate()
        {
            assert_eq!(*result_id, id as u64, "results must follow submission order");
            assert_eq!(result_path, &reads[id].1);
            assert_eq!(result.as_deref().unwrap(), data.as_slice(), "bytes for id {id}");
        }
    }

    /// The process-wide pool is built once: after the first call, a second
    /// read must reuse the same streamer instead of spawning another pool of
    /// worker threads.
    #[test]
    fn read_many_reuses_the_process_wide_streamer() {
        let dir = TempDir::new();
        let path = dir.path().join("reuse.bin");
        std::fs::write(&path, b"reuse").unwrap();

        let first = read_many(&[(1, path.clone(), 1.0)]);
        assert_eq!(first[0].2.as_deref(), Ok(&b"reuse"[..]));

        // After the first call the pool exists and its initializer can never
        // run again, so any change here would mean a second streamer (and a
        // second set of workers) was spawned.
        let initializations = SHARED_POOL_INITS.load(Ordering::Relaxed);
        assert_eq!(initializations, 1, "the shared pool is initialized exactly once");
        let pool = shared_read_pool();
        let second = read_many(&[(2, path, 0.5)]);
        assert_eq!(second[0].2.as_deref(), Ok(&b"reuse"[..]));
        assert_eq!(
            SHARED_POOL_INITS.load(Ordering::Relaxed),
            initializations,
            "a second read must not build a new streamer"
        );
        assert!(
            std::ptr::eq(pool, shared_read_pool()),
            "every call must see the same pool"
        );
    }

    /// Two calls are outstanding at once with overlapping ids and paths (and a
    /// missing file), and each also asks for one `(id, path)` pair the other
    /// does not: draining the first must route the second's completions to it,
    /// not steal or drop them. Keying routing by `(id, path)` alone would hand
    /// one call's result to the other, and the disjoint pairs make that
    /// visible in the received sets instead of only in identical duplicates.
    #[test]
    fn outstanding_read_many_calls_route_completions_to_their_owner() {
        let dir = TempDir::new();
        let present = dir.path().join("present.bin");
        let data = vec![0x5Au8; 4096];
        std::fs::write(&present, &data).unwrap();
        let missing = dir.path().join("missing.bin");
        let only_first = dir.path().join("only-first.bin");
        std::fs::write(&only_first, b"first").unwrap();
        let only_second = dir.path().join("only-second.bin");
        std::fs::write(&only_second, b"second").unwrap();

        let first = vec![
            (7u64, present.clone(), 0.0f32),
            (7u64, missing.clone(), 2.0f32),
            (9u64, present.clone(), 1.0f32),
            (11u64, only_first.clone(), 1.5f32),
        ];
        let second = vec![
            (7u64, missing.clone(), 2.0f32),
            (7u64, present.clone(), 0.0f32),
            (9u64, present.clone(), 1.0f32),
            (12u64, only_second.clone(), 1.5f32),
        ];

        let pool = ReadPool::new(2);
        let pending_first = pool.submit(&first);
        let pending_second = pool.submit(&second);

        let results_first = pool.collect(pending_first);
        let results_second = pool.collect(pending_second);

        for (results, reads) in [(&results_first, &first), (&results_second, &second)] {
            assert_eq!(results.len(), reads.len());

            // Exactly this call's requests, one result each: no stolen or
            // duplicated (id, path) pair from the other call.
            let mut got: Vec<(u64, PathBuf)> = results
                .iter()
                .map(|(id, path, _)| (*id, path.clone()))
                .collect();
            let mut expected: Vec<(u64, PathBuf)> =
                reads.iter().map(|(id, path, _)| (*id, path.clone())).collect();
            got.sort();
            expected.sort();
            assert_eq!(got, expected, "a call must receive exactly its own set");

            for ((id, path, result), (expected_id, expected_path, _)) in results.iter().zip(reads) {
                assert_eq!(id, expected_id);
                assert_eq!(path, expected_path);
                if *expected_path == present {
                    assert_eq!(result.as_deref(), Ok(data.as_slice()), "bytes for id {id}");
                } else if *expected_path == only_first {
                    assert_eq!(result.as_deref(), Ok(&b"first"[..]), "bytes for id {id}");
                } else if *expected_path == only_second {
                    assert_eq!(result.as_deref(), Ok(&b"second"[..]), "bytes for id {id}");
                } else {
                    assert!(
                        result.is_err(),
                        "a missing file must report an error, not bytes"
                    );
                }
            }
        }
        assert!(
            pool.routes_are_empty(),
            "no routed completion may be left behind"
        );
    }

    /// A caller whose completions are already delivered returns even while
    /// another caller is parked in the streamer's blocking wait. The drain
    /// state is set exactly as that slow read leaves it (one waiter), and this
    /// call's result is delivered by hand: routing it needs no further work,
    /// so queueing behind the waiter would be a lost wakeup.
    #[test]
    fn a_done_caller_returns_while_another_read_is_pending() {
        let pool = std::sync::Arc::new(ReadPool::new(1));
        let (sender, receiver) = mpsc::channel();
        sender.send((0, Ok(vec![1, 2, 3]))).unwrap();
        let pending = PendingReads {
            receiver,
            requests: vec![(5, PathBuf::from("done.bin"))],
            slots: vec![None],
            sequences: Vec::new(),
            outstanding: 1,
        };
        // A caller parked in `AsyncStreamer::wait` holds exactly this state.
        *lock(&pool.drain) = true;

        let worker_pool = std::sync::Arc::clone(&pool);
        let (done_sender, done_receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_sender.send(worker_pool.collect(pending));
        });
        let results = done_receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a delivered completion must not wait behind another caller's read");
        assert_eq!(results, [(5, PathBuf::from("done.bin"), Ok(vec![1, 2, 3]))]);
        *lock(&pool.drain) = false;
    }

    /// Shutdown drains instead of abandoning: requests submitted before the
    /// pool closes still deliver their exact bytes, and later calls are
    /// rejected promptly instead of hanging on a closed stream.
    #[test]
    fn shutdown_drains_queued_pool_reads() {
        let dir = TempDir::new();
        let mut reads = Vec::new();
        let mut expected = Vec::new();
        for id in 0..32u64 {
            let path = dir.path().join(format!("shutdown-{id}.bin"));
            let data = format!("shutdown-payload-{id}").into_bytes();
            std::fs::write(&path, &data).unwrap();
            reads.push((id, path, id as f32));
            expected.push(data);
        }

        let pool = ReadPool::new(3);
        let pending = pool.submit(&reads);
        pool.shutdown();
        let results = pool.collect(pending);

        assert_eq!(results.len(), expected.len());
        for (id, ((result_id, _, result), data)) in results.iter().zip(&expected).enumerate() {
            assert_eq!(*result_id, id as u64, "results must follow submission order");
            assert_eq!(result.as_deref().unwrap(), data.as_slice(), "bytes for id {id}");
        }
        assert_eq!(pool.streamer.pending(), 0, "shutdown must drain the queue");
        assert_eq!(pool.streamer.in_flight(), 0, "shutdown must join the workers");

        let after = pool.read_many(&[(0, dir.path().join("late.bin"), 1.0)]);
        assert!(
            after[0].2.is_err(),
            "a call after shutdown must be rejected, not hang"
        );
    }

    /// Minimal GLB container: a JSON chunk and a BIN chunk, both padded to a
    /// multiple of four bytes.
    fn glb(json: &str, binary: &[u8]) -> Vec<u8> {
        let mut json = json.as_bytes().to_vec();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut binary = binary.to_vec();
        while !binary.len().is_multiple_of(4) {
            binary.push(0);
        }
        let total = 12 + 8 + json.len() + 8 + binary.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&(binary.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E4942u32.to_le_bytes());
        out.extend_from_slice(&binary);
        out
    }

    #[test]
    fn glb_short_attribute_accessors_fall_back_instead_of_panicking() {
        let dir = TempDir::new();
        // Three positions but one normal: indexing the normal accessor per
        // position would panic.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":48}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":1,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1}}]}]}"#;
        let mut binary = Vec::new();
        for value in [
            0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, // positions
            0.5, 0.5, 0.5, // one normal
        ] {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        let path = dir.path().join("short_normal.glb");
        std::fs::write(&path, glb(json, &binary)).unwrap();

        let model = AssetLibrary::read_model("probe", &path, "glb").unwrap();
        assert_eq!(model.mesh.verts.len(), 3);
        assert!(model
            .mesh
            .verts
            .iter()
            .all(|vertex| vertex.normal == Vec3::UP));
    }

    #[test]
    fn glb_out_of_range_indices_are_rejected() {
        let dir = TempDir::new();
        // Three positions and the index 9, which no vertex provides.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":42}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}]}"#;
        let mut binary = Vec::new();
        for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        for index in [0u16, 1, 9] {
            binary.extend_from_slice(&index.to_le_bytes());
        }
        let path = dir.path().join("bad_index.glb");
        std::fs::write(&path, glb(json, &binary)).unwrap();

        match AssetLibrary::read_model("probe", &path, "glb") {
            Ok(_) => panic!("out-of-range indices must be rejected"),
            Err(error) => assert!(error.contains("exceeds"), "{error}"),
        }
    }

    #[test]
    fn glb_non_finite_positions_are_rejected() {
        let dir = TempDir::new();
        // A NaN position would poison the model bounds and every transform
        // derived from them.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":12}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        let mut binary = Vec::new();
        for value in [f32::NAN, 0.0, 0.0] {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        let path = dir.path().join("nan_position.glb");
        std::fs::write(&path, glb(json, &binary)).unwrap();

        match AssetLibrary::read_model("probe", &path, "glb") {
            Ok(_) => panic!("non-finite positions must be rejected"),
            Err(error) => assert!(error.contains("POSITION"), "{error}"),
        }
    }

    #[test]
    fn glb_non_finite_attributes_fall_back_to_defaults() {
        let dir = TempDir::new();
        // One finite position and one infinite normal: the normal accessor
        // is dropped instead of uploading an infinity to the shader.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":24}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":12},{"buffer":0,"byteOffset":12,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":1,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1}}]}]}"#;
        let mut binary = Vec::new();
        for value in [0.0f32, 0.0, 0.0] {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        for value in [f32::INFINITY, 0.0, 0.0] {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        let path = dir.path().join("inf_normal.glb");
        std::fs::write(&path, glb(json, &binary)).unwrap();

        let model = AssetLibrary::read_model("probe", &path, "glb").unwrap();
        assert_eq!(model.mesh.verts.len(), 1);
        assert_eq!(model.mesh.verts[0].normal, Vec3::UP);
    }

    #[test]
    fn glb_undecodable_indices_are_rejected() {
        let dir = TempDir::new();
        // Indices declared as floats: no unsigned index list can be decoded,
        // so the primitive must be rejected rather than silently dropped.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":24}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":12},{"buffer":0,"byteOffset":12,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"SCALAR"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}]}"#;
        let mut binary = Vec::new();
        for value in [0.0f32, 0.0, 0.0] {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        for value in [0.0f32, 0.0, 0.0] {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        let path = dir.path().join("float_indices.glb");
        std::fs::write(&path, glb(json, &binary)).unwrap();

        match AssetLibrary::read_model("probe", &path, "glb") {
            Ok(_) => panic!("undecodable indices must be rejected"),
            Err(error) => assert!(error.contains("index accessor"), "{error}"),
        }
    }

    // -- Ped animation bank ------------------------------------------------

    /// A one-second linear ramp on bone 0, from zero to `(1, 0, 0)`.
    fn one_bone_ramp(name: &str) -> AnimationClip {
        let mut clip = AnimationClip::new(name);
        clip.add_channel(
            0,
            ow_animation::TransformTrack::new(AnimInterpolation::Linear).with_translation_keys(
                vec![
                    AnimKeyframe::new(0.0, Vec3::ZERO),
                    AnimKeyframe::new(1.0, Vec3::new(1.0, 0.0, 0.0)),
                ],
            ),
        );
        clip
    }

    fn machine_clip(state: PedClipState) -> &'static str {
        match state {
            PedClipState::Idle => skinned::PED_CLIP_IDLE,
            PedClipState::Walk => skinned::PED_CLIP_WALK,
            PedClipState::Run => skinned::PED_CLIP_RUN,
            PedClipState::Aim => skinned::PED_CLIP_AIM,
            PedClipState::Fire => skinned::PED_CLIP_FIRE,
            other => panic!("{} is not a machine state", other.name()),
        }
    }

    #[test]
    fn ped_bank_covers_every_machine_state_for_both_roles() {
        let available = [
            skinned::PED_CLIP_IDLE,
            skinned::PED_CLIP_WALK,
            skinned::PED_CLIP_RUN,
            skinned::PED_CLIP_AIM,
            skinned::PED_CLIP_FIRE,
            "guard_react",
        ];
        let origins = HashMap::new();
        for role in PedRole::ALL {
            let bank = PedClipBank::resolve(role, available, &origins);
            assert_eq!(bank.role(), role);
            assert!(bank.is_complete(), "{role:?} missing {:?}", bank.missing());
            assert!(
                bank.fallback_states().is_empty(),
                "{role:?} fell back on {:?}",
                bank.fallback_states()
            );
            for state in PedClipState::MACHINE {
                let slot = bank.slot(state).expect("machine state resolves");
                assert!(
                    slot.is_preferred(),
                    "{role:?}/{} skipped {:?}",
                    state.name(),
                    slot.skipped
                );
                if role == PedRole::Cop && state == PedClipState::Idle {
                    // A cop stands on its shoot stance, like `clip_for_actor`.
                    assert_eq!(slot.clip, "trooper_stance");
                } else {
                    assert_eq!(slot.clip, machine_clip(state));
                }
            }
        }
    }

    #[test]
    fn ped_bank_records_fallbacks_instead_of_hiding_them() {
        let bank = PedClipBank::resolve(PedRole::Player, ["michael_walk"], &HashMap::new());
        let idle = bank.slot(PedClipState::Idle).expect("walk stands in for idle");
        assert_eq!(idle.clip, "michael_walk");
        assert_eq!(idle.skipped, vec![skinned::PED_CLIP_IDLE]);
        assert!(!idle.is_preferred());
        assert!(idle.origin.is_authored());
        assert!(bank.slot(PedClipState::Walk).expect("walk").is_preferred());

        // Even a clip the chains never name fills every state (the machine's
        // own clips[0] last resort), and every skipped name is recorded.
        let foreign = PedClipBank::resolve(PedRole::Cop, ["some_clip"], &HashMap::new());
        let death = foreign.slot(PedClipState::Death).expect("last resort");
        assert_eq!(death.clip, "some_clip");
        assert_eq!(
            death.skipped,
            vec!["guard_react", skinned::PED_CLIP_AIM, skinned::PED_CLIP_WALK]
        );

        let empty =
            PedClipBank::resolve(PedRole::Player, std::iter::empty::<&str>(), &HashMap::new());
        assert!(!empty.is_complete());
        assert_eq!(empty.missing().len(), PedClipState::ALL.len());
    }

    #[test]
    fn ped_bank_roles_reorder_role_specific_sources() {
        let available = [
            "michael_idle",
            "trevor_combat",
            "trooper_stance",
        ];
        let origins = HashMap::new();
        let player = PedClipBank::resolve(PedRole::Player, available, &origins);
        let cop = PedClipBank::resolve(PedRole::Cop, available, &origins);
        assert_eq!(
            player.slot(PedClipState::Idle).unwrap().clip,
            "michael_idle"
        );
        assert_eq!(cop.slot(PedClipState::Idle).unwrap().clip, "trooper_stance");
        assert_eq!(
            player.slot(PedClipState::Reload).unwrap().clip,
            "trevor_combat"
        );
        assert_eq!(cop.slot(PedClipState::Reload).unwrap().clip, "trooper_stance");
    }

    #[test]
    fn complete_ped_bank_synthesises_the_missing_idle_from_walk() {
        let mut clips = HashMap::new();
        clips.insert("michael_walk".to_string(), one_bone_ramp("michael_walk"));
        let installed = complete_ped_bank(&mut clips, 1);

        let idle_origin = installed
            .iter()
            .find(|(name, _)| name == skinned::PED_CLIP_IDLE)
            .map(|(_, origin)| origin)
            .expect("idle is installed");
        assert!(
            matches!(idle_origin, ClipOrigin::Synthesised { source, .. } if source == "michael_walk")
        );
        for name in [
            skinned::PED_CLIP_IDLE,
            skinned::PED_CLIP_WALK,
            skinned::PED_CLIP_RUN,
            skinned::PED_CLIP_AIM,
            skinned::PED_CLIP_FIRE,
        ] {
            assert!(clips.contains_key(name), "{name} missing");
        }

        // The idle is a held stance, not a marching walk: the loop average of
        // a uniform ramp is 15/32 at every playback time.
        let idle = &clips[skinned::PED_CLIP_IDLE];
        let held = idle.sample(0.0, 1).locals[0];
        assert!(
            (held.position.x - 15.0 / 32.0).abs() < 1.0e-3,
            "idle holds {}",
            held.position.x
        );
        assert_eq!(held, idle.sample(0.7, 1).locals[0]);

        // The machine now resolves all five states without its fallback chains.
        let mut skeleton = ow_animation::Skeleton::new();
        skeleton.add_root("mixamorig:Hips");
        let animator =
            crate::skinned::PedAnimator::from_clips(clips.values().cloned().collect(), &skeleton);
        assert!(
            animator.missing_required_clips().is_empty(),
            "{:?}",
            animator.missing_required_clips()
        );
        for state in ["idle", "walk", "run", "aim", "fire"] {
            assert!(animator.clip_name_for_state(state).is_some(), "{state}");
        }
    }

    #[test]
    fn synthesised_clips_keep_their_honest_origin_label() {
        let mut clips = HashMap::new();
        clips.insert("michael_walk".to_string(), one_bone_ramp("michael_walk"));
        let origins: HashMap<String, ClipOrigin> =
            complete_ped_bank(&mut clips, 1).into_iter().collect();
        let names: Vec<&str> = clips.keys().map(String::as_str).collect();
        let bank = PedClipBank::resolve(PedRole::Player, names, &origins);
        assert!(matches!(
            bank.slot(PedClipState::Idle).unwrap().origin,
            ClipOrigin::Synthesised { .. }
        ));
        assert!(bank.slot(PedClipState::Walk).unwrap().origin.is_authored());
    }

    #[test]
    fn complete_ped_bank_keeps_an_authored_clip() {
        let mut clips = HashMap::new();
        clips.insert(
            skinned::PED_CLIP_IDLE.to_string(),
            one_bone_ramp(skinned::PED_CLIP_IDLE),
        );
        clips.insert("michael_walk".to_string(), one_bone_ramp("michael_walk"));
        let installed = complete_ped_bank(&mut clips, 1);
        assert!(!installed
            .iter()
            .any(|(name, _)| name == skinned::PED_CLIP_IDLE));
        assert!(!installed
            .iter()
            .any(|(name, _)| name == skinned::PED_CLIP_WALK));
        assert_eq!(clips[skinned::PED_CLIP_IDLE].name, skinned::PED_CLIP_IDLE);
    }

    #[test]
    fn complete_ped_bank_installs_nothing_from_an_empty_pool() {
        let mut clips = HashMap::new();
        assert!(complete_ped_bank(&mut clips, 0).is_empty());
        assert!(clips.is_empty());
    }

    /// GLB carrying one animation `weights` channel on `node`.
    fn morph_glb(node: &str, times: &[f32], values: &[f32], interpolation: &str) -> Vec<u8> {
        morph_glb_with_names(node, times, values, interpolation, &[])
    }

    /// GLB carrying one animation `weights` channel on `node`, whose mesh
    /// authors `target_names` through the glTF `extras.targetNames` convention.
    fn morph_glb_with_names(
        node: &str,
        times: &[f32],
        values: &[f32],
        interpolation: &str,
        target_names: &[&str],
    ) -> Vec<u8> {
        let mut binary = Vec::new();
        for time in times {
            binary.extend_from_slice(&time.to_le_bytes());
        }
        let values_offset = binary.len();
        for value in values {
            binary.extend_from_slice(&value.to_le_bytes());
        }
        let (node_mesh, meshes) = if target_names.is_empty() {
            (String::new(), String::new())
        } else {
            let names = target_names
                .iter()
                .map(|name| format!("\"{name}\""))
                .collect::<Vec<_>>()
                .join(",");
            (
                r#","mesh":0"#.to_string(),
                format!(
                    r#","meshes":[{{"extras":{{"targetNames":[{names}]}},"primitives":[{{"attributes":{{"POSITION":0}}}}]}}]"#
                ),
            )
        };
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{}}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{}}},{{"buffer":0,"byteOffset":{},"byteLength":{}}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":{},"type":"SCALAR"}},{{"bufferView":1,"componentType":5126,"count":{},"type":"SCALAR"}}]{meshes},"nodes":[{{"name":"{node}"{node_mesh}}}],"animations":[{{"samplers":[{{"input":0,"output":1,"interpolation":"{interpolation}"}}],"channels":[{{"sampler":0,"target":{{"node":0,"path":"weights"}}}}]}}]}}"#,
            binary.len(),
            times.len() * 4,
            values_offset,
            values.len() * 4,
            times.len(),
            values.len(),
        );
        glb(&json, &binary)
    }

    #[test]
    fn morph_weight_channels_are_wired_as_morph_and_viseme_tracks() {
        // Two keys, two morph targets on a phoneme-named node.
        let bytes = morph_glb("FACE_AA", &[0.0, 1.0], &[0.0, 0.25, 0.5, 1.0], "LINEAR");
        let wired = morph_tracks_from_glb(&bytes).expect("the fixture parses");
        assert_eq!(wired.morphs.len(), 2);
        let second = wired
            .morphs
            .iter()
            .find(|track| track.target == "FACE_AA_morph1")
            .expect("second target");
        assert_eq!(second.sample(0.0), 0.25);
        assert_eq!(second.sample(1.0), 1.0);
        let visemes = wired.visemes.expect("AA is a conventional phoneme");
        // One viseme track per phoneme: both morph tracks map to `AA`, so the
        // later one wins (documented replays for the same phoneme).
        assert_eq!(visemes.phonemes.len(), 1);
        assert_eq!(visemes.phonemes[0].target, "AA");
        // No authored names: the documented ordinal fallback, and an identity
        // map for the caller's facial-target table to re-map.
        assert_eq!(wired.morphs[0].target, "FACE_AA_morph0");
        assert_eq!(visemes.visemes.target("AA"), Some("AA"));
    }

    #[test]
    fn named_morph_targets_name_tracks_and_bind_visemes() {
        let bytes = morph_glb_with_names(
            "FACE",
            &[0.0, 1.0],
            &[0.0, 0.25, 0.5, 1.0],
            "LINEAR",
            &["FACIAL_JawOpen", "FACIAL_Viseme_AA"],
        );
        let wired = morph_tracks_from_glb(&bytes).expect("the fixture parses");
        assert_eq!(
            wired
                .morphs
                .iter()
                .map(|track| track.target.as_str())
                .collect::<Vec<_>>(),
            ["FACIAL_JawOpen", "FACIAL_Viseme_AA"]
        );
        let visemes = wired.visemes.expect("AA is a conventional phoneme");
        assert_eq!(visemes.phonemes.len(), 1);
        assert_eq!(visemes.phonemes[0].target, "AA");
        // The grouping uses the real target name: the map binds `AA` to the
        // authored facial target instead of an identity placeholder.
        assert_eq!(visemes.visemes.target("AA"), Some("FACIAL_Viseme_AA"));
    }

    #[test]
    fn short_target_name_lists_keep_the_ordinal_fallback() {
        let bytes = morph_glb_with_names(
            "FACE",
            &[0.0, 1.0],
            &[0.0, 0.25, 0.5, 1.0],
            "LINEAR",
            &["FACIAL_JawOpen"],
        );
        let wired = morph_tracks_from_glb(&bytes).expect("the fixture parses");
        assert_eq!(
            wired
                .morphs
                .iter()
                .map(|track| track.target.as_str())
                .collect::<Vec<_>>(),
            ["FACIAL_JawOpen", "FACE_morph1"]
        );
    }

    #[test]
    fn cubic_weight_channels_read_the_value_not_the_tangents() {
        // Per key the output is [in-tangents, values, out-tangents], each
        // group holding one entry per target: target 1's values are 0.1 and
        // 0.4; its tangents (0.2, 7.0, 9.0) must never be sampled.
        let values = [
            0.0, 0.0, 0.0, 0.1, 0.0, 0.2, // key 0: in, value, out
            7.0, 0.0, 0.8, 0.4, 9.0, 0.0, // key 1: in, value, out
        ];
        let bytes = morph_glb("JAW", &[0.0, 1.0], &values, "CUBICSPLINE");
        let wired = morph_tracks_from_glb(&bytes).expect("the fixture parses");
        assert_eq!(wired.morphs.len(), 2);
        let second = wired
            .morphs
            .iter()
            .find(|track| track.target == "JAW_morph1")
            .expect("second target");
        assert!((second.sample(0.0) - 0.1).abs() < 1.0e-6);
        assert!((second.sample(1.0) - 0.4).abs() < 1.0e-6);
    }

    #[test]
    fn morph_extraction_skips_malformed_and_non_finite_channels() {
        // Output shorter than one value per key: no whole stride exists.
        let ragged = morph_glb("FACE", &[0.0, 1.0], &[0.5], "LINEAR");
        let wired = morph_tracks_from_glb(&ragged).expect("document parses");
        assert!(wired.morphs.is_empty());

        // Non-finite keys and weights are dropped, the finite remainder stays.
        let hostile = morph_glb("FACE", &[f32::NAN, 1.0], &[f32::INFINITY, 0.5], "LINEAR");
        let wired = morph_tracks_from_glb(&hostile).expect("document parses");
        assert_eq!(wired.morphs.len(), 1);
        assert!(wired.morphs[0].sample(1.0).is_finite());
    }

    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    #[test]
    fn morph_extraction_is_total_on_mutated_glbs() {
        let bytes = morph_glb("FACE_AA", &[0.0, 1.0], &[0.0, 0.25, 0.5, 1.0], "LINEAR");
        let mut rng = XorShift(0x5EED_5EED);
        let mut corpus = vec![
            Vec::new(),
            bytes[..4.min(bytes.len())].to_vec(),
            bytes[..12.min(bytes.len())].to_vec(),
            bytes[..bytes.len() / 2].to_vec(),
            bytes[..bytes.len() - 1].to_vec(),
        ];
        for _ in 0..64 {
            let mut mutated = bytes.clone();
            for _ in 0..1 + (rng.next() % 6) {
                let index = (rng.next() as usize) % mutated.len();
                mutated[index] = (rng.next() & 0xFF) as u8;
            }
            corpus.push(mutated);
        }
        for candidate in &corpus {
            if let Some(wired) = morph_tracks_from_glb(candidate) {
                for track in wired.morphs {
                    for key in track.keys {
                        assert!(key.time.is_finite() && key.value.is_finite());
                    }
                }
            }
        }
    }

    #[test]
    fn shipped_bank_resolves_every_machine_state_for_player_and_cop() {
        let roots = AssetRoots::resolve(None);
        let animations = roots.legacy.join("animations");
        // The strict audit needs the full authored roster; a partial local
        // pool still exercises the fallback chains in the unit tests above.
        let complete_roster = [
            "michael_walk_mixamo.glb",
            "michael_snow_sprint.glb",
            "trevor_combat_advance.glb",
            "brad_snow_march.glb",
            "guard_hostage_reaction.glb",
            "trooper_shoot_stance.glb",
        ]
        .iter()
        .all(|file| animations.join(file).is_file());
        if !complete_roster {
            missing_assets(
                "shipped_bank_resolves_every_machine_state_for_player_and_cop",
                "the authored animation roster in game/assets/animations",
            );
            return;
        }
        let library = AssetLibrary::load(roots);
        let Some(model) = library.skinned_character.as_ref() else {
            missing_assets(
                "shipped_bank_resolves_every_machine_state_for_player_and_cop",
                "the skinned player character",
            );
            return;
        };
        for role in PedRole::ALL {
            let bank = library.ped_bank(role);
            assert!(bank.is_complete(), "{role:?}: {:?}", bank.missing());
            for state in PedClipState::MACHINE {
                let slot = bank.slot(state).expect("machine state");
                assert!(
                    slot.is_preferred(),
                    "{role:?}/{} skipped {:?}",
                    state.name(),
                    slot.skipped
                );
            }
        }
        let animator = crate::skinned::PedAnimator::from_model(model);
        assert!(
            animator.missing_required_clips().is_empty(),
            "{:?}",
            animator.missing_required_clips()
        );
        assert_eq!(
            animator.clip_name_for_state("idle"),
            Some(skinned::PED_CLIP_IDLE)
        );
        // The idle is synthesised from the pool, never claimed as authored.
        assert!(matches!(
            library.clip_origin(skinned::PED_CLIP_IDLE),
            Some(ClipOrigin::Synthesised { .. })
        ));
    }
}
