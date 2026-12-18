use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use parking_lot::RwLock;
use ow_math::{Mat4, Vec3, Vec4};
use crate::camera::{Camera, CameraType};
use crate::deferred::{DeferredFrame, SkinnedObject};
use crate::gpu_deferred::{GpuObject, GpuObjectHistory};
use crate::mesh::Mesh;
use crate::material::Material;
use crate::light::Light;
use crate::pass::RenderPass;

/// Number of planes of a view frustum.
pub const FRUSTUM_PLANES: usize = 6;

/// A view frustum as six inward-facing, normalised planes
/// (`ax + by + cz + d >= 0` inside).
///
/// Build it from a world -> clip matrix with [`Frustum::from_view_projection`]
/// (or from a [`Camera`] with [`Frustum::from_camera`]) and test bounding
/// spheres with [`Frustum::intersects_sphere`]. The test is conservative on
/// untrusted input: a non-finite bound or an unusable matrix keeps the object
/// instead of emptying the scene, because dropping drawable geometry is worse
/// than one wasted draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    planes: [Vec4; FRUSTUM_PLANES],
}

impl Frustum {
    /// A frustum that rejects nothing: six planes `(0, 0, 0, 1)`.
    pub fn everything() -> Self {
        Self {
            planes: [Vec4::new(0.0, 0.0, 0.0, 1.0); FRUSTUM_PLANES],
        }
    }

    /// Extracts the planes from a world -> clip matrix (`projection * view`).
    ///
    /// Gribb-Hartmann: each plane is the clip-space `w` row plus or minus one
    /// of the `x`/`y`/`z` rows. [`Mat4`] is column-major (`m[col * 4 + row]`),
    /// so a row is gathered across the four columns.
    ///
    /// A matrix with a non-finite element yields [`Frustum::everything`]: a
    /// camera the renderer cannot trust must never cull the scene. Degenerate
    /// planes are neutralised individually by `normalize_plane`.
    pub fn from_view_projection(view_projection: &Mat4) -> Self {
        if !view_projection.m.iter().all(|value| value.is_finite()) {
            return Self::everything();
        }
        let m = &view_projection.m;
        let row = |r: usize| Vec4::new(m[r], m[4 + r], m[8 + r], m[12 + r]);
        let (x, y, z, w) = (row(0), row(1), row(2), row(3));
        Self {
            planes: [
                normalize_plane(w + x),
                normalize_plane(w - x),
                normalize_plane(w + y),
                normalize_plane(w - y),
                normalize_plane(w + z),
                normalize_plane(w - z),
            ],
        }
    }

    /// The frustum of a camera's current view and projection matrices.
    ///
    /// Uses `projection_matrix * view_matrix`, not the cached
    /// `view_projection_matrix`: a camera whose matrices were assigned
    /// directly is still tested against the volume it actually draws.
    pub fn from_camera(camera: &Camera) -> Self {
        Self::from_view_projection(&(camera.projection_matrix * camera.view_matrix))
    }

    /// Whether a bounding sphere touches the frustum.
    ///
    /// Conservative on untrusted bounds: a non-finite centre is kept, and a
    /// non-finite radius (NaN or either infinity) is treated as infinite. A
    /// plane distance that overflows is kept too. A hostile bound can
    /// therefore only keep an object, never drop one.
    pub fn intersects_sphere(&self, center: Vec3, radius: f32) -> bool {
        if !(center.x.is_finite() && center.y.is_finite() && center.z.is_finite()) {
            return true;
        }
        // +infinity passes every plane; NaN and -infinity are folded to it
        // because a bound that cannot be trusted must not cull.
        let radius = if radius.is_finite() {
            radius.max(0.0)
        } else {
            f32::INFINITY
        };
        self.planes.iter().all(|plane| {
            let distance =
                plane.x * center.x + plane.y * center.y + plane.z * center.z + plane.w;
            // A non-finite distance means the plane or the centre overflowed:
            // keep the object instead of trusting the sign.
            !distance.is_finite() || distance >= -radius
        })
    }

    /// Whether a point is inside the frustum (a zero-radius sphere).
    pub fn contains_point(&self, point: Vec3) -> bool {
        self.intersects_sphere(point, 0.0)
    }

    /// The six planes, for callers composing their own test.
    pub fn planes(&self) -> &[Vec4; FRUSTUM_PLANES] {
        &self.planes
    }
}

/// Normalises one frustum plane.
///
/// A degenerate plane (zero normal, or a non-finite one from a hostile
/// matrix) is replaced by `(0, 0, 0, 1)`, which rejects nothing: a camera the
/// renderer cannot trust must never cull the whole scene.
fn normalize_plane(plane: Vec4) -> Vec4 {
    let length = Vec3::new(plane.x, plane.y, plane.z).length();
    if !length.is_finite() || length <= 1.0e-6 {
        return Vec4::new(0.0, 0.0, 0.0, 1.0);
    }
    plane * (1.0 / length)
}

/// World-space bounding sphere of `mesh` drawn with `transform`.
///
/// The largest axis scale keeps the sphere conservative under rotation and
/// non-uniform scale. A non-finite radius, scale or product becomes
/// `+infinity`, so the object is never culled.
fn world_bounding_sphere(mesh: &Mesh, transform: &Mat4) -> (Vec3, f32) {
    let (center, radius) = mesh.bounding_sphere;
    let m = &transform.m;
    let column_length = |column: usize| {
        Vec3::new(m[column * 4], m[column * 4 + 1], m[column * 4 + 2]).length()
    };
    let scale = column_length(0).max(column_length(1)).max(column_length(2));
    let world_center = transform.transform_point(center);
    let world_radius = if radius.is_finite() && scale.is_finite() {
        let world = radius.max(0.0) * scale;
        if world.is_finite() {
            world
        } else {
            f32::INFINITY
        }
    } else {
        f32::INFINITY
    };
    (world_center, world_radius)
}

#[derive(Debug, Clone)]
pub struct RenderConfig {
    pub width: u32,
    pub height: u32,
    pub vsync: bool,
    pub fullscreen: bool,
    pub multisample_count: u32,
    pub shadow_map_size: u32,
    pub max_lights: usize,
    pub max_draw_calls: usize,
    pub clear_color: ow_math::Vec4,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            vsync: true,
            fullscreen: false,
            multisample_count: 4,
            shadow_map_size: 2048,
            max_lights: 256,
            max_draw_calls: 10000,
            clear_color: ow_math::Vec4::new(0.0, 0.0, 0.0, 1.0),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RenderStats {
    pub draw_calls: u32,
    pub triangles: u32,
    pub vertices: u32,
    pub textures: u32,
    pub shaders: u32,
    pub frame_time_ms: f32,
    pub fps: f32,
}

/// Counters from the renderer's view-culling test.
///
/// They accumulate across submissions until [`Renderer::reset_cull_stats`],
/// so a caller reads them after its draws. The parallel geometry pass tests
/// every object once per worker band, so `tested` counts tests performed, not
/// unique objects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CullStats {
    /// Objects whose bounding sphere was tested.
    pub tested: u64,
    /// Objects rejected by the test and not submitted.
    pub culled: u64,
    /// Objects submitted (kept) after the test: `tested - culled`.
    pub visible: u64,
}

/// One instance of a mesh in the scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderObject {
    pub mesh_id: u32,
    pub material_id: Option<u32>,
    pub transform: Mat4,
}

impl RenderObject {
    pub fn new(mesh_id: u32, transform: Mat4) -> Self {
        Self {
            mesh_id,
            material_id: None,
            transform,
        }
    }

    pub fn with_material(mut self, material_id: u32) -> Self {
        self.material_id = Some(material_id);
        self
    }
}

/// A [`RenderObject`] posed by a bone palette: the documented skinned variant
/// of the object submission path.
///
/// The mesh must carry per-vertex bone influences in
/// [`crate::mesh::Vertex::bone_weights`] and
/// [`crate::mesh::Vertex::bone_indices`] (the pinned vertex ABI does, see
/// [`crate::mesh::Vertex`]). `bone_palette` holds the current-pose skinning
/// matrices (`bind_model * inverse_bind`), the same palette the GPU uploads
/// for `u_bones`; `transform` is applied after skinning, exactly like the
/// GPU's `u_model`.
///
/// Skinned instances live in their own list
/// ([`Renderer::add_skinned_object`]) because a bone palette cannot fit
/// [`ObjectInstance`]'s `Copy` batch data. They are drawn by the deferred
/// skinned queue: [`Renderer::render`] rebuilds that queue from this list once
/// per frame, before every pass, so the shadow pass and the geometry pass see
/// the same submissions. Callers that drive the passes by hand call
/// [`Renderer::submit_skinned_objects`] before them, and each instance is
/// queued through [`DeferredFrame::submit_skinned`] exactly like a direct
/// [`SkinnedObject`] submission. [`Renderer::for_each_object`] never visits
/// them, and a plain [`RenderObject`] never enters the skinned queue, so the
/// unskinned path is unchanged.
///
/// # Hostile input
///
/// The palette is consumed by the deferred skinning rule (see the module docs
/// of [`crate::deferred`]): non-finite or non-positive weights, out-of-range
/// bone indices and non-finite palette entries are ignored, the remaining
/// weights are renormalised, and a vertex with no usable influence keeps its
/// bind pose. An empty palette therefore renders every vertex in bind pose,
/// whatever its weights.
#[derive(Debug, Clone, PartialEq)]
pub struct SkinnedRenderObject {
    /// Mesh (or LOD group) id, resolved exactly like [`RenderObject::mesh_id`].
    pub mesh_id: u32,
    /// Material id, resolved exactly like [`RenderObject::material_id`].
    pub material_id: Option<u32>,
    /// Object-to-world transform, applied after skinning.
    pub transform: Mat4,
    /// Current-pose bone matrices indexed by the vertices' bone indices.
    /// Empty keeps the bind pose.
    pub bone_palette: Vec<Mat4>,
}

impl SkinnedRenderObject {
    pub fn new(mesh_id: u32, transform: Mat4) -> Self {
        Self {
            mesh_id,
            material_id: None,
            transform,
            bone_palette: Vec::new(),
        }
    }

    pub fn with_material(mut self, material_id: u32) -> Self {
        self.material_id = Some(material_id);
        self
    }

    /// Sets the bone palette. An empty palette is a no-op (bind pose).
    pub fn with_bone_palette(mut self, bone_palette: Vec<Mat4>) -> Self {
        self.bone_palette = bone_palette;
        self
    }

    /// The base object this instance draws: same mesh, material and transform.
    ///
    /// Without a palette the base object renders exactly like this instance
    /// would (bind pose), which is the migration path from
    /// [`Renderer::add_object`].
    pub fn base_object(&self) -> RenderObject {
        let mut object = RenderObject::new(self.mesh_id, self.transform);
        object.material_id = self.material_id;
        object
    }
}

impl From<RenderObject> for SkinnedRenderObject {
    fn from(object: RenderObject) -> Self {
        Self {
            mesh_id: object.mesh_id,
            material_id: object.material_id,
            transform: object.transform,
            bone_palette: Vec::new(),
        }
    }
}

/// One level of a mesh's LOD chain, registered through
/// [`Renderer::register_mesh_lod`].
#[derive(Debug, Clone)]
pub struct MeshLod {
    pub mesh: Mesh,
    /// Bound of the range this level serves, in the group's metric units
    /// (world units for [`LodMetric::Distance`], pixels for
    /// [`LodMetric::ScreenRadius`]).
    ///
    /// Levels are ordered highest detail first (level 0). For
    /// [`LodMetric::Distance`] the metric grows with distance, so this is the
    /// exclusive upper bound: level `i` serves `[max(i-1), max(i))`, a metric
    /// exactly equal to a bound belongs to the *next* (cheaper) level, and the
    /// bound of the last level is ignored - it serves everything above the
    /// previous bound.
    ///
    /// For [`LodMetric::ScreenRadius`] the metric *shrinks* with distance, so
    /// the chain is read from the far end: level `i` serves
    /// `[max(n-2-i), max(n-1-i))`, with level 0 open above and the last level
    /// open below. Author the meshes highest detail first with the smallest
    /// bound on the highest-detail mesh; the largest bound is the sentinel
    /// above level 0. A radius exactly equal to a bound stays at the
    /// higher-detail level.
    ///
    /// Registration sanitises bounds (non-finite becomes [`f32::INFINITY`],
    /// negative becomes `0.0`) and stably sorts the levels ascending; a level
    /// whose bound equals the one before it spans an empty range and is never
    /// selected.
    pub max: f32,
}

impl MeshLod {
    pub fn new(mesh: Mesh, max: f32) -> Self {
        Self { mesh, max }
    }
}

/// The metric a [`MeshLodGroup`] selects its levels by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LodMetric {
    /// Distance from the camera to the object's transformed bounding-sphere
    /// centre, in world units.
    Distance,
    /// Projected radius of the object's bounding sphere, in pixels. Uses the
    /// camera's vertical field of view and viewport (or its orthographic
    /// height), so the same mesh switches at the same on-screen size at any
    /// resolution. The bound is the highest-detail level's bounding sphere, so
    /// every level of one object switches at the same size.
    ScreenRadius,
}

/// A mesh registered as a chain of LOD levels, keyed by the id
/// [`Renderer::register_mesh_lod`] returns.
#[derive(Debug, Clone)]
pub struct MeshLodGroup {
    pub metric: LodMetric,
    pub levels: Vec<MeshLod>,
}

impl MeshLodGroup {
    pub fn new(metric: LodMetric) -> Self {
        Self {
            metric,
            levels: Vec::new(),
        }
    }

    pub fn with_level(mut self, mesh: Mesh, max: f32) -> Self {
        self.levels.push(MeshLod::new(mesh, max));
        self
    }
}

/// One instance inside an [`ObjectDrawBatch`]: the transform to draw the
/// batch's mesh with, and the material it resolved to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectInstance {
    pub transform: Mat4,
    /// Resolved material id of this instance (always the batch's material;
    /// kept per instance so a batch carries its full per-instance data).
    pub material_id: Option<u32>,
}

/// Stable identity of an [`ObjectDrawBatch`].
///
/// The field order is the sort order: mesh id, then LOD level, then material
/// id (`None` before `Some`). Batches are emitted in this order, so two runs
/// over the same object set submit in the same order no matter how the
/// objects were inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectBatchKey {
    pub mesh_id: u32,
    pub lod: u32,
    pub material_id: Option<u32>,
}

/// A run of objects that share one mesh level and one material: a single
/// instanced submission with one transform per instance.
///
/// Built by [`Renderer::object_batches`] / [`Renderer::for_each_object_batch`].
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectDrawBatch {
    pub key: ObjectBatchKey,
    pub instances: Vec<ObjectInstance>,
}

/// Selects a LOD index from a sanitised, ascending level list.
///
/// `levels` is ordered highest detail first. The metric is compared against the
/// bounds in ascending order, and the resulting position is read from the
/// cheap end for [`LodMetric::ScreenRadius`]: the projected radius shrinks as
/// an object gets farther away, so a larger radius must be a *lower* index
/// (level 0 is the highest detail). A metric exactly on a bound belongs to the
/// next level of the sorted list, which is the lower-detail neighbour for
/// `Distance` and the higher-detail neighbour for `ScreenRadius`.
///
/// A NaN metric (non-finite radius or scale) keeps the highest-detail level,
/// so a poisoned object is never simplified away. An infinite metric is "past
/// every bound": the cheapest level for `Distance`, the highest-detail level
/// for `ScreenRadius` (an object at the camera fills the screen). Without a
/// camera the highest-detail level is kept, so a scene rendered before a
/// camera is registered never loses geometry to LOD.
fn select_lod(
    levels: &[MeshLod],
    metric: LodMetric,
    camera: Option<&Camera>,
    transform: &Mat4,
) -> usize {
    let Some(camera) = camera else {
        return 0;
    };
    let Some(first) = levels.first() else {
        return 0;
    };
    let (center, radius) = first.mesh.bounding_sphere;
    let world_center = transform.transform_point(center);
    let value = match metric {
        LodMetric::Distance => (world_center - camera.position).length(),
        LodMetric::ScreenRadius => {
            projected_sphere_radius(radius, transform, camera, world_center)
        }
    };
    if value.is_nan() {
        return 0;
    }
    let position = levels
        .iter()
        .position(|level| value < level.max)
        .unwrap_or(levels.len() - 1);
    match metric {
        LodMetric::Distance => position,
        LodMetric::ScreenRadius => levels.len() - 1 - position,
    }
}

