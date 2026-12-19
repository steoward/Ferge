#![allow(dead_code)]
//! Level data: static geometry, colliders, spawn points, markers and paths.
//!
//! Two sources produce the same `Level`:
//!   * [`Level::procedural`] — pure engine geometry, always available (CI path).
//!   * [`Level::load`] — a Blender-authored `level.json` + GLB meshes, when present.
//!
//! Prologue layout (metres, +Z is "into the bank", +X is right when facing the bank):
//!
//! ```text
//!   z=-360  train crossing (rails run along X)
//!   z=-320  train trigger
//!   z=-50   getaway SUV
//!   z=-14   police line-up / street shootout
//!   z=-6    sidewalk in front of the bank
//!   z= 0    bank facade
//!   z= 16   teller counter
//!   z= 36   vault door
//!   z= 40   cash piles
//!   z= 46   vault back wall
//! ```
//!
//! `#![allow(dead_code)]` is intentional: the Level type is the data contract
//! shared with the Blender pipeline, so it exposes the full schema even where the
//! mission script only touches part of it.

use std::ops::Range;

use ow_math::{Vec2, Vec3, Vec4};
use ow_physics::{Aabb, Heightfield};

use crate::geom::{self, MeshBuf};

// ---------------------------------------------------------------------------
// Landmarks. These are the single source of truth for mission scripting.
// ---------------------------------------------------------------------------

/// Player spawn, inside the lobby facing the teller counter.
pub const PLAYER_SPAWN: Vec3 = Vec3::new(0.0, 0.0, 6.0);
pub const PLAYER_SPAWN_YAW: f32 = 0.0;

/// Trevor stands between the player and the counter.
pub const TREVOR_SPAWN: Vec3 = Vec3::new(-2.4, 0.0, 9.5);
/// Brad covers the lobby from the left flank.
pub const BRAD_SPAWN: Vec3 = Vec3::new(2.6, 0.0, 9.0);

/// Hostage counter.
pub const TELLER_POS: Vec3 = Vec3::new(0.0, 0.0, 16.0);
/// Vault door plane.
pub const VAULT_DOOR_Z: f32 = 36.0;
/// Cash piles (total 179,000 — matches the "170k or more" objective).
pub const CASH_PILES: [(Vec3, u32); 3] = [
    (Vec3::new(0.0, 0.0, 40.0), 48_500),
    (Vec3::new(-3.2, 0.0, 42.2), 62_400),
    (Vec3::new(3.1, 0.0, 42.6), 68_100),
];
pub const CASH_TOTAL: u32 = 179_000;
pub const CASH_REQUIRED: u32 = 170_000;

/// Bank interior bounds (walls).
pub const INTERIOR_MIN_X: f32 = -9.0;
pub const INTERIOR_MAX_X: f32 = 9.0;
pub const INTERIOR_MIN_Z: f32 = 0.0;
pub const INTERIOR_MAX_Z: f32 = 46.0;
pub const CEILING_Y: f32 = 5.2;

/// Street geometry.
pub const ROAD_HALF_WIDTH: f32 = 12.0;
pub const ROAD_START_Z: f32 = -6.0;
pub const ROAD_END_Z: f32 = -390.0;

/// The getaway SUV.
pub const SUV_SPAWN: Vec3 = Vec3::new(0.0, 0.40, -50.0);
pub const SUV_SPAWN_YAW: f32 = std::f32::consts::PI;

/// Train crossing.
pub const TRAIN_CROSSING_Z: f32 = -360.0;
pub const TRAIN_TRIGGER: Vec3 = Vec3::new(0.0, 0.0, -320.0);
pub const TRAIN_TRIGGER_RADIUS: f32 = 14.0;

/// Where police cars park when they arrive.
pub const POLICE_ARRIVAL: [(Vec3, f32); 3] = [
    (Vec3::new(-7.5, 0.0, -14.0), 0.0),
    (Vec3::new(0.0, 0.0, -18.0), 0.0),
    (Vec3::new(7.5, 0.0, -14.0), 0.0),
];

/// Street shootout cover positions for the police.
pub const COP_COVER: [Vec3; 8] = [
    Vec3::new(-10.0, 0.0, -16.0),
    Vec3::new(-5.0, 0.0, -21.0),
    Vec3::new(0.0, 0.0, -24.0),
    Vec3::new(5.5, 0.0, -20.0),
    Vec3::new(10.5, 0.0, -16.5),
    Vec3::new(-8.0, 0.0, -27.0),
    Vec3::new(3.0, 0.0, -30.0),
    Vec3::new(-2.5, 0.0, -32.0),
];

// ---------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerKind {
    /// Walk here and press E.
    Interact,
    /// Cash pickup.
    Pickup,
    /// Vehicle entry.
    Vehicle,
    /// Volume trigger for the mission script.
    Trigger,
    /// Where police spawn.
    CopSpawn,
    /// Navigation waypoint for followers.
    Waypoint,
}

#[derive(Clone, Debug)]
pub struct Marker {
    pub name: String,
    pub kind: MarkerKind,
    pub pos: Vec3,
    pub radius: f32,
    pub yaw: f32,
    /// Free-form scalar payload (cash value, wave index, ...).
    pub value: f32,
}

impl Marker {
    pub fn new(name: &str, kind: MarkerKind, pos: Vec3, radius: f32) -> Self {
        Self {
            name: name.to_string(),
            kind,
            pos,
            radius,
            yaw: 0.0,
            value: 0.0,
        }
    }

    pub fn with_yaw(mut self, yaw: f32) -> Self {
        self.yaw = yaw;
        self
    }

