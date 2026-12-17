use std::collections::HashMap;
use std::sync::Arc;
use parking_lot::RwLock;
use ow_math::Mat4;
use crate::camera::Camera;
use crate::deferred::DeferredFrame;
use crate::gpu_deferred::GpuObject;
use crate::mesh::Mesh;
use crate::material::Material;
use crate::light::Light;
use crate::pass::RenderPass;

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
/// The caller owns the batch for as long as its renderer lives; after the
/// first full-size frame, rebuilding the list allocates nothing.
#[derive(Default)]
pub struct ObjectBatch {
    objects: Vec<GpuObject<'static>>,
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
        }
    }

    /// Clears the previous frame and lends the allocation for this one.
    pub fn begin(&mut self) -> ObjectFrame<'_> {
        self.objects.clear();
        ObjectFrame {
            objects: &mut self.objects,
        }
    }

    /// Capacity of the reused allocation.
    pub fn capacity(&self) -> usize {
        self.objects.capacity()
    }
}

/// One frame's view of an [`ObjectBatch`], created by [`ObjectBatch::begin`].
pub struct ObjectFrame<'b> {
    objects: &'b mut Vec<GpuObject<'static>>,
}

impl<'b> ObjectFrame<'b> {
    /// Adds one object to this frame.
    ///
    /// The object's vertex/index data must outlive the frame; the compiler
    /// enforces exactly that through `'a: 'b`.
    pub fn push<'a: 'b>(&mut self, object: GpuObject<'a>) {
        // SAFETY: `'a` outlives this frame (`'a: 'b`), and the batch is
        // cleared by `ObjectBatch::begin` before any later frame can read it,
        // so the object's data is never accessed after `'a` ends. Values are
        // only handed back out with a lifetime shortened to the current frame
        // borrow (`as_slice`), and `GpuObject` has no drop glue that could
        // touch the references.
        let object: GpuObject<'static> = unsafe { std::mem::transmute(object) };
        self.objects.push(object);
    }

    /// This frame's objects, in submission order.
    pub fn as_slice(&self) -> &[GpuObject<'_>] {
        self.objects.as_slice()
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
    materials: RwLock<HashMap<u32, Material>>,
    lights: RwLock<Vec<Light>>,
    objects: RwLock<Vec<RenderObject>>,
    render_passes: RwLock<Vec<Box<dyn RenderPass>>>,
    deferred: RwLock<Option<Arc<DeferredFrame>>>,
    stats: RwLock<RenderStats>,
    next_mesh_id: RwLock<u32>,
    next_material_id: RwLock<u32>,
}

impl Renderer {
    pub fn new(config: RenderConfig) -> Self {
        Self {
            config,
            cameras: RwLock::new(Vec::new()),
            meshes: RwLock::new(HashMap::new()),
            materials: RwLock::new(HashMap::new()),
            lights: RwLock::new(Vec::new()),
            objects: RwLock::new(Vec::new()),
            render_passes: RwLock::new(Vec::new()),
            deferred: RwLock::new(None),
            stats: RwLock::new(RenderStats::default()),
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

    pub fn unregister_mesh(&self, id: u32) {
        self.meshes.write().remove(&id);
    }

    /// Deprecated for hot paths: clones the whole mesh. Prefer
    /// [`Renderer::for_each_mesh`] or [`Renderer::with_meshes`].
    pub fn get_mesh(&self, id: u32) -> Option<Mesh> {
        self.meshes.read().get(&id).cloned()
    }

    /// Deprecated for hot paths: clones every vertex of every mesh. Prefer
    /// [`Renderer::for_each_mesh`] or [`Renderer::with_meshes`].
    pub fn get_all_meshes(&self) -> Vec<Mesh> {
        self.meshes.read().values().cloned().collect()
    }

    /// Visits every registered mesh by reference, without cloning.
    ///
    /// The mesh map stays read-locked for the duration of the callback, so the
    /// callback must not call back into methods that write-lock meshes.
    pub fn for_each_mesh<F>(&self, mut f: F)
    where
        F: FnMut(&Mesh),
    {
        let meshes = self.meshes.read();
        for mesh in meshes.values() {
            f(mesh);
        }
    }

    /// Runs `f` with read access to the registered mesh map.
    ///
    /// This is the borrowed alternative to [`Renderer::get_all_meshes`] for
    /// callers that need lookups or a slice instead of a plain iteration.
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

    pub fn render(&self) {
        // Reset counters in a short-lived guard; passes may take seconds and
        // must not block readers/writers of the stats for the whole frame.
        {
            let mut stats = self.stats.write();
            stats.draw_calls = 0;
            stats.triangles = 0;
            stats.vertices = 0;
        }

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
        self.meshes.read().len()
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
    pub fn for_each_object<F>(&self, mut f: F)
    where
        F: FnMut(&Mesh, Option<&Material>, Mat4),
    {
        let objects = self.objects.read();
        let meshes = self.meshes.read();
        let materials = self.materials.read();
        if objects.is_empty() {
            for mesh in meshes.values() {
                f(mesh, None, Mat4::identity());
            }
        } else {
            for object in objects.iter() {
                if let Some(mesh) = meshes.get(&object.mesh_id) {
                    let material = object.material_id.and_then(|id| materials.get(&id));
                    f(mesh, material, object.transform);
                }
            }
        }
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
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_deferred::GpuMaterial;
    use crate::light::LightType;
    use crate::mesh::Vertex;
    use crate::pass::{RenderPass, RenderPassType};
    use ow_math::Vec3;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn sample_mesh(name: &str, vertex_count: usize) -> Mesh {
        let vertices = (0..vertex_count)
            .map(|i| Vertex::new(Vec3::new(i as f32, 0.0, 0.0)))
            .collect();
        Mesh::new(name).with_vertices(vertices)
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
}