/// Projected radius, in pixels, of a bounding sphere drawn with `transform`.
///
/// Returns NaN for a non-finite radius/scale (kept at the highest-detail level
/// by [`select_lod`]) and +infinity for an unusable projection (an object at
/// the camera, which keeps the highest detail too). A zero-height viewport
/// legitimately projects to zero pixels.
fn projected_sphere_radius(
    radius: f32,
    transform: &Mat4,
    camera: &Camera,
    world_center: ow_math::Vec3,
) -> f32 {
    let m = &transform.m;
    let column_length = |column: usize| {
        ow_math::Vec3::new(m[column * 4], m[column * 4 + 1], m[column * 4 + 2]).length()
    };
    let scale = column_length(0).max(column_length(1)).max(column_length(2));
    if !scale.is_finite() || !radius.is_finite() {
        return f32::NAN;
    }
    let world_radius = (radius * scale).max(0.0);
    let viewport_height = camera.viewport.height as f32;
    match camera.camera_type {
        CameraType::Perspective => {
            let distance = (world_center - camera.position).length();
            if !distance.is_finite() || distance <= 0.0 {
                return f32::INFINITY;
            }
            // Clamp the lens the same way the camera's own projection does, so
            // a hostile public fov_y cannot turn the metric into NaN.
            let fov_y = if camera.fov_y.is_finite() {
                camera
                    .fov_y
                    .clamp(1.0e-3, std::f32::consts::PI - 1.0e-3)
            } else {
                std::f32::consts::FRAC_PI_3
            };
            let focal = viewport_height / (2.0 * (fov_y * 0.5).tan());
            world_radius * focal / distance
        }
        CameraType::Orthographic => {
            let extent = (camera.ortho_top - camera.ortho_bottom).abs();
            if !extent.is_finite() || extent <= 0.0 {
                return f32::INFINITY;
            }
            world_radius * viewport_height / extent
        }
    }
}

/// Previous-frame model transform of every tracked object, keyed by a stable
/// object id.
///
/// The draw list is rebuilt every frame while object identity is not, so this
/// is the state that survives the rebuild. An id names one object across
/// frames (an entity id, or a slot the owner can prove still names the same
/// thing) and [`Self::track`] hands back the transform that id had on the
/// previous frame, which the geometry pass turns into the object's real
/// motion vector instead of the camera-only reprojection.
///
/// # Policy
///
/// - An id seen for the first time - a new object, or one whose entry was
///   dropped - has no previous transform: `None`.
/// - An id missing from one frame is dropped at the next
///   [`ObjectBatch::begin`], so whatever reuses it later cannot inherit it.
///   A caller that recycles an id within a frame calls [`Self::forget`]
///   first.
/// - A non-finite transform is never stored: it returns `None` and drops the
///   id's entry, so one poisoned frame cannot reproject the next finite one
///   through it. The id is cleared for the rest of the frame: a later finite
///   transform in the same frame counts as its first frame (`None`) and
///   becomes the next frame's previous transform, while further pushes keep
///   that `None` answer. The object itself is still submitted by its owner.
/// - Tracking the same id twice in one frame keeps the first answer, so
///   several material ranges of one actor all share their actor's previous
///   transform instead of chaining into each other.
/// - An id whose transform is bitwise identical to the previous frame's is
///   answered `None`, exactly like a first frame: an idle object has no
///   motion, so pairing it with a "previous" transform would break the
///   exact-cycle TAA accumulation for nothing. The comparison is bitwise and
///   NaN is never equal, so `+0.0`/`-0.0` count as motion and a poisoned
///   transform can never look static. The transform is still recorded: the
///   next frame compares against it.
#[derive(Debug, Default, Clone)]
pub struct ObjectHistory {
    /// Previous-frame transform per id. Read-only during a frame except that
    /// a poisoned push drops the id's entry, so every later push of that id
    /// also answers `None`.
    previous: HashMap<u64, Mat4>,
    /// Transforms tracked so far this frame; becomes `previous` at frame end.
    current: HashMap<u64, Mat4>,
    /// Ids tracked so far this frame with a stored (finite) transform.
    seen: HashSet<u64>,
}

impl ObjectHistory {
    /// Creates an empty history: every id starts without a previous frame.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `current` under `id` and returns the transform `id` had on the
    /// previous frame, when it differs from `current`.
    ///
    /// Returns `None` for a new (or forgotten, or poisoned) id, and for an id
    /// that did not move: an unchanged transform is no object motion, so the
    /// caller can keep the exact-cycle TAA accumulation. See the type docs
    /// for the full policy.
    pub fn track(&mut self, id: u64, current: Mat4) -> Option<Mat4> {
        if !current.m.iter().all(|value| value.is_finite()) {
            // Poisoned push: never stored, never answered. Clearing the id -
            // including its previous transform and its seen mark - makes a
            // later finite push in this frame its first frame instead of
            // reprojecting it through the stale transform.
            self.current.remove(&id);
            self.previous.remove(&id);
            self.seen.remove(&id);
            return None;
        }
        if !self.seen.insert(id) {
            // Already tracked this frame: one answer per id per frame, from
            // the frame's first transform (a later range must not chain into
            // an earlier one).
            let first = self.current.get(&id).copied()?;
            let previous = self.previous.get(&id).copied()?;
            return transform_moved(&previous, &first).then_some(previous);
        }
        self.current.insert(id, current);
        let previous = self.previous.get(&id).copied()?;
        transform_moved(&previous, &current).then_some(previous)
    }

    /// Retires `id` now: the next [`Self::track`] of it returns `None`.
    ///
    /// Returns the previous-frame transform, if any.
    pub fn forget(&mut self, id: u64) -> Option<Mat4> {
        self.seen.remove(&id);
        self.current.remove(&id);
        self.previous.remove(&id)
    }

    /// Ends the frame: this frame's transforms become the previous ones and
    /// ids not tracked since the last call are dropped. Called by
    /// [`ObjectBatch::begin`].
    pub fn end_frame(&mut self) {
        self.previous = std::mem::take(&mut self.current);
        self.seen.clear();
    }

    /// Drops every tracked transform, seen or not.
    pub fn clear(&mut self) {
        self.previous.clear();
        self.current.clear();
        self.seen.clear();
    }

    /// Previous-frame transform stored for `id`, if any.
    pub fn get(&self, id: u64) -> Option<Mat4> {
        self.previous.get(&id).copied()
    }

    /// Number of ids carrying a previous transform.
    pub fn len(&self) -> usize {
        self.previous.len()
    }

    /// Whether no id carries a previous transform.
    pub fn is_empty(&self) -> bool {
        self.previous.is_empty()
    }
}

/// Whether two transforms differ, under the history comparison policy.
///
/// Bitwise: any different bit is motion (so `+0.0` and `-0.0`, which compare
/// numerically equal, are motion), and a NaN is never equal - not even to the
/// identical NaN bit pattern - because a poisoned transform must never look
/// static and re-enable the TAA cycle accumulation. This mirrors
/// `bone_palette_changed` for bone poses.
fn transform_moved(previous: &Mat4, current: &Mat4) -> bool {
    previous
        .m
        .iter()
        .zip(current.m.iter())
        .any(|(a, b)| a.is_nan() || b.is_nan() || a.to_bits() != b.to_bits())
}

/// Reusable storage for one frame's [`GpuObject`] draw list.
///
/// A [`GpuObject`] borrows the vertex and index slices it draws, so a list
/// that survives across frames cannot store the objects themselves: their
/// borrows end with the frame. This type stores only the allocation and lends
/// it out through [`ObjectBatch::begin`], which clears the previous frame and
/// returns an [`ObjectFrame`]. Pushing requires the object's data to outlive
/// the frame, and reading is only possible through that same frame, so the
/// stored lifetime is never observed after the data ends.
///
/// Every pushed object is also kept as a [`GpuObjectHistory`] (with no
/// previous transform for a plain push), so [`ObjectFrame::as_history`] can
/// feed the history render path without a per-frame conversion allocation.
/// The batch also owns the [`ObjectHistory`] that pairs a tracked object with
/// its previous-frame transform.
///
/// The caller owns the batch for as long as its renderer lives; after the
/// first full-size frame, rebuilding the list allocates nothing.
#[derive(Default)]
pub struct ObjectBatch {
    objects: Vec<GpuObject<'static>>,
    /// The same objects, paired with their previous transforms.
    history: Vec<GpuObjectHistory<'static>>,
    /// Previous transform per stable object id, across frames.
    previous: ObjectHistory,
}

impl ObjectBatch {
    /// Creates an empty batch that grows on first use.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a batch with room for `capacity` objects up front.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            objects: Vec::with_capacity(capacity),
            history: Vec::with_capacity(capacity),
            previous: ObjectHistory::new(),
        }
    }

    /// Clears the previous frame and lends the allocation for this one.
    ///
    /// Ids that were not tracked in the frame that just ended are forgotten
    /// before the new frame starts, so an id reused now never inherits an
    /// older object's transform.
    pub fn begin(&mut self) -> ObjectFrame<'_> {
        self.previous.end_frame();
        self.objects.clear();
        self.history.clear();
        ObjectFrame {
            objects: &mut self.objects,
            history: &mut self.history,
            previous: &mut self.previous,
        }
    }

    /// Capacity of the reused allocation.
    pub fn capacity(&self) -> usize {
        self.objects.capacity()
    }

    /// The previous-transform state this batch tracks across frames.
    pub fn history(&self) -> &ObjectHistory {
        &self.previous
    }

    /// Drops every tracked previous transform; the next frame starts fresh.
    pub fn clear_history(&mut self) {
        self.previous.clear();
    }
}

/// One frame's view of an [`ObjectBatch`], created by [`ObjectBatch::begin`].
pub struct ObjectFrame<'b> {
    objects: &'b mut Vec<GpuObject<'static>>,
    history: &'b mut Vec<GpuObjectHistory<'static>>,
    previous: &'b mut ObjectHistory,
}

impl<'b> ObjectFrame<'b> {
    /// Adds one object to this frame without a previous transform.
    ///
    /// Static objects keep this plain path: the geometry pass reprojects them
    /// camera-only, exactly as before history existed.
    ///
    /// The object's vertex/index data must outlive the frame; the compiler
    /// enforces exactly that through `'a: 'b`.
    pub fn push<'a: 'b>(&mut self, object: GpuObject<'a>) {
        self.push_entry(object, None);
    }

    /// Adds one object and pairs it with the transform `id` had on the
    /// previous frame, when it differs from `object.model`.
    ///
    /// `id` must name the same object across frames. Its first frame (or one
    /// after [`Self::forget`], or one where it did not move) submits no
    /// previous transform, which is exactly the plain camera-only path; later
    /// frames reproject the object's real motion. See [`ObjectHistory`] for
    /// the id, removal, unchanged and non-finite policy.
    pub fn push_tracked<'a: 'b>(&mut self, id: u64, object: GpuObject<'a>) {
        let previous = self.previous.track(id, object.model);
        self.push_entry(object, previous);
    }

    /// Retires `id`: the next [`Self::push_tracked`] of it starts with no
    /// previous transform. Call this before reusing an id for another object.
    pub fn forget(&mut self, id: u64) -> Option<Mat4> {
        self.previous.forget(id)
    }

    /// Shared tail of both pushes: keeps the plain and history lists in step.
    fn push_entry<'a: 'b>(&mut self, object: GpuObject<'a>, previous_model: Option<Mat4>) {
        // The plain view is a shallow copy: every field is Copy (slices are
        // copied as references), so both entries name the same GPU data.
        let plain = GpuObject {
            vertices: object.vertices,
            indices: object.indices,
            model: object.model,
            material: object.material,
            bones: object.bones,
            bone_count: object.bone_count,
        };
        // Built through the constructor (not a struct literal) so this keeps
        // compiling when the history type grows another optional input.
        let mut history = GpuObjectHistory::new(object);
        history.previous_model = previous_model;
        // SAFETY: `'a` outlives this frame (`'a: 'b`), and the batch is
        // cleared by `ObjectBatch::begin` before any later frame can read it,
        // so the object's data is never accessed after `'a` ends. Values are
        // only handed back out with a lifetime shortened to the current frame
        // borrow (`as_slice`, `as_history`), and neither type has drop glue
        // that could touch the references.
        let plain: GpuObject<'static> = unsafe { std::mem::transmute(plain) };
        let history: GpuObjectHistory<'static> = unsafe { std::mem::transmute(history) };
        self.objects.push(plain);
        self.history.push(history);
    }

    /// This frame's objects, in submission order.
    pub fn as_slice(&self) -> &[GpuObject<'_>] {
        self.objects.as_slice()
    }

    /// This frame's objects paired with their previous transforms, in the
    /// same order as [`Self::as_slice`].
    ///
    /// This is the input of the history render path
    /// (`GpuDeferred::render_instanced_for_overlays_with_history` and its
    /// variants); a plain push appears here with `previous_model == None` and
    /// behaves exactly like the old object list.
    pub fn as_history(&self) -> &[GpuObjectHistory<'_>] {
        self.history.as_slice()
    }

    /// Number of objects pushed this frame.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether nothing was pushed this frame.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }
}

pub struct Renderer {
    config: RenderConfig,
    cameras: RwLock<Vec<Camera>>,
    meshes: RwLock<HashMap<u32, Mesh>>,
    /// LOD chains keyed by the id their group was registered under. The ids
    /// share one counter with [`Renderer::meshes`], so a group id never
    /// collides with a plain mesh id.
    lod_groups: RwLock<HashMap<u32, MeshLodGroup>>,
    materials: RwLock<HashMap<u32, Material>>,
    lights: RwLock<Vec<Light>>,
    objects: RwLock<Vec<RenderObject>>,
    /// Posed instances, kept apart from [`Renderer::objects`]: they carry a
    /// palette and are drawn by the deferred skinned queue.
    skinned_objects: RwLock<Vec<SkinnedRenderObject>>,
    render_passes: RwLock<Vec<Box<dyn RenderPass>>>,
    deferred: RwLock<Option<Arc<DeferredFrame>>>,
    /// Whether a previous [`Renderer::render`] queued the renderer's skinned
    /// objects on the deferred frame this renderer currently owns.
    ///
    /// The frame's skinned queue is append-only, so the rebuild has to clear
    /// the previous frame first. The first `render` on a frame leaves a
    /// caller's direct [`DeferredFrame::submit_skinned`] draws alone (the
    /// documented low-level API); after that the queue belongs to the
    /// renderer and is rebuilt from [`Renderer::submit_skinned_objects`] every
    /// frame. [`Renderer::deferred_frame`] resets this when it recreates the
    /// target set: a new frame carries none of the old submissions, so its
    /// first render is a first render again.
    skinned_submitted: AtomicBool,
    stats: RwLock<RenderStats>,
    /// Whether object submission is culled against camera 0's view.
    ///
    /// Off by default: [`Renderer::for_each_object`] also feeds the shadow
    /// pass's light fitting and rasterisation, where the camera frustum is the
    /// wrong volume and culling would drop casters outside the view. Callers
    /// that enumerate the visible view opt in with
    /// [`Renderer::set_culling_enabled`].
    culling: AtomicBool,
    /// Bounding spheres tested by the culling path, since the last reset.
    cull_tested: AtomicU64,
    /// Bounding spheres rejected by the culling path, since the last reset.
    cull_culled: AtomicU64,
    next_mesh_id: RwLock<u32>,
    next_material_id: RwLock<u32>,
}