    pub fn with_value(mut self, v: f32) -> Self {
        self.value = v;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColliderTag {
    /// Solid wall: blocks movement, stops bullets and supports a stance.
    Solid,
    /// Interior floor or furniture: supports a stance, blocks neither movement
    /// nor sight.
    ///
    /// A `Floor` is ground you walk on and stand on, and it is **not** cover —
    /// furniture-height floor colliders (the bank counter runs in
    /// [`Level::procedural`]) do not stop sight or fire. That is a plain design
    /// choice, not a side effect: walls and closed [`ColliderTag::Door`]s are the
    /// cover. The ground plane is not affected, because the floor slabs baked into
    /// the heightfield are tested by the terrain raycast, which is a separate
    /// surface.
    Floor,
    /// Door that can be opened by the script: stops sight, and stops neither
    /// movement nor a stance — a closed door never blocked a walk (see
    /// [`ColliderTag::blocks_movement`]). The script opens it by retagging it
    /// [`ColliderTag::OpenDoor`] (see `mission::open_vault`).
    Door,
    /// A door the script has opened: standable, but neither solid nor opaque.
    ///
    /// A separate tag from [`ColliderTag::Floor`] on purpose, and the purpose is
    /// vocabulary, not a bug fix: it stops "an opened door" and "a floor" from
    /// sharing one tag, so making furniture opaque later cannot silently make a
    /// doorway opaque. Nothing about the shipped level changes: at `b3c1a09` a
    /// `Floor` was already not cover (`blocks_rays` was `Solid | Door`), so the
    /// vault doorway was already see-through once wave 18 gave the raycast a tag
    /// filter. The state transition is `Door -> OpenDoor` and only the script
    /// performs it.
    OpenDoor,
}

impl ColliderTag {
    /// Every variant, in documentation order.
    ///
    /// The matrix test walks this, so a new variant cannot be added while the
    /// documented answer table keeps saying nothing about it. It is also the list
    /// [`Self::schema_name`] is total over.
    pub const ALL: [ColliderTag; 4] = [
        ColliderTag::Solid,
        ColliderTag::Floor,
        ColliderTag::Door,
        ColliderTag::OpenDoor,
    ];

    /// The name this tag is written as in a level manifest and in
    /// `prologue/assets/schema/level.schema.json`.
    ///
    /// One definition site for the wire name: the loader parses with
    /// [`Self::from_schema_name`], and a test checks that the schema's tag enum
    /// lists exactly these names — so the schema cannot reject a value the loader
    /// accepts.
    pub fn schema_name(self) -> &'static str {
        match self {
            ColliderTag::Solid => "solid",
            ColliderTag::Floor => "floor",
            ColliderTag::Door => "door",
            ColliderTag::OpenDoor => "open_door",
        }
    }

    /// Inverse of [`Self::schema_name`]; `None` for a name no variant owns.
    pub fn from_schema_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.schema_name() == name)
    }

    /// Whether a collider with this tag is a surface a capsule can stand on.
    ///
    /// This is the vertical-support set: [`crate::collision`] resolves landings
    /// against it and [`Level::ground_height`] reports it. A closed `Door` is
    /// excluded — standing on a closed door is not standing on ground — while an
    /// opened one ([`ColliderTag::OpenDoor`]) is included, so that the door box
    /// still standing in the doorway is walkable ground when the script opens it.
    ///
    /// What that means concretely: `mission::open_vault` deletes the door's
    /// geometry but *keeps* its collider, so after the vault opens the 3.6 m box
    /// is still there. A capsule whose feet are inside `(0.0, 3.6)` gets snapped
    /// onto its top and `Level::ground_height` reports 3.6 over the doorway, which
    /// is what lets `cover_candidate` ground a cop in the opening. That is not new
    /// — it is exactly what the old `Door -> Floor` retag did — and it is intended:
    /// the alternative is a hole in the floor probe where the door used to be.
    pub fn supports_stance(self) -> bool {
        match self {
            ColliderTag::Solid | ColliderTag::Floor | ColliderTag::OpenDoor => true,
            ColliderTag::Door => false,
        }
    }

    /// Whether a collider with this tag blocks a horizontal move.
    ///
    /// Walls only — and note what that has always meant for doors: **a closed
    /// door never blocked movement**. The "you cannot get into the vault while it
    /// is shut" property does not live here; the mission gates the vault with
    /// prompts and markers, and the only thing the closed door blocks is sight and
    /// fire. Do not "fix" this by making `Door` solid: the doorway is walked
    /// through on purpose while the script is still animating the blast.
    pub fn blocks_movement(self) -> bool {
        match self {
            ColliderTag::Solid => true,
            ColliderTag::Floor | ColliderTag::Door | ColliderTag::OpenDoor => false,
        }
    }

    /// Whether a collider with this tag stops a line-of-sight or bullet ray.
    ///
    /// Walls and closed doors do; floors and opened doors do not — a `Floor` as
    /// a design choice (it is ground, not cover), an `OpenDoor` because the
    /// doorway it stands in has to stay passable. This is the only one of the
    /// three predicates that distinguishes a closed door from an open one, so it
    /// is the whole of the "the vault is shut" contract. Downward sight lines
    /// still stop at the ground: the floor slabs that carry terrain are baked into
    /// the heightfield, which the raycast tests separately from the collider set.
    pub fn blocks_rays(self) -> bool {
        match self {
            ColliderTag::Solid | ColliderTag::Door => true,
            ColliderTag::Floor | ColliderTag::OpenDoor => false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BoxCollider {
    pub center: Vec3,
    pub half: Vec3,
    pub tag: ColliderTag,
    /// Optional link to a script object (door, train car…).
    pub id: u8,
}

impl BoxCollider {
    pub fn solid(center: Vec3, half: Vec3) -> Self {
        Self { center, half, tag: ColliderTag::Solid, id: 0 }
    }

    pub fn floor(center: Vec3, half: Vec3) -> Self {
        Self { center, half, tag: ColliderTag::Floor, id: 0 }
    }

    pub fn min(&self) -> Vec3 {
        self.center - self.half
    }

    pub fn max(&self) -> Vec3 {
        self.center + self.half
    }

    pub fn contains(&self, p: Vec3, pad: f32) -> bool {
        p.x >= self.center.x - self.half.x - pad
            && p.x <= self.center.x + self.half.x + pad
            && p.y >= self.center.y - self.half.y - pad
            && p.y <= self.center.y + self.half.y + pad
            && p.z >= self.center.z - self.half.z - pad
            && p.z <= self.center.z + self.half.z + pad
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureSlot {
    /// Interior bank materials (vault suite).
    Bank = 0,
    /// Exterior street / snow materials.
    Snow = 1,
    /// Real GTA V cash-depot atlas built by import_realbank.py.
    RealBank = 2,
}

#[derive(Clone, Debug)]
pub struct CameraKey {
    pub t: f32,
    pub pos: Vec3,
    pub look: Vec3,
    pub fov: f32,
}

#[derive(Clone, Debug, Default)]
pub struct CameraPath {
    pub name: String,
    pub keys: Vec<CameraKey>,
}

impl CameraPath {
    pub fn sample(&self, t: f32) -> Option<(Vec3, Vec3, f32)> {
        if self.keys.is_empty() {
            return None;
        }
        if t <= self.keys[0].t {
            let k = &self.keys[0];
            return Some((k.pos, k.look, k.fov));
        }
        let last = self.keys.last().unwrap();
        if t >= last.t {
            return Some((last.pos, last.look, last.fov));
        }
        for w in self.keys.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            if t >= a.t && t <= b.t {
                let span = (b.t - a.t).max(1e-5);
                let u = (t - a.t) / span;
                let e = u * u * (3.0 - 2.0 * u); // smoothstep
                return Some((
                    a.pos.lerp(&b.pos, e),
                    a.look.lerp(&b.look, e),
                    a.fov + (b.fov - a.fov) * e,
                ));
            }
        }
        Some((last.pos, last.look, last.fov))
    }
}

/// One draw batch: a mesh plus the material it is rendered with.
#[derive(Clone)]
pub struct StaticBatch {
    pub name: String,
    pub texture: TextureSlot,
    pub mesh: MeshBuf,
    pub metallic: f32,
    pub roughness: f32,
    /// 2 = interior vault, 1 = blizzard exterior, 0 = dusk exterior.
    pub env_mode: i32,
}

#[derive(Clone)]
pub struct Level {
    pub source: LevelSource,
    pub batches: Vec<StaticBatch>,
    pub colliders: Vec<BoxCollider>,
    pub markers: Vec<Marker>,
    pub camera_paths: Vec<CameraPath>,
    /// Pursuit route for the getaway (world-space waypoints along the street).
    pub getaway_path: Vec<Vec3>,
    pub enemy_path: Vec<Vec3>,
    pub companion_route: Vec<Vec3>,
    /// Axis-aligned world bounds: the authority on where the level ends.
    ///
    /// Terrain queries clamp to them, the collision fingerprint hashes them and
    /// the renderer fits its light volume to them.
    /// [`crate::level_data::load_from_json`] bounds them by the level's own
    /// geometry: by default the exact union of the manifest's colliders and
    /// static vertices. A manifest may instead declare an explicit
    /// `bounds { min, max }` box, which must be finite, ordered
    /// (`min <= max` on every axis) and contain that geometry union; it is then
    /// honoured exactly as written -- margins included, never unioned with the
    /// geometry and never silently clamped. A declaration that breaks one of
    /// those rules is rejected with
    /// [`crate::level_data::LevelDataError::Bounds`], not repaired.
    /// [`Level::procedural`] starts from a literal envelope and widens it with
    /// [`Level::fit_bounds_to_geometry`], which only ever grows a box.
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    /// Walkable ground surface sampled from the level's floor geometry.
    ///
    /// `None` when the level has no floor colliders (or before
    /// [`Level::rebuild_terrain`] has run). The samples are encapsulated in a
    /// [`GroundField`] whose signature covers every height and coverage flag,
    /// so replacing it through this field is still detected by the collision
    /// index fingerprint.
    ///
    /// A single-valued field cannot represent stacked floors: it stores the
    /// *lowest* overlapping floor top (the base ground), while upper floors
    /// remain in [`Level::colliders`] for capsule/ray queries.
    pub terrain: Option<GroundField>,
    /// Monotonic revision of [`Level::terrain`], bumped by [`Level::set_terrain`].
    /// Kept alongside the content signature for callers that want a cheap
    /// change counter.
    pub terrain_revision: u64,
}

/// A ground heightfield plus its per-sample validity mask and content hash.
///
/// Wraps [`Heightfield`] so the raw samples cannot be mutated behind the
/// level's back: a `GroundField` is only built through [`GroundField::new`] /
/// [`GroundField::with_coverage`], which sanitize non-finite heights into holes
/// and hash every sample. [`Level::terrain`] stores this type, so cached
/// collision state can be keyed on [`GroundField::signature`] in O(1).
#[derive(Clone, Debug)]
pub struct GroundField {
    field: Heightfield,
    /// `true` where floor geometry actually covers the sample. A cell is only
    /// queryable when all four of its corners are covered, so floor edges do
    /// not manufacture interpolated ramps over voids.
    coverage: Vec<bool>,
    signature: u64,
}

impl GroundField {
    /// Wraps a heightfield whose samples are all considered covered.
    pub fn new(field: Heightfield) -> Self {
        let coverage = vec![true; field.heights.len()];
        Self::with_coverage(field, coverage)
    }

    /// Wraps a heightfield with an explicit per-sample coverage mask.
    ///
    /// Non-finite heights are turned into holes (height 0, uncovered) rather
    /// than poisoning interpolation and normals.
    pub fn with_coverage(mut field: Heightfield, mut coverage: Vec<bool>) -> Self {
        assert_eq!(
            coverage.len(),
            field.heights.len(),
            "coverage must match the heightfield sample count"
        );
        for (h, covered) in field.heights.iter_mut().zip(coverage.iter_mut()) {
            if !h.is_finite() {
                *h = 0.0;
                *covered = false;
            }
        }
        let signature = Self::signature_of(&field, &coverage);
        Self {
            field,
            coverage,
            signature,
        }
    }

    /// FNV-1a over every sample, the coverage mask and the grid shape.
    fn signature_of(field: &Heightfield, coverage: &[bool]) -> u64 {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut hash = FNV_OFFSET;
        let mut mix = |value: u64| {
            hash ^= value;
            hash = hash.wrapping_mul(FNV_PRIME);
        };
        mix(field.resolution as u64);
        mix(field.cell_size.to_bits() as u64);
        mix(field.origin.x.to_bits() as u64);
        mix(field.origin.z.to_bits() as u64);
        for &h in &field.heights {
            mix(h.to_bits() as u64);
        }
        for &c in coverage {
            mix(u64::from(c));
        }
        hash
    }

    /// Content hash of the field; changes whenever any sample or coverage
    /// flag changes.
    pub fn signature(&self) -> u64 {
        self.signature
    }

    /// The underlying heightfield (read-only; samples live behind this type).
    pub fn heightfield(&self) -> &Heightfield {
        &self.field
    }

    /// Width of the field along both axes, in metres.
    pub fn extent(&self) -> f32 {
        self.field.extent()
    }

    /// Coverage flag of one sample.
    pub fn sample_covered(&self, ix: usize, iz: usize) -> bool {
        if self.field.resolution == 0 {
            return false;
        }
        let ix = ix.min(self.field.resolution - 1);
        let iz = iz.min(self.field.resolution - 1);
        // The coverage mask can be shorter than resolution^2 when a public-field
        // `Heightfield` was built without `Heightfield::new`; index bounds are
        // checked (and the row multiply cannot overflow).
        iz.checked_mul(self.field.resolution)
            .and_then(|row| row.checked_add(ix))
            .and_then(|index| self.coverage.get(index))
            .copied()
            .unwrap_or(false)
    }

    /// Whether the wrapped grid has a shape that can be indexed safely.
    ///
    /// [`Heightfield`]'s fields are public, so a struct literal can bypass
    /// [`Heightfield::new`]'s validation. Queries on such a grid must degrade to
    /// holes instead of underflowing `resolution - 1`/`- 2`, dividing by a
    /// non-finite cell size, or panicking inside `f32::clamp`.
    fn grid_valid(&self) -> bool {
        self.field.resolution >= 2
            && self.field.cell_size.is_finite()
            && self.field.cell_size > 0.0
    }

    /// Cell index plus in-cell coordinates, matching the heightfield layout.
    fn cell_coords(&self, x: f32, z: f32) -> Option<(usize, usize, f32, f32)> {
        if !self.grid_valid() {
            return None;
        }
        let extent = self.field.extent();
        let lx = x - self.field.origin.x;
        let lz = z - self.field.origin.z;
        let epsilon = self.field.cell_size * 1.0e-3;
        if !lx.is_finite()
            || !lz.is_finite()
            || lx < -epsilon
            || lx > extent + epsilon
            || lz < -epsilon
            || lz > extent + epsilon
        {
            return None;
        }
        let lx = lx.clamp(0.0, extent);
        let lz = lz.clamp(0.0, extent);
        let last_cell = (self.field.resolution - 2) as f32;
        let gx = lx / self.field.cell_size;
        let gz = lz / self.field.cell_size;
        let ix = gx.floor().min(last_cell) as usize;
        let iz = gz.floor().min(last_cell) as usize;
        Some((ix, iz, gx - ix as f32, gz - iz as f32))
    }

    /// Whether all four corners of a cell have real samples; mixed cells are
    /// treated as holes so interpolation never bridges a gap.
    pub fn cell_covered(&self, ix: usize, iz: usize) -> bool {
        // Saturating: extreme indices must clamp inside `sample_covered`, not
        // overflow the corner offsets.
        let (x1, z1) = (ix.saturating_add(1), iz.saturating_add(1));
        self.sample_covered(ix, iz)
            && self.sample_covered(x1, iz)
            && self.sample_covered(ix, z1)
            && self.sample_covered(x1, z1)
    }

    /// Triangle-interpolated height at world XZ, or `None` over a hole.
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let (ix, iz, _, _) = self.cell_coords(x, z)?;
        if !self.cell_covered(ix, iz) {
            return None;
        }
        self.field.height_at(x, z).filter(|h| h.is_finite())
    }

    /// Surface normal at world XZ, or `None` over a hole.
    pub fn normal_at(&self, x: f32, z: f32) -> Option<Vec3> {
        let (ix, iz, _, _) = self.cell_coords(x, z)?;
        if !self.cell_covered(ix, iz) {
            return None;
        }
        self.field
            .normal_at(x, z)
            .filter(|n| n.x.is_finite() && n.y.is_finite() && n.z.is_finite())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelSource {
    Procedural,
    Blender,
}

impl std::fmt::Display for LevelSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LevelSource::Procedural => write!(f, "procedural"),
            LevelSource::Blender => write!(f, "blender"),
        }
    }
}

impl Level {
    /// Attempts to load a Blender-authored level, falling back to procedural.
    pub fn load(assets_root: &std::path::Path) -> Self {
        match crate::level_data::load_from_json(assets_root) {
            Ok(Some(level)) => {
                println!("[LEVEL] Loaded Blender-authored level from {}", assets_root.display());
                level
            }
            Ok(None) => {
                println!("[LEVEL] No level.json found — building procedural Ludendorff");
                Self::procedural()
            }
            Err(e) => {
                eprintln!("[LEVEL] level.json rejected ({}), using procedural", e);
                Self::procedural()
            }
        }
    }

    pub fn batch(&self, name: &str) -> Option<&StaticBatch> {
        self.batches.iter().find(|b| b.name == name)
    }

    pub fn marker(&self, name: &str) -> Option<&Marker> {
        self.markers.iter().find(|m| m.name == name)
    }

    pub fn markers_of(&self, kind: MarkerKind) -> impl Iterator<Item = &Marker> {
        self.markers.iter().filter(move |m| m.kind == kind)
    }

    pub fn camera_path(&self, name: &str) -> Option<&CameraPath> {
        self.camera_paths.iter().find(|p| p.name == name)
    }

    pub fn total_triangles(&self) -> usize {
        self.batches.iter().map(|b| b.mesh.tri_count()).sum()
    }

    /// Highest walkable surface under a probe point.
    ///
    /// `ground_height(point, max_step)` is the historical probe: the highest
    /// collider *or* terrain surface at or below `point.y + max_step`. It is
    /// Y-filtered and sees every collider tag.
    ///
    /// This is deliberately distinct from [`Level::terrain_height`], which is
    /// the terrain surface at world XZ and ignores colliders and Y. The two
    /// used to share this name through a `(x, z)` overload; that overload was
    /// removed because the forms answer different questions and mixing them
    /// silently produced wrong ground. Call `terrain_height` directly when
    /// that is what you mean.
    pub fn ground_height<A, B>(&self, a: A, b: B) -> Option<f32>
    where
        (A, B): GroundProbe,
    {
        (a, b).ground(self)
    }

    /// Collider + terrain probe behind `ground_height(point, max_step)`.
    ///
    /// Only tags that support a stance count ([`ColliderTag::supports_stance`]),
    /// the same set [`crate::collision::ground_below`] uses: a door top is a
    /// door, not ground, so a closed door is never a place to stand.
    fn ground_height_with_step(&self, p: Vec3, max_step: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        for c in &self.colliders {
            if !c.tag.supports_stance() {
                continue;
            }
            if !c.contains(Vec3::new(p.x, c.center.y, p.z), 0.0) {
                continue;
            }
            let top = c.max().y;
            if top <= p.y + max_step {
                best = Some(best.map_or(top, |b: f32| b.max(top)));
            }
        }
        if let Some(h) = self.terrain_height(p.x, p.z) {
            if h <= p.y + max_step {
                best = Some(best.map_or(h, |b: f32| b.max(h)));
            }
        }
        best
    }

    /// Height of the terrain surface at world XZ, when a heightfield exists,
    /// the position is inside the level bounds and the sample cell is covered.
    ///
    /// The level bounds are the single authority on where ground exists. The
    /// heightfield footprint may overshoot them (it is square, sized from the
    /// larger bounds span), so [`crate::collision::raycast_level`] clips its
    /// terrain march to the same rectangle; both read the same bounds, so a
    /// terrain ray never reports ground where this query reports "no ground".
    pub fn terrain_height(&self, x: f32, z: f32) -> Option<f32> {
        if x < self.bounds_min.x
            || x > self.bounds_max.x
            || z < self.bounds_min.z
            || z > self.bounds_max.z
        {
            return None;
        }
        self.terrain.as_ref()?.height_at(x, z)
    }

    /// Upward normal of the terrain surface at world XZ.
    ///
    /// Same bounds rule as [`Level::terrain_height`].
    pub fn ground_normal(&self, x: f32, z: f32) -> Option<Vec3> {
        if x < self.bounds_min.x
            || x > self.bounds_max.x
            || z < self.bounds_min.z
            || z > self.bounds_max.z
        {
            return None;
        }
        self.terrain.as_ref()?.normal_at(x, z)
    }

    /// Replaces the ground heightfield and bumps [`Self::terrain_revision`].
    pub fn set_terrain(&mut self, terrain: Option<GroundField>) {
        self.terrain = terrain;
        self.terrain_revision = self.terrain_revision.wrapping_add(1);
    }

    /// Rebuilds the walkable ground heightfield from the level's floor
    /// colliders.
    ///
    /// The field covers the level bounds on a ~1 m grid. Each sample keeps the
    /// *lowest* `Floor` collider top covering it and is marked uncovered when
    /// nothing covers it: the field is the base ground, upper floors stay in
    /// the collider set, and voids are never mistaken for a y=0 plane. Levels
    /// without floor colliders get no terrain, so every query falls back to
    /// the collider set.
    pub fn rebuild_terrain(&mut self) {
        /// Preferred sample spacing in metres.
        const CELL: f32 = 1.0;
        /// Memory guard for pathological level bounds.
        const MAX_RESOLUTION: usize = 1025;

        let (min, max) = (self.bounds_min, self.bounds_max);
        if !(min.x.is_finite() && min.z.is_finite() && max.x.is_finite() && max.z.is_finite())
            || max.x <= min.x
            || max.z <= min.z
        {
            eprintln!("[LEVEL] invalid terrain bounds {min:?}..{max:?}; terrain disabled");
            self.set_terrain(None);
            return;
        }
        let span = (max.x - min.x).max(max.z - min.z);
        let wanted = (span / CELL).ceil();
        if !wanted.is_finite() {
            self.set_terrain(None);
            return;
        }
        let resolution = (wanted as usize)
            .saturating_add(1)
            .clamp(2, MAX_RESOLUTION);
        if wanted > (MAX_RESOLUTION - 1) as f32 {
            eprintln!(
                "[LEVEL] terrain span {span:.1} m exceeds the {MAX_RESOLUTION}-sample budget; \
                 resolution clamped (cell ~{:.1} m)",
                span / (MAX_RESOLUTION - 1) as f32
            );
        }
        let cell_size = span / (resolution - 1) as f32;
        let origin = Vec3::new(min.x, 0.0, min.z);

        // `Floor` only, deliberately: the heightfield is the ground *plane*, and
        // an `OpenDoor` is a standable box standing where a floor is not — it is
        // not ground. Baking it would make the heightfield depend on mission
        // state, and would claim floor over the doorway wherever nothing else
        // covers it. Note what this filter is *not* guarding against: it does not
        // change the shipped numbers. `rebuild_terrain` keeps the **lowest** top
        // per cell (`if top < heights[i]` below), the door box is 3.6 m tall and
        // both shipped sources carry a y = 0.0 slab spanning the doorway, so
        // `min(0.0, 3.6) = 0.0` either way. The pin for the real reason is
        // `terrain_bake_ignores_an_open_door`, which uses a synthetic level
        // precisely because the shipped geometry masks the difference.
        let floors: Vec<&BoxCollider> = self
            .colliders
            .iter()
            .filter(|c| c.tag == ColliderTag::Floor)
            .collect();
        if floors.is_empty() {
            self.set_terrain(None);
            return;
        }

        // Paint each floor rectangle instead of testing every sample against
        // every floor: O(samples + covered area) rather than O(samples × floors).
        let cells = resolution * resolution;
        let mut heights = vec![f32::INFINITY; cells];
        let mut coverage = vec![false; cells];
        let last = (resolution - 1) as f32;
        for c in floors {
            let (cmin, cmax) = (c.min(), c.max());
            let top = cmax.y;
            if !top.is_finite()
                || !cmin.x.is_finite()
                || !cmax.x.is_finite()
                || !cmin.z.is_finite()
                || !cmax.z.is_finite()
            {
                continue;
            }
            let lo_x = ((cmin.x - origin.x) / cell_size).ceil().max(0.0);
            let hi_x = ((cmax.x - origin.x) / cell_size).floor().min(last);
            let lo_z = ((cmin.z - origin.z) / cell_size).ceil().max(0.0);
            let hi_z = ((cmax.z - origin.z) / cell_size).floor().min(last);
            if lo_x > hi_x || lo_z > hi_z {
                continue;
            }
            for iz in lo_z as usize..=hi_z as usize {
                let row = iz * resolution;
                for ix in lo_x as usize..=hi_x as usize {
                    let i = row + ix;
                    coverage[i] = true;
                    if top < heights[i] {
                        heights[i] = top;
                    }
                }
            }
        }
        for i in 0..cells {
            if !coverage[i] {
                heights[i] = 0.0;
            }
        }
        self.set_terrain(Some(GroundField::with_coverage(
            Heightfield::new(origin, resolution, cell_size, heights),
            coverage,
        )));
    }

    // -----------------------------------------------------------------------
    // Procedural Ludendorff
    // -----------------------------------------------------------------------

    /// A level with no content at all: no batches, colliders, markers, camera
    /// paths or navigation polylines, a degenerate envelope at the origin and
    /// no terrain.
    ///
    /// This is the base the revision-2 district loader builds from, where the
    /// manifest defines the whole world. Revision-1 loading deliberately keeps
    /// [`Level::procedural`] as its base instead, because its historical
    /// behaviour is that a manifest only *replaces* the parts it authors.
    pub fn empty() -> Self {
        Self {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders: Vec::new(),
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            terrain: None,
            terrain_revision: 0,
        }
    }

    pub fn procedural() -> Self {
        let mut level = Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders: Vec::new(),
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            // Envelope only: `fit_bounds_to_geometry` grows this to contain the
            // geometry built below, so the rectangle always covers the ground
            // the terrain queries are clamped to.
            bounds_min: Vec3::new(-200.0, -2.0, -400.0),
            bounds_max: Vec3::new(200.0, 40.0, 60.0),
            terrain: None,
            terrain_revision: 0,
        };

        let mut bank = MeshBuf::new();
        let mut snow = MeshBuf::new();
        let mut props = MeshBuf::new();
        let mut door = MeshBuf::new();

        build_bank_interior(&mut bank, &mut level.colliders);
        build_bank_exterior(&mut bank, &mut snow, &mut level.colliders);
        build_street(&mut snow, &mut props, &mut level.colliders);
        build_town(&mut snow, &mut level.colliders);
        build_train_crossing(&mut snow, &mut props, &mut level.colliders);
        build_vault_door(&mut props, &mut door, &mut level.colliders);
        build_street_props(&mut props, &mut level.colliders);

        // Cash bundles live in one batch each so the mission can delete a pile
        // the moment it is collected.
        for (i, (pos, _)) in CASH_PILES.iter().enumerate() {
            let mut pile = MeshBuf::new();
            build_cash_pile(&mut pile, *pos);
            level.batches.push(StaticBatch {
                name: format!("cash_{}", i),
                texture: TextureSlot::Bank,
                mesh: pile,
                metallic: 0.05,
                roughness: 0.75,
                env_mode: 2,
            });
        }

        level.batches.push(StaticBatch {
            name: "bank".into(),
            texture: TextureSlot::Bank,
            mesh: bank,
            metallic: 0.10,
            roughness: 0.72,
            env_mode: 2,
        });
        level.batches.push(StaticBatch {
            name: "street".into(),
            texture: TextureSlot::Snow,
            mesh: snow,
            metallic: 0.02,
            roughness: 0.90,
            env_mode: 1,
        });
        level.batches.push(StaticBatch {
            name: "props".into(),
            texture: TextureSlot::Bank,
            mesh: props,
            metallic: 0.55,
            roughness: 0.42,
            env_mode: 1,
        });
        level.batches.push(StaticBatch {
            name: "vault_door".into(),
            texture: TextureSlot::Bank,
            mesh: door,
            metallic: 0.65,
            roughness: 0.35,
            env_mode: 2,
        });

        level.markers = build_markers();
        level.camera_paths = build_camera_paths();
        level.getaway_path = vec![
            Vec3::new(0.0, 0.0, -50.0),
            Vec3::new(0.0, 0.0, -90.0),
            Vec3::new(-1.5, 0.0, -140.0),
            Vec3::new(1.5, 0.0, -200.0),
            Vec3::new(0.0, 0.0, -260.0),
            Vec3::new(0.0, 0.0, -320.0),
            Vec3::new(0.0, 0.0, -345.0),
        ];
        level.enemy_path = vec![
            Vec3::new(-6.0, 0.0, -18.0),
            Vec3::new(-3.0, 0.0, -24.0),
            Vec3::new(1.0, 0.0, -28.0),
            Vec3::new(5.0, 0.0, -22.0),
        ];
        level.companion_route = vec![
            Vec3::new(-2.4, 0.0, 9.5),
            Vec3::new(-2.0, 0.0, 14.5),
            Vec3::new(-3.0, 0.0, 20.0),
            Vec3::new(-2.0, 0.0, 30.0),
            Vec3::new(-2.4, 0.0, 38.0),
        ];

        // The declared bounds follow the geometry that was just built: the
        // street slab reaches x = ±220, past the literal 200 above.
        level.fit_bounds_to_geometry();
        // Ground surface for collision and actor grounding, sampled from the
        // floor geometry that was just built.
        level.rebuild_terrain();

        level
    }

    /// Grows the level bounds so they contain every collider and static vertex.
    ///
    /// The bounds are the authority on where the world ends: terrain queries are
    /// clamped to them ([`Level::terrain_height`]), the collision fingerprint
    /// hashes them and the renderer fits its light volume to them. This method
    /// only ever widens the current box -- it takes the per-axis union with the
    /// geometry, so it can never shrink or replace an existing envelope -- and a
    /// level with no finite geometry keeps its envelope untouched. Authored
    /// margins (headroom above the level, padding around it) therefore survive
    /// a direct call.
    ///
    /// It is a growth operation, not the definition of the envelope: when
    /// [`crate::level_data::load_from_json`] calls it, it starts from an empty
    /// (`+inf`/`-inf`) box so the result is geometry-tight, and a manifest that
    /// declares `bounds` replaces that result exactly after validation instead
    /// of growing it. Hand-authored literals drift from the geometry they
    /// describe -- the street's snow slab spans x = ±220 while
    /// [`Level::procedural`] declared 200 -- and a terrain raycast, which walks
    /// the heightfield footprint painted from that slab, then reported ground in
    /// the overlap band where the point query reported none.
    pub fn fit_bounds_to_geometry(&mut self) {
        let Some((min, max)) = geometry_bounds(&self.colliders, &self.batches) else {
            return;
        };
        self.bounds_min = Vec3::new(
            self.bounds_min.x.min(min.x),
            self.bounds_min.y.min(min.y),
            self.bounds_min.z.min(min.z),
        );
        self.bounds_max = Vec3::new(
            self.bounds_max.x.max(max.x),
            self.bounds_max.y.max(max.y),
            self.bounds_max.z.max(max.z),
        );
    }
}

// ---------------------------------------------------------------------------
// District sectors
// ---------------------------------------------------------------------------
//
// A revision-2 manifest describes a district as a set of disjoint sectors.
// The flattened `Level` stays exactly the type it always was (so every existing
// consumer keeps compiling); a `District` pairs it with the sector metadata and
// the road/sidewalk graphs. Sectors index into the level's own vectors instead
// of copying them.

/// Kind of a [`SpawnPoint`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnKind {
    /// Where the player starts.
    Player,
    /// A companion or follower.
    Companion,
    /// A drivable vehicle.
    Vehicle,
    /// A police responder.
    Police,
}

impl SpawnKind {
    /// Every variant, in documentation order.
    pub const ALL: [SpawnKind; 4] = [
        SpawnKind::Player,
        SpawnKind::Companion,
        SpawnKind::Vehicle,
        SpawnKind::Police,
    ];

    /// The name this kind is written as in a manifest and in
    /// `prologue/assets/schema/level.schema.json`.
    pub fn schema_name(self) -> &'static str {
        match self {
            SpawnKind::Player => "player",
            SpawnKind::Companion => "companion",
            SpawnKind::Vehicle => "vehicle",
            SpawnKind::Police => "police",
        }
    }

    /// Inverse of [`Self::schema_name`]; `None` for a name no variant owns.
    pub fn from_schema_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.schema_name() == name)
    }
}

/// A named place an actor or vehicle can enter the district at.
#[derive(Clone, Debug)]
pub struct SpawnPoint {
    pub name: String,
    pub kind: SpawnKind,
    pub pos: Vec3,
    pub yaw: f32,
}

/// A doorway that links one sector to another.
#[derive(Clone, Debug)]
pub struct Portal {
    /// Unique name across the district.
    pub name: String,
    /// Doorway plane centre on this sector's side.
    pub from: Vec3,
    /// Arrival point on the target sector's side.
    pub to: Vec3,
    /// Name of the sector this portal leads to. The loader rejects a portal
    /// whose target is not a sector of the same manifest.
    pub target: String,
    /// Trigger radius around [`Portal::from`], in metres.
    pub radius: f32,
}

/// A node of a road or sidewalk graph.
#[derive(Clone, Debug, PartialEq)]
pub struct NavNode {
    pub name: String,
    pub pos: Vec3,
}

/// A directed link between two [`NavNode`]s, stored as node indices.
#[derive(Clone, Debug, PartialEq)]
pub struct NavEdge {
    pub from: usize,
    pub to: usize,
    /// Corridor width in metres.
    pub width: f32,
}

/// A named road or sidewalk graph.
///
/// The manifest writes nodes by name; the loader resolves every edge endpoint
/// to an index and rejects an edge that names a node the graph does not have.
#[derive(Clone, Debug, Default)]
pub struct NavGraph {
    pub nodes: Vec<NavNode>,
    pub edges: Vec<NavEdge>,
}

impl NavGraph {
    /// Node index and node for a name, if present.
    pub fn node(&self, name: &str) -> Option<(usize, &NavNode)> {
        self.nodes
            .iter()
            .enumerate()
            .find(|(_, node)| node.name == name)
    }

    pub fn node_at(&self, index: usize) -> Option<&NavNode> {
        self.nodes.get(index)
    }

    /// Outgoing edges of a node.
    pub fn edges_from(&self, index: usize) -> impl Iterator<Item = &NavEdge> + '_ {
        self.edges.iter().filter(move |edge| edge.from == index)
    }

    /// `(target node, corridor width)` for every outgoing edge.
    pub fn neighbors(&self, index: usize) -> impl Iterator<Item = (usize, f32)> + '_ {
        self.edges_from(index).map(|edge| (edge.to, edge.width))
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// One spatial block of a multi-sector district.
///
/// A `Sector` is a view into the flattened [`Level`] a district manifest
/// produces: the ranges index the level's own vectors, so the geometry exists
/// exactly once. Load one with
/// [`crate::level_data::load_district_from_json`]; a historical revision-1
/// manifest comes back as a single sector named `"street"`.
///
/// Sectors are spatial partitions. The loader rejects a district whose sector
/// envelopes strictly overlap (touching faces are allowed), so
/// [`Sector::contains`] answers for at most one sector per point.
#[derive(Clone, Debug)]
pub struct Sector {
    /// Unique sector name, as written in the manifest.
    pub name: String,
    /// Envelope of this sector's own colliders and static vertices, or `None`
    /// when it carries no finite geometry. Derived from the geometry, never
    /// declared.
    pub bounds: Option<Aabb>,
    /// Range of [`Level::batches`] owned by this sector.
    pub batches: Range<usize>,
    /// Range of [`Level::colliders`] owned by this sector.
    pub colliders: Range<usize>,
    /// Range of [`Level::markers`] owned by this sector.
    pub markers: Range<usize>,
    /// Named actor/vehicle spawn points.
    pub spawn_points: Vec<SpawnPoint>,
    /// Doorways into other sectors.
    pub portals: Vec<Portal>,
}

impl Sector {
    /// Whether `p` lies inside this sector's geometry envelope.
    pub fn contains(&self, p: Vec3) -> bool {
        self.bounds.as_ref().is_some_and(|bounds| bounds.contains(p))
    }

    /// This sector's draw batches inside `level`.
    ///
    /// Returns an empty slice when the ranges no longer fit `level` (the level
    /// was mutated after loading), never a panic.
    pub fn batches<'a>(&self, level: &'a Level) -> &'a [StaticBatch] {
        level.batches.get(self.batches.clone()).unwrap_or(&[])
    }

    /// This sector's colliders inside `level`; empty when the range is stale.
    pub fn colliders<'a>(&self, level: &'a Level) -> &'a [BoxCollider] {
        level.colliders.get(self.colliders.clone()).unwrap_or(&[])
    }

    /// This sector's markers inside `level`; empty when the range is stale.
    pub fn markers<'a>(&self, level: &'a Level) -> &'a [Marker] {
        level.markers.get(self.markers.clone()).unwrap_or(&[])
    }

    pub fn spawn_point(&self, name: &str) -> Option<&SpawnPoint> {
        self.spawn_points.iter().find(|spawn| spawn.name == name)
    }

    pub fn portal(&self, name: &str) -> Option<&Portal> {
        self.portals.iter().find(|portal| portal.name == name)
    }
}

/// A multi-sector level: the flattened [`Level`] plus the sector metadata and
/// the road/sidewalk graphs a revision-2 district manifest declares.
#[derive(Clone)]
pub struct District {
    /// The flattened world. Every sector's batches, colliders and markers are
    /// in here, in sector declaration order.
    pub level: Level,
    pub sectors: Vec<Sector>,
    pub road_graph: NavGraph,
    pub sidewalk_graph: NavGraph,
}

impl District {
    /// Wraps one historical (revision-1) level as a single sector.
    ///
    /// Revision-1 manifests know nothing about sectors, so the whole street is
    /// one sector named `name`; its bounds are the level's geometry union (not
    /// a declared envelope, which is a property of the level, not of the
    /// geometry inside it).
    pub fn single_sector(level: Level, name: &str) -> Self {
        let bounds = geometry_bounds(&level.colliders, &level.batches)
            .map(|(min, max)| Aabb::new(min, max));
        let sector = Sector {
            name: name.to_string(),
            bounds,
            batches: 0..level.batches.len(),
            colliders: 0..level.colliders.len(),
            markers: 0..level.markers.len(),
            spawn_points: Vec::new(),
            portals: Vec::new(),
        };
        Self {
            level,
            sectors: vec![sector],
            road_graph: NavGraph::default(),
            sidewalk_graph: NavGraph::default(),
        }
    }

    pub fn sector(&self, name: &str) -> Option<&Sector> {
        self.sectors.iter().find(|sector| sector.name == name)
    }

    /// The sector whose geometry envelope contains `p`.
    ///
    /// Loaded districts are disjoint, so there is at most one; a hand-built
    /// `District` with overlapping sectors resolves to the first declared.
    pub fn sector_at(&self, p: Vec3) -> Option<&Sector> {
        self.sectors.iter().find(|sector| sector.contains(p))
    }

    /// A batch by sector and batch name.
    pub fn batch(&self, sector: &str, name: &str) -> Option<&StaticBatch> {
        self.sector(sector)?
            .batches(&self.level)
            .iter()
            .find(|batch| batch.name == name)
    }

    /// Every spawn point of the district, with the sector that declares it.
    pub fn spawn_points(&self) -> impl Iterator<Item = (&Sector, &SpawnPoint)> {
        self.sectors
            .iter()
            .flat_map(|sector| sector.spawn_points.iter().map(move |spawn| (sector, spawn)))
    }

    /// Every portal of the district, with the sector that declares it.
    pub fn portals(&self) -> impl Iterator<Item = (&Sector, &Portal)> {
        self.sectors
            .iter()
            .flat_map(|sector| sector.portals.iter().map(move |portal| (sector, portal)))
    }

    /// Drops the district metadata and keeps the flattened world.
    pub fn into_level(self) -> Level {
        self.level
    }
}

/// Union of every collider box and static-batch vertex, or `None` when the
/// level contributes no finite geometry at all.
pub(crate) fn geometry_bounds(colliders: &[BoxCollider], batches: &[StaticBatch]) -> Option<(Vec3, Vec3)> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    let mut grow = |lo: Vec3, hi: Vec3| {
        if !finite(lo) || !finite(hi) {
            return;
        }
        min = Vec3::new(min.x.min(lo.x), min.y.min(lo.y), min.z.min(lo.z));
        max = Vec3::new(max.x.max(hi.x), max.y.max(hi.y), max.z.max(hi.z));
    };
    for c in colliders {
        grow(c.min(), c.max());
    }
    for batch in batches {
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for v in &batch.mesh.verts {
            let p = v.position;
            if !finite(p) {
                continue;
            }
            lo = Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        // An empty (or entirely non-finite) batch contributes nothing.
        grow(lo, hi);
    }
    (min.x <= max.x && min.y <= max.y && min.z <= max.z).then_some((min, max))
}

/// Argument form accepted by [`Level::ground_height`].
///
/// Only the `(point, max_step)` probe is implemented. The former `(x, z)`
/// overload was removed: it read the terrain surface only, while the point
/// form is Y-filtered and sees colliders, so one name for both invited wrong
/// call sites. Use [`Level::terrain_height`] for the terrain-only lookup.
pub trait GroundProbe {
    /// Resolves the probe against `level`.
    fn ground(self, level: &Level) -> Option<f32>;
}

impl GroundProbe for (Vec3, f32) {
    fn ground(self, level: &Level) -> Option<f32> {
        level.ground_height_with_step(self.0, self.1)
    }
}

// ---------------------------------------------------------------------------
// Bank interior
// ---------------------------------------------------------------------------

fn build_bank_interior(m: &mut MeshBuf, colliders: &mut Vec<BoxCollider>) {
    let marble = Vec4::new(0.62, 0.60, 0.56, 1.0);
    let floor_col = Vec4::new(0.28, 0.27, 0.26, 1.0);
    let wall = Vec4::new(0.55, 0.52, 0.47, 1.0);
    let ceiling = Vec4::new(0.42, 0.41, 0.39, 1.0);
    let trim = Vec4::new(0.30, 0.24, 0.18, 1.0);

    let (minx, maxx) = (INTERIOR_MIN_X, INTERIOR_MAX_X);
    let (minz, maxz) = (INTERIOR_MIN_Z, INTERIOR_MAX_Z);
    let cy = CEILING_Y;

    // Floor
    m.quad_uv(
        Vec3::new(minx, 0.0, minz),
        Vec3::new(maxx, 0.0, minz),
        Vec3::new(maxx, 0.0, maxz),
        Vec3::new(minx, 0.0, maxz),
        Vec3::UP,
        Vec2::new(0.0, 0.0),
        Vec2::new(4.5, 11.5),
        floor_col,
    );
    // Ceiling
    m.quad_uv(
        Vec3::new(minx, cy, maxz),
        Vec3::new(maxx, cy, maxz),
        Vec3::new(maxx, cy, minz),
        Vec3::new(minx, cy, minz),
        Vec3::new(0.0, -1.0, 0.0),
        Vec2::new(0.0, 0.0),
        Vec2::new(4.5, 11.5),
        ceiling,
    );
    colliders.push(BoxCollider::floor(
        Vec3::new(0.0, -0.25, (minz + maxz) * 0.5),
        Vec3::new((maxx - minx) * 0.5, 0.25, (maxz - minz) * 0.5),
    ));
    colliders.push(BoxCollider::solid(
        Vec3::new(0.0, cy + 0.25, (minz + maxz) * 0.5),
        Vec3::new((maxx - minx) * 0.5, 0.25, (maxz - minz) * 0.5),
    ));

    // Side walls
    for (x, nx) in [(minx, 1.0f32), (maxx, -1.0)] {
        m.quad_uv(
            Vec3::new(x, 0.0, minz),
            Vec3::new(x, 0.0, maxz),
            Vec3::new(x, cy, maxz),
            Vec3::new(x, cy, minz),
            Vec3::new(nx, 0.0, 0.0),
            Vec2::new(0.0, 0.0),
            Vec2::new(11.5, 1.3),
            wall,
        );
        colliders.push(BoxCollider::solid(
            Vec3::new(x + nx * 0.3, cy * 0.5, (minz + maxz) * 0.5),
            Vec3::new(0.3, cy * 0.5, (maxz - minz) * 0.5),
        ));
    }

    // Back wall
    m.quad_uv(
        Vec3::new(maxx, 0.0, maxz),
        Vec3::new(minx, 0.0, maxz),
        Vec3::new(minx, cy, maxz),
        Vec3::new(maxx, cy, maxz),
        Vec3::new(0.0, 0.0, -1.0),
        Vec2::new(0.0, 0.0),
        Vec2::new(4.5, 1.3),
        wall,
    );
    colliders.push(BoxCollider::solid(
        Vec3::new(0.0, cy * 0.5, maxz + 0.3),
        Vec3::new((maxx - minx) * 0.5, cy * 0.5, 0.3),
    ));

    // Front wall with a 4.4 m doorway at x = 0
    let door_half = 2.2f32;
    for (x0, x1) in [(minx, -door_half), (door_half, maxx)] {
        let cx = (x0 + x1) * 0.5;
        let hx = (x1 - x0) * 0.5;
        m.quad_uv(
            Vec3::new(x1, 0.0, minz),
            Vec3::new(x0, 0.0, minz),
            Vec3::new(x0, cy, minz),
            Vec3::new(x1, cy, minz),
            Vec3::new(0.0, 0.0, 1.0),
            Vec2::new(0.0, 0.0),
            Vec2::new(hx * 0.4, 1.3),
            wall,
        );
        colliders.push(BoxCollider::solid(
            Vec3::new(cx, cy * 0.5, minz - 0.3),
            Vec3::new(hx, cy * 0.5, 0.3),
        ));
    }
    // Lintel above the door
    m.quad_uv(
        Vec3::new(-door_half, 3.4, minz),
        Vec3::new(door_half, 3.4, minz),
        Vec3::new(door_half, cy, minz),
        Vec3::new(-door_half, cy, minz),
        Vec3::new(0.0, 0.0, 1.0),
        Vec2::new(0.0, 0.0),
        Vec2::new(0.5, 0.5),
        wall,
    );
    colliders.push(BoxCollider::solid(
        Vec3::new(0.0, (3.4 + cy) * 0.5, minz - 0.3),
        Vec3::new(door_half, (cy - 3.4) * 0.5, 0.3),
    ));

    // Baseboard trim along both walls
    for x in [minx + 0.06, maxx - 0.06] {
        m.aabb(Vec3::new(x, 0.09, (minz + maxz) * 0.5), Vec3::new(0.06, 0.09, (maxz - minz) * 0.5), trim, 1.0);
    }

    // ---- Teller counter (z = 16), with a walk-through gap on the right ----
    let counter_z = TELLER_POS.z;
    let counter_col = Vec4::new(0.34, 0.28, 0.22, 1.0);
    let counter_top = Vec4::new(0.52, 0.48, 0.42, 1.0);
    let (c_x0, c_x1) = (-7.5f32, 5.2f32);
    let c_cx = (c_x0 + c_x1) * 0.5;
    let c_hx = (c_x1 - c_x0) * 0.5;
    m.aabb(Vec3::new(c_cx, 0.55, counter_z), Vec3::new(c_hx, 0.55, 0.35), counter_col, 1.0);
    m.aabb(Vec3::new(c_cx, 1.13, counter_z), Vec3::new(c_hx + 0.08, 0.05, 0.44), counter_top, 1.0);
    // Glass screen above the counter
    m.aabb(
        Vec3::new(c_cx, 1.55, counter_z + 0.42),
        Vec3::new(c_hx - 0.6, 0.40, 0.03),
        Vec4::new(0.70, 0.80, 0.85, 1.0),
        1.0,
    );
    colliders.push(BoxCollider::solid(
        Vec3::new(c_cx, 0.6, counter_z),
        Vec3::new(c_hx, 0.6, 0.4),
    ));

    // Counter back wall (teller side) with a door gap at x = 7
    m.aabb(Vec3::new(-1.2, 1.4, counter_z + 2.4), Vec3::new(6.4, 1.4, 0.12), wall, 1.0);
    colliders.push(BoxCollider::solid(Vec3::new(-1.2, 1.4, counter_z + 2.4), Vec3::new(6.4, 1.4, 0.12)));

    // Columns down the hall
    for z in [22.0f32, 28.0, 32.0] {
        for x in [-7.6f32, 7.6] {
            m.cylinder(Vec3::new(x, 0.0, z), Vec3::new(x, cy, z), 0.28, 0.24, 10, marble);
            colliders.push(BoxCollider::solid(Vec3::new(x, cy * 0.5, z), Vec3::new(0.28, cy * 0.5, 0.28)));
        }
    }

    // ---- Vault room (z 36..46) ----
    let v_min_z = VAULT_DOOR_Z;
    // Vault partition walls with a 3.2 m steel door
    let dv = 1.6f32;
    for (x0, x1) in [(minx, -dv), (dv, maxx)] {
        let cx = (x0 + x1) * 0.5;
        let hx = (x1 - x0) * 0.5;
        m.aabb(Vec3::new(cx, cy * 0.5, v_min_z), Vec3::new(hx, cy * 0.5, 0.35), Vec4::new(0.30, 0.31, 0.33, 1.0), 1.0);
        colliders.push(BoxCollider::solid(Vec3::new(cx, cy * 0.5, v_min_z), Vec3::new(hx, cy * 0.5, 0.35)));
    }
    // Header above the vault door
    m.aabb(
        Vec3::new(0.0, (3.6 + cy) * 0.5, v_min_z),
        Vec3::new(dv, (cy - 3.6) * 0.5, 0.35),
        Vec4::new(0.30, 0.31, 0.33, 1.0),
        1.0,
    );
    colliders.push(BoxCollider::solid(Vec3::new(0.0, (3.6 + cy) * 0.5, v_min_z), Vec3::new(dv, (cy - 3.6) * 0.5, 0.35)));

    // Vault interior: safe deposit boxes on the back wall
    let box_col = Vec4::new(0.42, 0.36, 0.20, 1.0);
    for row in 0..5 {
        for col in 0..9 {
            let x = -7.0 + col as f32 * 1.75;
            let y = 1.0 + row as f32 * 0.72;
            m.aabb(Vec3::new(x, y, maxz - 0.22), Vec3::new(0.72, 0.30, 0.22), box_col, 1.0);
        }
    }
    colliders.push(BoxCollider::solid(Vec3::new(0.0, 2.0, maxz - 0.25), Vec3::new(8.0, 2.0, 0.25)));

    // Vault floor wash light panel
    m.aabb(Vec3::new(0.0, cy - 0.03, 41.0), Vec3::new(3.2, 0.03, 3.2), Vec4::new(1.0, 0.98, 0.88, 1.0), 1.0);
}

// ---------------------------------------------------------------------------
// Bank exterior
// ---------------------------------------------------------------------------