impl Renderer {
    pub fn new(config: RenderConfig) -> Self {
        Self {
            config,
            cameras: RwLock::new(Vec::new()),
            meshes: RwLock::new(HashMap::new()),
            lod_groups: RwLock::new(HashMap::new()),
            materials: RwLock::new(HashMap::new()),
            lights: RwLock::new(Vec::new()),
            objects: RwLock::new(Vec::new()),
            skinned_objects: RwLock::new(Vec::new()),
            render_passes: RwLock::new(Vec::new()),
            deferred: RwLock::new(None),
            skinned_submitted: AtomicBool::new(false),
            stats: RwLock::new(RenderStats::default()),
            culling: AtomicBool::new(false),
            cull_tested: AtomicU64::new(0),
            cull_culled: AtomicU64::new(0),
            next_mesh_id: RwLock::new(0),
            next_material_id: RwLock::new(0),
        }
    }

    pub fn add_camera(&self, camera: Camera) {
        self.cameras.write().push(camera);
    }

    pub fn remove_camera(&self, index: usize) {
        self.cameras.write().remove(index);
    }

    pub fn get_camera(&self, index: usize) -> Option<Camera> {
        self.cameras.read().get(index).cloned()
    }

    pub fn register_mesh(&self, mesh: Mesh) -> u32 {
        let mut next_id = self.next_mesh_id.write();
        let id = *next_id;
        *next_id += 1;
        self.meshes.write().insert(id, mesh);
        id
    }

    /// Registers a LOD chain as one mesh and returns its id, or `None` when the
    /// chain has no levels.
    ///
    /// The group id shares the mesh id counter, so it can be passed to
    /// [`Renderer::add_object`] exactly like a [`Renderer::register_mesh`] id.
    /// The chain is copied out of `group` with its bounds sanitised:
    ///
    /// - a non-finite bound becomes [`f32::INFINITY`], a negative one `0.0`;
    /// - levels are stably sorted ascending, so registration order only breaks
    ///   ties (a zero-width level is unreachable);
    /// - an empty chain registers nothing and returns `None`.
    ///
    /// The levels are owned by the group: they do not appear in
    /// [`Renderer::with_meshes`], and [`Renderer::for_each_mesh`] visits the
    /// highest-detail level once.
    pub fn register_mesh_lod(&self, group: MeshLodGroup) -> Option<u32> {
        if group.levels.is_empty() {
            return None;
        }
        let mut levels = group.levels;
        for level in &mut levels {
            level.max = if level.max.is_finite() {
                level.max.max(0.0)
            } else {
                f32::INFINITY
            };
        }
        // Stable: equal bounds keep registration order.
        levels.sort_by(|a, b| a.max.total_cmp(&b.max));

        let mut next_id = self.next_mesh_id.write();
        let id = *next_id;
        *next_id += 1;
        self.lod_groups.write().insert(
            id,
            MeshLodGroup {
                metric: group.metric,
                levels,
            },
        );
        Some(id)
    }

    pub fn unregister_mesh(&self, id: u32) {
        self.meshes.write().remove(&id);
        self.lod_groups.write().remove(&id);
    }

    /// Number of registered LOD chains.
    pub fn lod_group_count(&self) -> usize {
        self.lod_groups.read().len()
    }

    /// A copy of the LOD chain registered under `id`, if any.
    pub fn get_mesh_lod(&self, id: u32) -> Option<MeshLodGroup> {
        self.lod_groups.read().get(&id).cloned()
    }

    /// Deprecated for hot paths: clones the whole mesh. Prefer
    /// [`Renderer::for_each_mesh`] or [`Renderer::with_meshes`].
    ///
    /// A LOD group id returns its highest-detail level.
    pub fn get_mesh(&self, id: u32) -> Option<Mesh> {
        if let Some(mesh) = self.meshes.read().get(&id) {
            return Some(mesh.clone());
        }
        self.lod_groups
            .read()
            .get(&id)
            .and_then(|group| group.levels.first())
            .map(|level| level.mesh.clone())
    }

    /// Deprecated for hot paths: clones every vertex of every mesh. Prefer
    /// [`Renderer::for_each_mesh`] or [`Renderer::with_meshes`].
    ///
    /// A LOD group is cloned at its highest-detail level only.
    pub fn get_all_meshes(&self) -> Vec<Mesh> {
        let mut meshes: Vec<Mesh> = self.meshes.read().values().cloned().collect();
        meshes.extend(
            self.lod_groups
                .read()
                .values()
                .filter_map(|group| group.levels.first().map(|level| level.mesh.clone())),
        );
        meshes
    }

    /// Visits every registered mesh by reference, without cloning.
    ///
    /// A LOD group is visited once, at its highest-detail level.
    ///
    /// The mesh maps stay read-locked for the duration of the callback, so the
    /// callback must not call back into methods that write-lock meshes.
    pub fn for_each_mesh<F>(&self, mut f: F)
    where
        F: FnMut(&Mesh),
    {
        let meshes = self.meshes.read();
        for mesh in meshes.values() {
            f(mesh);
        }
        let groups = self.lod_groups.read();
        for group in groups.values() {
            if let Some(level) = group.levels.first() {
                f(&level.mesh);
            }
        }
    }

    /// Runs `f` with read access to the registered mesh map.
    ///
    /// This is the borrowed alternative to [`Renderer::get_all_meshes`] for
    /// callers that need lookups or a slice instead of a plain iteration.
    /// LOD chains are not part of this flat map; resolve them through
    /// [`Renderer::for_each_mesh`] or [`Renderer::get_mesh`].
    pub fn with_meshes<R>(&self, f: impl FnOnce(&HashMap<u32, Mesh>) -> R) -> R {
        let meshes = self.meshes.read();
        f(&meshes)
    }

    pub fn register_material(&self, material: Material) -> u32 {
        let mut next_id = self.next_material_id.write();
        let id = *next_id;
        *next_id += 1;
        self.materials.write().insert(id, material);
        id
    }

    pub fn unregister_material(&self, id: u32) {
        self.materials.write().remove(&id);
    }

    /// Deprecated for hot paths: clones the material. Prefer
    /// [`Renderer::with_materials`].
    pub fn get_material(&self, id: u32) -> Option<Material> {
        self.materials.read().get(&id).cloned()
    }

    /// Runs `f` with read access to the registered material map, without cloning.
    pub fn with_materials<R>(&self, f: impl FnOnce(&HashMap<u32, Material>) -> R) -> R {
        let materials = self.materials.read();
        f(&materials)
    }

    pub fn add_light(&self, light: Light) {
        self.lights.write().push(light);
    }

    pub fn remove_light(&self, index: usize) {
        self.lights.write().remove(index);
    }

    /// Deprecated for hot paths: clones the light. Prefer
    /// [`Renderer::for_each_light`] or [`Renderer::with_lights`].
    pub fn get_light(&self, index: usize) -> Option<Light> {
        self.lights.read().get(index).cloned()
    }

    /// Deprecated for hot paths: clones every light. Prefer
    /// [`Renderer::for_each_light`] or [`Renderer::with_lights`].
    pub fn get_all_lights(&self) -> Vec<Light> {
        self.lights.read().clone()
    }

    /// Visits every light by reference, without cloning.
    ///
    /// The light list stays read-locked for the duration of the callback, so the
    /// callback must not call back into methods that write-lock lights.
    pub fn for_each_light<F>(&self, mut f: F)
    where
        F: FnMut(&Light),
    {
        let lights = self.lights.read();
        for light in lights.iter() {
            f(light);
        }
    }

    /// Runs `f` with read access to the registered lights as a slice.
    ///
    /// This is the borrowed alternative to [`Renderer::get_all_lights`] for
    /// callers that need indexing or a slice rather than a plain iteration.
    pub fn with_lights<R>(&self, f: impl FnOnce(&[Light]) -> R) -> R {
        let lights = self.lights.read();
        f(&lights)
    }

    pub fn add_render_pass(&self, pass: Box<dyn RenderPass>) {
        self.render_passes.write().push(pass);
    }

    pub fn remove_render_pass(&self, index: usize) {
        self.render_passes.write().remove(index);
    }

    /// Runs every enabled pass in submission order.
    ///
    /// Before the passes execute, the deferred frame's skinned draw queue is
    /// rebuilt from the renderer's [`SkinnedRenderObject`] list (see
    /// [`Renderer::submit_skinned_objects`]). The shadow pass runs before the
    /// geometry pass and both read that queue, so rebuilding it here is what
    /// keeps a moving skinned caster's shadow on its current pose instead of
    /// one frame behind it. After the first call the renderer owns the queue:
    /// direct [`DeferredFrame::submit_skinned`] draws are for callers that
    /// drive the passes themselves, and the first `render` still keeps them
    /// (the documented low-level API) before the queue is rebuilt each frame.
    /// A frame recreated by [`Renderer::deferred_frame`] after a resolution
    /// change starts over with an empty queue, so its first `render` keeps
    /// direct draws again.
    ///
    /// The pass list stays read-locked while the passes execute, so a pass
    /// must not add or remove passes (or otherwise take a write lock on the
    /// same list) from [`RenderPass::execute`]: that would deadlock.
    pub fn render(&self) {
        // Reset counters in a short-lived guard; passes may take seconds and
        // must not block readers/writers of the stats for the whole frame.
        {
            let mut stats = self.stats.write();
            stats.draw_calls = 0;
            stats.triangles = 0;
            stats.vertices = 0;
        }

        // One rebuild per frame, before any pass can read the queue. The
        // queue is append-only, so clear the previous frame's submissions
        // first; the very first call keeps direct submits a caller queued.
        let frame = self.deferred_frame();
        if self.skinned_submitted.load(Ordering::Relaxed) {
            frame.clear_skinned();
        }
        self.submit_skinned_objects(&frame);
        self.skinned_submitted.store(true, Ordering::Relaxed);

        let passes = self.render_passes.read();
        for pass in passes.iter() {
            pass.execute(self);
        }
    }

    pub fn get_stats(&self) -> RenderStats {
        self.stats.read().clone()
    }

    pub fn get_config(&self) -> &RenderConfig {
        &self.config
    }

    pub fn set_config(&mut self, config: RenderConfig) {
        self.config = config;
    }

    pub fn camera_count(&self) -> usize {
        self.cameras.read().len()
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.read().len() + self.lod_groups.read().len()
    }

    pub fn material_count(&self) -> usize {
        self.materials.read().len()
    }

    pub fn light_count(&self) -> usize {
        self.lights.read().len()
    }

    pub fn render_pass_count(&self) -> usize {
        self.render_passes.read().len()
    }

    // -- View culling ------------------------------------------------------

    /// Enables or disables per-object view culling for object submission.
    ///
    /// When enabled, [`Renderer::for_each_object`] and
    /// [`Renderer::object_batches`] reject objects whose world bounding sphere
    /// misses camera 0's frustum (see [`Frustum`]). Disabled by default
    /// because `for_each_object` also feeds the shadow pass's light fitting
    /// and rasterisation, where the camera frustum is the wrong volume; the
    /// geometry view can opt in.
    pub fn set_culling_enabled(&self, enabled: bool) {
        self.culling.store(enabled, Ordering::Relaxed);
    }

    /// Whether object submission is culled against camera 0's view.
    pub fn culling_enabled(&self) -> bool {
        self.culling.load(Ordering::Relaxed)
    }

    /// Counters from the culling test since the last reset.
    pub fn cull_stats(&self) -> CullStats {
        let tested = self.cull_tested.load(Ordering::Relaxed);
        let culled = self.cull_culled.load(Ordering::Relaxed);
        CullStats {
            tested,
            culled,
            visible: tested.saturating_sub(culled),
        }
    }

    /// Clears the culling counters.
    pub fn reset_cull_stats(&self) {
        self.cull_tested.store(0, Ordering::Relaxed);
        self.cull_culled.store(0, Ordering::Relaxed);
    }

    /// The frustum object submission is culled against, when culling is on
    /// and a camera is registered.
    fn cull_frustum(&self, camera: Option<&Camera>) -> Option<Frustum> {
        if !self.culling.load(Ordering::Relaxed) {
            return None;
        }
        camera.map(Frustum::from_camera)
    }