fn build_bank_exterior(bank: &mut MeshBuf, snow: &mut MeshBuf, colliders: &mut Vec<BoxCollider>) {
    let brick = Vec4::new(0.40, 0.33, 0.27, 1.0);
    let stone = Vec4::new(0.60, 0.57, 0.52, 1.0);
    let roof_col = Vec4::new(0.20, 0.21, 0.23, 1.0);
    let glass = Vec4::new(0.30, 0.40, 0.46, 1.0);
    let snow_col = Vec4::new(0.90, 0.93, 0.97, 1.0);

    let hx = 13.0f32;
    let z0 = -1.0f32;
    let z1 = 47.0f32;
    let h = 9.0f32;
    let cz = (z0 + z1) * 0.5;
    let hz = (z1 - z0) * 0.5;

    // Front facade, split around the entrance
    let door_half = 2.2f32;
    let door_h = 3.4f32;
    for (x0, x1) in [(-hx, -door_half), (door_half, hx)] {
        let cx = (x0 + x1) * 0.5;
        let hxx = (x1 - x0) * 0.5;
        bank.aabb(
            Vec3::new(cx, h * 0.5, z0 - 0.4),
            Vec3::new(hxx, h * 0.5, 0.4),
            brick,
            0.5,
        );
        colliders.push(BoxCollider::solid(Vec3::new(cx, h * 0.5, z0 - 0.4), Vec3::new(hxx, h * 0.5, 0.4)));
    }
    bank.aabb(
        Vec3::new(0.0, (door_h + h) * 0.5, z0 - 0.4),
        Vec3::new(door_half, (h - door_h) * 0.5, 0.4),
        brick,
        0.5,
    );
    colliders.push(BoxCollider::solid(
        Vec3::new(0.0, (door_h + h) * 0.5, z0 - 0.4),
        Vec3::new(door_half, (h - door_h) * 0.5, 0.4),
    ));

    // Entrance vestibule (tunnel through the facade)
    for x in [-door_half, door_half] {
        bank.aabb(Vec3::new(x, door_h * 0.5, -0.5), Vec3::new(0.2, door_h * 0.5, 0.5), stone, 1.0);
        colliders.push(BoxCollider::solid(Vec3::new(x, door_h * 0.5, -0.5), Vec3::new(0.2, door_h * 0.5, 0.5)));
    }
    bank.aabb(Vec3::new(0.0, door_h + 0.15, -0.5), Vec3::new(door_half, 0.15, 0.5), stone, 1.0);
    bank.aabb(Vec3::new(0.0, 0.02, -0.5), Vec3::new(door_half, 0.02, 0.5), stone, 1.0);

    // Side and back walls
    for x in [-hx, hx] {
        bank.aabb(Vec3::new(x, h * 0.5, cz), Vec3::new(0.4, h * 0.5, hz), brick, 0.5);
        colliders.push(BoxCollider::solid(Vec3::new(x, h * 0.5, cz), Vec3::new(0.4, h * 0.5, hz)));
    }
    bank.aabb(Vec3::new(0.0, h * 0.5, z1), Vec3::new(hx, h * 0.5, 0.4), brick, 0.5);
    colliders.push(BoxCollider::solid(Vec3::new(0.0, h * 0.5, z1), Vec3::new(hx, h * 0.5, 0.4)));

    // Roof + cornice
    bank.aabb(Vec3::new(0.0, h + 0.15, cz), Vec3::new(hx + 0.5, 0.15, hz + 0.5), roof_col, 0.3);
    bank.aabb(Vec3::new(0.0, h - 0.25, z0 - 0.55), Vec3::new(hx + 0.15, 0.25, 0.25), stone, 1.0);

    // Snow on the roof
    snow.aabb(Vec3::new(0.0, h + 0.34, cz), Vec3::new(hx + 0.35, 0.06, hz + 0.35), snow_col, 0.2);

    // Facade windows (two rows), plus snow sills
    let window_frames: [(f32, f32); 6] = [(-11.0, 2.2), (-7.4, 2.2), (-3.8, 2.2), (3.8, 2.2), (7.4, 2.2), (11.0, 2.2)];
    for (wx, wy) in window_frames {
        for row in 0..2 {
            let y = wy + row as f32 * 2.6;
            bank.aabb(Vec3::new(wx, y, z0 - 0.45), Vec3::new(1.05, 0.95, 0.06), stone, 1.0);
            bank.aabb(Vec3::new(wx, y, z0 - 0.52), Vec3::new(0.85, 0.78, 0.05), glass, 1.0);
            // mullion
            bank.aabb(Vec3::new(wx, y, z0 - 0.58), Vec3::new(0.05, 0.78, 0.03), stone, 1.0);
            bank.aabb(Vec3::new(wx, y, z0 - 0.58), Vec3::new(0.85, 0.05, 0.03), stone, 1.0);
            snow.aabb(Vec3::new(wx, y - 0.99, z0 - 0.55), Vec3::new(1.05, 0.07, 0.20), snow_col, 0.3);
        }
    }

    // Entrance columns + portico
    for x in [-3.6f32, 3.6] {
        bank.cylinder(Vec3::new(x, 0.0, z0 - 2.2), Vec3::new(x, 5.4, z0 - 2.2), 0.34, 0.30, 12, stone);
        colliders.push(BoxCollider::solid(Vec3::new(x, 2.7, z0 - 2.2), Vec3::new(0.34, 2.7, 0.34)));
        snow.disc(Vec3::new(x, 5.42, z0 - 2.2), Vec3::UP, 0.36, 12, snow_col);
    }
    bank.aabb(Vec3::new(0.0, 5.6, z0 - 2.2), Vec3::new(4.4, 0.28, 1.4), stone, 1.0);
    snow.aabb(Vec3::new(0.0, 5.92, z0 - 2.2), Vec3::new(4.4, 0.06, 1.4), snow_col, 0.3);

    // Steps up to the entrance
    for i in 0..3 {
        let d = i as f32;
        bank.aabb(
            Vec3::new(0.0, 0.06 + d * 0.05, z0 - 3.0 - d * 0.45),
            Vec3::new(3.2, 0.06 + d * 0.05, 0.45),
            stone,
            1.0,
        );
        colliders.push(BoxCollider::floor(
            Vec3::new(0.0, 0.06 + d * 0.05, z0 - 3.0 - d * 0.45),
            Vec3::new(3.2, 0.06 + d * 0.05, 0.45),
        ));
    }

    // Sign board
    bank.aabb(Vec3::new(0.0, 7.2, z0 - 0.62), Vec3::new(3.4, 0.7, 0.08), Vec4::new(0.10, 0.18, 0.30, 1.0), 1.0);
    bank.aabb(Vec3::new(0.0, 7.2, z0 - 0.68), Vec3::new(2.7, 0.30, 0.03), Vec4::new(0.85, 0.78, 0.55, 1.0), 1.0);

    // Steam vent by the door
    bank.cylinder(Vec3::new(-4.6, 0.0, -3.6), Vec3::new(-4.6, 1.4, -3.6), 0.10, 0.10, 8, roof_col);
}

// ---------------------------------------------------------------------------
// Street
// ---------------------------------------------------------------------------

fn build_street(snow: &mut MeshBuf, props: &mut MeshBuf, colliders: &mut Vec<BoxCollider>) {
    let tarmac = Vec4::new(0.26, 0.27, 0.29, 1.0);
    let snow_col = Vec4::new(0.88, 0.91, 0.96, 1.0);
    let snow_dirty = Vec4::new(0.72, 0.76, 0.82, 1.0);
    let kerb = Vec4::new(0.52, 0.53, 0.55, 1.0);
    let line = Vec4::new(0.80, 0.78, 0.62, 1.0);

    let z0 = ROAD_START_Z;
    let z1 = ROAD_END_Z;
    let cz = (z0 + z1) * 0.5;
    let hz = (z0 - z1) * 0.5;

    // Ground snow plane (wide)
    snow.quad_uv(
        Vec3::new(-220.0, -0.02, z1 - 60.0),
        Vec3::new(220.0, -0.02, z1 - 60.0),
        Vec3::new(220.0, -0.02, z0 + 40.0),
        Vec3::new(-220.0, -0.02, z0 + 40.0),
        Vec3::UP,
        Vec2::new(0.0, 0.0),
        Vec2::new(60.0, 100.0),
        snow_col,
    );
    colliders.push(BoxCollider::floor(
        Vec3::new(0.0, -0.5, cz),
        Vec3::new(220.0, 0.5, hz + 60.0),
    ));

    // Road surface
    snow.quad_uv(
        Vec3::new(-ROAD_HALF_WIDTH, 0.0, z1),
        Vec3::new(ROAD_HALF_WIDTH, 0.0, z1),
        Vec3::new(ROAD_HALF_WIDTH, 0.0, z0),
        Vec3::new(-ROAD_HALF_WIDTH, 0.0, z0),
        Vec3::UP,
        Vec2::new(0.0, 0.0),
        Vec2::new(3.0, 96.0),
        tarmac,
    );

    // Centre dashes
    let mut z = z0 - 6.0;
    while z > z1 + 6.0 {
        props.aabb(
            Vec3::new(0.0, 0.012, z),
            Vec3::new(0.16, 0.008, 1.4),
            line,
            1.0,
        );
        z -= 8.0;
    }

    // Kerbs + sidewalk slabs
    for s in [-1.0f32, 1.0] {
        let x = s * (ROAD_HALF_WIDTH + 2.0);
        props.aabb(
            Vec3::new(x, 0.09, cz),
            Vec3::new(2.0, 0.09, hz),
            kerb,
            0.5,
        );
        colliders.push(BoxCollider::floor(Vec3::new(x, 0.09, cz), Vec3::new(2.0, 0.09, hz)));

        // Snow banks along the kerb, interrupted around the bank entrance
        let mut bz = z0 - 4.0;
        while bz > z1 + 6.0 {
            if !(s < 0.0 && bz > -20.0 && bz < -2.0) {
                snow.ridge(
                    Vec3::new(s * (ROAD_HALF_WIDTH + 5.2), 0.0, bz),
                    2.6,
                    1.6,
                    0.55 + ((bz * 0.37).sin().abs() * 0.25),
                    Vec3::UP,
                    4,
                    snow_dirty,
                );
            }
            bz -= 5.5;
        }
    }

    // Plaza in front of the bank
    snow.quad_uv(
        Vec3::new(-9.0, 0.005, -8.0),
        Vec3::new(9.0, 0.005, -8.0),
        Vec3::new(9.0, 0.005, -1.0),
        Vec3::new(-9.0, 0.005, -1.0),
        Vec3::UP,
        Vec2::new(0.0, 0.0),
        Vec2::new(4.0, 2.0),
        snow_dirty,
    );

    // Snow drifts against the facade
    for x in [-10.5f32, -6.0, 6.0, 10.5] {
        snow.ridge(Vec3::new(x, 0.0, -2.2), 1.6, 1.1, 0.45, Vec3::RIGHT, 3, snow_col);
    }
}

// ---------------------------------------------------------------------------
// Town buildings and street furniture
// ---------------------------------------------------------------------------

fn build_town(snow: &mut MeshBuf, colliders: &mut Vec<BoxCollider>) {
    let facades = [
        (Vec4::new(0.36, 0.30, 0.26, 1.0), Vec3::new(-26.0, 0.0, -22.0), Vec3::new(5.0, 5.5, 7.0)),
        (Vec4::new(0.30, 0.30, 0.32, 1.0), Vec3::new(26.0, 0.0, -26.0), Vec3::new(5.5, 4.5, 8.0)),
        (Vec4::new(0.42, 0.34, 0.24, 1.0), Vec3::new(-30.0, 0.0, -62.0), Vec3::new(6.0, 6.5, 9.0)),
        (Vec4::new(0.28, 0.30, 0.28, 1.0), Vec3::new(30.0, 0.0, -70.0), Vec3::new(6.5, 5.0, 10.0)),
        (Vec4::new(0.34, 0.28, 0.24, 1.0), Vec3::new(-34.0, 0.0, -130.0), Vec3::new(7.0, 7.5, 11.0)),
        (Vec4::new(0.30, 0.26, 0.24, 1.0), Vec3::new(34.0, 0.0, -180.0), Vec3::new(7.5, 6.0, 12.0)),
    ];
    let window_col = Vec4::new(0.16, 0.20, 0.26, 1.0);
    let snow_col = Vec4::new(0.90, 0.93, 0.97, 1.0);

    for (col, pos, half) in facades {
        snow.aabb(pos + Vec3::new(0.0, half.y, 0.0), half, col, 0.25);
        colliders.push(BoxCollider::solid(pos + Vec3::new(0.0, half.y, 0.0), half));
        // Roof snow
        snow.aabb(
            pos + Vec3::new(0.0, half.y * 2.0 + 0.12, 0.0),
            Vec3::new(half.x + 0.25, 0.12, half.z + 0.25),
            snow_col,
            0.2,
        );
        // Window grid on the street-facing side
        let face_x = if pos.x < 0.0 { pos.x + half.x + 0.02 } else { pos.x - half.x - 0.02 };
        let cols = 3;
        for r in 0..3 {
            for c in 0..cols {
                let y = 1.8 + r as f32 * 2.1;
                if y > half.y * 1.8 { continue; }
                let z = pos.z - half.z + 1.6 + c as f32 * (half.z * 2.0 - 3.2) / (cols as f32 - 1.0).max(1.0);
                let off = if pos.x < 0.0 { 0.06 } else { -0.06 };
                snow.aabb(
                    Vec3::new(face_x + off, y, z),
                    Vec3::new(0.05, 0.72, 0.62),
                    window_col,
                    1.0,
                );
            }
        }
    }

    // Street lamps down the west side
    let mut z = -18.0f32;
    let lamp_post = Vec4::new(0.14, 0.15, 0.16, 1.0);
    let lamp_glow = Vec4::new(1.0, 0.86, 0.58, 1.0);
    while z > ROAD_END_Z + 20.0 {
        let base = Vec3::new(-ROAD_HALF_WIDTH - 3.4, 0.0, z);
        snow.cylinder(base, base + Vec3::new(0.0, 6.2, 0.0), 0.11, 0.09, 8, lamp_post);
        snow.cylinder(
            base + Vec3::new(0.0, 6.1, 0.0),
            base + Vec3::new(1.6, 6.35, 0.0),
            0.08,
            0.07,
            6,
            lamp_post,
        );
        props_glow(snow, base + Vec3::new(1.65, 6.2, 0.0), lamp_glow);
        colliders.push(BoxCollider::solid(base + Vec3::new(0.0, 3.1, 0.0), Vec3::new(0.15, 3.1, 0.15)));
        z -= 34.0;
    }

    // Fire hydrants / bollards near the bank
    for x in [-5.0f32, 5.0] {
        snow.cylinder(
            Vec3::new(x, 0.0, -3.4),
            Vec3::new(x, 0.55, -3.4),
            0.10,
            0.09,
            8,
            Vec4::new(0.55, 0.12, 0.10, 1.0),
        );
    }
}

fn props_glow(m: &mut MeshBuf, pos: Vec3, color: Vec4) {
    m.aabb(pos, Vec3::new(0.16, 0.10, 0.16), color, 1.0);
}

// ---------------------------------------------------------------------------
// Train crossing
// ---------------------------------------------------------------------------

fn build_train_crossing(snow: &mut MeshBuf, props: &mut MeshBuf, colliders: &mut Vec<BoxCollider>) {
    let z = TRAIN_CROSSING_Z;
    let sleeper = Vec4::new(0.24, 0.20, 0.17, 1.0);
    let rail = Vec4::new(0.42, 0.43, 0.46, 1.0);
    let snow_col = Vec4::new(0.90, 0.93, 0.97, 1.0);
    let signal_red = Vec4::new(0.85, 0.12, 0.10, 1.0);
    let white = Vec4::new(0.92, 0.92, 0.92, 1.0);

    // Ballast bed across the road
    snow.aabb(
        Vec3::new(0.0, 0.04, z),
        Vec3::new(220.0, 0.04, 3.4),
        Vec4::new(0.32, 0.31, 0.29, 1.0),
        0.6,
    );

    // Sleepers
    let mut x = -220.0f32;
    while x < 220.0 {
        props.aabb(Vec3::new(x, 0.10, z), Vec3::new(0.12, 0.06, 2.4), sleeper, 1.0);
        x += 0.65;
    }

    // Rails (two tracks)
    for dz in [-0.72f32, 0.72] {
        props.aabb(
            Vec3::new(0.0, 0.17, z + dz),
            Vec3::new(220.0, 0.05, 0.07),
            rail,
            1.0,
        );
    }

    // Snow between the rails
    snow.aabb(Vec3::new(0.0, 0.14, z), Vec3::new(220.0, 0.03, 0.5), snow_col, 0.4);

    // Crossing planks
    for k in 0..10 {
        let px = -ROAD_HALF_WIDTH - 2.0 + k as f32 * 2.8;
        props.aabb(Vec3::new(px, 0.19, z), Vec3::new(1.2, 0.05, 2.6), sleeper, 1.0);
    }

    // Crossbuck signs + signal masts on both sides
    for s in [-1.0f32, 1.0] {
        let base = Vec3::new(s * (ROAD_HALF_WIDTH + 3.0), 0.0, z + 4.6);
        props.cylinder(base, base + Vec3::new(0.0, 3.6, 0.0), 0.10, 0.10, 8, Vec4::new(0.10, 0.10, 0.11, 1.0));
        props.aabb(base + Vec3::new(0.0, 3.1, 0.0), Vec3::new(0.06, 0.9, 0.9), white, 1.0);
        props.aabb(base + Vec3::new(0.06, 3.1, 0.0), Vec3::new(0.02, 0.62, 0.62), signal_red, 1.0);
        props.aabb(base + Vec3::new(0.0, 3.6, 0.0), Vec3::new(0.30, 0.10, 0.10), Vec4::new(0.95, 0.75, 0.20, 1.0), 1.0);
        colliders.push(BoxCollider::solid(base + Vec3::new(0.0, 1.8, 0.0), Vec3::new(0.15, 1.8, 0.15)));
    }

    // Guard rail along the approach
    for s in [-1.0f32, 1.0] {
        let x = s * (ROAD_HALF_WIDTH + 1.2);
        let mut gz = z + 12.0;
        while gz < z + 60.0 {
            props.cylinder(
                Vec3::new(x, 0.0, gz),
                Vec3::new(x, 0.65, gz),
                0.05,
                0.05,
                6,
                Vec4::new(0.55, 0.55, 0.56, 1.0),
            );
            gz += 2.4;
        }
        props.aabb(
            Vec3::new(x, 0.62, z + 36.0),
            Vec3::new(0.04, 0.10, 24.0),
            Vec4::new(0.62, 0.62, 0.64, 1.0),
            1.0,
        );
    }
}

// ---------------------------------------------------------------------------
// Vault door, cash and debris
// ---------------------------------------------------------------------------

fn build_vault_door(props: &mut MeshBuf, door: &mut MeshBuf, colliders: &mut Vec<BoxCollider>) {
    let steel = Vec4::new(0.34, 0.35, 0.38, 1.0);
    let dark = Vec4::new(0.18, 0.19, 0.21, 1.0);
    let gold = Vec4::new(0.72, 0.60, 0.30, 1.0);
    let z = VAULT_DOOR_Z;
    let (hw, h) = (1.7f32, 1.8f32);

    // Door slab (blocks passage until detonated). It lives in its own batch so
    // the mission can delete it when the C4 goes off.
    door.aabb(Vec3::new(0.0, h, z), Vec3::new(hw, h, 0.22), steel, 1.0);
    door.aabb(Vec3::new(0.0, h, z - 0.25), Vec3::new(hw + 0.12, h + 0.12, 0.05), dark, 1.0);
    // Wheel + bolts
    door.cylinder(Vec3::new(0.0, h, z - 0.30), Vec3::new(0.0, h, z - 0.42), 0.42, 0.42, 14, gold);
    for i in 0..8 {
        let a = i as f32 / 8.0 * std::f32::consts::TAU;
        door.cylinder(
            Vec3::new(a.cos() * 0.34, h + a.sin() * 0.34, z - 0.42),
            Vec3::new(a.cos() * 0.34, h + a.sin() * 0.34, z - 0.50),
            0.05,
            0.05,
            6,
            gold,
        );
    }

    // Frame stays behind in the props batch.
    for x in [-hw - 0.18, hw + 0.18] {
        props.aabb(Vec3::new(x, h, z), Vec3::new(0.20, h + 0.16, 0.42), dark, 1.0);
    }
    props.aabb(Vec3::new(0.0, h * 2.0 + 0.16, z), Vec3::new(hw + 0.38, 0.20, 0.42), dark, 1.0);
    // Hinges
    for x in [-hw + 0.1, hw - 0.1] {
        props.aabb(Vec3::new(x, h, z - 0.28), Vec3::new(0.10, 0.55, 0.10), dark, 1.0);
    }

    colliders.push(BoxCollider {
        center: Vec3::new(0.0, h, z),
        half: Vec3::new(hw, h, 0.28),
        tag: ColliderTag::Door,
        id: 1,
    });
}

fn build_cash_pile(props: &mut MeshBuf, pos: Vec3) {
    let note = Vec4::new(0.42, 0.56, 0.30, 1.0);
    let strap = Vec4::new(0.85, 0.80, 0.60, 1.0);
    // A low mound of banded bundles.
    for row in 0..3 {
        for col in 0..3 {
            let x = pos.x - 0.5 + col as f32 * 0.5;
            let z = pos.z - 0.4 + row as f32 * 0.4;
            let y = 0.11 + ((row + col) % 2) as f32 * 0.02;
            props.aabb(Vec3::new(x, y, z), Vec3::new(0.24, 0.11, 0.19), note, 1.0);
        }
    }
    props.aabb(
        Vec3::new(pos.x, 0.36, pos.z - 0.02),
        Vec3::new(0.55, 0.06, 0.42),
        strap,
        1.0,
    );
}

fn build_street_props(props: &mut MeshBuf, colliders: &mut Vec<BoxCollider>) {
    // Police barricades that the shootout uses for cover.
    let barrier = Vec4::new(0.62, 0.30, 0.16, 1.0);
    let white = Vec4::new(0.88, 0.88, 0.86, 1.0);
    for (i, p) in COP_COVER.iter().enumerate() {
        if i % 2 == 0 {
            props.aabb(*p + Vec3::new(0.0, 0.55, 0.0), Vec3::new(1.4, 0.55, 0.35), barrier, 1.0);
            props.aabb(*p + Vec3::new(0.0, 0.62, -0.36), Vec3::new(1.4, 0.16, 0.03), white, 1.0);
            colliders.push(BoxCollider::solid(*p + Vec3::new(0.0, 0.55, 0.0), Vec3::new(1.4, 0.55, 0.35)));
        }
    }

    // Snow-covered parked cars along the kerb (simple boxes with a cabin).
    let car_cols = [
        Vec4::new(0.28, 0.30, 0.34, 1.0),
        Vec4::new(0.45, 0.16, 0.14, 1.0),
        Vec4::new(0.55, 0.55, 0.58, 1.0),
    ];
    let glass = Vec4::new(0.12, 0.15, 0.18, 1.0);
    let snow_col = Vec4::new(0.90, 0.93, 0.97, 1.0);
    let mut z = -40.0f32;
    let mut idx = 0usize;
    while z > -300.0 {
        let x = if idx.is_multiple_of(2) { -14.4 } else { 14.4 };
        let col = car_cols[idx % car_cols.len()];
        props.aabb(Vec3::new(x, 0.55, z), Vec3::new(0.95, 0.42, 2.1), col, 1.0);
        props.aabb(Vec3::new(x, 1.02, z + 0.1), Vec3::new(0.88, 0.34, 1.2), glass, 1.0);
        props.aabb(Vec3::new(x, 1.32, z + 0.1), Vec3::new(0.90, 0.10, 1.24), col, 1.0);
        props.aabb(Vec3::new(x, 1.42, z + 0.05), Vec3::new(0.86, 0.06, 1.15), snow_col, 0.3);
        colliders.push(BoxCollider::solid(Vec3::new(x, 0.8, z), Vec3::new(1.0, 0.8, 2.2)));
        z -= 24.0;
        idx += 1;
    }
}