    /// Tests one object's world bounding sphere and counts the test.
    ///
    /// Keeps the object when culling is off or the bound is untrusted: the
    /// frustum test itself is conservative for hostile centres/radii.
    fn sphere_in_view(&self, frustum: Option<&Frustum>, mesh: &Mesh, transform: &Mat4) -> bool {
        let Some(frustum) = frustum else {
            return true;
        };
        let (center, radius) = world_bounding_sphere(mesh, transform);
        self.cull_tested.fetch_add(1, Ordering::Relaxed);
        if frustum.intersects_sphere(center, radius) {
            true
        } else {
            self.cull_culled.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    // -- Scene objects -----------------------------------------------------

    /// Adds an instance; returns its index.
    pub fn add_object(&self, object: RenderObject) -> usize {
        let mut objects = self.objects.write();
        objects.push(object);
        objects.len() - 1
    }

    pub fn remove_object(&self, index: usize) {
        self.objects.write().remove(index);
    }

    pub fn clear_objects(&self) {
        self.objects.write().clear();
    }

    pub fn object_count(&self) -> usize {
        self.objects.read().len()
    }

    pub fn get_object(&self, index: usize) -> Option<RenderObject> {
        self.objects.read().get(index).copied()
    }

    /// Visits every drawable in the scene. When no [`RenderObject`] was added,
    /// every registered mesh is drawn once with an identity transform and no
    /// material, which keeps the simple demo path working.
    ///
    /// Objects whose mesh id is not registered are skipped; an unregistered
    /// material id degrades to `None` instead of failing the draw.
    ///
    /// A mesh registered through [`Renderer::register_mesh_lod`] is resolved
    /// to the level selected by camera 0 (see [`LodMetric`]); without a camera
    /// its highest-detail level is kept. Meshes without a LOD chain draw
    /// exactly as before, so a scene that registers none renders unchanged.
    ///
    /// When view culling is enabled ([`Renderer::set_culling_enabled`]) and a
    /// camera is registered, an object whose world bounding sphere misses
    /// camera 0's frustum is not submitted (see [`Frustum`]). The test runs
    /// after LOD resolution, against the mesh level that will be drawn, and is
    /// counted in [`Renderer::cull_stats`]. Untrusted bounds are kept.
    ///
    /// The object, mesh, LOD and material maps stay read-locked for the
    /// duration of the callback, so the callback must not call back into
    /// methods that write-lock them (e.g. [`Renderer::register_mesh`]): that
    /// would deadlock.
    pub fn for_each_object<F>(&self, mut f: F)
    where
        F: FnMut(&Mesh, Option<&Material>, Mat4),
    {
        // Clone the camera before taking the other locks: the callback runs
        // under them and must never find the camera lock already held.
        let camera = self.cameras.read().first().cloned();
        let frustum = self.cull_frustum(camera.as_ref());
        let objects = self.objects.read();
        let meshes = self.meshes.read();
        let lod_groups = self.lod_groups.read();
        let materials = self.materials.read();
        if objects.is_empty() {
            for mesh in meshes.values() {
                if self.sphere_in_view(frustum.as_ref(), mesh, &Mat4::identity()) {
                    f(mesh, None, Mat4::identity());
                }
            }
            for group in lod_groups.values() {
                if let Some(level) = group.levels.first() {
                    if self.sphere_in_view(frustum.as_ref(), &level.mesh, &Mat4::identity()) {
                        f(&level.mesh, None, Mat4::identity());
                    }
                }
            }
        } else {
            for object in objects.iter() {
                if let Some((mesh, _lod)) = resolve_mesh(
                    &meshes,
                    &lod_groups,
                    camera.as_ref(),
                    object.mesh_id,
                    &object.transform,
                ) {
                    if !self.sphere_in_view(frustum.as_ref(), mesh, &object.transform) {
                        continue;
                    }
                    let material = object.material_id.and_then(|id| materials.get(&id));
                    f(mesh, material, object.transform);
                }
            }
        }
    }

    // -- Skinned scene objects ---------------------------------------------

    /// Adds a posed instance; returns its index in the skinned list.
    ///
    /// Skinned objects are kept separately from [`Renderer::add_object`]
    /// instances: [`Renderer::object_count`] does not count them and
    /// [`Renderer::for_each_object`] never visits them. [`Renderer::render`]
    /// queues them for every pass; a manual pass loop uses
    /// [`Renderer::submit_skinned_objects`].
    pub fn add_skinned_object(&self, object: SkinnedRenderObject) -> usize {
        let mut objects = self.skinned_objects.write();
        objects.push(object);
        objects.len() - 1
    }

    pub fn remove_skinned_object(&self, index: usize) {
        self.skinned_objects.write().remove(index);
    }

    /// Removes every skinned instance; the ordinary object list is untouched.
    pub fn clear_skinned_objects(&self) {
        self.skinned_objects.write().clear();
    }

    pub fn skinned_object_count(&self) -> usize {
        self.skinned_objects.read().len()
    }

    /// A copy of one skinned instance, if the index is live.
    pub fn get_skinned_object(&self, index: usize) -> Option<SkinnedRenderObject> {
        self.skinned_objects.read().get(index).cloned()
    }

    /// Visits every skinned instance with its resolved mesh level and
    /// material, without cloning.
    ///
    /// Ids resolve exactly like [`Renderer::for_each_object`]: LOD groups
    /// select the level for camera 0 (highest detail without a camera), an
    /// unregistered mesh id is skipped and a dangling material id degrades to
    /// `None`. There is no "no objects" fallback: a skinned draw is never
    /// synthesised for every registered mesh.
    ///
    /// The camera, skinned object, mesh, LOD and material maps stay
    /// read-locked for the duration of the callback, so it must not call back
    /// into methods that write-lock them.
    pub fn for_each_skinned_object<F>(&self, mut f: F)
    where
        F: FnMut(&Mesh, Option<&Material>, &SkinnedRenderObject),
    {
        let camera = self.cameras.read().first().cloned();
        let objects = self.skinned_objects.read();
        let meshes = self.meshes.read();
        let lod_groups = self.lod_groups.read();
        let materials = self.materials.read();
        for object in objects.iter() {
            let Some((mesh, _lod)) = resolve_mesh(
                &meshes,
                &lod_groups,
                camera.as_ref(),
                object.mesh_id,
                &object.transform,
            ) else {
                continue;
            };
            let material = object.material_id.and_then(|id| materials.get(&id));
            f(mesh, material, object);
        }
    }

    /// Queues every skinned instance on `frame`'s skinned draw queue and
    /// returns how many draws were queued.
    ///
    /// This is the bridge from the object list to
    /// [`DeferredFrame::submit_skinned`]: the geometry and shadow passes
    /// consume that queue after the renderer's ordinary objects, so one
    /// queued instance draws exactly like a direct `submit_skinned` call with
    /// the same mesh level, material, transform and palette. Resolution
    /// follows [`Renderer::for_each_skinned_object`], so unregistered mesh
    /// ids are skipped (and not counted) and dangling material ids become
    /// `None`.
    ///
    /// [`Renderer::render`] calls this once per frame, after clearing the
    /// previous frame's queue, so every pass consumes the same submissions.
    /// (The very first `render` keeps a caller's direct submissions instead of
    /// clearing them.) When driving the passes by hand the queue is appended
    /// to, never rebuilt: call
    /// [`DeferredFrame::clear_skinned`] before re-submitting a frame (or when
    /// mixing direct submissions), exactly like the deferred API itself.
    /// Each queued draw owns a clone of its mesh and palette, because
    /// [`SkinnedObject`] owns its data; the renderer keeps the originals.
    ///
    /// This takes the frame's skinned queue write lock, so it must not be
    /// called from inside a pass that is already reading that queue (the
    /// geometry and shadow passes hold it while they draw).
    pub fn submit_skinned_objects(&self, frame: &DeferredFrame) -> usize {
        let mut draws = Vec::new();
        self.for_each_skinned_object(|mesh, material, object| {
            let mut draw = SkinnedObject::new(mesh.clone(), object.transform)
                .with_bone_palette(object.bone_palette.clone());
            if let Some(material) = material {
                draw = draw.with_material(material.clone());
            }
            draws.push(draw);
        });
        let count = draws.len();
        for draw in draws {
            frame.submit_skinned(draw);
        }
        count
    }

    /// Groups the scene's objects into instanced batches, in stable order.
    ///
    /// Each object is LOD-resolved against `camera`, or against camera 0 when
    /// `None` - exactly like [`Renderer::for_each_object`] and
    /// [`Renderer::for_each_object_batch`] - then grouped by
    /// `(mesh id, LOD level, resolved material id)`. Batches are sorted by
    /// [`ObjectBatchKey`] and instances keep their insertion order inside a
    /// batch, so the same object set always submits in the same order. With no
    /// objects the same fallback set as `for_each_object` is emitted (one
    /// identity instance per registered mesh, highest-detail LOD). Without a
    /// registered camera every object keeps its highest-detail LOD level.
    ///
    /// When view culling is enabled ([`Renderer::set_culling_enabled`]),
    /// objects whose world bounding sphere misses the camera's frustum are
    /// left out and counted in [`Renderer::cull_stats`]; untrusted bounds are
    /// kept (see [`Frustum`]).
    ///
    /// Hostile input follows one policy:
    ///
    /// - an object whose transform has a non-finite element is skipped (it
    ///   could never be drawn correctly);
    /// - an object whose mesh id is not registered is skipped, and a dangling
    ///   material id resolves to `None`, exactly like `for_each_object`;
    /// - duplicate ids are not deduplicated: every object is its own instance;
    /// - there is no artificial instance cap: a batch holds one instance per
    ///   object, so memory stays linear in the object list (the GPU-side count
    ///   is what saturates at `u32::MAX`, see
    ///   [`crate::gpu_mesh::InstancedMeshBatch`]).
    pub fn object_batches(&self, camera: Option<&Camera>) -> Vec<ObjectDrawBatch> {
        // `None` is camera 0, the renderer's default camera - the same rule
        // `for_each_object` and `for_each_skinned_object` use. Only when no
        // camera is registered does resolution fall back to the
        // highest-detail level (see `select_lod`).
        let camera = match camera {
            Some(camera) => Some(camera.clone()),
            None => self.cameras.read().first().cloned(),
        };
        let mut items = self.resolved_objects(camera.as_ref());
        // Stable sort: equal keys keep insertion order for their instances.
        items.sort_by_key(|(key, _)| *key);
        let mut batches: Vec<ObjectDrawBatch> = Vec::new();
        for (key, instance) in items {
            match batches.last_mut() {
                Some(batch) if batch.key == key => batch.instances.push(instance),
                _ => batches.push(ObjectDrawBatch {
                    key,
                    instances: vec![instance],
                }),
            }
        }
        batches
    }

    /// Submits the scene's instanced batches to `f`: one call per
    /// [`ObjectDrawBatch`] with the batch's mesh level, material and instances.
    ///
    /// This is the instanced counterpart of [`Renderer::for_each_object`];
    /// the ordering and hostile-input rules are those of
    /// [`Renderer::object_batches`] (pass `None` for the camera to use camera
    /// 0). The mesh, LOD and material maps stay read-locked for the callback,
    /// so it must not write-lock them.
    pub fn for_each_object_batch<F>(&self, camera: Option<&Camera>, mut f: F)
    where
        F: FnMut(&Mesh, Option<&Material>, &ObjectDrawBatch),
    {
        let batches = self.object_batches(camera);
        if batches.is_empty() {
            return;
        }
        let meshes = self.meshes.read();
        let lod_groups = self.lod_groups.read();
        let materials = self.materials.read();
        for batch in &batches {
            let mesh = match lod_groups.get(&batch.key.mesh_id) {
                Some(group) => group
                    .levels
                    .get(batch.key.lod as usize)
                    .map(|level| &level.mesh),
                None => meshes.get(&batch.key.mesh_id),
            };
            let Some(mesh) = mesh else {
                continue;
            };
            let material = batch.key.material_id.and_then(|id| materials.get(&id));
            f(mesh, material, batch);
        }
    }

    /// Resolves the scene's objects into `(batch key, instance)` pairs.
    ///
    /// When view culling is enabled and `camera` is registered, objects whose
    /// world bounding sphere misses its frustum are left out and counted (see
    /// [`Renderer::cull_stats`]); untrusted bounds are kept.
    fn resolved_objects(&self, camera: Option<&Camera>) -> Vec<(ObjectBatchKey, ObjectInstance)> {
        let frustum = self.cull_frustum(camera);
        let objects = self.objects.read();
        let meshes = self.meshes.read();
        let lod_groups = self.lod_groups.read();
        let materials = self.materials.read();
        let mut items = Vec::new();
        if objects.is_empty() {
            let mut ids: Vec<u32> = meshes.keys().copied().collect();
            ids.extend(lod_groups.keys().copied());
            ids.sort_unstable();
            for mesh_id in ids {
                let mesh = match lod_groups.get(&mesh_id) {
                    Some(group) => group.levels.first().map(|level| &level.mesh),
                    None => meshes.get(&mesh_id),
                };
                let Some(mesh) = mesh else {
                    continue;
                };
                if !self.sphere_in_view(frustum.as_ref(), mesh, &Mat4::identity()) {
                    continue;
                }
                items.push((
                    ObjectBatchKey {
                        mesh_id,
                        lod: 0,
                        material_id: None,
                    },
                    ObjectInstance {
                        transform: Mat4::identity(),
                        material_id: None,
                    },
                ));
            }
        } else {
            for object in objects.iter() {
                // One policy for hostile transforms: never batch a matrix
                // with a non-finite element.
                if !object.transform.m.iter().all(|value| value.is_finite()) {
                    continue;
                }
                let Some((mesh, lod)) = resolve_mesh(
                    &meshes,
                    &lod_groups,
                    camera,
                    object.mesh_id,
                    &object.transform,
                ) else {
                    continue;
                };
                if !self.sphere_in_view(frustum.as_ref(), mesh, &object.transform) {
                    continue;
                }
                let material_id = object.material_id.filter(|id| materials.contains_key(id));
                items.push((
                    ObjectBatchKey {
                        mesh_id: object.mesh_id,
                        lod: lod as u32,
                        material_id,
                    },
                    ObjectInstance {
                        transform: object.transform,
                        material_id,
                    },
                ));
            }
        }
        items
    }

    /// Shared deferred targets, sized from the render config. Recreated when
    /// the config resolution changes.
    pub fn deferred_frame(&self) -> Arc<DeferredFrame> {
        let width = self.config.width.max(1);
        let height = self.config.height.max(1);
        let shadow_size = self.config.shadow_map_size.max(1);
        let mut slot = self.deferred.write();
        if let Some(frame) = slot.as_ref() {
            if frame.width == width
                && frame.height == height
                && frame.shadow.read().size == shadow_size
            {
                return Arc::clone(frame);
            }
        }
        let frame = Arc::new(DeferredFrame::new(width, height, shadow_size));
        *slot = Some(Arc::clone(&frame));
        // A recreated target set carries none of the renderer's skinned
        // submissions: the next render is this frame's first and must keep
        // direct submissions instead of clearing a queue it never filled.
        self.skinned_submitted.store(false, Ordering::Relaxed);
        frame
    }
}

/// Resolves one object's mesh id to a mesh level.
///
/// LOD groups take precedence over the flat mesh map; the id spaces share one
/// counter, so at most one of the two contains `mesh_id`. Returns the selected
/// mesh and its LOD index (`0` for plain meshes).
fn resolve_mesh<'a>(
    meshes: &'a HashMap<u32, Mesh>,
    lod_groups: &'a HashMap<u32, MeshLodGroup>,
    camera: Option<&Camera>,
    mesh_id: u32,
    transform: &Mat4,
) -> Option<(&'a Mesh, usize)> {
    if let Some(group) = lod_groups.get(&mesh_id) {
        let lod = select_lod(&group.levels, group.metric, camera, transform);
        return group.levels.get(lod).map(|level| (&level.mesh, lod));
    }
    meshes.get(&mesh_id).map(|mesh| (mesh, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_deferred::GpuMaterial;
    use crate::light::LightType;
    use crate::mesh::Vertex;
    use crate::pass::{RenderPass, RenderPassType};
    use ow_math::{Vec2, Vec3, Vec4};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn sample_mesh(name: &str, vertex_count: usize) -> Mesh {
        let vertices = (0..vertex_count)
            .map(|i| Vertex::new(Vec3::new(i as f32, 0.0, 0.0)))
            .collect();
        Mesh::new(name).with_vertices(vertices)
    }

    /// A camera-facing quad whose vertices carry the given bone influences.
    fn influenced_quad(bone_indices: [u32; 4], bone_weights: Vec4) -> Mesh {
        let vertex = |x: f32, y: f32| {
            let mut vertex = Vertex::new(Vec3::new(x, y, 0.0)).with_normal(Vec3::FORWARD);
            vertex.bone_indices = bone_indices;
            vertex.bone_weights = bone_weights;
            vertex
        };
        Mesh::new("influenced-quad")
            .with_vertices(vec![
                vertex(-1.0, -1.0),
                vertex(1.0, -1.0),
                vertex(1.0, 1.0),
                vertex(-1.0, 1.0),
            ])
            .with_indices(vec![0, 1, 2, 0, 2, 3])
    }

    /// The two-bone quad used by the palette tests.
    fn weighted_quad() -> Mesh {
        influenced_quad([0, 1, 0, 0], Vec4::new(0.75, 0.25, 0.0, 0.0))
    }

    fn deferred_test_config() -> RenderConfig {
        RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        }
    }

    fn deferred_test_camera() -> Camera {
        let mut camera =
            Camera::new_perspective(Vec3::new(0.0, 0.0, 5.0), 60f32.to_radians(), 0.1, 100.0);
        camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::UP);
        camera.projection_matrix = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        camera
    }

    type GbufferSnapshot = (Vec<Vec4>, Vec<Vec4>, Vec<Vec4>, Vec<f32>);

    /// Runs the geometry pass and copies every G-buffer channel out, so two
    /// scenes can be compared pixel for pixel.
    fn geometry_snapshot(renderer: &Renderer) -> GbufferSnapshot {
        use crate::pass::GeometryPass;
        let frame = renderer.deferred_frame();
        GeometryPass::new().execute(renderer);
        let gbuffer = frame.gbuffer.read();
        (
            gbuffer.albedo.pixels.clone(),
            gbuffer.normal.pixels.clone(),
            gbuffer.position.pixels.clone(),
            gbuffer.depth.depth.clone(),
        )
    }

    /// Asserts two G-buffer snapshots are bit-identical, reporting only the
    /// first differing texel instead of two full image dumps.
    fn assert_snapshots_equal(label: &str, actual: &GbufferSnapshot, expected: &GbufferSnapshot) {
        for (name, (a, e)) in [
            ("albedo", (&actual.0, &expected.0)),
            ("normal", (&actual.1, &expected.1)),
            ("position", (&actual.2, &expected.2)),
        ] {
            if let Some(index) = a.iter().zip(e.iter()).position(|(x, y)| x != y) {
                panic!("{label}: {name} differs at texel {index}: {:?} != {:?}", a[index], e[index]);
            }
        }
        if let Some(index) = actual.3.iter().zip(&expected.3).position(|(x, y)| x != y) {
            panic!(
                "{label}: depth differs at texel {index}: {} != {}",
                actual.3[index], expected.3[index]
            );
        }
    }

    /// Keeps `for_each_object`'s "no objects" fallback out of a skinned scene:
    /// with an empty ordinary object list the fallback draws every registered
    /// mesh at identity, which would add a second, unskinned copy of the
    /// skinned mesh. An empty static object suppresses it without shading
    /// anything.
    fn suppress_mesh_fallback(renderer: &Renderer) {
        let empty = renderer.register_mesh(Mesh::new("fallback-suppressor"));
        renderer.add_object(RenderObject::new(empty, Mat4::identity()));
    }

    #[test]
    fn test_borrowed_mesh_iteration_matches_cloning_getter() {
        let renderer = Renderer::new(RenderConfig::default());
        renderer.register_mesh(sample_mesh("alpha", 3));
        renderer.register_mesh(sample_mesh("beta", 5));

        let mut borrowed = Vec::new();
        renderer.for_each_mesh(|mesh| borrowed.push((mesh.name.clone(), mesh.vertex_count())));
        borrowed.sort();

        let mut cloned: Vec<_> = renderer
            .get_all_meshes()
            .iter()
            .map(|mesh| (mesh.name.clone(), mesh.vertex_count()))
            .collect();
        cloned.sort();

        assert_eq!(borrowed, cloned);
        assert_eq!(renderer.with_meshes(HashMap::len), renderer.mesh_count());
        assert_eq!(
            renderer.with_meshes(|meshes| meshes.values().map(Mesh::vertex_count).sum::<usize>()),
            8
        );
    }

    #[test]
    fn test_borrowed_light_iteration_matches_cloning_getter() {
        let renderer = Renderer::new(RenderConfig::default());
        renderer.add_light(Light::new("sun", LightType::Directional).with_intensity(2.0));
        renderer.add_light(
            Light::new("lamp", LightType::Point).with_position(Vec3::new(1.0, 2.0, 3.0)),
        );

        let mut borrowed = Vec::new();
        renderer.for_each_light(|light| borrowed.push((light.name.clone(), light.intensity)));
        borrowed.sort_by(|a, b| a.0.cmp(&b.0));

        let mut cloned: Vec<_> = renderer
            .get_all_lights()
            .iter()
            .map(|light| (light.name.clone(), light.intensity))
            .collect();
        cloned.sort_by(|a, b| a.0.cmp(&b.0));

        assert_eq!(borrowed, cloned);
        assert_eq!(renderer.with_lights(<[Light]>::len), renderer.light_count());
        assert_eq!(
            renderer.with_lights(|lights| lights.iter().filter(|l| l.enabled).count()),
            2
        );
    }

    #[test]
    fn test_with_materials_borrows_without_cloning() {
        let renderer = Renderer::new(RenderConfig::default());
        let id = renderer.register_material(Material::new("test"));

        assert!(renderer.with_materials(|materials| materials.contains_key(&id)));
        assert_eq!(renderer.with_materials(HashMap::len), renderer.material_count());
    }

    #[test]
    fn test_deferred_frame_rebuilds_when_the_resolution_changes() {
        let mut renderer = Renderer::new(RenderConfig {
            width: 640,
            height: 480,
            shadow_map_size: 512,
            ..RenderConfig::default()
        });
        let first = renderer.deferred_frame();
        assert_eq!(
            (first.width, first.height, first.shadow.read().size),
            (640, 480, 512)
        );

        // The same configuration must reuse the shared frame: rebuilding every
        // query would throw away the shadow maps the passes just filled.
        let again = renderer.deferred_frame();
        assert!(
            Arc::ptr_eq(&first, &again),
            "an unchanged config must return the cached frame"
        );

        // Every size key is load-bearing: a cached frame left at the old size
        // renders into targets that no longer match the window.
        for (width, height, shadow_map_size) in [(800, 480, 512), (800, 600, 512), (800, 600, 2048)] {
            renderer.set_config(RenderConfig {
                width,
                height,
                shadow_map_size,
                ..RenderConfig::default()
            });
            let frame = renderer.deferred_frame();
            assert_eq!(
                (frame.width, frame.height, frame.shadow.read().size),
                (width, height, shadow_map_size),
                "config {width}x{height} @ {shadow_map_size} returned a stale frame"
            );
            assert!(!Arc::ptr_eq(&first, &frame), "the frame must be rebuilt");
        }

        // A zero-sized window (minimised) must not produce zero-sized targets.
        renderer.set_config(RenderConfig {
            width: 0,
            height: 0,
            shadow_map_size: 0,
            ..RenderConfig::default()
        });
        let degenerate = renderer.deferred_frame();
        assert_eq!(
            (degenerate.width, degenerate.height, degenerate.shadow.read().size),
            (1, 1, 1)
        );
    }

    /// `for_each_object` is the draw enumeration, so its two modes are
    /// contracts: with no objects it falls back to one identity draw per
    /// registered mesh and no material; with objects it resolves ids and skips
    /// dangling ones instead of panicking or dropping the frame.
    #[test]
    fn for_each_object_resolves_registered_ids_and_skips_dangling_ones() {
        let renderer = Renderer::new(RenderConfig::default());
        let mesh_a = renderer.register_mesh(sample_mesh("alpha", 3));
        let mesh_b = renderer.register_mesh(sample_mesh("beta", 5));
        let material = renderer.register_material(Material::new("mat"));

        // No RenderObject: every mesh once, identity, no material.
        let mut fallback = Vec::new();
        renderer.for_each_object(|mesh, mat, transform| {
            fallback.push((mesh.name.clone(), mat.map(|m| m.name.clone()), transform));
        });
        fallback.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            fallback,
            vec![
                ("alpha".to_string(), None, Mat4::identity()),
                ("beta".to_string(), None, Mat4::identity()),
            ]
        );

        // Objects: a registered mesh + material resolves; a dangling mesh id
        // is skipped; a dangling material id degrades to `None`.
        let transform = Mat4::identity();
        renderer.add_object(RenderObject::new(mesh_a, transform).with_material(material));
        renderer.add_object(RenderObject::new(999, transform));
        renderer.add_object(RenderObject::new(mesh_b, transform).with_material(999));

        let mut seen = Vec::new();
        renderer.for_each_object(|mesh, mat, transform| {
            seen.push((mesh.name.clone(), mat.map(|m| m.name.clone()), transform));
        });
        assert_eq!(
            seen,
            vec![
                ("alpha".to_string(), Some("mat".to_string()), transform),
                ("beta".to_string(), None, transform),
            ],
            "the dangling mesh id must be skipped, not drawn or panic"
        );
    }

    /// The object list is rebuilt every frame, but its allocation must not be:
    /// after the first frame the same buffer is cleared and refilled, so the
    /// pointer and capacity stay put.
    #[test]
    fn object_batch_reuses_its_allocation_across_frames() {
        let vertices = [Vertex::new(Vec3::new(1.0, 2.0, 3.0))];
        let indices = [0u32];
        let material = GpuMaterial::flat(0.5, 0.25);
        let mut batch = ObjectBatch::with_capacity(4);
        let capacity = batch.capacity();
        let mut first_pointer = 0usize;

        for frame in 0..64 {
            let pointer = {
                let mut objects = batch.begin();
                assert!(objects.is_empty(), "a new frame starts cleared");
                for i in 0..2 {
                    objects.push(GpuObject {
                        vertices: &vertices,
                        indices: &indices,
                        model: Mat4::IDENTITY,
                        material,
                        bones: None,
                        bone_count: i,
                    });
                }
                assert_eq!(objects.len(), 2);
                let slice = objects.as_slice();
                assert_eq!(slice.len(), 2);
                assert_eq!(slice[0].bone_count, 0);
                assert_eq!(slice[1].bone_count, 1);
                assert_eq!(slice[1].vertices.as_ptr(), vertices.as_ptr());
                slice.as_ptr() as usize
            };
            assert_eq!(batch.capacity(), capacity, "frame {frame} grew the allocation");
            if frame == 0 {
                first_pointer = pointer;
            } else {
                assert_eq!(pointer, first_pointer, "frame {frame} moved the allocation");
            }
        }
    }

    /// A tracked object's history entry carries the model it had on the
    /// previous frame; a plain push never carries one, and both views of the
    /// frame stay in step.
    #[test]
    fn tracked_objects_carry_their_previous_model_and_plain_ones_do_not() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let object = |model| GpuObject {
            vertices: &vertices,
            indices: &indices,
            model,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        };
        let first = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let second = Mat4::translation(Vec3::new(2.0, 0.0, 0.0));
        let mut batch = ObjectBatch::new();