// ---------------------------------------------------------------------------
// Markers + camera paths
// ---------------------------------------------------------------------------

fn build_markers() -> Vec<Marker> {
    use MarkerKind::*;
    let mut v = vec![
        Marker::new("teller", Interact, TELLER_POS + Vec3::new(0.0, 0.0, -1.6), 3.0),
        Marker::new("vault", Interact, Vec3::new(0.0, 0.0, VAULT_DOOR_Z - 2.2), 3.5),
        Marker::new("suv", Vehicle, SUV_SPAWN, 5.0).with_yaw(SUV_SPAWN_YAW),
        Marker::new("train_trigger", Trigger, TRAIN_TRIGGER, TRAIN_TRIGGER_RADIUS),
        Marker::new("exit", Trigger, Vec3::new(0.0, 0.0, -6.0), 6.0),
    ];

    for (i, (pos, _)) in CASH_PILES.iter().enumerate() {
        v.push(
            Marker::new(
                &format!("cash_{}", i),
                Pickup,
                *pos + Vec3::new(0.0, 0.5, 0.0),
                1.6,
            )
            .with_value(CASH_PILES[i].1 as f32),
        );
    }

    for (i, (pos, yaw)) in POLICE_ARRIVAL.iter().enumerate() {
        v.push(Marker::new(&format!("police_car_{}", i), CopSpawn, *pos, 2.0).with_yaw(*yaw));
    }

    for (i, pos) in COP_COVER.iter().enumerate() {
        v.push(Marker::new(&format!("cop_{}", i), CopSpawn, *pos, 1.0));
    }

    // Companion waypoints along the bank hall.
    let route = [
        Vec3::new(-1.2, 0.0, 12.0),
        Vec3::new(-2.0, 0.0, 18.5),
        Vec3::new(-2.6, 0.0, 26.0),
        Vec3::new(-2.2, 0.0, 33.5),
        Vec3::new(-1.6, 0.0, 39.0),
    ];
    for (i, p) in route.iter().enumerate() {
        v.push(Marker::new(&format!("route_{}", i), Waypoint, *p, 1.0));
    }

    v
}

fn build_camera_paths() -> Vec<CameraPath> {
    let keys = |v: Vec<(f32, Vec3, Vec3, f32)>| {
        v.into_iter()
            .map(|(t, pos, look, fov)| CameraKey { t, pos, look, fov })
            .collect()
    };

    vec![
        CameraPath {
            name: "cold_open".into(),
            keys: keys(vec![
                (0.0, Vec3::new(-8.5, 3.6, -12.0), Vec3::new(0.0, 2.5, 4.0), 42.0),
                (3.0, Vec3::new(-6.0, 2.9, -6.5), Vec3::new(0.0, 2.1, 8.0), 40.0),
                (5.0, Vec3::new(2.0, 2.4, -5.0), Vec3::new(0.0, 1.8, 10.0), 38.0),
                (7.0, Vec3::new(4.6, 2.2, 2.0), Vec3::new(0.0, 1.7, 14.0), 36.0),
                (8.0, Vec3::new(3.0, 1.9, 7.5), Vec3::new(0.0, 1.6, 16.0), 36.0),
            ]),
        },
        CameraPath {
            name: "police_arrival".into(),
            keys: keys(vec![
                (0.0, Vec3::new(4.0, 2.2, -4.0), Vec3::new(-2.0, 1.4, -18.0), 44.0),
                (2.5, Vec3::new(2.0, 2.6, -9.0), Vec3::new(0.0, 1.2, -22.0), 42.0),
                (5.0, Vec3::new(-3.0, 2.4, -12.0), Vec3::new(2.0, 1.4, -24.0), 40.0),
            ]),
        },
        CameraPath {
            name: "train_finale".into(),
            keys: keys(vec![
                (0.0, Vec3::new(-9.0, 3.2, -336.0), Vec3::new(0.0, 1.2, -352.0), 46.0),
                (1.2, Vec3::new(-12.0, 2.6, -344.0), Vec3::new(0.0, 1.0, -358.0), 44.0),
                (2.4, Vec3::new(-6.0, 4.5, -352.0), Vec3::new(0.0, 1.0, -360.0), 40.0),
                (3.6, Vec3::new(6.0, 6.5, -356.0), Vec3::new(0.0, 0.8, -360.0), 36.0),
            ]),
        },
    ]
}

// ---------------------------------------------------------------------------
// Truck/train actor mesh (used by vehicles.rs); kept here so both the
// procedural and Blender paths share identical silhouettes.
// ---------------------------------------------------------------------------

pub fn build_train_mesh() -> MeshBuf {
    let paint = Vec4::new(0.16, 0.18, 0.22, 1.0);
    let trim = Vec4::new(0.55, 0.58, 0.62, 1.0);
    let rust = Vec4::new(0.32, 0.18, 0.10, 1.0);
    let mut m = MeshBuf::new();

    // Locomotive
    m.aabb(Vec3::new(0.0, 2.0, 0.0), Vec3::new(14.0, 1.6, 1.55), paint, 1.0);
    m.aabb(Vec3::new(2.0, 3.9, 0.0), Vec3::new(3.2, 0.6, 1.35), trim, 1.0);
    m.aabb(Vec3::new(13.4, 1.6, 0.0), Vec3::new(0.6, 1.4, 1.5), trim, 1.0);
    // Cab
    m.aabb(Vec3::new(-9.0, 3.2, 0.0), Vec3::new(3.4, 1.8, 1.5), paint, 1.0);
    m.aabb(Vec3::new(-9.0, 3.4, 1.52), Vec3::new(2.2, 0.7, 0.06), Vec4::new(0.08, 0.10, 0.13, 1.0), 1.0);
    // Wheels
    for sx in [-9.0f32, -6.5, 6.0, 9.0, 11.5] {
        for sz in [-1.5f32, 1.5] {
            m.cylinder(
                Vec3::new(sx, 0.52, sz - 0.05),
                Vec3::new(sx, 0.52, sz + 0.28),
                0.52,
                0.52,
                12,
                Vec4::new(0.09, 0.09, 0.10, 1.0),
            );
        }
    }
    // Snow on the roof
    m.aabb(Vec3::new(0.0, 3.68, 0.0), Vec3::new(14.0, 0.06, 1.4), Vec4::new(0.90, 0.93, 0.97, 1.0), 0.3);
    // Headlight
    m.aabb(Vec3::new(14.0, 2.0, 0.9), Vec3::new(0.10, 0.22, 0.28), Vec4::new(1.0, 0.96, 0.80, 1.0), 1.0);

    // Two trailing boxcars
    for k in 0..2 {
        let off = -26.0 - k as f32 * 24.0;
        m.aabb(Vec3::new(off, 2.4, 0.0), Vec3::new(10.0, 2.0, 1.55), rust, 1.0);
        m.aabb(Vec3::new(off, 4.5, 0.0), Vec3::new(10.2, 0.14, 1.65), trim, 1.0);
        m.aabb(Vec3::new(off, 4.68, 0.0), Vec3::new(10.2, 0.06, 1.65), Vec4::new(0.90, 0.93, 0.97, 1.0), 0.3);
        for sx in [-6.0f32, 6.0] {
            for sz in [-1.5f32, 1.5] {
                m.cylinder(
                    Vec3::new(off + sx, 0.52, sz - 0.05),
                    Vec3::new(off + sx, 0.52, sz + 0.28),
                    0.50,
                    0.50,
                    10,
                    Vec4::new(0.09, 0.09, 0.10, 1.0),
                );
            }
        }
    }
    m
}

/// Simple police cruiser silhouette (fallback when no GTA model is present).
pub fn build_police_car_mesh() -> MeshBuf {
    let body = Vec4::new(0.88, 0.89, 0.91, 1.0);
    let glass = Vec4::new(0.10, 0.13, 0.17, 1.0);
    let black = Vec4::new(0.07, 0.07, 0.08, 1.0);
    let red = Vec4::new(0.80, 0.10, 0.10, 1.0);
    let blue = Vec4::new(0.12, 0.28, 0.85, 1.0);
    let mut m = MeshBuf::new();
    m.aabb(Vec3::new(0.0, 0.52, 0.0), Vec3::new(0.92, 0.34, 2.25), body, 1.0);
    m.aabb(Vec3::new(0.0, 0.98, 0.15), Vec3::new(0.84, 0.32, 1.15), body, 1.0);
    m.aabb(Vec3::new(0.0, 1.02, 1.30), Vec3::new(0.80, 0.26, 0.06), glass, 1.0);
    m.aabb(Vec3::new(0.0, 1.02, -1.02), Vec3::new(0.80, 0.24, 0.06), glass, 1.0);
    for s in [-1.0f32, 1.0] {
        m.aabb(Vec3::new(s * 0.85, 1.02, 0.15), Vec3::new(0.03, 0.22, 1.05), glass, 1.0);
    }
    // Light bar
    m.aabb(Vec3::new(0.0, 1.34, 0.15), Vec3::new(0.66, 0.06, 0.18), black, 1.0);
    m.aabb(Vec3::new(-0.34, 1.40, 0.15), Vec3::new(0.28, 0.05, 0.16), red, 1.0);
    m.aabb(Vec3::new(0.34, 1.40, 0.15), Vec3::new(0.28, 0.05, 0.16), blue, 1.0);
    // Bumpers
    m.aabb(Vec3::new(0.0, 0.40, 2.30), Vec3::new(0.94, 0.12, 0.08), black, 1.0);
    m.aabb(Vec3::new(0.0, 0.40, -2.30), Vec3::new(0.94, 0.12, 0.08), black, 1.0);
    for sx in [-1.0f32, 1.0] {
        for sz in [-1.45f32, 1.45] {
            m.cylinder(
                Vec3::new(sx * 0.82, 0.36, sz),
                Vec3::new(sx * 1.02, 0.36, sz),
                0.36,
                0.36,
                12,
                black,
            );
        }
    }
    m
}

/// The Ludendorff town gate/sign at the far end of the escape.
pub fn build_road_gate_mesh() -> MeshBuf {
    let post = Vec4::new(0.22, 0.20, 0.18, 1.0);
    let board = Vec4::new(0.14, 0.26, 0.20, 1.0);
    let mut m = MeshBuf::new();
    for s in [-1.0f32, 1.0] {
        m.aabb(Vec3::new(s * 15.5, 3.0, 0.0), Vec3::new(0.22, 3.0, 0.22), post, 1.0);
    }
    m.aabb(Vec3::new(0.0, 6.0, 0.0), Vec3::new(15.7, 0.16, 0.16), post, 1.0);
    m.aabb(Vec3::new(0.0, 5.2, 0.0), Vec3::new(4.2, 0.62, 0.08), board, 1.0);
    m
}

// Keep the helper trait alias used by callers.
pub type LevelMesh = MeshBuf;