        {
            let mut frame = batch.begin();
            frame.push(object(Mat4::IDENTITY));
            frame.push_tracked(7, object(first));
            let history = frame.as_history();
            assert_eq!(history.len(), 2);
            assert_eq!(history[0].previous_model, None, "static objects stay plain");
            assert_eq!(history[1].previous_model, None, "first frame of an id");
            assert_eq!(frame.as_slice().len(), 2, "both views stay in step");
        }
        {
            let mut frame = batch.begin();
            frame.push(object(Mat4::IDENTITY));
            frame.push_tracked(7, object(second));
            let history = frame.as_history();
            assert_eq!(history[0].previous_model, None, "static objects stay plain");
            assert_eq!(history[1].previous_model, Some(first));
            assert_eq!(frame.as_slice()[1].model, second);
        }
        // The frame in progress is promoted to "previous" at the next begin.
        {
            batch.begin();
        }
        assert_eq!(batch.history().len(), 1, "only the tracked id is remembered");
        assert_eq!(batch.history().get(7), Some(second));
    }

    /// An id reused for another object starts without history, whether it was
    /// forgotten explicitly or simply absent for a frame; a later frame tracks
    /// it normally again.
    #[test]
    fn a_recycled_id_never_inherits_a_stale_previous_transform() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let object = |model| GpuObject {
            vertices: &vertices,
            indices: &indices,
            model,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        };
        let first = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let second = Mat4::translation(Vec3::new(2.0, 0.0, 0.0));
        let third = Mat4::translation(Vec3::new(3.0, 0.0, 0.0));
        let mut batch = ObjectBatch::new();

        {
            let mut frame = batch.begin();
            frame.push_tracked(7, object(first));
        }
        // Explicit reuse: the old object is retired in the same frame.
        {
            let mut frame = batch.begin();
            assert_eq!(frame.forget(7), Some(first));
            frame.push_tracked(7, object(second));
            assert_eq!(frame.as_history()[0].previous_model, None);
        }
        {
            let mut frame = batch.begin();
            frame.push_tracked(7, object(third));
            assert_eq!(frame.as_history()[0].previous_model, Some(second));
        }
        // Silent removal: the id is absent for one frame, pruned at the next
        // begin, so its next appearance is a first frame.
        {
            batch.begin();
        }
        {
            let mut frame = batch.begin();
            frame.push_tracked(7, object(first));
            assert_eq!(frame.as_history()[0].previous_model, None);
        }
    }

    /// One documented policy for hostile transforms: a non-finite model is
    /// never stored (nor reprojected), and it drops the id's history so the
    /// next finite frame starts fresh.
    #[test]
    fn non_finite_transforms_are_never_stored_as_history() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let object = |model| GpuObject {
            vertices: &vertices,
            indices: &indices,
            model,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        };
        let good = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let later = Mat4::translation(Vec3::new(4.0, 0.0, 0.0));
        let poisoned = Mat4 { m: [f32::NAN; 16] };
        let mut batch = ObjectBatch::new();

        {
            let mut frame = batch.begin();
            frame.push_tracked(1, object(good));
        }
        {
            let mut frame = batch.begin();
            frame.push_tracked(1, object(poisoned));
            assert_eq!(frame.as_history()[0].previous_model, None);
        }
        {
            let mut frame = batch.begin();
            frame.push_tracked(1, object(later));
            assert_eq!(
                frame.as_history()[0].previous_model, None,
                "a poisoned frame must not become the previous transform"
            );
        }

        let mut frame = batch.begin();
        frame.push_tracked(1, object(good));
        assert_eq!(frame.as_history()[0].previous_model, Some(later));
    }

    /// A poisoned push clears the id for the rest of the frame: a later finite
    /// push in the same frame is treated as the id's first frame (`None`)
    /// instead of returning the stale previous transform, and it is the one
    /// the next frame inherits.
    #[test]
    fn poisoned_then_finite_in_one_frame_starts_fresh() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let object = |model| GpuObject {
            vertices: &vertices,
            indices: &indices,
            model,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        };
        let good = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let poisoned = Mat4 { m: [f32::NAN; 16] };
        let later = Mat4::translation(Vec3::new(4.0, 0.0, 0.0));
        let last = Mat4::translation(Vec3::new(5.0, 0.0, 0.0));
        let mut batch = ObjectBatch::new();

        {
            let mut frame = batch.begin();
            frame.push_tracked(1, object(good));
        }
        {
            let mut frame = batch.begin();
            frame.push_tracked(1, object(poisoned));
            frame.push_tracked(1, object(later));
            frame.push_tracked(1, object(last));
            let history = frame.as_history();
            assert_eq!(history[0].previous_model, None);
            assert_eq!(
                history[1].previous_model, None,
                "a finite transform after a poisoned one must not reuse the stale previous transform"
            );
            assert_eq!(
                history[2].previous_model, None,
                "one answer per id per frame: the poison keeps answering None"
            );
        }
        {
            let mut frame = batch.begin();
            frame.push_tracked(1, object(good));
            assert_eq!(
                frame.as_history()[0].previous_model,
                Some(later),
                "the first finite transform after the poison is the one the next frame inherits"
            );
        }
    }

    /// Several pushes of one id in a frame all read the same previous
    /// transform - the one from before the frame - instead of chaining into
    /// each other.
    #[test]
    fn one_id_keeps_one_previous_transform_per_frame() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let object = |model| GpuObject {
            vertices: &vertices,
            indices: &indices,
            model,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        };
        let first = Mat4::translation(Vec3::new(1.0, 0.0, 0.0));
        let second = Mat4::translation(Vec3::new(2.0, 0.0, 0.0));
        let third = Mat4::translation(Vec3::new(3.0, 0.0, 0.0));
        let mut batch = ObjectBatch::new();

        {
            let mut frame = batch.begin();
            frame.push_tracked(9, object(first));
        }

        let mut frame = batch.begin();
        frame.push_tracked(9, object(second));
        frame.push_tracked(9, object(third));
        let history = frame.as_history();
        assert_eq!(history[0].previous_model, Some(first));
        assert_eq!(history[1].previous_model, Some(first));
    }

    /// An unchanged transform reports no previous model, so an idle tracked
    /// actor keeps exact-cycle TAA accumulation; the comparison is bitwise
    /// with NaN never equal, and duplicate pushes keep the first answer.
    #[test]
    fn an_unchanged_transform_reports_no_previous_model() {
        let mut history = ObjectHistory::new();
        let pose = Mat4::translation(Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(history.track(7, pose), None, "first frame");
        history.end_frame();
        assert_eq!(history.track(7, pose), None, "an idle object has no motion");
        history.end_frame();

        let moved = Mat4::translation(Vec3::new(1.0, 2.0, 4.0));
        assert_eq!(history.track(7, moved), Some(pose), "a moved object reprojects");
        history.end_frame();

        // Duplicate pushes keep the first answer, even when the later push
        // carries a different transform.
        assert_eq!(history.track(7, pose), Some(moved));
        assert_eq!(history.track(7, pose), Some(moved));
        history.end_frame();

        // Bitwise: signed zero is motion although it compares numerically equal.
        let zero = Mat4 { m: [0.0; 16] };
        let negative_zero = Mat4 { m: [-0.0; 16] };
        assert_eq!(history.track(8, zero), None);
        history.end_frame();
        assert_eq!(history.track(8, negative_zero), Some(zero));

        // A poisoned transform is never stored and never equal to anything.
        assert_eq!(history.track(9, Mat4 { m: [f32::NAN; 16] }), None);
        assert_eq!(history.track(9, Mat4 { m: [f32::NAN; 16] }), None);
    }

    /// The submitted history reprojects the object to its real previous
    /// position, which the documented TAA acceptance rule keeps; the same
    /// moving object without history gets the camera-only vector, which the
    /// strict previous-surface test rejects instead of ghosting.
    #[test]
    fn moving_history_is_accepted_by_the_taa_rule_and_camera_only_is_rejected() {
        use crate::gpu_deferred::motion_vector_between;

        let eye = Vec3::new(0.0, 0.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let view_projection = projection * view;
        let resolution = Vec2::new(64.0, 64.0);
        let inv_resolution = Vec2::new(1.0 / resolution.x, 1.0 / resolution.y);
        let previous_model = Mat4::translation(Vec3::new(-0.4, 0.0, 0.0));
        let current_model = Mat4::translation(Vec3::new(0.4, 0.0, 0.0));
        let local = Vec3::ZERO;
        let previous_world = previous_model.transform_point(local);
        let current_world = current_model.transform_point(local);
        let project = |world: Vec3| {
            let clip = view_projection * Vec4::new(world.x, world.y, world.z, 1.0);
            Vec2::new(clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5)
        };

        // The vector a tracked object stores: previous-minus-current UV in
        // pixels, plus the previous clip w in z.
        let (vector, previous_w) = motion_vector_between(
            &view_projection,
            &view_projection,
            previous_world,
            current_world,
            resolution,
        )
        .expect("both positions are in front of the camera");
        let current_uv = project(current_world);
        let prev_uv = current_uv + Vec2::new(vector.x * inv_resolution.x, vector.y * inv_resolution.y);
        let velocity_error_px = Vec2::new(
            (prev_uv.x - current_uv.x) / inv_resolution.x,
            (prev_uv.y - current_uv.y) / inv_resolution.y,
        )
        .length();
        assert!(
            velocity_error_px > 1.0,
            "object motion must disagree with the camera reprojection: {velocity_error_px} px"
        );

        // Object-motion branch: the previous pixel holds the surface the
        // fragment came from, so its clip w is exactly the depth the vector
        // carried.
        let previous_clip = view_projection * Vec4::new(previous_world.x, previous_world.y, previous_world.z, 1.0);
        let tolerance = (0.02 * previous_clip.w.abs()).max(0.05);
        assert!(previous_clip.w > 0.0);
        assert!(
            (previous_w - previous_clip.w).abs() <= tolerance,
            "stored depth {previous_w} vs previous surface {}",
            previous_clip.w
        );

        // Camera-only branch for the same moving object: the zero vector
        // lands on the strict test, and the surface at that pixel - even the
        // object's own old position, the best case - is too far away.
        let (camera_only, _) = motion_vector_between(
            &view_projection,
            &view_projection,
            current_world,
            current_world,
            resolution,
        )
        .expect("in front of the camera");
        assert_eq!(camera_only, Vec2::ZERO);
        let clip = view_projection * Vec4::new(current_world.x, current_world.y, current_world.z, 1.0);
        let strict_tolerance = (0.02 * clip.w).max(0.05);
        assert!(
            (previous_world - current_world).length() > strict_tolerance,
            "the strict world-position test must reject the stale surface"
        );
    }

    #[test]
    fn test_render_resets_stats_around_passes() {
        let renderer = Renderer::new(RenderConfig::default());
        {
            let mut stats = renderer.stats.write();
            stats.draw_calls = 9;
            stats.triangles = 8;
            stats.vertices = 7;
        }

        renderer.render();

        let stats = renderer.get_stats();
        assert_eq!((stats.draw_calls, stats.triangles, stats.vertices), (0, 0, 0));
    }

    struct StatsProbePass {
        ran: Arc<AtomicBool>,
    }

    impl RenderPass for StatsProbePass {
        fn pass_type(&self) -> RenderPassType {
            RenderPassType::Debug
        }

        fn execute(&self, renderer: &Renderer) {
            self.ran.store(true, Ordering::SeqCst);

            // A writer on another thread must be able to take the stats lock
            // while this pass is executing. `try_write` makes the check
            // non-blocking so a regression fails instead of deadlocking.
            let acquired = std::thread::scope(|scope| {
                scope
                    .spawn(|| renderer.stats.try_write().is_some())
                    .join()
                    .expect("stats probe thread panicked")
            });
            assert!(acquired, "stats writer was blocked for the whole pass");
        }

        fn is_enabled(&self) -> bool {
            true
        }

        fn set_enabled(&mut self, _enabled: bool) {}
    }

    #[test]
    fn test_stats_writer_not_blocked_during_pass_execution() {
        let renderer = Renderer::new(RenderConfig::default());
        let ran = Arc::new(AtomicBool::new(false));
        renderer.add_render_pass(Box::new(StatsProbePass { ran: Arc::clone(&ran) }));

        renderer.render();

        assert!(ran.load(Ordering::SeqCst), "probe pass did not run");
    }

    // -- LOD selection -----------------------------------------------------

    /// A mesh whose bounding sphere is the unit sphere at the origin, so LOD
    /// metrics are exactly the distance from the camera (or its projection).
    fn unit_sphere_mesh(name: &str) -> Mesh {
        Mesh::new(name).with_vertices(vec![
            Vertex::new(Vec3::new(-1.0, 0.0, 0.0)),
            Vertex::new(Vec3::new(1.0, 0.0, 0.0)),
        ])
    }

    fn camera_at(position: Vec3, fov_y: f32, viewport_height: u32) -> Camera {
        let mut camera = Camera::new_perspective(position, fov_y, 0.1, 10_000.0);
        camera.set_viewport(crate::camera::Viewport::new(0, 0, 1280, viewport_height));
        camera.update();
        camera
    }

    fn three_level_distance_group() -> MeshLodGroup {
        MeshLodGroup::new(LodMetric::Distance)
            .with_level(unit_sphere_mesh("near"), 10.0)
            .with_level(unit_sphere_mesh("mid"), 30.0)
            .with_level(unit_sphere_mesh("far"), f32::INFINITY)
    }

    /// Builds a renderer with one object of `mesh_id` at `transform` and
    /// returns the names `for_each_object` yields.
    fn object_mesh_names(
        renderer: &Renderer,
        mesh_id: u32,
        transform: Mat4,
    ) -> Vec<String> {
        renderer.clear_objects();
        renderer.add_object(RenderObject::new(mesh_id, transform));
        let mut names = Vec::new();
        renderer.for_each_object(|mesh, _, _| names.push(mesh.name.clone()));
        names
    }

    /// Thresholds are half-open: a metric exactly on a bound belongs to the
    /// next level, so crossing one bound changes the level exactly once.
    #[test]
    fn lod_switches_at_the_documented_thresholds() {
        let renderer = Renderer::new(RenderConfig::default());
        let id = renderer.register_mesh_lod(three_level_distance_group()).unwrap();
        renderer.add_camera(camera_at(Vec3::ZERO, 60f32.to_radians(), 720));

        let selected = |distance: f32| {
            object_mesh_names(&renderer, id, Mat4::translation(Vec3::new(distance, 0.0, 0.0)))
        };
        assert_eq!(selected(0.0), vec!["near"]);
        assert_eq!(selected(9.999), vec!["near"]);
        assert_eq!(selected(10.0), vec!["mid"], "the bound belongs to the next level");
        assert_eq!(selected(10.001), vec!["mid"]);
        assert_eq!(selected(29.999), vec!["mid"]);
        assert_eq!(selected(30.0), vec!["far"]);
        assert_eq!(selected(1.0e9), vec!["far"]);

        // Without a camera the highest-detail level is kept.
        let bare = Renderer::new(RenderConfig::default());
        let id = bare.register_mesh_lod(three_level_distance_group()).unwrap();
        assert_eq!(object_mesh_names(&bare, id, Mat4::translation(Vec3::new(1.0e9, 0.0, 0.0))), vec!["near"]);
    }

    /// Screen-size LOD is resolution independent: the same projected radius
    /// selects the same level whatever the distance, the projection is exactly
    /// `radius * (height / 2) / tan(fov / 2) / distance`, and a larger radius
    /// (a closer object) never selects a cheaper level - level 0 is the
    /// highest detail.
    #[test]
    fn lod_screen_radius_uses_the_projection() {
        let renderer = Renderer::new(RenderConfig::default());
        // Authored highest detail first: the smallest bound belongs to the
        // highest-detail level and the largest is the sentinel above level 0.
        let group = MeshLodGroup::new(LodMetric::ScreenRadius)
            .with_level(unit_sphere_mesh("full"), 4.0)
            .with_level(unit_sphere_mesh("medium"), 8.0)
            .with_level(unit_sphere_mesh("cheap"), f32::INFINITY);
        let id = renderer.register_mesh_lod(group).unwrap();
        // fov 90 degrees, 100 px tall: focal = 100 / (2 * tan(45)) = 50, so a
        // unit sphere at distance d covers 50 / d pixels.
        renderer.add_camera(camera_at(Vec3::ZERO, std::f32::consts::FRAC_PI_2, 100));

        let selected = |distance: f32| {
            object_mesh_names(&renderer, id, Mat4::translation(Vec3::new(distance, 0.0, 0.0)))
        };
        assert_eq!(selected(25.0), vec!["cheap"], "2 px");
        assert_eq!(selected(10.0), vec!["medium"], "5 px");
        assert_eq!(selected(5.0), vec!["full"], "10 px");

        // A radius exactly on a bound stays at the higher-detail level (the
        // bound is its lower edge); just past it drops one level.
        assert_eq!(selected(50.0 / 8.0), vec!["full"], "exactly 8 px");
        assert_eq!(selected(50.0 / 8.0 + 0.01), vec!["medium"], "just under 8 px");
        assert_eq!(selected(50.0 / 4.0), vec!["medium"], "exactly 4 px");
        assert_eq!(selected(50.0 / 4.0 + 0.01), vec!["cheap"], "just under 4 px");

        // An object at the camera projects an infinite radius and keeps full
        // detail; a NaN transform (non-finite scale) does too.
        assert_eq!(selected(0.0), vec!["full"], "infinite radius");
        assert_eq!(
            object_mesh_names(&renderer, id, Mat4 { m: [f32::NAN; 16] }),
            vec!["full"],
            "a NaN metric keeps full detail"
        );

        // Monotonicity: receding can only make the level cheaper, never
        // oscillate, so the index never decreases as the radius shrinks.
        renderer.clear_objects();
        renderer.add_object(RenderObject::new(id, Mat4::identity()));
        let camera = renderer.get_camera(0).unwrap();
        let mut previous = 0u32;
        for i in 0..=200 {
            let distance = 1.0 + i as f32 * 0.5;
            renderer.objects.write()[0].transform =
                Mat4::translation(Vec3::new(distance, 0.0, 0.0));
            let lod = renderer.object_batches(Some(&camera))[0].key.lod;
            assert!(
                lod >= previous,
                "level fell from {previous} to {lod} at {distance} m"
            );
            previous = lod;
        }
        assert_eq!(previous, 2, "a far object ends at the cheapest level");

        // Orthographic: the pixel radius is the world radius over the box
        // height, independent of distance.
        let mut ortho = Camera::new_orthographic(Vec3::ZERO, -8.0, 8.0, -5.0, 5.0, 0.1, 100.0);
        ortho.set_viewport(crate::camera::Viewport::new(0, 0, 100, 100));
        ortho.update();
        let renderer = Renderer::new(RenderConfig::default());
        let id = renderer.register_mesh_lod(
            MeshLodGroup::new(LodMetric::ScreenRadius)
                .with_level(unit_sphere_mesh("full"), 8.0)
                .with_level(unit_sphere_mesh("cheap"), f32::INFINITY),
        ).unwrap();
        renderer.add_camera(ortho);
        // 1 world unit over a 10-unit box on 100 px is 10 px.
        assert_eq!(object_mesh_names(&renderer, id, Mat4::identity()), vec!["full"]);
        assert_eq!(
            object_mesh_names(&renderer, id, Mat4::translation(Vec3::new(100.0, 0.0, 0.0))),
            vec!["full"],
            "orthographic size does not depend on distance"
        );
    }

    /// A sweep across a threshold up and back changes the level exactly once
    /// each way, by exactly one level, and never oscillates: selection is a
    /// pure function of the metric, with no per-frame state to flicker.
    #[test]
    fn lod_selection_has_no_flicker_across_a_threshold() {
        let renderer = Renderer::new(RenderConfig::default());
        let id = renderer.register_mesh_lod(three_level_distance_group()).unwrap();
        renderer.add_camera(camera_at(Vec3::ZERO, 60f32.to_radians(), 720));
        renderer.add_object(RenderObject::new(id, Mat4::identity()));

        let level_at = |distance: f32| {
            renderer.objects.write()[0].transform =
                Mat4::translation(Vec3::new(distance, 0.0, 0.0));
            renderer.object_batches(Some(&renderer.get_camera(0).unwrap()))[0].key.lod
        };

        // 0..=50 crosses both bounds (10 and 30). Sweeping back must be the
        // exact mirror: selection keeps no state between calls.
        let upward: Vec<u32> = (0..=1000).map(|i| level_at(i as f32 * 0.05)).collect();
        let downward: Vec<u32> = (0..=1000).rev().map(|i| level_at(i as f32 * 0.05)).collect();
        assert_eq!(downward, upward.iter().rev().copied().collect::<Vec<_>>());
        let upward_again: Vec<u32> = (0..=1000).map(|i| level_at(i as f32 * 0.05)).collect();
        assert_eq!(upward_again, upward, "the same sweep must repeat exactly");

        let mut changes = Vec::new();
        for pair in upward.windows(2) {
            assert!(pair[1] >= pair[0], "the level must never go back: {pair:?}");
            if pair[1] != pair[0] {
                assert_eq!(pair[1], pair[0] + 1, "a threshold changes exactly one level");
                changes.push(pair[0]);
            }
        }
        assert_eq!(changes, vec![0, 1], "one switch per threshold, in order");

        // Re-evaluating the same distance never changes the answer.
        for distance in [9.99, 10.0, 10.01, 29.99, 30.0, 30.01] {
            renderer.objects.write()[0].transform =
                Mat4::translation(Vec3::new(distance, 0.0, 0.0));
            let camera = renderer.get_camera(0).unwrap();
            let first = renderer.object_batches(Some(&camera))[0].key.lod;
            for _ in 0..8 {
                assert_eq!(renderer.object_batches(Some(&camera))[0].key.lod, first);
            }
        }
    }

    /// Bounds are sanitised and stably sorted; an empty chain is rejected and
    /// a zero-width level is never selected.
    #[test]
    fn lod_hostile_bounds_are_sanitised_and_sorted() {
        let renderer = Renderer::new(RenderConfig::default());
        let group = MeshLodGroup::new(LodMetric::Distance)
            .with_level(unit_sphere_mesh("nan"), f32::NAN)
            .with_level(unit_sphere_mesh("negative"), -5.0)
            .with_level(unit_sphere_mesh("twenty"), 20.0)
            .with_level(unit_sphere_mesh("ten"), 10.0);
        let id = renderer.register_mesh_lod(group).unwrap();
        let stored = renderer.get_mesh_lod(id).unwrap();
        assert_eq!(
            stored.levels.iter().map(|level| level.max).collect::<Vec<_>>(),
            vec![0.0, 10.0, 20.0, f32::INFINITY]
        );
        assert_eq!(
            stored.levels.iter().map(|level| level.mesh.name.as_str()).collect::<Vec<_>>(),
            vec!["negative", "ten", "twenty", "nan"]
        );
        assert_eq!(renderer.lod_group_count(), 1);
        assert_eq!(renderer.mesh_count(), 1, "a LOD group counts as one mesh");
        assert_eq!(renderer.get_mesh(id).unwrap().name, "negative");

        // Empty chain: nothing is registered.
        assert_eq!(
            renderer.register_mesh_lod(MeshLodGroup::new(LodMetric::Distance)),
            None
        );

        // Duplicate bounds: the earlier level spans an empty range and is
        // never selected.
        let renderer = Renderer::new(RenderConfig::default());
        let id = renderer.register_mesh_lod(
            MeshLodGroup::new(LodMetric::Distance)
                .with_level(unit_sphere_mesh("first"), 10.0)
                .with_level(unit_sphere_mesh("duplicate"), 10.0)
                .with_level(unit_sphere_mesh("last"), f32::INFINITY),
        ).unwrap();
        renderer.add_camera(camera_at(Vec3::ZERO, 60f32.to_radians(), 720));
        let mut seen = Vec::new();
        for i in 0..=400 {
            let distance = i as f32 * 0.1;
            seen.extend(object_mesh_names(
                &renderer,
                id,
                Mat4::translation(Vec3::new(distance, 0.0, 0.0)),
            ));
        }
        assert!(seen.iter().any(|name| name == "first"));
        assert!(seen.iter().any(|name| name == "last"));
        assert!(!seen.iter().any(|name| name == "duplicate"));

        // Unregistering removes the chain.
        renderer.unregister_mesh(id);
        assert_eq!(renderer.lod_group_count(), 0);
        assert_eq!(renderer.mesh_count(), 0);
    }

    // -- Instanced batches -------------------------------------------------

    /// The DoD at the renderer level: 1,000 objects of one mesh and material
    /// become one batch carrying every transform, in insertion order.
    #[test]
    fn a_thousand_instances_of_one_mesh_submit_as_one_batch() {
        let renderer = Renderer::new(RenderConfig::default());
        let mesh = renderer.register_mesh(sample_mesh("crowd", 3));
        let material = renderer.register_material(Material::new("mat"));
        let transforms: Vec<Mat4> = (0..1000)
            .map(|i| Mat4::translation(Vec3::new(i as f32, (i % 7) as f32, 0.0)))
            .collect();
        for &transform in &transforms {
            renderer.add_object(RenderObject::new(mesh, transform).with_material(material));
        }

        let batches = renderer.object_batches(None);
        assert_eq!(batches.len(), 1, "one batch per mesh/material");
        assert_eq!(
            batches[0].key,
            ObjectBatchKey {
                mesh_id: mesh,
                lod: 0,
                material_id: Some(material)
            }
        );
        assert_eq!(batches[0].instances.len(), 1000);
        for (instance, transform) in batches[0].instances.iter().zip(&transforms) {
            assert_eq!(instance.transform, *transform);
            assert_eq!(instance.material_id, Some(material));
        }

        let mut submissions = 0;
        renderer.for_each_object_batch(None, |mesh, material, batch| {
            submissions += 1;
            assert_eq!(mesh.name, "crowd");
            assert_eq!(material.map(|material| material.name.as_str()), Some("mat"));
            assert_eq!(batch.instances.len(), 1000);
        });
        assert_eq!(submissions, 1, "one submission for the whole batch");
    }

    /// Batch order is the stable key order, independent of insertion order,
    /// while instances keep their insertion order inside a batch.
    #[test]
    fn batches_sort_by_key_and_keep_instance_order() {
        let renderer = Renderer::new(RenderConfig::default());
        let mesh_a = renderer.register_mesh(sample_mesh("a", 2));
        let mesh_b = renderer.register_mesh(sample_mesh("b", 2));
        let material_x = renderer.register_material(Material::new("x"));
        let material_y = renderer.register_material(Material::new("y"));

        // Interleave every (mesh, material) pair, two instances each.
        let mut expected: HashMap<ObjectBatchKey, Vec<Mat4>> = HashMap::new();
        for i in 0..2 {
            for (mesh, material) in [
                (mesh_b, material_y),
                (mesh_a, material_x),
                (mesh_b, material_x),
                (mesh_a, material_y),
            ] {
                let transform = Mat4::translation(Vec3::new(i as f32, mesh as f32, material as f32));
                renderer.add_object(RenderObject::new(mesh, transform).with_material(material));
                expected
                    .entry(ObjectBatchKey { mesh_id: mesh, lod: 0, material_id: Some(material) })
                    .or_default()
                    .push(transform);
            }
        }

        let batches = renderer.object_batches(None);
        let keys: Vec<ObjectBatchKey> = batches.iter().map(|batch| batch.key).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "batches are emitted in key order");
        assert_eq!(keys.len(), 4);
        for batch in &batches {
            let transforms: Vec<Mat4> =
                batch.instances.iter().map(|instance| instance.transform).collect();
            assert_eq!(transforms, expected[&batch.key], "{:?}", batch.key);
        }
    }

    /// The empty-object fallback emits exactly the same draw set as
    /// `for_each_object`: every registered mesh once, identity, no material,
    /// and a LOD chain at its highest-detail level only.
    #[test]
    fn object_batches_fallback_matches_for_each_object() {
        let renderer = Renderer::new(RenderConfig::default());
        renderer.register_mesh(sample_mesh("plain", 3));
        renderer.register_mesh_lod(three_level_distance_group());

        let mut draws = Vec::new();
        renderer.for_each_object(|mesh, material, transform| {
            draws.push((mesh.name.clone(), material.map(|m| m.name.clone()), transform));
        });
        draws.sort_by(|a, b| a.0.cmp(&b.0));

        let batches = renderer.object_batches(None);
        assert_eq!(batches.len(), renderer.mesh_count());
        assert_eq!(batches.len(), 2);

        let mut batched = Vec::new();
        renderer.for_each_object_batch(None, |mesh, material, batch| {
            for instance in &batch.instances {
                batched.push((mesh.name.clone(), material.map(|m| m.name.clone()), instance.transform));
            }
        });
        batched.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(draws, batched);

        // An empty scene submits nothing.
        let empty = Renderer::new(RenderConfig::default());
        assert!(empty.object_batches(None).is_empty());
        let mut submitted = 0;
        empty.for_each_object_batch(None, |_, _, _| submitted += 1);
        assert_eq!(submitted, 0);
    }

    /// `None` is camera 0 for both batch APIs, exactly like `for_each_object`:
    /// the LOD resolved without an explicit camera is the one camera 0 picks,
    /// not the highest-detail level.
    #[test]
    fn object_batches_none_resolves_against_camera_zero() {
        let renderer = Renderer::new(RenderConfig::default());
        let id = renderer.register_mesh_lod(three_level_distance_group()).unwrap();
        renderer.add_camera(camera_at(Vec3::ZERO, 60f32.to_radians(), 720));
        renderer.add_object(RenderObject::new(
            id,
            Mat4::translation(Vec3::new(50.0, 0.0, 0.0)),
        ));

        let camera = renderer.get_camera(0).unwrap();
        let explicit = renderer.object_batches(Some(&camera));
        assert_eq!(explicit[0].key.lod, 2, "50 m is past both bounds");
        assert_eq!(
            renderer.object_batches(None),
            explicit,
            "None must resolve exactly like camera 0"
        );

        let mut none_lods = Vec::new();
        renderer.for_each_object_batch(None, |_, _, batch| none_lods.push(batch.key.lod));
        assert_eq!(none_lods, vec![2], "the iterator agrees with the list");

        // Without a camera there is nothing to resolve against: highest detail.
        let bare = Renderer::new(RenderConfig::default());
        let id = bare.register_mesh_lod(three_level_distance_group()).unwrap();
        bare.add_object(RenderObject::new(
            id,
            Mat4::translation(Vec3::new(50.0, 0.0, 0.0)),
        ));
        assert_eq!(bare.object_batches(None)[0].key.lod, 0);
    }

    /// One policy for hostile objects: non-finite transforms and dangling
    /// mesh ids are skipped, dangling materials degrade to `None`, and
    /// duplicate ids are distinct instances rather than deduplicated.
    #[test]
    fn hostile_objects_follow_the_batch_policy() {
        let renderer = Renderer::new(RenderConfig::default());
        let mesh = renderer.register_mesh(sample_mesh("mesh", 3));
        let material = renderer.register_material(Material::new("material"));
        let good = Mat4::translation(Vec3::new(1.0, 2.0, 3.0));

        renderer.add_object(RenderObject::new(mesh, good).with_material(material));
        renderer.add_object(RenderObject::new(mesh, Mat4 { m: [f32::NAN; 16] }));
        renderer.add_object(RenderObject::new(mesh, Mat4::translation(Vec3::new(f32::INFINITY, 0.0, 0.0))));
        renderer.add_object(RenderObject::new(999, good));
        renderer.add_object(RenderObject::new(mesh, good).with_material(999));
        renderer.add_object(RenderObject::new(mesh, good).with_material(material));

        let batches = renderer.object_batches(None);
        assert_eq!(batches.len(), 2, "{batches:?}");
        let without_material = &batches[0];
        let with_material = &batches[1];
        assert_eq!(without_material.key.material_id, None, "a dangling material degrades");
        assert_eq!(without_material.instances.len(), 1);
        assert_eq!(with_material.key.material_id, Some(material));
        assert_eq!(with_material.instances.len(), 2, "duplicates stay distinct instances");
        assert_eq!(with_material.instances[0].transform, good);
        assert_eq!(with_material.instances[1].transform, good);
    }

    /// A very large object list stays one batch per key; nothing is capped or
    /// dropped and the count is carried exactly.
    #[test]
    fn a_huge_object_list_stays_one_batch_per_key() {
        const COUNT: usize = 100_000;
        let renderer = Renderer::new(RenderConfig::default());
        let mesh = renderer.register_mesh(sample_mesh("huge", 1));
        for i in 0..COUNT {
            renderer.add_object(RenderObject::new(mesh, Mat4::translation(Vec3::new(i as f32, 0.0, 0.0))));
        }

        let batches = renderer.object_batches(None);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].instances.len(), COUNT);
        assert_eq!(batches[0].instances[COUNT - 1].transform, Mat4::translation(Vec3::new((COUNT - 1) as f32, 0.0, 0.0)));
    }

    /// Batching only reorders opaque draws, so the software G-buffer must be
    /// pixel-identical whether the objects were inserted in scene order or in
    /// batch-key order.
    #[test]
    fn batching_does_not_change_the_software_scene_pixels() {
        use crate::pass::GeometryPass;

        fn quad_mesh(half: f32) -> Mesh {
            let vertex = |x: f32, y: f32| {
                Vertex::new(Vec3::new(x, y, 0.0)).with_normal(Vec3::FORWARD)
            };
            Mesh::new("quad")
                .with_vertices(vec![
                    vertex(-half, -half),
                    vertex(half, -half),
                    vertex(half, half),
                    vertex(-half, half),
                ])
                .with_indices(vec![0, 1, 2, 0, 2, 3])
        }

        fn scene(insertion_order: &[usize]) -> Renderer {
            let renderer = Renderer::new(RenderConfig {
                width: 64,
                height: 64,
                shadow_map_size: 256,
                ..RenderConfig::default()
            });
            let mut camera =
                Camera::new_perspective(Vec3::new(0.0, 0.0, 5.0), 60f32.to_radians(), 0.1, 100.0);
            camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::UP);
            camera.projection_matrix = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
            renderer.add_camera(camera);

            let mesh = renderer.register_mesh(quad_mesh(1.0));
            let materials: Vec<u32> = [
                Vec4::new(1.0, 0.0, 0.0, 1.0),
                Vec4::new(0.0, 1.0, 0.0, 1.0),
                Vec4::new(0.0, 0.0, 1.0, 1.0),
            ]
            .into_iter()
            .map(|color| renderer.register_material(Material::new("m").with_base_color(color)))
            .collect();
            // Three overlapping quads at distinct depths.
            let objects: Vec<RenderObject> = (0..3)
                .map(|i| {
                    RenderObject::new(mesh, Mat4::translation(Vec3::new(i as f32 * 0.25, 0.0, -(i as f32) * 0.5)))
                        .with_material(materials[i])
                })
                .collect();
            for &index in insertion_order {
                renderer.add_object(objects[index]);
            }
            renderer
        }

        type Pixels = (Vec<Vec4>, Vec<Vec4>, Vec<Vec4>, Vec<f32>);
        fn render(renderer: &Renderer) -> Pixels {
            let frame = renderer.deferred_frame();
            GeometryPass::new().execute(renderer);
            let gbuffer = frame.gbuffer.read();
            (
                gbuffer.albedo.pixels.clone(),
                gbuffer.normal.pixels.clone(),
                gbuffer.position.pixels.clone(),
                gbuffer.depth.depth.clone(),
            )
        }

        let in_scene_order = render(&scene(&[0, 1, 2]));
        let in_batch_order = render(&scene(&[2, 0, 1]));
        assert_eq!(in_scene_order, in_batch_order, "reordering opaque draws changed a pixel");

        // The scene actually shades something (not an empty black vs black).
        assert!(in_scene_order.0.iter().filter(|pixel| pixel.x > 0.5).count() > 100);
    }

    // -- View culling ------------------------------------------------------

    /// A plain camera-facing quad of the given half extent.
    fn culling_quad(half: f32, name: &str) -> Mesh {
        let vertex = |x: f32, y: f32| Vertex::new(Vec3::new(x, y, 0.0)).with_normal(Vec3::FORWARD);
        Mesh::new(name)
            .with_vertices(vec![
                vertex(-half, -half),
                vertex(half, -half),
                vertex(half, half),
                vertex(-half, half),
            ])
            .with_indices(vec![0, 1, 2, 0, 2, 3])
    }

    /// The frustum test is exact on the easy cases and conservative on the
    /// near plane: a sphere whose centre is too close but whose radius reaches
    /// into the view is kept.
    #[test]
    fn frustum_keeps_intersecting_spheres_and_rejects_misses() {
        let frustum = Frustum::from_camera(&deferred_test_camera());
        // The camera sits at z = 5 looking towards the origin (-Z), with
        // near 0.1 and far 100.
        assert!(frustum.intersects_sphere(Vec3::ZERO, 0.1), "in front");
        assert!(
            frustum.intersects_sphere(Vec3::new(0.0, 0.0, 5.0), 1.0),
            "a sphere around the eye reaches into the view"
        );
        assert!(
            !frustum.intersects_sphere(Vec3::new(0.0, 0.0, 10.0), 0.1),
            "behind the camera"
        );
        assert!(
            !frustum.intersects_sphere(Vec3::new(0.0, 0.0, -200.0), 0.1),
            "past the far plane"
        );
        assert!(
            !frustum.intersects_sphere(Vec3::new(1000.0, 0.0, 0.0), 0.1),
            "outside a side plane"
        );
        assert!(
            frustum.intersects_sphere(Vec3::new(0.0, 0.0, 4.95), 0.2),
            "the centre is closer than the near plane but the radius reaches in"
        );
        assert!(frustum.contains_point(Vec3::ZERO));
        assert!(!frustum.contains_point(Vec3::new(0.0, 0.0, 10.0)));
    }

    /// A degenerate or hostile view-projection keeps everything: an unusable
    /// camera must never empty the scene.
    #[test]
    fn frustum_from_an_untrusted_matrix_rejects_nothing() {
        for matrix in [
            Mat4 { m: [f32::NAN; 16] },
            Mat4 { m: [f32::INFINITY; 16] },
            Mat4 { m: [0.0; 16] },
        ] {
            let frustum = Frustum::from_view_projection(&matrix);
            for center in [
                Vec3::new(1.0e30, -1.0e30, 1.0e30),
                Vec3::new(0.0, 0.0, 10.0),
                Vec3::new(f32::NAN, 0.0, 0.0),
            ] {
                assert!(
                    frustum.intersects_sphere(center, 0.0),
                    "{matrix:?} culled {center:?}"
                );
            }
        }
        // A usable matrix does reject.
        let identity = Frustum::from_view_projection(&Mat4::identity());
        assert!(identity.contains_point(Vec3::new(0.5, 0.5, 0.5)));
        assert!(!identity.contains_point(Vec3::new(2.0, 0.0, 0.0)));
    }

    /// Objects in front of the camera are submitted, objects behind it or
    /// outside its side planes are not; the counters report exactly that, and
    /// switching culling off submits everything again, in insertion order.
    #[test]
    fn culling_submits_visible_objects_and_rejects_the_rest() {
        let renderer = Renderer::new(RenderConfig::default());
        renderer.add_camera(deferred_test_camera());
        let front = renderer.register_mesh(unit_sphere_mesh("front"));
        let behind = renderer.register_mesh(unit_sphere_mesh("behind"));
        let side = renderer.register_mesh(unit_sphere_mesh("side"));
        renderer.add_object(RenderObject::new(front, Mat4::identity()));
        renderer.add_object(RenderObject::new(
            behind,
            Mat4::translation(Vec3::new(0.0, 0.0, 20.0)),
        ));
        renderer.add_object(RenderObject::new(
            side,
            Mat4::translation(Vec3::new(1000.0, 0.0, 0.0)),
        ));

        let collect = || {
            let mut names = Vec::new();
            renderer.for_each_object(|mesh, _, _| names.push(mesh.name.clone()));
            names
        };

        assert_eq!(
            collect(),
            vec!["front", "behind", "side"],
            "culling is off by default"
        );
        assert_eq!(renderer.cull_stats(), CullStats::default());

        renderer.set_culling_enabled(true);
        renderer.reset_cull_stats();
        assert_eq!(collect(), vec!["front"]);
        assert_eq!(
            renderer.cull_stats(),
            CullStats { tested: 3, culled: 2, visible: 1 }
        );
        // A pure function of the scene: repeating the pass repeats the answer.
        assert_eq!(collect(), vec!["front"]);
        assert_eq!(renderer.cull_stats().tested, 6);

        renderer.set_culling_enabled(false);
        renderer.reset_cull_stats();
        assert_eq!(collect(), vec!["front", "behind", "side"]);
        assert_eq!(renderer.cull_stats(), CullStats::default(), "no test while off");
    }

    /// An untrusted bound is conservative: a non-finite centre or radius, a
    /// hostile transform scale and a hostile camera matrix all keep the object.
    #[test]
    fn culling_never_drops_an_object_with_an_untrusted_bound() {
        let renderer = Renderer::new(RenderConfig::default());
        renderer.add_camera(deferred_test_camera());
        let behind = Mat4::translation(Vec3::new(0.0, 0.0, 50.0));
        let hostile = |name: &str, center: Vec3, radius: f32| {
            let mut mesh = unit_sphere_mesh(name);
            mesh.bounding_sphere = (center, radius);
            renderer.register_mesh(mesh)
        };
        for id in [
            hostile("nan centre", Vec3::new(f32::NAN, 0.0, 0.0), 1.0),
            hostile("infinite centre", Vec3::new(f32::INFINITY, 0.0, 0.0), 1.0),
            hostile("nan radius", Vec3::ZERO, f32::NAN),
            hostile("negative infinite radius", Vec3::ZERO, f32::NEG_INFINITY),
            hostile("infinite radius", Vec3::ZERO, f32::INFINITY),
        ] {
            renderer.add_object(RenderObject::new(id, behind));
        }
        renderer.set_culling_enabled(true);
        renderer.reset_cull_stats();
        let mut submitted = Vec::new();
        renderer.for_each_object(|mesh, _, _| submitted.push(mesh.name.clone()));
        assert_eq!(
            submitted.len(),
            5,
            "untrusted bounds must be kept: {submitted:?}"
        );
        assert_eq!(renderer.cull_stats().culled, 0);

        // A hostile transform is untrusted too: its scale makes the radius
        // infinite instead of collapsing the sphere to a point.
        renderer.clear_objects();
        let mesh = renderer.register_mesh(unit_sphere_mesh("hostile transform"));
        renderer.add_object(RenderObject::new(mesh, Mat4 { m: [f32::INFINITY; 16] }));
        renderer.reset_cull_stats();
        let mut submitted = 0;
        renderer.for_each_object(|_, _, _| submitted += 1);
        assert_eq!(submitted, 1);
        assert_eq!(renderer.cull_stats().culled, 0);

        // A hostile camera matrix keeps the whole scene.
        let mut camera = renderer.get_camera(0).unwrap();
        camera.view_matrix = Mat4 { m: [f32::NAN; 16] };
        let renderer = Renderer::new(RenderConfig::default());
        renderer.add_camera(camera);
        let mesh = renderer.register_mesh(unit_sphere_mesh("any"));
        renderer.add_object(RenderObject::new(mesh, behind));
        renderer.set_culling_enabled(true);
        let mut submitted = 0;
        renderer.for_each_object(|_, _, _| submitted += 1);
        assert_eq!(submitted, 1, "a hostile camera must not empty the scene");
    }

    /// The instanced submission applies the same test as the immediate one.
    #[test]
    fn object_batches_submit_only_objects_inside_the_view() {
        let renderer = Renderer::new(RenderConfig::default());
        renderer.add_camera(deferred_test_camera());
        let mesh = renderer.register_mesh(unit_sphere_mesh("sphere"));
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()));
        renderer.add_object(RenderObject::new(
            mesh,
            Mat4::translation(Vec3::new(0.0, 0.0, 20.0)),
        ));

        renderer.set_culling_enabled(true);
        renderer.reset_cull_stats();
        let batches = renderer.object_batches(None);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].instances.len(), 1);
        assert_eq!(batches[0].instances[0].transform, Mat4::identity());
        assert_eq!(
            renderer.cull_stats(),
            CullStats { tested: 2, culled: 1, visible: 1 }
        );

        renderer.set_culling_enabled(false);
        assert_eq!(renderer.object_batches(None)[0].instances.len(), 2);
    }

    /// The culling decision never changes a pixel: a scene with objects in
    /// front of, behind and beside the camera renders bit-identically with
    /// culling on and off, because the rejected objects could not shade
    /// anything.
    #[test]
    fn culling_changes_no_software_pixel() {
        let renderer = Renderer::new(deferred_test_config());
        renderer.add_camera(deferred_test_camera());
        let mesh = renderer.register_mesh(culling_quad(1.0, "quad"));
        let material = renderer.register_material(
            Material::new("m").with_base_color(Vec4::new(0.8, 0.4, 0.2, 1.0)),
        );
        for transform in [
            Mat4::identity(),
            Mat4::translation(Vec3::new(0.5, 0.0, -1.0)),
            Mat4::translation(Vec3::new(0.0, 0.0, 20.0)),
            Mat4::translation(Vec3::new(1000.0, 0.0, 0.0)),
        ] {
            renderer.add_object(RenderObject::new(mesh, transform).with_material(material));
        }

        renderer.set_culling_enabled(false);
        renderer.reset_cull_stats();
        let unculled = geometry_snapshot(&renderer);
        assert_eq!(renderer.cull_stats(), CullStats::default());

        renderer.set_culling_enabled(true);
        renderer.reset_cull_stats();
        let culled = geometry_snapshot(&renderer);
        let stats = renderer.cull_stats();
        assert!(stats.tested > 0);
        assert_eq!(
            stats.culled * 2,
            stats.tested,
            "exactly the behind and the off-screen quad are rejected per worker band"
        );
        assert_snapshots_equal("culling", &culled, &unculled);

        // Non-vacuity: the kept quads actually shaded pixels.
        assert!(culled.3.iter().any(|depth| *depth < 1.0));
    }

    // -- Skinned objects ---------------------------------------------------

    /// Submitting a [`SkinnedRenderObject`] is exactly a direct
    /// [`DeferredFrame::submit_skinned`] call: the G-buffer matches pixel for
    /// pixel for a real pose and for every hostile palette shape (empty
    /// palette with non-zero weights, out-of-range bone index, non-finite
    /// palette entry, mixed usable/hostile influences).
    #[test]
    fn skinned_render_object_submission_equals_submit_skinned() {
        let palettes: Vec<(&str, Vec<Mat4>)> = vec![
            (
                "two-bone pose",
                vec![
                    Mat4::IDENTITY,
                    Mat4::translation(Vec3::new(0.5, 0.25, 0.0)),
                ],
            ),
            ("empty palette", Vec::new()),
            (
                "out-of-range bone index",
                vec![Mat4::translation(Vec3::new(1.0, 0.0, 0.0))],
            ),
            ("non-finite palette entry", vec![Mat4 { m: [f32::NAN; 16] }]),
            (
                "mixed usable and hostile",
                vec![Mat4::IDENTITY, Mat4 { m: [f32::INFINITY; 16] }],
            ),
        ];
        for (label, palette) in palettes {
            let transform = Mat4::translation(Vec3::new(0.1, 0.0, 0.0));
            let material =
                Material::new("mat").with_base_color(Vec4::new(0.8, 0.4, 0.2, 1.0));

            let renderer = Renderer::new(deferred_test_config());
            renderer.add_camera(deferred_test_camera());
            suppress_mesh_fallback(&renderer);
            let mesh_id = renderer.register_mesh(weighted_quad());
            let material_id = renderer.register_material(material.clone());
            renderer.add_skinned_object(
                SkinnedRenderObject::new(mesh_id, transform)
                    .with_material(material_id)
                    .with_bone_palette(palette.clone()),
            );
            let frame = renderer.deferred_frame();
            assert_eq!(renderer.submit_skinned_objects(&frame), 1, "{label}");
            assert_eq!(frame.skinned_count(), 1, "{label}");
            let from_objects = geometry_snapshot(&renderer);

            let direct = Renderer::new(deferred_test_config());
            direct.add_camera(deferred_test_camera());
            suppress_mesh_fallback(&direct);
            direct.deferred_frame().submit_skinned(
                SkinnedObject::new(weighted_quad(), transform)
                    .with_material(material)
                    .with_bone_palette(palette),
            );
            let from_submit = geometry_snapshot(&direct);

            assert_snapshots_equal(label, &from_objects, &from_submit);
            assert!(
                from_objects.3.iter().any(|depth| *depth < 1.0),
                "{label}: nothing was drawn, the comparison is empty"
            );
        }
    }

    /// One hostile-input policy, inherited from the deferred skinning rule:
    /// an empty palette with non-zero weights, an out-of-range bone index and
    /// a non-finite palette entry all render the bind pose, bit-identically to
    /// the unskinned object.
    #[test]
    fn hostile_skinned_palettes_keep_the_bind_pose() {
        let cases: Vec<(&str, Vec<Mat4>, [u32; 4], Vec4)> = vec![
            (
                "empty palette with non-zero weights",
                Vec::new(),
                [0, 1, 0, 0],
                Vec4::new(0.75, 0.25, 0.0, 0.0),
            ),
            (
                "out-of-range bone index",
                vec![Mat4::translation(Vec3::new(2.0, 0.0, 0.0))],
                [9, 9, 9, 9],
                Vec4::new(1.0, 0.0, 0.0, 0.0),
            ),
            (
                "non-finite palette entry",
                vec![Mat4 { m: [f32::NAN; 16] }],
                [0, 0, 0, 0],
                Vec4::new(1.0, 0.0, 0.0, 0.0),
            ),
        ];
        for (label, palette, indices, weights) in cases {
            let mesh = influenced_quad(indices, weights);
            let transform = Mat4::translation(Vec3::new(0.25, -0.25, 0.0));

            let skinned = Renderer::new(deferred_test_config());
            skinned.add_camera(deferred_test_camera());
            suppress_mesh_fallback(&skinned);
            let mesh_id = skinned.register_mesh(mesh.clone());
            skinned.add_skinned_object(
                SkinnedRenderObject::new(mesh_id, transform).with_bone_palette(palette),
            );
            let frame = skinned.deferred_frame();
            assert_eq!(skinned.submit_skinned_objects(&frame), 1, "{label}");
            let skinned_image = geometry_snapshot(&skinned);

            let plain = Renderer::new(deferred_test_config());
            plain.add_camera(deferred_test_camera());
            suppress_mesh_fallback(&plain);
            let mesh_id = plain.register_mesh(mesh);
            plain.add_object(RenderObject::new(mesh_id, transform));
            let plain_image = geometry_snapshot(&plain);

            assert_snapshots_equal(label, &skinned_image, &plain_image);
            assert!(
                plain_image.3.iter().any(|depth| *depth < 1.0),
                "{label}: nothing was drawn, the comparison is empty"
            );
        }
    }

    /// The unskinned path is untouched: adding a skinned instance leaves the
    /// ordinary object list, its batches and `for_each_object` draws exactly
    /// as they were, and converting a [`RenderObject`] keeps its base fields.
    #[test]
    fn unskinned_object_path_is_unchanged_by_skinned_objects() {
        let renderer = Renderer::new(RenderConfig::default());
        let mesh = renderer.register_mesh(sample_mesh("static", 3));
        let material = renderer.register_material(Material::new("mat"));
        renderer.add_object(
            RenderObject::new(mesh, Mat4::translation(Vec3::new(1.0, 2.0, 3.0)))
                .with_material(material),
        );

        let collect_draws = || {
            let mut draws = Vec::new();
            renderer.for_each_object(|mesh, material, transform| {
                draws.push((
                    mesh.name.clone(),
                    material.map(|material| material.name.clone()),
                    transform,
                ));
            });
            draws
        };
        let draws_before = collect_draws();
        let batches_before = renderer.object_batches(None);
        let object_before = renderer.get_object(0).unwrap();

        let skinned_mesh = renderer.register_mesh(weighted_quad());
        renderer.add_skinned_object(
            SkinnedRenderObject::new(skinned_mesh, Mat4::identity())
                .with_bone_palette(vec![Mat4::IDENTITY]),
        );

        assert_eq!(collect_draws(), draws_before);
        assert_eq!(renderer.object_batches(None), batches_before);
        assert_eq!(renderer.get_object(0), Some(object_before));
        assert_eq!(renderer.object_count(), 1, "the skinned list is separate");
        assert_eq!(renderer.skinned_object_count(), 1);

        // Migration path: a plain object becomes a skinned one with an empty
        // palette and keeps mesh, material and transform.
        let converted = SkinnedRenderObject::from(object_before);
        assert_eq!(converted.base_object(), object_before);
        assert!(converted.bone_palette.is_empty());
    }

    /// Skinned ids resolve like ordinary object ids when submitting: a
    /// dangling mesh is skipped, a dangling material degrades to `None`, and
    /// the queued draws equal the direct submissions.
    #[test]
    fn skinned_object_submission_resolves_ids_and_supports_crud() {
        let renderer = Renderer::new(deferred_test_config());
        renderer.add_camera(deferred_test_camera());
        suppress_mesh_fallback(&renderer);
        let mesh = renderer.register_mesh(weighted_quad());
        let material = renderer.register_material(Material::new("mat"));
        let a = Mat4::translation(Vec3::new(-1.5, 0.0, 0.0));
        let b = Mat4::translation(Vec3::new(0.0, 1.5, 0.0));

        assert_eq!(
            renderer.add_skinned_object(
                SkinnedRenderObject::new(mesh, a).with_material(material)
            ),
            0
        );
        renderer.add_skinned_object(SkinnedRenderObject::new(999, b));
        renderer.add_skinned_object(SkinnedRenderObject::new(mesh, b).with_material(999));
        assert_eq!(renderer.skinned_object_count(), 3);
        assert_eq!(
            renderer.get_skinned_object(0).unwrap().material_id,
            Some(material)
        );

        let frame = renderer.deferred_frame();
        assert_eq!(
            renderer.submit_skinned_objects(&frame),
            2,
            "the dangling mesh id is skipped"
        );
        assert_eq!(frame.skinned_count(), 2);
        let from_objects = geometry_snapshot(&renderer);

        let direct = Renderer::new(deferred_test_config());
        direct.add_camera(deferred_test_camera());
        suppress_mesh_fallback(&direct);
        direct.deferred_frame().submit_skinned(
            SkinnedObject::new(weighted_quad(), a)
                .with_material(Material::new("mat")),
        );
        direct
            .deferred_frame()
            .submit_skinned(SkinnedObject::new(weighted_quad(), b));
        assert_snapshots_equal(
            "skinned ids",
            &from_objects,
            &geometry_snapshot(&direct),
        );

        let ordinary = renderer.object_count();
        renderer.remove_skinned_object(1);
        assert_eq!(renderer.skinned_object_count(), 2);
        renderer.clear_skinned_objects();
        assert_eq!(renderer.skinned_object_count(), 0);
        assert_eq!(renderer.object_count(), ordinary, "the ordinary list is untouched");
    }

    /// A deferred frame recreated by a resolution change starts the renderer's
    /// queue ownership over: the new frame carries none of the old
    /// submissions, so its first render keeps a direct submission instead of
    /// clearing a queue the renderer never filled; later renders rebuild it.
    #[test]
    fn a_recreated_deferred_frame_starts_the_skinned_queue_over() {
        let mut renderer = Renderer::new(deferred_test_config());
        renderer.add_camera(deferred_test_camera());
        suppress_mesh_fallback(&renderer);
        let mesh = renderer.register_mesh(weighted_quad());
        renderer.add_skinned_object(SkinnedRenderObject::new(mesh, Mat4::identity()));

        // The first render keeps direct submissions, then owns the queue.
        renderer.render();
        let first = renderer.deferred_frame();
        assert_eq!(first.skinned_count(), 1);
        first.submit_skinned(SkinnedObject::new(weighted_quad(), Mat4::identity()));
        renderer.render();
        assert_eq!(first.skinned_count(), 1, "a later render rebuilds the queue");

        // A resolution change recreates the target set. The new frame has
        // never been submitted to by the renderer, so its first render must
        // keep a direct submission.
        renderer.set_config(RenderConfig {
            width: deferred_test_config().width + 1,
            ..deferred_test_config()
        });
        let second = renderer.deferred_frame();
        assert!(!Arc::ptr_eq(&first, &second), "the target set was recreated");
        second.submit_skinned(SkinnedObject::new(weighted_quad(), Mat4::identity()));
        assert_eq!(second.skinned_count(), 1);
        renderer.render();
        assert_eq!(
            second.skinned_count(),
            2,
            "the first render on a recreated frame keeps direct submissions"
        );
        renderer.render();
        assert_eq!(second.skinned_count(), 1, "after that the renderer owns it");
    }
}