#[allow(dead_code)]
fn _assert_geom_used() {
    let _ = geom::trs(Vec3::ZERO, 0.0, Vec3::ONE);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A heightfield built through the public fields, bypassing
    /// [`Heightfield::new`]'s validation.
    fn raw_heightfield(resolution: usize, cell_size: f32, height_count: usize) -> Heightfield {
        Heightfield {
            origin: Vec3::ZERO,
            resolution,
            cell_size,
            heights: vec![0.0; height_count],
        }
    }

    /// The tag matrix is public and documented on [`ColliderTag`]: stance,
    /// movement and sight are three different questions, and this table is the
    /// only place all four answers are written down together.
    ///
    /// "All four" is enforced, not asserted in prose. The three predicates are
    /// exhaustive `match self` with no `_` arm, so a fifth variant does not
    /// compile until someone answers all three questions for it; and the table
    /// below is checked for coverage against [`ALL`], so a variant cannot be
    /// added while the table silently keeps saying nothing about it.
    ///
    /// The history behind the split, for whoever is tempted to re-merge the tags:
    /// before wave 18 `raycast_candidates` had **no tag filter at all**
    /// (`git show b3c1a09^:prologue/src/collision.rs`), so every collider stopped
    /// a ray and an opened doorway blocked shots whatever tag it carried. Wave 18
    /// added the `blocks_rays` filter; wave 19 gave an opened door its own tag so
    /// that decision no longer rides on what a floor means.
    #[test]
    fn collider_tag_matrix_is_the_documented_one() {
        const ALL: [ColliderTag; 4] = [
            ColliderTag::Solid,
            ColliderTag::Floor,
            ColliderTag::Door,
            ColliderTag::OpenDoor,
        ];
        // (tag, supports a stance, blocks a move, blocks a ray)
        let cases = [
            (ColliderTag::Solid, true, true, true),
            (ColliderTag::Floor, true, false, false),
            (ColliderTag::Door, false, false, true),
            (ColliderTag::OpenDoor, true, false, false),
        ];
        assert_eq!(
            cases.len(),
            ALL.len(),
            "every variant needs one row in this table"
        );
        for tag in ALL {
            assert_eq!(
                cases.iter().filter(|(c, ..)| *c == tag).count(),
                1,
                "{tag:?} must appear exactly once"
            );
            let (_, stance, movement, rays) = cases
                .iter()
                .find(|(c, ..)| *c == tag)
                .expect("covered above");
            assert_eq!(tag.supports_stance(), *stance, "{tag:?}: stance");
            assert_eq!(tag.blocks_movement(), *movement, "{tag:?}: movement");
            assert_eq!(tag.blocks_rays(), *rays, "{tag:?}: rays");
        }
    }

    #[test]
    fn ground_field_queries_degrade_on_a_malformed_grid() {
        // `Heightfield`'s fields are public, so `GroundField::new` can receive a
        // grid that never passed `Heightfield::new`'s validation. Queries must
        // report holes instead of underflowing `resolution - 1`/`- 2`, dividing
        // by a non-finite cell size or panicking inside `f32::clamp`.
        for (resolution, cell_size, height_count) in [
            (0usize, 1.0f32, 0usize),
            (1, 1.0, 1),
            (2, f32::NAN, 4),
            (2, f32::INFINITY, 4),
            (2, 0.0, 4),
            (2, -1.0, 4),
        ] {
            let field = GroundField::new(raw_heightfield(resolution, cell_size, height_count));
            let label = format!("resolution {resolution}, cell size {cell_size}");
            assert_eq!(field.height_at(0.5, 0.5), None, "{label}");
            assert_eq!(field.normal_at(0.5, 0.5), None, "{label}");
            // Extreme indices must not overflow or panic.
            let _ = field.sample_covered(usize::MAX, usize::MAX);
            let _ = field.cell_covered(usize::MAX, usize::MAX);
        }
    }

    #[test]
    fn ground_field_coverage_lookup_is_bounds_checked() {
        // Resolution 3 expects 9 samples but only 4 exist: corner (2, 2) maps to
        // coverage index 8 and must read as "not covered", not panic.
        let field = GroundField::new(raw_heightfield(3, 1.0, 4));
        assert!(field.sample_covered(0, 0));
        assert!(!field.sample_covered(2, 2));
        // Cell (1, 1) needs corners 4, 5, 7, 8 - all past the buffer - so it is a
        // hole rather than an interpolated guess.
        assert_eq!(field.height_at(1.5, 1.5), None);
    }

    /// The signature is the LOS/collision cache key for terrain, so it must
    /// cover *every* sample and every coverage flag - not a sample of samples.
    #[test]
    fn ground_field_signature_covers_every_sample_and_coverage_flag() {
        let base = Heightfield::flat(Vec3::ZERO, 4, 1.0, 2.0);
        let plain = GroundField::new(base.clone());
        assert_eq!(plain.signature(), GroundField::new(base.clone()).signature());

        // Index 5 is neither the first, the middle nor the last sample, so the
        // old three-sample fingerprint would have missed it.
        let mut heights = base.heights.clone();
        heights[5] = 2.5;
        let edited = GroundField::new(Heightfield::new(Vec3::ZERO, 4, 1.0, heights));
        assert_ne!(plain.signature(), edited.signature());

        // Same heights, one coverage flag flipped: a different field.
        let mut coverage = vec![true; base.heights.len()];
        coverage[5] = false;
        let holed = GroundField::with_coverage(base.clone(), coverage);
        assert_ne!(plain.signature(), holed.signature());

        // Shape and placement are hashed as well.
        let moved = GroundField::new(Heightfield::flat(Vec3::new(1.0, 0.0, 0.0), 4, 1.0, 2.0));
        assert_ne!(plain.signature(), moved.signature());
        let scaled = GroundField::new(Heightfield::flat(Vec3::ZERO, 4, 2.0, 2.0));
        assert_ne!(plain.signature(), scaled.signature());
        let denser = GroundField::new(Heightfield::flat(Vec3::ZERO, 5, 1.0, 2.0));
        assert_ne!(plain.signature(), denser.signature());
    }

    #[test]
    fn well_formed_ground_field_still_answers_queries() {
        let field = GroundField::new(Heightfield::flat(Vec3::ZERO, 4, 1.0, 2.0));
        assert_eq!(field.height_at(0.5, 0.5), Some(2.0));
        // The far edge clamps into the last cell instead of falling off.
        assert_eq!(field.height_at(3.0, 3.0), Some(2.0));
        let normal = field.normal_at(1.5, 1.5).expect("flat field has a normal");
        assert!(normal.y > 0.99, "flat field normal is not up: {normal:?}");
        assert!(field.sample_covered(3, 3));
    }

    /// `rebuild_terrain` bakes `Floor` only; an opened door is a standable box,
    /// not ground, and baking it would make the heightfield depend on mission
    /// state.
    ///
    /// Synthetic on purpose. On the shipped level the difference is invisible —
    /// the bake keeps the **lowest** top per cell and both sources carry a y = 0.0
    /// slab under the doorway, so `min(0.0, 3.6)` bakes to 0.0 whether or not the
    /// filter admits `OpenDoor`. Here the second level has no floor under the door
    /// at all, so widening the filter to `Floor | OpenDoor` bakes a 3.6 m street
    /// and this test fails; the third level is the shipped arrangement, and it
    /// pins *why* the shipped level cannot tell the difference.
    #[test]
    fn terrain_bake_ignores_an_open_door() {
        let open_door = |center: Vec3, half: Vec3| BoxCollider {
            center,
            half,
            tag: ColliderTag::OpenDoor,
            id: 0,
        };
        let level_with = |colliders: Vec<BoxCollider>| Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders,
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::new(-20.0, -5.0, -20.0),
            bounds_max: Vec3::new(20.0, 10.0, 20.0),
            terrain: None,
            terrain_revision: 0,
        };

        // Nothing but an opened door: there is no ground to bake.
        let mut door_only = level_with(vec![open_door(Vec3::new(0.0, 1.8, 0.0), Vec3::new(2.0, 1.8, 2.0))]);
        door_only.rebuild_terrain();
        assert!(
            door_only.terrain.is_none(),
            "an opened door is not ground: baked {:?}",
            door_only.terrain_height(0.0, 0.0)
        );
        assert_eq!(door_only.terrain_height(0.0, 0.0), None);

        // The shipped arrangement: a y = 0.0 slab under the door. Lowest top wins,
        // so the door's 3.6 m box cannot lift the cell even if it were admitted.
        let mut covered = level_with(vec![
            BoxCollider::floor(Vec3::new(0.0, -0.25, 0.0), Vec3::new(10.0, 0.25, 10.0)),
            open_door(Vec3::new(0.0, 1.8, 0.0), Vec3::new(2.0, 1.8, 2.0)),
        ]);
        covered.rebuild_terrain();
        assert_eq!(
            covered.terrain_height(0.0, 0.0),
            Some(0.0),
            "the floor under the doorway must decide the baked height, not the door"
        );

        // A mixed cell where the door is *taller* than the floor around it and the
        // floor does not reach under it: still no ground under the door, ground
        // everywhere the floor covers.
        let mut beside = level_with(vec![
            BoxCollider::floor(Vec3::new(6.0, -0.25, 0.0), Vec3::new(2.0, 0.25, 10.0)),
            open_door(Vec3::new(0.0, 1.8, 0.0), Vec3::new(2.0, 1.8, 2.0)),
        ]);
        beside.rebuild_terrain();
        assert_eq!(beside.terrain_height(6.0, 0.0), Some(0.0));
        assert_eq!(
            beside.terrain_height(0.0, 0.0),
            None,
            "the doorway has no ground because only the opened door stands there"
        );
    }

    #[test]
    fn rebuild_terrain_rebakes_from_the_current_collider_set() {
        let mut level = Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders: vec![BoxCollider::floor(
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(10.0, 0.5, 10.0),
            )],
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::new(-20.0, -5.0, -20.0),
            bounds_max: Vec3::new(20.0, 10.0, 20.0),
            terrain: None,
            terrain_revision: 0,
        };
        level.rebuild_terrain();
        assert_eq!(level.terrain_height(0.0, 0.0), Some(0.5));
        let baked_revision = level.terrain_revision;

        // Removing the floor and re-baking must drop it: the field may never
        // keep samples from a collider set that no longer exists.
        level.colliders.clear();
        level.rebuild_terrain();
        assert!(level.terrain.is_none(), "re-bake kept a dead floor");
        assert_eq!(level.terrain_height(0.0, 0.0), None);
        assert!(
            level.terrain_revision > baked_revision,
            "re-bake did not bump the terrain revision"
        );
    }

    fn snow_batch(mesh: MeshBuf) -> StaticBatch {
        StaticBatch {
            name: "snow".to_string(),
            texture: TextureSlot::Snow,
            mesh,
            metallic: 0.0,
            roughness: 1.0,
            env_mode: 1,
        }
    }

    #[test]
    fn geometry_bounds_cover_colliders_and_static_vertices() {
        let colliders = vec![
            BoxCollider::floor(Vec3::new(0.0, -0.5, -100.0), Vec3::new(220.0, 0.5, 250.0)),
            BoxCollider::solid(Vec3::new(4.0, 8.0, 12.0), Vec3::new(2.0, 8.0, 2.0)),
        ];
        let (min, max) = geometry_bounds(&colliders, &[]).expect("collider bounds");
        assert_eq!(min, Vec3::new(-220.0, -1.0, -350.0));
        assert_eq!(max, Vec3::new(220.0, 16.0, 150.0));

        // Visible geometry without a collider still has to fall inside the
        // bounds: the renderer fits its light volume to them.
        let mut mesh = MeshBuf::new();
        mesh.aabb(
            Vec3::new(30.0, 1.0, 0.0),
            Vec3::new(1.0, 1.0, 2.0),
            Vec4::ONE,
            1.0,
        );
        let (min, max) = geometry_bounds(&[], &[snow_batch(mesh)]).expect("batch bounds");
        assert_eq!(min, Vec3::new(29.0, 0.0, -2.0));
        assert_eq!(max, Vec3::new(31.0, 2.0, 2.0));

        // Non-finite samples are ignored instead of poisoning the rectangle.
        let mut mixed = MeshBuf::new();
        mixed.aabb(Vec3::new(5.0, 0.5, 5.0), Vec3::splat(0.5), Vec4::ONE, 1.0);
        mixed
            .verts
            .push(ow_render::mesh::Vertex::new(Vec3::new(f32::NAN, 0.0, 0.0)));
        let (min, max) = geometry_bounds(&[], &[snow_batch(mixed)]).expect("finite samples kept");
        assert_eq!(min, Vec3::new(4.5, 0.0, 4.5));
        assert_eq!(max, Vec3::new(5.5, 1.0, 5.5));

        // A batch with no finite sample contributes nothing at all.
        let mut bad = MeshBuf::new();
        bad.verts
            .push(ow_render::mesh::Vertex::new(Vec3::new(f32::INFINITY, 0.0, 0.0)));
        assert!(geometry_bounds(&[], &[snow_batch(bad)]).is_none());
        assert!(geometry_bounds(&[], &[]).is_none());
    }

    #[test]
    fn fitted_bounds_grow_to_the_geometry_and_keep_the_envelope() {
        let mut level = Level {
            source: LevelSource::Procedural,
            batches: Vec::new(),
            colliders: vec![
                // The street slab: 220 m to each side, well past the literal.
                BoxCollider::floor(Vec3::new(0.0, -0.5, -100.0), Vec3::new(220.0, 0.5, 250.0)),
                // A low wall: the envelope's headroom must survive.
                BoxCollider::solid(Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.0, 1.0, 1.0)),
            ],
            markers: Vec::new(),
            camera_paths: Vec::new(),
            getaway_path: Vec::new(),
            enemy_path: Vec::new(),
            companion_route: Vec::new(),
            bounds_min: Vec3::new(-200.0, -2.0, -400.0),
            bounds_max: Vec3::new(200.0, 40.0, 60.0),
            terrain: None,
            terrain_revision: 0,
        };
        level.fit_bounds_to_geometry();
        // Grown along every axis the geometry reaches past, and never shrunk:
        // the authored headroom above the level stays (the geometry's -1..16 m
        // is inside the envelope's -2..40 m).
        assert_eq!(level.bounds_min, Vec3::new(-220.0, -2.0, -400.0));
        assert_eq!(level.bounds_max, Vec3::new(220.0, 40.0, 150.0));

        // Terrain queries follow the fitted bounds: the slab is ground now.
        level.rebuild_terrain();
        assert_eq!(level.terrain_height(210.0, -100.0), Some(0.0));

        // A level with no geometry keeps its envelope instead of collapsing.
        let mut empty = level.clone();
        empty.colliders.clear();
        empty.batches.clear();
        empty.bounds_min = Vec3::new(-1.0, -2.0, -1.0);
        empty.bounds_max = Vec3::new(1.0, 2.0, 1.0);
        empty.fit_bounds_to_geometry();
        assert_eq!(empty.bounds_min, Vec3::new(-1.0, -2.0, -1.0));
        assert_eq!(empty.bounds_max, Vec3::new(1.0, 2.0, 1.0));
    }

    /// The procedural level's declared bounds must contain the ground it
    /// builds: the street slab reaches x = ±220, and terrain queries are
    /// clamped to the bounds, so a stale literal made a raycast report ground
    /// where `terrain_height` reported none.
    #[test]
    fn procedural_bounds_contain_the_street_slab() {
        let level = Level::procedural();
        assert!(
            level.bounds_min.x <= -220.0 && level.bounds_max.x >= 220.0,
            "bounds {:?}..{:?} clip the snow slab",
            level.bounds_min,
            level.bounds_max
        );
        assert_eq!(level.terrain_height(210.0, -100.0), Some(0.0));
        assert_eq!(level.terrain_height(-210.0, -100.0), Some(0.0));
    }

    // ------------------------------------------------------------------
    // level-fuzz: deterministic model check of the Level / GroundField
    // invariants.
    //
    // A fixed-seed LCG drives a bounded operation sequence (rectangle
    // painting through `rebuild_terrain`, direct sample writes, coverage
    // flips, collider add/remove/retag and hostile public-field mutations)
    // against an independent reference model: a `HashMap` of sample cell ->
    // height option, the coverage mask, the collider list with its tags and
    // the bounds. After every step the level is cross-checked against the
    // model: height queries, bounds containment, the GroundField signature,
    // the tag predicates, raycasts and ground probes. The corpus is a pure
    // function of the seed, so a failure reproduces exactly.
    // ------------------------------------------------------------------

    use std::collections::HashMap;

    /// Fixed-seed LCG: no dependency, identical corpus on every run.
    struct ModelRng(u64);

    impl ModelRng {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 32) as u32
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next_u32() as usize) % n
        }

        fn unit(&mut self) -> f32 {
            self.next_u32() as f32 / u32::MAX as f32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }

        fn chance(&mut self, percent: u32) -> bool {
            self.next_u32() % 100 < percent
        }
    }

    /// A height written into a sample: non-finite values must be sanitized into
    /// holes, and the finite extremes stay small enough that the f32 triangle
    /// interpolation cannot overflow (the model interpolates in f64).
    fn sample_value(rng: &mut ModelRng) -> f32 {
        match rng.below(8) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => 1.0e30,
            4 => -1.0e30,
            5 => f32::MIN_POSITIVE,
            6 => -f32::MIN_POSITIVE,
            _ => rng.range(-50.0, 50.0),
        }
    }

    /// A hostile coordinate for painted rectangle geometry.
    ///
    /// The finite extremes at `±3e38` (and the `f32::MAX`/`MIN` pair) are the
    /// coordinates that used to overflow `ColliderGrid::build_from`
    /// (`collision.rs`): the f32 span between opposite extremes is infinite and
    /// `(span / GRID_CELL).ceil() as usize + 1` panicked in debug. Collision now
    /// computes the span in f64, caps the cells per axis and clamps the extent
    /// to the world bounds, filing outside colliders under the edge cells, so
    /// they are ordinary hostile input here: the model below restates the level
    /// rule (non-finite boxes are skipped; a finite extreme on a bounded grid
    /// covers no sample) and the corpus cross-checks the result like any other
    /// paint.
    fn hostile_geometry(rng: &mut ModelRng) -> f32 {
        [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            3.0e38,
            -3.0e38,
            f32::MAX,
            f32::MIN,
        ][rng.below(7)]
    }

    /// The documented tag matrix, restated independently of the predicates:
    /// `(supports a stance, blocks movement, blocks rays)`.
    fn model_tag(tag: ColliderTag) -> (bool, bool, bool) {
        match tag {
            ColliderTag::Solid => (true, true, true),
            ColliderTag::Floor => (true, false, false),
            ColliderTag::Door => (false, false, true),
            ColliderTag::OpenDoor => (true, false, false),
        }
    }

    /// Everything `GroundField::signature_of` hashes, kept so the check can
    /// prove the signature changes exactly when the content does.
    #[derive(Clone, PartialEq, Eq)]
    struct FieldKey {
        resolution: usize,
        cell_size: u32,
        origin_x: u32,
        origin_z: u32,
        heights: Vec<u32>,
        coverage: Vec<bool>,
    }

    /// Independent reference for one `GroundField`: the sanitized samples as a
    /// `HashMap` of sample cell -> height option, plus the shape and coverage
    /// mask it was built with.
    #[derive(Clone)]
    struct ModelField {
        origin: Vec3,
        resolution: usize,
        cell_size: f32,
        /// Sanitized samples in flat order: a hole is stored as `0.0` with a
        /// `false` coverage flag, exactly like `GroundField::with_coverage`.
        heights: Vec<f32>,
        coverage: Vec<bool>,
        /// Sample cell -> height, `None` for a hole. Only cells materialized in
        /// `heights` appear, so a hostile shape cannot make the map size
        /// depend on `resolution * resolution`.
        samples: HashMap<(usize, usize), Option<f32>>,
    }

    impl ModelField {
        fn from_raw(
            origin: Vec3,
            resolution: usize,
            cell_size: f32,
            mut heights: Vec<f32>,
            mut coverage: Vec<bool>,
        ) -> Self {
            assert_eq!(
                coverage.len(),
                heights.len(),
                "model coverage must match the samples"
            );
            for (height, covered) in heights.iter_mut().zip(coverage.iter_mut()) {
                if !height.is_finite() {
                    *height = 0.0;
                    *covered = false;
                }
            }
            let mut samples = HashMap::new();
            if resolution > 0 {
                for (index, (&height, &covered)) in heights.iter().zip(&coverage).enumerate() {
                    samples.insert(
                        (index % resolution, index / resolution),
                        covered.then_some(height),
                    );
                }
            }
            Self {
                origin,
                resolution,
                cell_size,
                heights,
                coverage,
                samples,
            }
        }

        fn extent(&self) -> f32 {
            if self.resolution < 2 {
                0.0
            } else {
                (self.resolution - 1) as f32 * self.cell_size
            }
        }

        fn grid_valid(&self) -> bool {
            self.resolution >= 2 && self.cell_size.is_finite() && self.cell_size > 0.0
        }

        fn sample(&self, ix: usize, iz: usize) -> Option<f32> {
            self.samples.get(&(ix, iz)).copied().flatten()
        }

        fn cell_covered(&self, ix: usize, iz: usize) -> bool {
            let (x1, z1) = (ix.saturating_add(1), iz.saturating_add(1));
            self.sample(ix, iz).is_some()
                && self.sample(x1, iz).is_some()
                && self.sample(ix, z1).is_some()
                && self.sample(x1, z1).is_some()
        }

        /// Cell a world XZ position resolves to, restating the documented grid
        /// math (strict footprint, then `floor / min(resolution - 2)`).
        fn covering_cell(&self, x: f32, z: f32) -> Option<(usize, usize, f32, f32)> {
            if !self.grid_valid() {
                return None;
            }
            let extent = self.extent();
            let lx = x - self.origin.x;
            let lz = z - self.origin.z;
            if !lx.is_finite()
                || !lz.is_finite()
                || lx < 0.0
                || lx > extent
                || lz < 0.0
                || lz > extent
            {
                return None;
            }
            let last_cell = (self.resolution - 2) as f32;
            let gx = lx / self.cell_size;
            let gz = lz / self.cell_size;
            let ix = gx.floor().min(last_cell) as usize;
            let iz = gz.floor().min(last_cell) as usize;
            Some((ix, iz, gx - ix as f32, gz - iz as f32))
        }

        fn cell_covered_at(&self, x: f32, z: f32) -> bool {
            self.covering_cell(x, z)
                .is_some_and(|(ix, iz, _, _)| self.cell_covered(ix, iz))
        }

        /// Triangle-interpolated height at world XZ, restated from the
        /// documented surface (`p00, p01, p10` / `p10, p01, p11` split,
        /// evaluated in f64) and filtered to finite values.
        fn query(&self, x: f32, z: f32) -> Option<f32> {
            let (ix, iz, fx, fz) = self.covering_cell(x, z)?;
            let (h00, h10, h01, h11) = (
                self.sample(ix, iz)?,
                self.sample(ix.saturating_add(1), iz)?,
                self.sample(ix, iz.saturating_add(1))?,
                self.sample(ix.saturating_add(1), iz.saturating_add(1))?,
            );
            let (fx, fz) = (f64::from(fx), f64::from(fz));
            let (h00, h10, h01, h11) =
                (f64::from(h00), f64::from(h10), f64::from(h01), f64::from(h11));
            let height = if fx + fz <= 1.0 {
                h00 + fx * (h10 - h00) + fz * (h01 - h00)
            } else {
                h11 + (1.0 - fx) * (h01 - h11) + (1.0 - fz) * (h10 - h11)
            } as f32;
            height.is_finite().then_some(height)
        }

        /// Cells whose four corners are materialized, sorted so iteration is
        /// deterministic (`HashMap` order is randomized per process).
        fn covered_cells(&self) -> Vec<(usize, usize)> {
            let mut candidates: Vec<(usize, usize)> = Vec::new();
            for &(ix, iz) in self.samples.keys() {
                for cx in ix.saturating_sub(1)..=ix {
                    for cz in iz.saturating_sub(1)..=iz {
                        candidates.push((cx, cz));
                    }
                }
            }
            candidates.sort_unstable();
            candidates.dedup();
            candidates.retain(|&(ix, iz)| self.cell_covered(ix, iz));
            candidates
        }

        fn content_key(&self) -> FieldKey {
            FieldKey {
                resolution: self.resolution,
                cell_size: self.cell_size.to_bits(),
                origin_x: self.origin.x.to_bits(),
                origin_z: self.origin.z.to_bits(),
                heights: self.heights.iter().map(|height| height.to_bits()).collect(),
                coverage: self.coverage.clone(),
            }
        }
    }

    /// The reference model of the `Level` surface this check owns: the declared
    /// envelope, the collider list with tags and the expected `GroundField`.
    struct LevelModel {
        bounds_min: Vec3,
        bounds_max: Vec3,
        colliders: Vec<BoxCollider>,
        field: Option<ModelField>,
    }

    impl LevelModel {
        fn new(bounds_min: Vec3, bounds_max: Vec3, colliders: Vec<BoxCollider>) -> Self {
            Self {
                bounds_min,
                bounds_max,
                colliders,
                field: None,
            }
        }

        /// Restates `Level::rebuild_terrain` from its documented rule: the
        /// square ~1 m grid over the bounds, painted by `Floor` rectangles,
        /// lowest top per sample, uncovered samples are holes.
        fn rebuild_terrain(&mut self) {
            const CELL: f32 = 1.0;
            const MAX_RESOLUTION: usize = 1025;
            let (min, max) = (self.bounds_min, self.bounds_max);
            if !(min.x.is_finite() && min.z.is_finite() && max.x.is_finite() && max.z.is_finite())
                || max.x <= min.x
                || max.z <= min.z
            {
                self.field = None;
                return;
            }
            let span = (max.x - min.x).max(max.z - min.z);
            let wanted = (span / CELL).ceil();
            if !wanted.is_finite() {
                self.field = None;
                return;
            }
            let resolution = (wanted as usize).saturating_add(1).clamp(2, MAX_RESOLUTION);
            let cell_size = span / (resolution - 1) as f32;
            let origin = Vec3::new(min.x, 0.0, min.z);
            let floors: Vec<&BoxCollider> = self
                .colliders
                .iter()
                .filter(|c| c.tag == ColliderTag::Floor)
                .collect();
            if floors.is_empty() {
                self.field = None;
                return;
            }
            let mut heights = vec![f32::INFINITY; resolution * resolution];
            let mut coverage = vec![false; resolution * resolution];
            for iz in 0..resolution {
                let z = f64::from(origin.z) + iz as f64 * f64::from(cell_size);
                for ix in 0..resolution {
                    let x = f64::from(origin.x) + ix as f64 * f64::from(cell_size);
                    let mut top = f64::INFINITY;
                    for floor in &floors {
                        let (cmin, cmax) = (floor.min(), floor.max());
                        if !(cmin.x.is_finite()
                            && cmax.x.is_finite()
                            && cmin.z.is_finite()
                            && cmax.z.is_finite()
                            && cmax.y.is_finite())
                        {
                            continue;
                        }
                        if x >= f64::from(cmin.x)
                            && x <= f64::from(cmax.x)
                            && z >= f64::from(cmin.z)
                            && z <= f64::from(cmax.z)
                        {
                            top = top.min(f64::from(cmax.y));
                        }
                    }
                    if top.is_finite() {
                        coverage[iz * resolution + ix] = true;
                        heights[iz * resolution + ix] = top as f32;
                    }
                }
            }
            for (height, covered) in heights.iter_mut().zip(&coverage) {
                if !covered {
                    *height = 0.0;
                }
            }
            self.field = Some(ModelField::from_raw(
                origin,
                resolution,
                cell_size,
                heights,
                coverage,
            ));
        }
    }

    #[derive(Default)]
    struct ModelCounts {
        paints: usize,
        inverted_paints: usize,
        overshoot_paints: usize,
        offgrid_paints: usize,
        hostile_paints: usize,
        extreme_paints: usize,
        removed_paints: usize,
        rebuilds: usize,
        sample_writes: usize,
        coverage_flips: usize,
        collider_adds: usize,
        collider_removes: usize,
        collider_retags: usize,
        hostile_fields: usize,
        fixed_fields: usize,
        clears: usize,
        queries: usize,
        height_some: usize,
        height_none: usize,
        hostile_queries: usize,
        outside_bounds_queries: usize,
        covered_cells: usize,
        covered_outside_bounds: usize,
        normals_some: usize,
        normals_none: usize,
        rays: usize,
        ray_hits: usize,
        tag_seen: [usize; 4],
    }

    fn approx_relative(actual: f32, expected: f32) {
        let scale = actual.abs().max(expected.abs()).max(1.0);
        assert!(
            (actual - expected).abs() <= scale * 1.0e-5,
            "{actual} != {expected} (relative comparison)"
        );
    }

    fn trim_colliders(level: &mut Level, model: &mut LevelModel, rng: &mut ModelRng) {
        // Keep the list (and the model's O(samples x floors) rebuild) bounded.
        while model.colliders.len() > 32 {
            let index = rng.below(model.colliders.len());
            level.colliders.remove(index);
            model.colliders.remove(index);
        }
    }

    /// A box strictly inside the envelope: ray-blocking colliders must never
    /// reach outside the bounds, or a raycast could legitimately hit them there
    /// and the "hits stay inside bounds ∩ footprint" invariant would be about
    /// the collider, not the terrain.
    fn inside_box(rng: &mut ModelRng, min: Vec3, max: Vec3, tag: ColliderTag, id: u8) -> BoxCollider {
        let half = Vec3::new(rng.range(0.1, 3.0), rng.range(0.05, 1.0), rng.range(0.1, 3.0));
        let pad = 0.5;
        BoxCollider {
            center: Vec3::new(
                rng.range(min.x + half.x + pad, max.x - half.x - pad),
                rng.range(half.y, 4.0),
                rng.range(min.z + half.z + pad, max.z - half.z - pad),
            ),
            half,
            tag,
            id,
        }
    }

    fn paint_rectangle(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        trim_colliders(level, model, rng);
        let (min, max) = (model.bounds_min, model.bounds_max);
        let mode = rng.below(9);
        let mut half = Vec3::new(rng.range(0.2, 6.0), rng.range(0.05, 1.5), rng.range(0.2, 6.0));
        let mut center = Vec3::new(
            rng.range(min.x + half.x + 0.5, max.x - half.x - 0.5),
            rng.range(0.0, 3.0),
            rng.range(min.z + half.z + 0.5, max.z - half.z - 0.5),
        );
        match mode {
            0 => {}
            1 => half.x = -half.x,
            2 => {
                // Outside the bounds but inside the square footprint's
                // overshoot on the shorter axis: the bake paints it, the query
                // gate must refuse it.
                let span = (max.x - min.x).max(max.z - min.z);
                let overshoot = min.z + span;
                center = Vec3::new(
                    rng.range(min.x + 2.0, max.x - 2.0),
                    rng.range(0.0, 2.0),
                    rng.range(max.z + 1.0, overshoot.min(max.z + 12.0) - 1.0),
                );
                half = Vec3::new(rng.range(0.5, 3.0), rng.range(0.05, 1.0), rng.range(0.5, 3.0));
            }
            3 => {
                // Entirely outside the footprint: the paint loop clamps it away.
                center = Vec3::new(min.x - 40.0, rng.range(0.0, 3.0), min.z - 40.0);
            }
            4 => half.y = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][rng.below(3)],
            5 => {
                center.x = hostile_geometry(rng);
                if center.x.is_finite() {
                    counts.extreme_paints += 1;
                }
            }
            6 => {
                center.z = hostile_geometry(rng);
                if center.z.is_finite() {
                    counts.extreme_paints += 1;
                }
            }
            8 => {
                // Opposite finite extremes on both axes in one box: each
                // coordinate is finite while the f32 span between them
                // overflows to infinity.
                center.x = 3.0e38;
                center.z = -3.0e38;
                counts.extreme_paints += 1;
            }
            _ => half = Vec3::new(500.0, rng.range(0.1, 1.0), 500.0),
        }
        let id = rng.below(4) as u8;
        let collider = BoxCollider {
            center,
            half,
            tag: ColliderTag::Floor,
            id,
        };
        level.colliders.push(collider.clone());
        model.colliders.push(collider);
        level.rebuild_terrain();
        model.rebuild_terrain();
        counts.paints += 1;
        match mode {
            1 => counts.inverted_paints += 1,
            2 => counts.overshoot_paints += 1,
            3 => counts.offgrid_paints += 1,
            4..=6 | 8 => counts.hostile_paints += 1,
            _ => {}
        }
    }

    fn remove_floor(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        let floors: Vec<usize> = model
            .colliders
            .iter()
            .enumerate()
            .filter(|(_, c)| c.tag == ColliderTag::Floor)
            .map(|(index, _)| index)
            .collect();
        if floors.is_empty() {
            return;
        }
        let index = floors[rng.below(floors.len())];
        level.colliders.remove(index);
        model.colliders.remove(index);
        level.rebuild_terrain();
        model.rebuild_terrain();
        counts.removed_paints += 1;
    }

    fn add_collider(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        trim_colliders(level, model, rng);
        let tag = ColliderTag::ALL[rng.below(ColliderTag::ALL.len())];
        let id = rng.below(4) as u8;
        let collider = if tag == ColliderTag::Floor {
            // Floors are ground, not rays: they may roam outside the envelope.
            BoxCollider {
                center: Vec3::new(
                    rng.range(-35.0, 35.0),
                    rng.range(0.0, 3.0),
                    rng.range(-35.0, 35.0),
                ),
                half: Vec3::new(rng.range(0.1, 5.0), rng.range(0.05, 1.0), rng.range(0.1, 5.0)),
                tag,
                id,
            }
        } else {
            inside_box(rng, model.bounds_min, model.bounds_max, tag, id)
        };
        level.colliders.push(collider.clone());
        model.colliders.push(collider);
        level.rebuild_terrain();
        model.rebuild_terrain();
        counts.collider_adds += 1;
    }

    fn remove_collider(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        if model.colliders.is_empty() {
            return;
        }
        let index = rng.below(model.colliders.len());
        level.colliders.remove(index);
        model.colliders.remove(index);
        level.rebuild_terrain();
        model.rebuild_terrain();
        counts.collider_removes += 1;
    }

    fn retag_collider(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        if model.colliders.is_empty() {
            return;
        }
        let index = rng.below(model.colliders.len());
        let tag = ColliderTag::ALL[rng.below(ColliderTag::ALL.len())];
        let mut collider = model.colliders[index].clone();
        collider.tag = tag;
        if model_tag(tag).2 {
            // A ray-blocking tag must stay inside the envelope.
            let id = collider.id;
            collider = inside_box(rng, model.bounds_min, model.bounds_max, tag, id);
        }
        level.colliders[index] = collider.clone();
        model.colliders[index] = collider;
        level.rebuild_terrain();
        model.rebuild_terrain();
        counts.collider_retags += 1;
    }

    fn write_samples(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        let mut heightfield = match level.terrain.as_ref() {
            Some(terrain) => terrain.heightfield().clone(),
            None => return,
        };
        if heightfield.heights.is_empty() {
            return;
        }
        let coverage = model.field.as_ref().expect("terrain model").coverage.clone();
        for _ in 0..1 + rng.below(3) {
            let index = rng.below(heightfield.heights.len());
            heightfield.heights[index] = if rng.chance(50) {
                sample_value(rng)
            } else {
                rng.range(-20.0, 20.0)
            };
        }
        let expected = ModelField::from_raw(
            heightfield.origin,
            heightfield.resolution,
            heightfield.cell_size,
            heightfield.heights.clone(),
            coverage.clone(),
        );
        level.set_terrain(Some(GroundField::with_coverage(heightfield, coverage)));
        model.field = Some(expected);
        counts.sample_writes += 1;
    }

    fn flip_coverage(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        let heightfield = match level.terrain.as_ref() {
            Some(terrain) => terrain.heightfield().clone(),
            None => return,
        };
        let mut coverage = model.field.as_ref().expect("terrain model").coverage.clone();
        if coverage.is_empty() {
            return;
        }
        for _ in 0..1 + rng.below(3) {
            let index = rng.below(coverage.len());
            coverage[index] = !coverage[index];
        }
        let expected = ModelField::from_raw(
            heightfield.origin,
            heightfield.resolution,
            heightfield.cell_size,
            heightfield.heights.clone(),
            coverage.clone(),
        );
        level.set_terrain(Some(GroundField::with_coverage(heightfield, coverage)));
        model.field = Some(expected);
        counts.coverage_flips += 1;
    }

    fn install_hostile_field(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        let sample_count = 4 + rng.below(8);
        let heights: Vec<f32> = (0..sample_count).map(|_| rng.range(-5.0, 5.0)).collect();
        let (origin, resolution, cell_size) = match rng.below(7) {
            0 => (Vec3::new(f32::NAN, 0.0, 0.0), 4usize, 1.0f32),
            1 => (Vec3::new(0.0, 0.0, f32::INFINITY), 4, 1.0),
            2 => (Vec3::ZERO, 4, f32::NAN),
            3 => (Vec3::ZERO, 4, f32::INFINITY),
            4 => (Vec3::ZERO, 4, 0.0),
            5 => (Vec3::ZERO, 100_000, 1.0),
            _ => (Vec3::ZERO, usize::MAX / 2, 1.0),
        };
        let heightfield = Heightfield {
            origin,
            resolution,
            cell_size,
            heights,
        };
        let coverage = vec![true; heightfield.heights.len()];
        let expected = ModelField::from_raw(
            origin,
            resolution,
            cell_size,
            heightfield.heights.clone(),
            coverage.clone(),
        );
        level.set_terrain(Some(GroundField::with_coverage(heightfield, coverage)));
        model.field = Some(expected);
        counts.hostile_fields += 1;
    }

    fn install_random_field(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        let resolution = 2 + rng.below(7);
        let cell_size = [0.5f32, 1.0, 2.5, 7.5][rng.below(4)];
        let origin = Vec3::new(rng.range(-30.0, 10.0), 0.0, rng.range(-30.0, 10.0));
        let heights: Vec<f32> = (0..resolution * resolution)
            .map(|_| rng.range(-3.0, 3.0))
            .collect();
        let coverage: Vec<bool> = (0..heights.len()).map(|_| rng.chance(80)).collect();
        let heightfield = Heightfield {
            origin,
            resolution,
            cell_size,
            heights,
        };
        let expected = ModelField::from_raw(
            origin,
            resolution,
            cell_size,
            heightfield.heights.clone(),
            coverage.clone(),
        );
        level.set_terrain(Some(GroundField::with_coverage(heightfield, coverage)));
        model.field = Some(expected);
        counts.fixed_fields += 1;
    }

    /// One operation of the model-check corpus.
    fn model_operation(
        level: &mut Level,
        model: &mut LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
    ) {
        match rng.below(100) {
            0..=17 => paint_rectangle(level, model, rng, counts),
            18..=23 => remove_floor(level, model, rng, counts),
            24..=27 => {
                level.rebuild_terrain();
                model.rebuild_terrain();
                counts.rebuilds += 1;
            }
            28..=37 => write_samples(level, model, rng, counts),
            38..=45 => flip_coverage(level, model, rng, counts),
            46..=55 => add_collider(level, model, rng, counts),
            56..=61 => remove_collider(level, model, rng, counts),
            62..=67 => retag_collider(level, model, rng, counts),
            68..=72 => install_hostile_field(level, model, rng, counts),
            73..=77 => {
                level.set_terrain(None);
                model.field = None;
                counts.clears += 1;
            }
            78..=82 => install_random_field(level, model, rng, counts),
            _ => {}
        }
    }

    /// Positions the corpus queries: random points around the envelope,
    /// exact bound edges, hostile coordinates, and the corners and centres of
    /// covered cells.
    fn query_positions(rng: &mut ModelRng, model: &LevelModel) -> Vec<Vec3> {
        let (min, max) = (model.bounds_min, model.bounds_max);
        let mut positions = Vec::new();
        for _ in 0..6 {
            positions.push(Vec3::new(
                rng.range(min.x - 10.0, max.x + 10.0),
                0.0,
                rng.range(min.z - 10.0, max.z + 10.0),
            ));
        }
        positions.push(Vec3::new(min.x, 0.0, min.z));
        positions.push(Vec3::new(max.x, 0.0, max.z));
        positions.push(Vec3::new(min.x, 0.0, max.z));
        positions.push(Vec3::new(max.x + 0.001, 0.0, min.z - 0.001));
        positions.push(Vec3::new(f32::NAN, 0.0, 0.0));
        positions.push(Vec3::new(0.0, 0.0, f32::INFINITY));
        positions.push(Vec3::new(f32::NEG_INFINITY, 0.0, f32::NAN));
        if let Some(field) = &model.field {
            for (ix, iz) in field.covered_cells().into_iter().take(4) {
                positions.push(Vec3::new(
                    field.origin.x + ix as f32 * field.cell_size,
                    0.0,
                    field.origin.z + iz as f32 * field.cell_size,
                ));
                positions.push(Vec3::new(
                    field.origin.x + (ix as f32 + 0.5) * field.cell_size,
                    0.0,
                    field.origin.z + (iz as f32 + 0.5) * field.cell_size,
                ));
            }
        }
        positions
    }

    /// Independent restatement of `ground_height(point, step)`: the highest
    /// stance-supporting collider top (from the model's tag table) at or below
    /// the step window, folded with the terrain surface.
    fn model_ground(model: &LevelModel, p: Vec3, step: f32, terrain: Option<f32>) -> Option<f32> {
        let mut best: Option<f32> = None;
        for collider in &model.colliders {
            if !model_tag(collider.tag).0 {
                continue;
            }
            let (cmin, cmax) = (collider.min(), collider.max());
            let probe = p.x;
            let probe_y = collider.center.y;
            let probe_z = p.z;
            let contains = probe >= cmin.x
                && probe <= cmax.x
                && probe_y >= cmin.y
                && probe_y <= cmax.y
                && probe_z >= cmin.z
                && probe_z <= cmax.z;
            if !contains {
                continue;
            }
            if cmax.y <= p.y + step {
                best = Some(best.map_or(cmax.y, |b: f32| b.max(cmax.y)));
            }
        }
        if let Some(height) = terrain {
            if height <= p.y + step {
                best = Some(best.map_or(height, |b: f32| b.max(height)));
            }
        }
        best
    }

    /// Bounds stay finite, ordered and are the model's envelope; every covered
    /// cell sits inside the field footprint, is answered when it lies inside
    /// the bounds and is refused when the square footprint overshoots them.
    fn check_bounds(level: &Level, model: &LevelModel, counts: &mut ModelCounts) {
        let (min, max) = (level.bounds_min, level.bounds_max);
        assert!(
            min.x.is_finite() && min.y.is_finite() && min.z.is_finite(),
            "bounds min is not finite: {min:?}"
        );
        assert!(
            max.x.is_finite() && max.y.is_finite() && max.z.is_finite(),
            "bounds max is not finite: {max:?}"
        );
        assert!(min.x <= max.x && min.y <= max.y && min.z <= max.z);
        assert_eq!(min, model.bounds_min);
        assert_eq!(max, model.bounds_max);

        let Some(field) = &model.field else {
            return;
        };
        if !field.grid_valid() || !field.origin.x.is_finite() || !field.origin.z.is_finite() {
            // An unindexable grid cannot answer a query at all; the query check
            // covers that. There is no reachable covered sample to place.
            return;
        }
        let extent = field.extent();
        for (ix, iz) in field.covered_cells() {
            counts.covered_cells += 1;
            let x = field.origin.x + (ix as f32 + 0.5) * field.cell_size;
            let z = field.origin.z + (iz as f32 + 0.5) * field.cell_size;
            assert!(x.is_finite() && z.is_finite(), "covered sample has a non-finite position");
            assert!(
                x >= field.origin.x && x <= field.origin.x + extent,
                "covered sample x = {x} outside the footprint"
            );
            assert!(
                z >= field.origin.z && z <= field.origin.z + extent,
                "covered sample z = {z} outside the footprint"
            );
            let inside = x >= min.x && x <= max.x && z >= min.z && z <= max.z;
            let expected = if inside { field.query(x, z) } else { None };
            let actual = level.terrain_height(x, z);
            match (actual, expected) {
                (Some(actual), Some(expected)) => {
                    assert!(actual.is_finite());
                    approx_relative(actual, expected);
                }
                (None, None) => {}
                (actual, expected) => panic!(
                    "covered cell ({ix}, {iz}) at ({x}, {z}): inside bounds = {inside}, \
                     query = {actual:?}, model = {expected:?}"
                ),
            }
            if !inside {
                counts.covered_outside_bounds += 1;
            }
        }
    }

    fn check_colliders(level: &Level, model: &LevelModel, counts: &mut ModelCounts) {
        assert_eq!(level.colliders.len(), model.colliders.len(), "collider count");
        for (index, (actual, expected)) in level.colliders.iter().zip(&model.colliders).enumerate() {
            assert_eq!(actual.center.x.to_bits(), expected.center.x.to_bits(), "collider {index} center.x");
            assert_eq!(actual.center.y.to_bits(), expected.center.y.to_bits(), "collider {index} center.y");
            assert_eq!(actual.center.z.to_bits(), expected.center.z.to_bits(), "collider {index} center.z");
            assert_eq!(actual.half.x.to_bits(), expected.half.x.to_bits(), "collider {index} half.x");
            assert_eq!(actual.half.y.to_bits(), expected.half.y.to_bits(), "collider {index} half.y");
            assert_eq!(actual.half.z.to_bits(), expected.half.z.to_bits(), "collider {index} half.z");
            assert_eq!(actual.tag, expected.tag, "collider {index} tag");
            assert_eq!(actual.id, expected.id, "collider {index} id");
            let (stance, movement, rays) = model_tag(actual.tag);
            assert_eq!(
                actual.tag.supports_stance(),
                stance,
                "collider {index} ({:?}) stance",
                actual.tag
            );
            assert_eq!(
                actual.tag.blocks_movement(),
                movement,
                "collider {index} ({:?}) movement",
                actual.tag
            );
            assert_eq!(
                actual.tag.blocks_rays(),
                rays,
                "collider {index} ({:?}) rays",
                actual.tag
            );
            counts.tag_seen[actual.tag as usize] += 1;
        }
    }

    /// The stored field is exactly the model's: shape, sanitized samples and
    /// coverage mask, bit for bit (a NaN shape bit pattern included).
    fn check_field(level: &Level, model: &LevelModel) {
        match (&level.terrain, &model.field) {
            (None, None) => {}
            (Some(actual), Some(expected)) => {
                let heightfield = actual.heightfield();
                assert_eq!(heightfield.resolution, expected.resolution, "resolution");
                assert_eq!(
                    heightfield.cell_size.to_bits(),
                    expected.cell_size.to_bits(),
                    "cell size"
                );
                assert_eq!(
                    heightfield.origin.x.to_bits(),
                    expected.origin.x.to_bits(),
                    "origin x"
                );
                assert_eq!(
                    heightfield.origin.z.to_bits(),
                    expected.origin.z.to_bits(),
                    "origin z"
                );
                assert_eq!(heightfield.heights.len(), expected.heights.len(), "height count");
                for (index, (actual, expected)) in
                    heightfield.heights.iter().zip(&expected.heights).enumerate()
                {
                    assert_eq!(actual.to_bits(), expected.to_bits(), "sample {index}");
                }
                assert_eq!(actual.coverage, expected.coverage, "coverage mask");
            }
            (actual, expected) => panic!(
                "terrain presence diverged: level {:?}, model {:?}",
                actual.as_ref().map(|field| field.heightfield().resolution),
                expected.as_ref().map(|field| field.resolution)
            ),
        }
    }

    fn check_queries(
        level: &Level,
        model: &LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
        step: usize,
    ) {
        for pos in query_positions(rng, model) {
            counts.queries += 1;
            let inside = pos.x.is_finite()
                && pos.z.is_finite()
                && pos.x >= model.bounds_min.x
                && pos.x <= model.bounds_max.x
                && pos.z >= model.bounds_min.z
                && pos.z <= model.bounds_max.z;
            if !pos.x.is_finite() || !pos.z.is_finite() {
                counts.hostile_queries += 1;
            }
            if !inside {
                counts.outside_bounds_queries += 1;
            }
            let expected = if inside {
                model.field.as_ref().and_then(|field| field.query(pos.x, pos.z))
            } else {
                None
            };
            let actual = level.terrain_height(pos.x, pos.z);
            match (actual, expected) {
                (Some(actual), Some(expected)) => {
                    assert!(!actual.is_nan(), "step {step}: height query leaked NaN at {pos:?}");
                    assert!(
                        actual.is_finite(),
                        "step {step}: height query leaked {actual} at {pos:?}"
                    );
                    approx_relative(actual, expected);
                    counts.height_some += 1;
                }
                (None, None) => counts.height_none += 1,
                (actual, expected) => panic!(
                    "step {step}: terrain_height({}, {}) = {actual:?}, model says {expected:?}",
                    pos.x, pos.z
                ),
            }

            let normal = level.ground_normal(pos.x, pos.z);
            match normal {
                Some(normal) => {
                    assert!(
                        normal.x.is_finite() && normal.y.is_finite() && normal.z.is_finite(),
                        "step {step}: normal leaked {normal:?} at {pos:?}"
                    );
                    assert!(
                        model
                            .field
                            .as_ref()
                            .is_some_and(|field| field.cell_covered_at(pos.x, pos.z)),
                        "step {step}: normal at {pos:?} without a covered cell"
                    );
                    counts.normals_some += 1;
                }
                None => counts.normals_none += 1,
            }

            // The point probe folds the collider tags in; the model restates
            // the stance rule from its own table.
            let step_window = [0.0f32, 0.5, 2.0, f32::NAN][rng.below(4)];
            let probe = Vec3::new(pos.x, rng.range(-2.0, 6.0), pos.z);
            let expected_probe = model_ground(model, probe, step_window, expected);
            let actual_probe = level.ground_height(probe, step_window);
            match (actual_probe, expected_probe) {
                (Some(actual), Some(expected)) => {
                    assert!(actual.is_finite());
                    assert_eq!(
                        actual, expected,
                        "step {step}: ground_height({probe:?}, {step_window})"
                    );
                }
                (None, None) => {}
                (actual, expected) => panic!(
                    "step {step}: ground_height({probe:?}, {step_window}) = {actual:?}, model says {expected:?}"
                ),
            }
        }
    }

    /// A raycast may only hit inside bounds ∩ footprint: the terrain march is
    /// clipped to that rectangle, and every ray-blocking collider is kept
    /// inside the bounds by the corpus.
    fn check_rays(level: &Level, model: &LevelModel, rng: &mut ModelRng, counts: &mut ModelCounts) {
        const SLACK: f32 = 1.0e-2;
        let (min, max) = (model.bounds_min, model.bounds_max);
        for _ in 0..3 {
            let origin = match rng.below(10) {
                0 => Vec3::new(f32::NAN, rng.range(0.0, 5.0), rng.range(min.z, max.z)),
                1 => Vec3::new(
                    rng.range(min.x - 40.0, max.x + 40.0),
                    rng.range(-5.0, 15.0),
                    rng.range(min.z - 40.0, max.z + 40.0),
                ),
                _ => Vec3::new(
                    rng.range(min.x, max.x),
                    rng.range(-2.0, 8.0),
                    rng.range(min.z, max.z),
                ),
            };
            let dir = match rng.below(6) {
                0 => Vec3::DOWN,
                1 => Vec3::RIGHT,
                2 => Vec3::new(0.0, 0.0, -1.0),
                3 => Vec3::new(rng.range(-1.0, 1.0), rng.range(-1.0, 1.0), rng.range(-1.0, 1.0)),
                4 => Vec3::new(rng.range(-0.01, 0.01), rng.range(-0.01, 0.01), rng.range(-0.01, 0.01)),
                _ => Vec3::new(1.0, 1.0, 1.0),
            };
            let max_dist = rng.range(0.0, 150.0);
            let hit = crate::collision::raycast_level(level, origin, dir, max_dist);
            counts.rays += 1;
            let Some(hit) = hit else { continue };
            counts.ray_hits += 1;
            assert!(
                hit.t.is_finite() && hit.t >= 0.0 && hit.t <= max_dist + 1.0e-3,
                "ray t {} outside 0..={max_dist}",
                hit.t
            );
            assert!(
                hit.point.x.is_finite() && hit.point.y.is_finite() && hit.point.z.is_finite(),
                "ray hit point {:?}",
                hit.point
            );
            assert!(
                hit.normal.x.is_finite() && hit.normal.y.is_finite() && hit.normal.z.is_finite(),
                "ray hit normal {:?}",
                hit.normal
            );
            assert!(
                hit.point.x >= min.x - SLACK && hit.point.x <= max.x + SLACK,
                "ray hit x {} outside bounds [{}, {}]",
                hit.point.x,
                min.x,
                max.x
            );
            assert!(
                hit.point.z >= min.z - SLACK && hit.point.z <= max.z + SLACK,
                "ray hit z {} outside bounds [{}, {}]",
                hit.point.z,
                min.z,
                max.z
            );
            if let Some(field) = &model.field {
                if field.grid_valid() && field.origin.x.is_finite() && field.origin.z.is_finite() {
                    let extent = field.extent();
                    let inside_footprint = hit.point.x >= field.origin.x - SLACK
                        && hit.point.x <= field.origin.x + extent + SLACK
                        && hit.point.z >= field.origin.z - SLACK
                        && hit.point.z <= field.origin.z + extent + SLACK;
                    if !inside_footprint {
                        // The terrain march is clipped to bounds ∩ footprint, so
                        // a hit outside the footprint can only be a collider -
                        // and the corpus keeps ray-blocking colliders inside the
                        // bounds, so it is still a legitimate hit.
                        let on_collider = model.colliders.iter().any(|collider| {
                            let (cmin, cmax) = (collider.min(), collider.max());
                            model_tag(collider.tag).2
                                && hit.point.x >= cmin.x - SLACK
                                && hit.point.x <= cmax.x + SLACK
                                && hit.point.y >= cmin.y - SLACK
                                && hit.point.y <= cmax.y + SLACK
                                && hit.point.z >= cmin.z - SLACK
                                && hit.point.z <= cmax.z + SLACK
                        });
                        assert!(
                            on_collider,
                            "ray hit {:?} is outside the footprint [{}, {}] x [{}, {}] \
                             and no ray-blocking collider contains it",
                            hit.point,
                            field.origin.x,
                            field.origin.x + extent,
                            field.origin.z,
                            field.origin.z + extent
                        );
                    }
                }
            }
        }
    }

    fn check_step(
        level: &Level,
        model: &LevelModel,
        rng: &mut ModelRng,
        counts: &mut ModelCounts,
        step: usize,
    ) {
        check_bounds(level, model, counts);
        check_colliders(level, model, counts);
        check_field(level, model);
        check_queries(level, model, rng, counts, step);
        check_rays(level, model, rng, counts);
    }

    /// level-fuzz: 320 deterministic steps of rectangle painting, sample
    /// writes, coverage flips, collider mutation and hostile public-field
    /// installs, cross-checked after every step against the reference model.
    #[test]
    fn level_matches_the_reference_model_under_hostile_mutation() {
        const STEPS: usize = 320;

        let mut rng = ModelRng::new(0x1E7E_1A5B_0C0D_5EED);
        let mut level = Level::empty();
        level.bounds_min = Vec3::new(-20.0, -5.0, -15.0);
        level.bounds_max = Vec3::new(20.0, 10.0, 10.0);
        level.colliders = vec![
            BoxCollider::floor(Vec3::new(-6.0, 0.0, -6.0), Vec3::new(8.0, 0.5, 6.0)),
            BoxCollider::solid(Vec3::new(6.0, 1.0, 2.0), Vec3::new(1.5, 1.0, 1.5)),
        ];
        level.rebuild_terrain();

        let mut model = LevelModel::new(level.bounds_min, level.bounds_max, level.colliders.clone());
        model.rebuild_terrain();
        let mut counts = ModelCounts::default();

        for step in 0..STEPS {
            let signature_before = level.terrain.as_ref().map(GroundField::signature);
            let content_before = model.field.as_ref().map(ModelField::content_key);
            model_operation(&mut level, &mut model, &mut rng, &mut counts);
            let signature_after = level.terrain.as_ref().map(GroundField::signature);
            let content_after = model.field.as_ref().map(ModelField::content_key);
            assert_eq!(
                signature_before != signature_after,
                content_before != content_after,
                "step {step}: the GroundField signature must change exactly when the \
                 hashed content changes"
            );
            check_step(&level, &model, &mut rng, &mut counts, step);
        }

        assert!(counts.paints > 0);
        assert!(counts.inverted_paints > 0);
        assert!(counts.overshoot_paints > 0);
        assert!(counts.offgrid_paints > 0);
        assert!(counts.hostile_paints > 0);
        assert!(
            counts.extreme_paints > 0,
            "the corpus never registered a finite extreme (±3e38) collider"
        );
        assert!(counts.removed_paints > 0);
        assert!(counts.rebuilds > 0);
        assert!(counts.sample_writes > 0);
        assert!(counts.coverage_flips > 0);
        assert!(counts.collider_adds > 0);
        assert!(counts.collider_removes > 0);
        assert!(counts.collider_retags > 0);
        assert!(counts.hostile_fields > 0);
        assert!(counts.fixed_fields > 0);
        assert!(counts.clears > 0);
        assert!(counts.height_some > 0, "no covered query was answered");
        assert!(counts.height_none > 0, "no hole query was exercised");
        assert!(counts.hostile_queries > 0);
        assert!(counts.outside_bounds_queries > 0);
        assert!(
            counts.covered_outside_bounds > 0,
            "the footprint overshoot was never covered"
        );
        assert!(counts.normals_some > 0);
        assert!(counts.normals_none > 0);
        assert!(counts.rays > 0);
        assert!(counts.ray_hits > 0);
        for tag in ColliderTag::ALL {
            assert!(
                counts.tag_seen[tag as usize] > 0,
                "{tag:?} was never in the collider set"
            );
        }

        println!(
            "level model check: {STEPS} steps, {} paints ({} inverted, {} overshoot, \
             {} off-grid, {} hostile), {} floors removed, {} rebuilds, {} sample writes, \
             {} coverage flips, {} collider adds / {} removes / {} retags, \
             {} hostile fields, {} fixed fields, {} clears, {} queries \
             ({} answered / {} none / {} hostile / {} outside bounds), \
             {} covered cells ({} outside bounds), {} normals ({} present), \
             {} rays ({} hits)",
            counts.paints,
            counts.inverted_paints,
            counts.overshoot_paints,
            counts.offgrid_paints,
            counts.hostile_paints,
            counts.removed_paints,
            counts.rebuilds,
            counts.sample_writes,
            counts.coverage_flips,
            counts.collider_adds,
            counts.collider_removes,
            counts.collider_retags,
            counts.hostile_fields,
            counts.fixed_fields,
            counts.clears,
            counts.queries,
            counts.height_some,
            counts.height_none,
            counts.hostile_queries,
            counts.outside_bounds_queries,
            counts.covered_cells,
            counts.covered_outside_bounds,
            counts.normals_some + counts.normals_none,
            counts.normals_some,
            counts.rays,
            counts.ray_hits,
        );
    }

    // ------------------------------------------------------------------
    // Extreme collider registration
    // ------------------------------------------------------------------

    /// Bit-level snapshot of the query surface the extreme registration must
    /// leave untouched. Every float is compared by bit pattern, so a change in
    /// the last mantissa bit fails instead of hiding behind an epsilon.
    fn query_snapshot(level: &Level) -> Vec<u64> {
        fn push_option(bits: &mut Vec<u64>, value: Option<f32>) {
            bits.push(value.map_or(u64::MAX, |v| u64::from(v.to_bits())));
        }
        fn push_vec(bits: &mut Vec<u64>, value: Vec3) {
            bits.extend([value.x, value.y, value.z].map(|v| u64::from(v.to_bits())));
        }

        let mut bits = Vec::new();
        // Ground probes through the collider index (the accelerator path).
        for (from, step) in [
            (Vec3::new(0.0, 5.0, 0.0), 10.0),
            (Vec3::new(6.0, 5.0, 2.0), 10.0),
            (Vec3::new(-10.0, 2.0, -10.0), 1.0),
            (Vec3::new(0.0, 0.5, 0.0), 0.0),
            (Vec3::new(30.0, 5.0, 30.0), 10.0),
            (Vec3::new(f32::NAN, 5.0, 0.0), 10.0),
        ] {
            push_option(&mut bits, crate::collision::ground_below(level, from, step));
        }
        // Level-level collider + terrain probes.
        for probe in [
            Vec3::new(0.0, 5.0, 0.0),
            Vec3::new(6.0, 5.0, 2.0),
            Vec3::new(-10.0, 2.0, -10.0),
            Vec3::new(0.0, 0.5, 0.0),
        ] {
            push_option(&mut bits, level.ground_height(probe, 10.0));
        }
        // Terrain surface and normal.
        for (x, z) in [
            (0.0f32, 0.0f32),
            (-6.0, -6.0),
            (19.9, 9.9),
            (-20.0, -15.0),
            (f32::NAN, 0.0),
            (21.0, 0.0),
        ] {
            push_option(&mut bits, level.terrain_height(x, z));
            match level.ground_normal(x, z) {
                Some(normal) => push_vec(&mut bits, normal),
                None => bits.extend([u64::MAX; 3]),
            }
        }
        // Rays through the accelerator.
        for (origin, dir, max_dist) in [
            (Vec3::new(-10.0, 1.0, 0.0), Vec3::RIGHT, 100.0),
            (Vec3::new(0.0, 5.0, 0.0), Vec3::DOWN, 20.0),
            (Vec3::new(0.0, 1.0, -10.0), Vec3::BACKWARD, 100.0),
            (Vec3::new(0.0, 3.0, 0.0), Vec3::new(1.0, 1.0, 1.0), 50.0),
        ] {
            match crate::collision::raycast_level(level, origin, dir, max_dist) {
                Some(hit) => {
                    bits.push(u64::from(hit.t.to_bits()));
                    push_vec(&mut bits, hit.point);
                    push_vec(&mut bits, hit.normal);
                }
                None => bits.extend([u64::MAX; 7]),
            }
        }
        // Capsule moves.
        for (feet, delta) in [
            (Vec3::new(0.0, 0.5, 0.0), Vec3::new(1.0, 0.0, 0.0)),
            (Vec3::new(4.0, 0.5, 0.0), Vec3::new(2.0, 0.0, 0.0)),
            (Vec3::new(0.0, 3.0, 0.0), Vec3::new(0.0, -5.0, 0.0)),
        ] {
            let mut capsule = crate::collision::Capsule::new(feet, 0.35, 1.8);
            let result = crate::collision::move_capsule(level, &mut capsule, delta);
            bits.push(u64::from(result.hit_wall));
            bits.push(u64::from(result.hit_ceiling));
            bits.push(u64::from(result.grounded));
            push_option(&mut bits, result.ground);
            push_vec(&mut bits, capsule.feet);
        }
        bits
    }

    /// The terrain shape and content, as a comparable key.
    fn terrain_key(level: &Level) -> Option<(usize, u32, usize, u64)> {
        level.terrain.as_ref().map(|terrain| {
            let field = terrain.heightfield();
            (
                field.resolution,
                field.cell_size.to_bits(),
                field.heights.len(),
                terrain.signature(),
            )
        })
    }

    /// The `±3e38` collider used to be skipped by this corpus because it
    /// overflowed `ColliderGrid::build_from`. Collision now computes the span
    /// in f64, caps the cells per axis and clamps the extent to the world
    /// bounds, filing outside colliders under the edge cells, so the hostile
    /// box is registered alongside normal colliders here and held to the
    /// documented policy:
    ///
    /// * (a) building the index does not panic,
    /// * (b) every query about the normal colliders is bit-identical,
    /// * (c) a probe at the hostile coordinate still finds the box (edge cell,
    ///   not dropped) and the grid is not swallowed (normal answers survive
    ///   and long rays still reach the extremes),
    /// * (d) the level's memory stays bounded: the terrain grid keeps its
    ///   exact shape and the collider list grows by exactly the boxes added.
    ///
    /// The accelerator's internal cell budget is private to `collision.rs`;
    /// `hostile_collider_extents_are_clamped_and_bounded` pins it there.
    #[test]
    fn extreme_colliders_register_without_changing_normal_queries() {
        let mut level = Level::empty();
        level.bounds_min = Vec3::new(-20.0, -5.0, -15.0);
        level.bounds_max = Vec3::new(20.0, 10.0, 10.0);
        level.colliders = vec![
            BoxCollider::floor(Vec3::new(-6.0, 0.0, -6.0), Vec3::new(8.0, 0.5, 6.0)),
            BoxCollider::solid(Vec3::new(6.0, 1.0, 2.0), Vec3::new(1.5, 1.0, 1.5)),
            BoxCollider::solid(Vec3::new(0.0, 1.0, -10.0), Vec3::new(1.0, 1.0, 1.0)),
        ];
        level.rebuild_terrain();

        // Opposite finite extremes on one axis each, a mixed pair (opposite
        // extremes on both axes in one box) and a Floor so the terrain bake
        // also sees a finite extreme.
        let hostile = [
            BoxCollider::solid(Vec3::new(3.0e38, 1.0, 0.0), Vec3::splat(1.0)),
            BoxCollider::solid(Vec3::new(-3.0e38, 1.0, 0.0), Vec3::splat(1.0)),
            BoxCollider::solid(Vec3::new(3.0e38, 1.0, -3.0e38), Vec3::splat(1.0)),
            BoxCollider::solid(Vec3::new(-3.0e38, 1.0, 3.0e38), Vec3::splat(1.0)),
            BoxCollider::floor(Vec3::new(3.0e38, 0.0, 0.0), Vec3::splat(1.0)),
        ];
        let probe_at = |level: &Level, collider: &BoxCollider| {
            let at = Vec3::new(collider.center.x, 5.0, collider.center.z);
            crate::collision::ground_below(level, at, 10.0)
        };

        let baseline_bits = query_snapshot(&level);
        let baseline_terrain = terrain_key(&level);
        let baseline_colliders = level.colliders.len();
        for collider in &hostile {
            assert_eq!(
                probe_at(&level, collider),
                None,
                "the hostile-free level already answers at {:?}",
                collider.center
            );
        }

        level.colliders.extend(hostile.iter().cloned());
        level.rebuild_terrain();
        // (a) No panic: this builds the collider index, whose sizing used to
        // overflow on the span between opposite extremes.
        let _ = crate::collision::level_collision_revision(&level);

        // (b) Every normal query is bit-identical to the hostile-free level.
        assert_eq!(
            query_snapshot(&level),
            baseline_bits,
            "registering extreme colliders changed a normal query"
        );

        // (d) Memory: the terrain grid keeps its exact shape and content, so
        // the hostile boxes added no samples, and the collider list grew by
        // exactly the registered boxes.
        assert_eq!(
            terrain_key(&level),
            baseline_terrain,
            "the hostile Floor changed or resized the terrain field"
        );
        assert_eq!(level.colliders.len(), baseline_colliders + hostile.len());

        // (c) Documented policy: outside colliders are filed under the edge
        // cells, never dropped. A probe at their own coordinate clamps to the
        // same edge cell and finds them; the hostile-free level found nothing
        // there (asserted just above).
        for collider in &hostile {
            let at = Vec3::new(collider.center.x, 5.0, collider.center.z);
            let mut expected: Option<f32> = None;
            for other in &hostile {
                let (cmin, cmax) = (other.min(), other.max());
                if at.x >= cmin.x && at.x <= cmax.x && at.z >= cmin.z && at.z <= cmax.z {
                    expected = Some(expected.map_or(cmax.y, |best| best.max(cmax.y)));
                }
            }
            assert_eq!(
                probe_at(&level, collider),
                expected,
                "collider at {:?} was lost",
                collider.center
            );
        }
        // The edge cell only answers for the box that produced it: the corner
        // no hostile box covers stays empty.
        assert_eq!(
            crate::collision::ground_below(&level, Vec3::new(-3.0e38, 5.0, -3.0e38), 10.0),
            None,
            "an edge cell swallowed the opposite extreme"
        );

        // The grid is not swallowed: from the normal side, a ray crosses the
        // whole world and still reaches the extreme box (the floor does not
        // block rays, the solid does).
        for (dir, x) in [(Vec3::RIGHT, 3.0e38f32), (Vec3::LEFT, -3.0e38)] {
            let hit =
                crate::collision::raycast_level(&level, Vec3::new(0.0, 1.0, 0.0), dir, f32::MAX)
                    .unwrap_or_else(|| panic!("ray {dir:?} missed the extreme collider at {x}"));
            assert!(
                hit.t > 1.0e38,
                "ray {dir:?} stopped early at {} instead of reaching {x}",
                hit.t
            );
        }
    }
}
