use std::sync::atomic::{AtomicBool, Ordering};

use ow_math::{Mat4, Vec3};

use crate::camera::{Camera, CameraType};
use crate::renderer::Renderer;
use crate::shadow_map::{
    capped_cascade_count, compute_cascade_splits, fit_cascades, fit_cascades_orthographic,
    Cascade, CascadeConfig, CascadeParams, DEFAULT_SPLIT_LAMBDA,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderPassType {
    Shadow,
    Geometry,
    Lighting,
    PostProcess,
    UI,
    Debug,
    SoftwareRaster,
}

pub trait RenderPass: Send + Sync {
    fn pass_type(&self) -> RenderPassType;
    fn execute(&self, renderer: &Renderer);
    fn is_enabled(&self) -> bool;
    fn set_enabled(&mut self, enabled: bool);
}

/// Shadow pass with optional cascaded shadow map fitting.
///
/// `ShadowPass::new(size, 1)` keeps the original single-cascade behaviour.
/// [`RenderPass::execute`] forwards the pass configuration (cascade count,
/// split weight, scene bounds, depth padding, stabilization) to the deferred
/// frame, which refits one cascade per split from camera 0's own near/far every
/// frame. The GPU path consumes the pass's fit through
/// [`ShadowPass::update_from_camera`] (or [`ShadowPass::update_cascades`]) and
/// [`ShadowPass::cascade_view_projections`]; that fit uses the range set by
/// [`ShadowPass::set_camera_range`] or the update call, which the deferred
/// frame does not receive.
///
/// The map size is single-sourced at execute time: the renderer's deferred
/// frame is sized from `RenderConfig::shadow_map_size`, and `execute` renders
/// at that size even when this pass was built with another one (it reports the
/// disagreement once). The pass's own `shadow_map_size` only governs fits it
/// performs itself, so it can never resize the shared frame's maps and make
/// the next pass replace the target set mid-frame.
///
/// Cached cascades are cleared whenever a setting changes, so a matrix can
/// never be paired with a stale split list.
///
/// Counts are clamped into `1..=MAX_CASCADES` ([`crate::shadow_map::MAX_CASCADES`]):
/// zero keeps the legacy single map, matching the deferred frame, and an
/// oversized request is clamped with a warning at construction.
pub struct ShadowPass {
    enabled: bool,
    shadow_map_size: u32,
    /// Set once when `execute` finds the renderer's frame at another size, so
    /// the disagreement is reported without a message every frame.
    size_mismatch_reported: AtomicBool,
    cascade_count: u32,
    cascade_splits: Vec<f32>,
    split_lambda: f32,
    scene_bounds: Option<(Vec3, Vec3)>,
    depth_padding: f32,
    stabilize: bool,
    near: f32,
    far: f32,
    cascades: Vec<Cascade>,
}

/// Camera range used until [`ShadowPass::set_camera_range`] or an update is
/// called.
const DEFAULT_CAMERA_NEAR: f32 = 0.1;
const DEFAULT_CAMERA_FAR: f32 = 100.0;

impl ShadowPass {
    pub fn new(shadow_map_size: u32, cascade_count: u32) -> Self {
        let mut pass = Self {
            enabled: true,
            shadow_map_size,
            size_mismatch_reported: AtomicBool::new(false),
            cascade_count: capped_cascade_count(cascade_count).max(1),
            cascade_splits: Vec::new(),
            split_lambda: DEFAULT_SPLIT_LAMBDA,
            scene_bounds: None,
            depth_padding: 1.0,
            stabilize: true,
            near: DEFAULT_CAMERA_NEAR,
            far: DEFAULT_CAMERA_FAR,
            cascades: Vec::new(),
        };
        pass.refresh_splits();
        pass
    }

    /// Sets the practical split weight (`0` uniform, `1` logarithmic).
    pub fn with_split_lambda(mut self, lambda: f32) -> Self {
        self.split_lambda = sanitized_lambda(lambda);
        self.refresh_splits();
        self
    }

    /// Restricts cascade fitting to a world-space scene AABB.
    pub fn with_scene_bounds(mut self, min: Vec3, max: Vec3) -> Self {
        self.scene_bounds = Some((min, max));
        // Every fitting knob invalidates cached matrices: callers zip
        // `cascades()` with `cascade_splits()`, so a matrix fitted under the
        // old settings must never be paired with the new ones.
        self.cascades.clear();
        self
    }

    /// Clears scene bounds and fits cascades to the full frustum slice.
    pub fn without_scene_bounds(mut self) -> Self {
        self.scene_bounds = None;
        self.cascades.clear();
        self
    }

    /// Extra world-space padding on both ends of each cascade depth range.
    pub fn with_depth_padding(mut self, padding: f32) -> Self {
        self.depth_padding = if padding.is_finite() {
            padding.max(0.0)
        } else {
            1.0
        };
        self.cascades.clear();
        self
    }

    /// Enables or disables texel snapping of the light-space origin.
    pub fn with_stabilization(mut self, enabled: bool) -> Self {
        self.stabilize = enabled;
        self.cascades.clear();
        self
    }

    /// Map size used by this pass's own cascade fitting.
    ///
    /// [`RenderPass::execute`] renders at the size of the renderer's shared
    /// frame instead (see the type documentation); this is the size
    /// [`ShadowPass::update_from_camera`] and
    /// [`ShadowPass::update_cascades`] fit with.
    pub fn shadow_map_size(&self) -> u32 {
        self.shadow_map_size
    }

    pub fn cascade_count(&self) -> u32 {
        self.cascade_count
    }

    pub fn cascade_splits(&self) -> &[f32] {
        &self.cascade_splits
    }

    /// Cascades fitted by the last update; empty until one runs.
    pub fn cascades(&self) -> &[Cascade] {
        &self.cascades
    }

    /// One fitted cascade, `0` being closest to the camera.
    pub fn cascade(&self, index: usize) -> Option<&Cascade> {
        self.cascades.get(index)
    }

    /// Light view-projection matrices of the last update, one per cascade.
    ///
    /// This is the array the GPU shadow and lighting passes upload.
    pub fn cascade_view_projections(&self) -> Vec<Mat4> {
        self.cascades.iter().map(|cascade| cascade.view_projection).collect()
    }

    pub fn split_lambda(&self) -> f32 {
        self.split_lambda
    }

    /// Camera near/far range used for the split scheme.
    pub fn camera_range(&self) -> (f32, f32) {
        (self.near, self.far)
    }

    pub fn scene_bounds(&self) -> Option<(Vec3, Vec3)> {
        self.scene_bounds
    }

    pub fn set_cascade_count(&mut self, cascade_count: u32) {
        // The deferred frame clamps to at least one map, so a zero request
        // must report the single-map scheme it actually renders.
        self.cascade_count = capped_cascade_count(cascade_count).max(1);
        self.refresh_splits();
    }

    /// Sets the map size used when this pass fits cascades itself.
    ///
    /// It does not resize the renderer's frame: `execute` always renders at
    /// the frame's size (`RenderConfig::shadow_map_size`), which keeps one
    /// target set for the whole frame.
    pub fn set_shadow_map_size(&mut self, shadow_map_size: u32) {
        self.shadow_map_size = shadow_map_size;
        // A new size may disagree with the renderer's again; report it.
        self.size_mismatch_reported.store(false, Ordering::Relaxed);
        // Fitted matrices and texel sizes belong to the old resolution.
        self.cascades.clear();
    }

    /// Updates the camera range and recomputes split distances.
    pub fn set_camera_range(&mut self, near: f32, far: f32) {
        self.near = if near.is_finite() { near.max(0.0) } else { DEFAULT_CAMERA_NEAR };
        self.far = if far.is_finite() { far.max(self.near) } else { DEFAULT_CAMERA_FAR.max(self.near) };
        self.refresh_splits();
    }

    /// Fits every cascade for the given camera and light direction.
    ///
    /// This is the perspective path; orthographic cameras need their bounds,
    /// so use [`ShadowPass::update_from_camera`] for those.
    ///
    /// Returns the fitted cascades, which are also cached for later
    /// [`ShadowPass::cascades`] access.
    pub fn update_cascades(
        &mut self,
        view: &Mat4,
        fov_y: f32,
        aspect: f32,
        near: f32,
        far: f32,
        light_direction: Vec3,
    ) -> &[Cascade] {
        self.set_camera_range(near, far);
        let params = CascadeParams {
            view: *view,
            fov_y,
            aspect,
            near: self.near,
            far: self.far,
            light_direction,
            scene_bounds: self.scene_bounds,
        };
        self.cascades = fit_cascades(&params, &self.config());
        &self.cascades
    }

    /// Fits every cascade from a camera's current matrices and viewport.
    ///
    /// Orthographic cameras are fitted as rectangular prisms from their
    /// `ortho_*` bounds; the perspective cone would read their `fov_y = 0` as
    /// a needle.
    pub fn update_from_camera(&mut self, camera: &Camera, light_direction: Vec3) -> &[Cascade] {
        if camera.camera_type == CameraType::Orthographic {
            self.set_camera_range(camera.near, camera.far);
            let params = CascadeParams {
                view: camera.view_matrix,
                fov_y: camera.fov_y,
                aspect: camera.viewport.aspect_ratio(),
                near: self.near,
                far: self.far,
                light_direction,
                scene_bounds: self.scene_bounds,
            };
            let bounds = (
                camera.ortho_left,
                camera.ortho_right,
                camera.ortho_bottom,
                camera.ortho_top,
            );
            self.cascades = fit_cascades_orthographic(&params, &self.config(), bounds);
            &self.cascades
        } else {
            self.update_cascades(
                &camera.view_matrix,
                camera.fov_y,
                camera.viewport.aspect_ratio(),
                camera.near,
                camera.far,
                light_direction,
            )
        }
    }

    fn refresh_splits(&mut self) {
        self.cascade_splits = compute_cascade_splits(
            self.near,
            self.far,
            self.cascade_count,
            self.split_lambda,
        );
        // New splits invalidate every cached matrix: callers zip
        // `cascades()` with `cascade_splits()`, so keeping old cascades would
        // pair a matrix fitted for one slice with another slice's boundary.
        self.cascades.clear();
    }

    fn config(&self) -> CascadeConfig {
        CascadeConfig {
            cascade_count: self.cascade_count,
            split_lambda: self.split_lambda,
            shadow_map_size: self.shadow_map_size,
            depth_padding: self.depth_padding,
            stabilize: self.stabilize,
        }
    }
}

fn sanitized_lambda(lambda: f32) -> f32 {
    if lambda.is_finite() {
        lambda.clamp(0.0, 1.0)
    } else {
        DEFAULT_SPLIT_LAMBDA
    }
}

impl RenderPass for ShadowPass {
    fn pass_type(&self) -> RenderPassType {
        RenderPassType::Shadow
    }

    fn execute(&self, renderer: &Renderer) {
        if !self.enabled {
            return;
        }
        let frame = renderer.deferred_frame();
        // The frame is the single source of the map size: it was sized from
        // the renderer's `RenderConfig`, and `render_shadows` ignores a
        // different requested size instead of resizing the maps. Replacing the
        // whole target set mid-frame would drop the skinned queue and the maps
        // already rendered, so never ask for a size the frame does not already
        // have.
        let map_size = frame.shadow.read().size;
        if self.shadow_map_size != map_size
            && !self.size_mismatch_reported.swap(true, Ordering::Relaxed)
        {
            eprintln!(
                "ow-render: ShadowPass shadow map size {} differs from the renderer's \
                 {map_size}; rendering at the frame's size",
                self.shadow_map_size
            );
        }
        // The deferred frame owns the maps and fits them from camera 0's
        // near/far, so forward every fitting knob it accepts, with the map
        // size the frame actually renders at.
        frame.set_cascade_config(CascadeConfig {
            shadow_map_size: map_size,
            ..self.config()
        });
        frame.set_cascade_scene_bounds(self.scene_bounds);
        frame.render_shadows(renderer, map_size);
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
}

pub struct GeometryPass {
    enabled: bool,
    render_opaque: bool,
    render_transparent: bool,
    render_skybox: bool,
}

impl Default for GeometryPass {
    fn default() -> Self {
        Self::new()
    }
}

impl GeometryPass {
    pub fn new() -> Self {
        Self {
            enabled: true,
            render_opaque: true,
            render_transparent: true,
            render_skybox: true,
        }
    }

    pub fn set_render_opaque(&mut self, value: bool) {
        self.render_opaque = value;
    }

    pub fn set_render_transparent(&mut self, value: bool) {
        self.render_transparent = value;
    }

    pub fn set_render_skybox(&mut self, value: bool) {
        self.render_skybox = value;
    }

    pub fn renders_opaque(&self) -> bool {
        self.render_opaque
    }

    pub fn renders_transparent(&self) -> bool {
        self.render_transparent
    }

    pub fn renders_skybox(&self) -> bool {
        self.render_skybox
    }
}

impl RenderPass for GeometryPass {
    fn pass_type(&self) -> RenderPassType {
        RenderPassType::Geometry
    }

    fn execute(&self, renderer: &Renderer) {
        if !self.enabled {
            return;
        }
        // The skinned queue is rebuilt once per frame by `Renderer::render`,
        // before every pass, so the shadow pass and this pass consume the same
        // submissions. Callers that drive the passes by hand can queue draws
        // with `DeferredFrame::submit_skinned`.
        //
        // The camera submission is the one place where the camera frustum is
        // the right volume: `render_geometry` always culls it, counting
        // through the renderer when the caller opted in. The shadow pass never
        // runs culled (see `DeferredFrame::render_shadows`).
        renderer.deferred_frame().render_geometry(renderer);
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
}

pub struct LightingPass {
    enabled: bool,
    use_deferred: bool,
    use_ssao: bool,
    use_ssr: bool,
}

impl Default for LightingPass {
    fn default() -> Self {
        Self::new()
    }
}

impl LightingPass {
    pub fn new() -> Self {
        Self {
            enabled: true,
            use_deferred: true,
            use_ssao: true,
            use_ssr: false,
        }
    }

    pub fn set_deferred(&mut self, value: bool) {
        self.use_deferred = value;
    }

    pub fn set_ssao(&mut self, value: bool) {
        self.use_ssao = value;
    }

    pub fn set_ssr(&mut self, value: bool) {
        self.use_ssr = value;
    }

    pub fn is_deferred(&self) -> bool {
        self.use_deferred
    }

    pub fn uses_ssao(&self) -> bool {
        self.use_ssao
    }

    pub fn uses_ssr(&self) -> bool {
        self.use_ssr
    }
}

impl RenderPass for LightingPass {
    fn pass_type(&self) -> RenderPassType {
        RenderPassType::Lighting
    }

    fn execute(&self, renderer: &Renderer) {
        if !self.enabled {
            return;
        }
        renderer
            .deferred_frame()
            .render_lighting(renderer, self.use_ssao);
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
}

pub struct PostProcessPass {
    enabled: bool,
    effects: Vec<PostProcessEffect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PostProcessEffect {
    Bloom,
    ToneMapping,
    FXAA,
    SSAO,
    SSR,
    MotionBlur,
    DepthOfField,
    Vignette,
    ChromaticAberration,
    FilmGrain,
}

impl Default for PostProcessPass {
    fn default() -> Self {
        Self::new()
    }
}

impl PostProcessPass {
    pub fn new() -> Self {
        Self {
            enabled: true,
            effects: vec![
                PostProcessEffect::Bloom,
                PostProcessEffect::ToneMapping,
                PostProcessEffect::FXAA,
            ],
        }
    }

    pub fn add_effect(&mut self, effect: PostProcessEffect) {
        if !self.effects.contains(&effect) {
            self.effects.push(effect);
        }
    }

    pub fn remove_effect(&mut self, effect: PostProcessEffect) {
        self.effects.retain(|e| *e != effect);
    }

    pub fn has_effect(&self, effect: PostProcessEffect) -> bool {
        self.effects.contains(&effect)
    }

    pub fn effects(&self) -> &[PostProcessEffect] {
        &self.effects
    }
}

impl RenderPass for PostProcessPass {
    fn pass_type(&self) -> RenderPassType {
        RenderPassType::PostProcess
    }

    fn execute(&self, renderer: &Renderer) {
        if !self.enabled {
            return;
        }
        renderer.deferred_frame().render_post(&self.effects);
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Viewport;
    use crate::deferred::SkinnedObject;
    use crate::light::{Light, LightType};
    use crate::material::Material;
    use crate::mesh::{Mesh, Vertex};
    use crate::renderer::{CullStats, RenderConfig, RenderObject, Renderer, SkinnedRenderObject};
    use crate::shadow_map::{frustum_slice_corners_orthographic, select_cascade};
    use ow_math::Vec4;

    fn camera() -> Camera {
        let mut camera = Camera::new_perspective(
            Vec3::new(4.0, 6.0, 20.0),
            60f32.to_radians(),
            0.1,
            500.0,
        );
        camera.set_viewport(Viewport::new(0, 0, 1920, 1080));
        camera.update();
        camera
    }

    #[test]
    fn new_initializes_splits_for_the_default_range() {
        let pass = ShadowPass::new(2048, 4);
        assert_eq!(pass.cascade_splits().len(), 5);
        assert_eq!(pass.cascade_splits()[0], pass.camera_range().0);
        assert_eq!(*pass.cascade_splits().last().unwrap(), pass.camera_range().1);
        assert!(pass.cascades().is_empty());
    }

    #[test]
    fn update_from_camera_fits_one_cascade_per_split() {
        let mut pass = ShadowPass::new(1024, 3);
        let camera = camera();
        pass.update_from_camera(&camera, Vec3::new(-0.4, -1.0, -0.2));

        assert_eq!(pass.cascades().len(), 3);
        for (index, cascade) in pass.cascades().iter().enumerate() {
            assert_eq!(cascade.index, index as u32);
            assert_eq!(cascade.split_near, pass.cascade_splits()[index]);
            assert_eq!(cascade.split_far, pass.cascade_splits()[index + 1]);
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
        }
        assert_eq!(pass.cascade_view_projections().len(), 3);
        assert_eq!(
            pass.cascade_view_projections()[1],
            pass.cascade(1).unwrap().view_projection
        );
    }

    #[test]
    fn single_cascade_keeps_the_legacy_behavior() {
        let mut pass = ShadowPass::new(256, 1);
        let camera = camera();
        pass.update_from_camera(&camera, Vec3::new(0.0, -1.0, 0.0));

        assert_eq!(
            pass.cascade_splits().to_vec(),
            vec![camera.near, camera.far]
        );
        assert_eq!(pass.cascades().len(), 1);
        let cascade = pass.cascade(0).unwrap();
        assert_eq!(select_cascade(pass.cascades(), 0.0).unwrap().index, 0);
        assert_eq!(select_cascade(pass.cascades(), 1.0e9).unwrap().index, 0);
        assert!(cascade.far > cascade.near);
    }

    #[test]
    fn set_cascade_count_recomputes_splits() {
        let mut pass = ShadowPass::new(512, 2);
        pass.set_cascade_count(4);
        assert_eq!(pass.cascade_splits().len(), 5);
        assert_eq!(pass.cascade_count(), 4);
        assert!(pass.cascades().is_empty());
    }

    #[test]
    fn cascade_count_is_capped_at_construction_and_update() {
        assert_eq!(ShadowPass::new(512, u32::MAX).cascade_count(), 8);
        let mut pass = ShadowPass::new(512, 2);
        pass.set_cascade_count(1000);
        assert_eq!(pass.cascade_count(), 8);
        assert_eq!(pass.cascade_splits().len(), 9);
    }

    #[test]
    fn split_changes_clear_cached_cascades() {
        let camera = camera();
        let light = Vec3::new(0.0, -1.0, 0.0);
        let mut pass = ShadowPass::new(1024, 3);
        pass.update_from_camera(&camera, light);
        assert_eq!(pass.cascades().len(), 3);

        pass.set_camera_range(0.1, 200.0);
        assert!(
            pass.cascades().is_empty(),
            "new splits must not stay paired with old matrices"
        );
        pass.update_from_camera(&camera, light);
        assert_eq!(pass.cascades().len(), 3);

        pass = pass.with_split_lambda(0.5);
        assert!(pass.cascades().is_empty());
    }

    #[test]
    fn every_fitting_setting_clears_cached_cascades() {
        let camera = camera();
        let light = Vec3::new(0.0, -1.0, 0.0);
        let mutations: [fn(ShadowPass) -> ShadowPass; 4] = [
            |pass| pass.with_scene_bounds(Vec3::splat(-5.0), Vec3::splat(5.0)),
            |pass| pass.without_scene_bounds(),
            |pass| pass.with_depth_padding(0.5),
            |pass| pass.with_stabilization(false),
        ];
        for mutate in mutations {
            let mut pass = ShadowPass::new(1024, 3);
            pass.update_from_camera(&camera, light);
            assert_eq!(pass.cascades().len(), 3);
            pass = mutate(pass);
            assert!(
                pass.cascades().is_empty(),
                "a fitting change must drop matrices fitted under the old settings"
            );
        }
    }

    #[test]
    fn set_shadow_map_size_clears_cached_cascades() {
        let camera = camera();
        let mut pass = ShadowPass::new(1024, 3);
        pass.update_from_camera(&camera, Vec3::new(0.0, -1.0, 0.0));
        assert_eq!(pass.cascades().len(), 3);
        pass.set_shadow_map_size(512);
        assert!(
            pass.cascades().is_empty(),
            "texel sizes belong to the old map resolution"
        );
    }

    #[test]
    fn execute_forwards_the_pass_configuration_to_the_frame() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera());
        renderer.add_light(
            Light::new("sun", LightType::Directional).with_shadows(true),
        );
        let frame = renderer.deferred_frame();
        let bounds = (Vec3::splat(-5.0), Vec3::splat(5.0));
        let pass = ShadowPass::new(256, 3)
            .with_split_lambda(0.5)
            .with_depth_padding(0.25)
            .with_stabilization(false)
            .with_scene_bounds(bounds.0, bounds.1);
        pass.execute(&renderer);

        assert_eq!(frame.cascade_count(), 3);
        let config = frame.cascade_config();
        assert_eq!(config.cascade_count, 3);
        assert_eq!(config.split_lambda, 0.5);
        assert_eq!(config.depth_padding, 0.25);
        assert!(!config.stabilize);
        assert_eq!(frame.cascade_scene_bounds(), Some(bounds));
        assert_eq!(frame.cascades().len(), 3);
    }

    /// CSM-4: nothing pinned the perspective multi-cascade path the game ships
    /// (4 cascades at 1024), so the parity harness could only ever compare a
    /// single map. `execute` must render exactly the array
    /// [`ShadowPass::update_from_camera`] fitted, because the GPU upload is
    /// built from that array ([`crate::gpu_deferred::GpuCascade::from_shadow_pass`]):
    /// if the frame refitted differently, the GPU would sample maps that do not
    /// correspond to the ones the software image was lit with.
    #[test]
    fn execute_renders_the_same_perspective_cascades_the_pass_fits() {
        let camera = camera();
        let light_direction = Vec3::new(-0.4, -1.0, -0.2).normalize();

        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 1024,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera.clone());
        renderer.add_light(
            Light::new("sun", LightType::Directional)
                .with_shadows(true)
                .with_direction(light_direction),
        );

        let mut pass = ShadowPass::new(1024, 4);
        pass.update_from_camera(&camera, light_direction);
        let fitted = pass.cascades().to_vec();
        assert_eq!(fitted.len(), 4, "the shipped cascade count");
        // A four-cascade scheme fits four different volumes. A regression that
        // fitted the whole range once and copied it would still agree matrix
        // for matrix, so assert the scheme itself is multi-cascade.
        for pair in fitted.windows(2) {
            assert!(
                pair[0].split_far < pair[1].split_far,
                "splits must advance: {:?}",
                pass.cascade_splits()
            );
            assert!(
                pair[0].radius <= pair[1].radius,
                "cascade {} (r {}) must not be wider than cascade {} (r {})",
                pair[0].index,
                pair[0].radius,
                pair[1].index,
                pair[1].radius
            );
        }
        assert_eq!(fitted.last().unwrap().split_far, camera.far);

        pass.execute(&renderer);

        let rendered = renderer.deferred_frame().cascades();
        assert_eq!(rendered.len(), fitted.len());
        for (rendered, fitted) in rendered.iter().zip(&fitted) {
            assert_eq!(rendered.split_near, fitted.split_near);
            assert_eq!(rendered.split_far, fitted.split_far);
            assert_eq!(rendered.radius, fitted.radius);
            assert_eq!(
                rendered.view_projection, fitted.view_projection,
                "cascade {} differs between the pass and the executed frame",
                fitted.index
            );
        }
        // The pass keeps the array it fitted, so a GPU upload built after
        // `execute` describes the maps the software frame just rendered.
        assert_eq!(pass.cascades(), fitted.as_slice());
    }

    #[test]
    fn degenerate_camera_range_still_fits() {
        let mut pass = ShadowPass::new(512, 2);
        let mut camera = camera();
        camera.near = 10.0;
        camera.far = 10.0;
        camera.update();
        pass.update_from_camera(&camera, Vec3::new(0.0, -1.0, 0.0));

        assert_eq!(pass.cascades().len(), 2);
        for cascade in pass.cascades() {
            assert!(cascade.view_projection.m.iter().all(|value| value.is_finite()));
            assert!(cascade.far > cascade.near);
        }
    }

    #[test]
    fn zero_cascade_count_reports_the_single_map_the_frame_renders() {
        let pass = ShadowPass::new(512, 0);
        assert_eq!(pass.cascade_count(), 1);
        assert_eq!(pass.cascade_splits().len(), 2);

        let mut pass = ShadowPass::new(512, 3);
        pass.set_cascade_count(0);
        assert_eq!(pass.cascade_count(), 1);
        assert_eq!(pass.cascade_splits().len(), 2);
        assert!(pass.cascades().is_empty());
    }

    #[test]
    fn orthographic_camera_uses_its_rectangular_slices() {
        let mut camera = Camera::new_orthographic(
            Vec3::new(0.0, 0.0, 20.0),
            -40.0,
            40.0,
            -10.0,
            10.0,
            0.1,
            100.0,
        );
        camera.update();
        let light = Vec3::new(0.3, -1.0, 0.2);
        let mut pass = ShadowPass::new(512, 3);
        pass.update_from_camera(&camera, light);

        assert_eq!(pass.cascades().len(), 3);
        let bounds = (
            camera.ortho_left,
            camera.ortho_right,
            camera.ortho_bottom,
            camera.ortho_top,
        );
        for cascade in pass.cascades() {
            assert!(
                cascade.radius > 5.0,
                "an ortho slice is tens of units wide, got radius {}",
                cascade.radius
            );
            for corner in frustum_slice_corners_orthographic(
                &camera.view_matrix,
                bounds,
                cascade.split_near,
                cascade.split_far,
            ) {
                let clip =
                    cascade.view_projection * Vec4::new(corner.x, corner.y, corner.z, 1.0);
                assert!(clip.w > 0.0);
                let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
                assert!(
                    ndc.x.abs() <= 1.0 + 1.0e-2
                        && ndc.y.abs() <= 1.0 + 1.0e-2
                        && ndc.z.abs() <= 1.0 + 1.0e-2,
                    "cascade {} clips {corner:?}: {ndc:?}",
                    cascade.index
                );
            }
        }

        // The perspective cone would fit the same camera as a needle.
        let mut perspective = ShadowPass::new(512, 3);
        perspective.update_cascades(
            &camera.view_matrix,
            camera.fov_y,
            camera.viewport.aspect_ratio(),
            camera.near,
            camera.far,
            light,
        );
        assert!(
            perspective.cascade(0).unwrap().radius < pass.cascade(0).unwrap().radius * 0.5,
            "the needle cone must be far narrower than the rectangular slice"
        );
    }

    #[test]
    fn execute_renders_the_same_orthographic_cascades_the_pass_fits() {
        let mut camera = Camera::new_orthographic(
            Vec3::new(0.0, 0.0, 20.0),
            -40.0,
            40.0,
            -10.0,
            10.0,
            0.1,
            100.0,
        );
        camera.set_viewport(Viewport::new(0, 0, 1920, 1080));
        camera.update();

        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(camera.clone());
        let light_direction = Vec3::new(0.3, -1.0, 0.2);
        renderer.add_light(
            Light::new("sun", LightType::Directional)
                .with_shadows(true)
                .with_direction(light_direction),
        );

        let mut pass = ShadowPass::new(256, 3);
        pass.update_from_camera(&camera, light_direction);
        let fitted = pass.cascades().to_vec();
        assert_eq!(fitted.len(), 3);
        assert!(fitted[0].radius > 5.0);

        pass.execute(&renderer);

        let rendered = renderer.deferred_frame().cascades();
        assert_eq!(rendered.len(), fitted.len());
        assert!(
            rendered[0].radius > 5.0,
            "the software frame must fit prisms, not a needle: {}",
            rendered[0].radius
        );
        for (rendered, fitted) in rendered.iter().zip(&fitted) {
            assert_eq!(rendered.split_near, fitted.split_near);
            assert_eq!(rendered.split_far, fitted.split_far);
            assert_eq!(rendered.radius, fitted.radius);
            assert_eq!(
                rendered.view_projection, fitted.view_projection,
                "cascade {} differs between the pass and the executed frame",
                fitted.index
            );
        }
    }

    #[test]
    fn scene_bounds_are_forwarded_to_the_fit() {
        let bounds = (Vec3::splat(-5.0), Vec3::splat(5.0));
        let mut pass = ShadowPass::new(512, 2).with_scene_bounds(bounds.0, bounds.1);
        assert_eq!(pass.scene_bounds(), Some(bounds));

        let camera = camera();
        pass.update_from_camera(&camera, Vec3::new(0.0, -1.0, 0.0));
        assert_eq!(pass.cascades().len(), 2);

        pass = pass.without_scene_bounds();
        assert_eq!(pass.scene_bounds(), None);
    }

    // -- Geometry pass: skinned object wiring ------------------------------

    /// G-buffer contents of one frame, as exact bits, for pixel-equality pins.
    type GbufferSnapshot = (
        Vec<[u32; 4]>,
        Vec<[u32; 4]>,
        Vec<[u32; 4]>,
        Vec<u32>,
        usize,
    );

    fn gbuffer_snapshot(renderer: &Renderer) -> GbufferSnapshot {
        let frame = renderer.deferred_frame();
        let gbuffer = frame.gbuffer.read();
        let exact = |p: Vec4| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits(), p.w.to_bits()];
        (
            gbuffer.albedo.pixels.iter().map(|p| exact(*p)).collect(),
            gbuffer.normal.pixels.iter().map(|p| exact(*p)).collect(),
            gbuffer.position.pixels.iter().map(|p| exact(*p)).collect(),
            gbuffer.depth.depth.iter().map(|d| d.to_bits()).collect(),
            gbuffer.occupied(),
        )
    }

    /// A camera-facing quad whose vertices are fully influenced by bone 0.
    fn influenced_quad() -> Mesh {
        let vertex = |x: f32, y: f32| {
            let mut vertex = Vertex::new(Vec3::new(x, y, 0.0)).with_normal(Vec3::FORWARD);
            vertex.bone_indices = [0, 0, 0, 0];
            vertex.bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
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

    /// Camera at +Z looking at the origin, so a quad at the origin is in view.
    fn facing_camera() -> Camera {
        let mut camera = Camera::new_perspective(
            Vec3::new(0.0, 0.0, 5.0),
            60f32.to_radians(),
            0.1,
            100.0,
        );
        camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::UP);
        camera.projection_matrix = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        camera.view_projection_matrix = camera.projection_matrix * camera.view_matrix;
        camera
    }

    fn skinned_scene() -> (Renderer, Mesh, Material) {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(facing_camera());
        (
            renderer,
            influenced_quad(),
            Material::new("skin").with_base_color(Vec4::new(1.0, 0.2, 0.1, 1.0)),
        )
    }

    /// Keeps `for_each_object`'s "no objects" fallback out of a skinned scene:
    /// with an empty ordinary object list the fallback draws every registered
    /// mesh at identity, adding a second, unskinned copy of the skinned mesh.
    fn suppress_mesh_fallback(renderer: &Renderer) {
        let empty = renderer.register_mesh(Mesh::new("fallback-suppressor"));
        renderer.add_object(RenderObject::new(empty, Mat4::identity()));
    }

    /// An object registered through the skinned list reaches the G-buffer
    /// through [`Renderer::render`] with exactly the pixels a direct
    /// `submit_skinned` produces through the geometry pass.
    #[test]
    fn render_submits_the_skinned_object_list_like_a_direct_submit() {
        let (listed, mesh, material) = skinned_scene();
        suppress_mesh_fallback(&listed);
        let mesh_id = listed.register_mesh(mesh.clone());
        let material_id = listed.register_material(material.clone());
        let transform = Mat4::translation(Vec3::new(0.25, 0.0, 0.0));
        let palette = vec![Mat4::translation(Vec3::new(0.0, 0.5, 0.0))];
        listed.add_skinned_object(
            SkinnedRenderObject::new(mesh_id, transform)
                .with_material(material_id)
                .with_bone_palette(palette.clone()),
        );

        listed.add_render_pass(Box::new(GeometryPass::new()));
        listed.render();
        assert_eq!(listed.deferred_frame().skinned_count(), 1);
        let listed_image = gbuffer_snapshot(&listed);

        let (direct, _, _) = skinned_scene();
        suppress_mesh_fallback(&direct);
        let frame = direct.deferred_frame();
        frame.submit_skinned(
            SkinnedObject::new(mesh, transform)
                .with_material(material)
                .with_bone_palette(palette),
        );
        GeometryPass::new().execute(&direct);
        let direct_image = gbuffer_snapshot(&direct);

        assert_eq!(
            listed_image, direct_image,
            "the skinned object list must draw the same pixels as a direct submit"
        );
        assert!(
            listed_image.4 > 100,
            "the posed quad must cover pixels, got {}",
            listed_image.4
        );
    }

    /// Running the full pipeline twice draws the skinned list once per frame:
    /// [`Renderer::render`] rebuilds the append-only queue before the passes.
    #[test]
    fn render_rebuilds_the_skinned_queue_every_frame() {
        let (renderer, mesh, material) = skinned_scene();
        suppress_mesh_fallback(&renderer);
        let mesh_id = renderer.register_mesh(mesh);
        let material_id = renderer.register_material(material);
        renderer.add_skinned_object(
            SkinnedRenderObject::new(mesh_id, Mat4::identity()).with_material(material_id),
        );
        renderer.add_render_pass(Box::new(GeometryPass::new()));

        renderer.render();
        let frame = renderer.deferred_frame();
        assert_eq!(frame.skinned_count(), 1);
        let first_frame = gbuffer_snapshot(&renderer);

        renderer.render();
        assert_eq!(
            frame.skinned_count(),
            1,
            "a second frame must not append the same skinned list again"
        );
        assert_eq!(
            gbuffer_snapshot(&renderer),
            first_frame,
            "the second frame must draw the same pixels, not the object twice"
        );
    }

    /// The first `render` leaves a caller's direct `submit_skinned` draw
    /// queued (the documented low-level API, unchanged from the old
    /// pass-level ownership); every later frame rebuilds the queue from the
    /// renderer's list instead of appending to it again.
    #[test]
    fn first_render_keeps_direct_submits_and_later_frames_rebuild() {
        let (renderer, mesh, material) = skinned_scene();
        suppress_mesh_fallback(&renderer);
        let frame = renderer.deferred_frame();
        frame.submit_skinned(SkinnedObject::new(mesh, Mat4::identity()).with_material(material));
        renderer.add_render_pass(Box::new(GeometryPass::new()));

        renderer.render();
        assert_eq!(
            frame.skinned_count(),
            1,
            "the first frame keeps the caller's direct submit"
        );

        renderer.render();
        assert_eq!(
            frame.skinned_count(),
            0,
            "the second frame rebuilds the queue from the renderer's empty list"
        );
    }

    /// The documented low-level API is unchanged for callers that never use
    /// [`Renderer::render`]: a direct `submit_skinned` draw is consumed by the
    /// geometry pass, which neither clears nor appends to the caller's queue.
    #[test]
    fn direct_submit_reaches_the_gbuffer_without_render() {
        let (renderer, mesh, material) = skinned_scene();
        suppress_mesh_fallback(&renderer);
        let frame = renderer.deferred_frame();
        frame.submit_skinned(SkinnedObject::new(mesh, Mat4::identity()).with_material(material));

        GeometryPass::new().execute(&renderer);

        assert_eq!(
            frame.skinned_count(),
            1,
            "the pass must not touch the caller's queue"
        );
        assert!(
            gbuffer_snapshot(&renderer).4 > 100,
            "the direct draw must reach the G-buffer"
        );
    }

    /// Shadow map contents as exact depth bits plus the number of covered
    /// texels, over every cascade.
    fn shadow_snapshot(renderer: &Renderer) -> (Vec<u32>, usize) {
        let frame = renderer.deferred_frame();
        let shadow = frame.shadow.read();
        let mut depths = Vec::new();
        let mut covered = 0;
        for map in shadow.maps() {
            depths.extend(map.depth.iter().map(|depth| depth.to_bits()));
            covered += map.depth.iter().filter(|depth| **depth < 1.0).count();
        }
        (depths, covered)
    }

    /// A collinear triangle spans the shadow fit's bounds but rasterises no
    /// texel, so it pins the light volume while a skinned caster moves inside
    /// it.
    fn bounds_anchor() -> Mesh {
        Mesh::new("bounds-anchor").with_vertices(vec![
            Vertex::new(Vec3::new(-10.0, 0.0, 0.0)),
            Vertex::new(Vec3::ZERO),
            Vertex::new(Vec3::new(10.0, 0.0, 0.0)),
        ])
    }

    /// Camera at +Z looking at the origin, far enough back that a quad moving
    /// between x = -4 and x = 4 stays in view.
    fn shadow_camera() -> Camera {
        let mut camera = Camera::new_perspective(
            Vec3::new(0.0, 0.0, 10.0),
            60f32.to_radians(),
            0.1,
            100.0,
        );
        camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::UP);
        camera.projection_matrix = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        camera.view_projection_matrix = camera.projection_matrix * camera.view_matrix;
        camera
    }

    /// A scene whose shadow volume is pinned by [`bounds_anchor`] and whose
    /// pipeline is the production `ShadowPass -> GeometryPass` order with
    /// `cascade_count` cascades. The single-map directional path (one cascade)
    /// and the cascaded path both rasterise skinned casters with their pose.
    fn shadow_scene(cascade_count: u32) -> (Renderer, u32) {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(shadow_camera());
        renderer.add_light(
            Light::new("sun", LightType::Directional)
                .with_shadows(true)
                .with_direction(Vec3::new(0.4, -1.0, 0.3)),
        );
        let anchor = renderer.register_mesh(bounds_anchor());
        renderer.add_object(RenderObject::new(anchor, Mat4::identity()));
        let mesh = renderer.register_mesh(influenced_quad());
        renderer.add_render_pass(Box::new(ShadowPass::new(256, cascade_count)));
        renderer.add_render_pass(Box::new(GeometryPass::new()));
        (renderer, mesh)
    }

    /// A skinned caster that moves between two frames casts its shadow where
    /// its geometry is drawn in the SAME frame, not one frame later - on the
    /// single-map directional path and on the cascaded path alike.
    #[test]
    fn skinned_shadow_matches_its_geometry_in_the_same_frame() {
        let at = |x: f32| Mat4::translation(Vec3::new(x, 0.0, 0.0));
        let moved = at(4.0);

        // One cascade is the single-map directional path; two is cascaded.
        for cascade_count in [1u32, 2] {
            // Frame 1 at the left, then move right and render frame 2.
            let (moving, mesh) = shadow_scene(cascade_count);
            moving.add_skinned_object(SkinnedRenderObject::new(mesh, at(-4.0)));
            moving.render();
            moving.remove_skinned_object(0);
            moving.add_skinned_object(SkinnedRenderObject::new(mesh, moved));
            moving.render();

            // Reference: the object has been at the target position for both
            // frames, so its queue never held the old position.
            let (reference, mesh) = shadow_scene(cascade_count);
            reference.add_skinned_object(SkinnedRenderObject::new(mesh, moved));
            reference.render();
            reference.render();

            let (moving_depths, moving_covered) = shadow_snapshot(&moving);
            let (reference_depths, reference_covered) = shadow_snapshot(&reference);
            assert!(
                reference_covered > 0,
                "the reference shadow must cover texels (cascades {cascade_count})"
            );
            assert_eq!(moving_depths.len(), reference_depths.len());
            if let Some(index) = moving_depths
                .iter()
                .zip(&reference_depths)
                .position(|(a, b)| a != b)
            {
                panic!(
                    "the second frame's shadow must be the moved object's, not the first \
                     frame's (cascades {cascade_count}): texel {index} is {} instead of {}",
                    moving_depths[index], reference_depths[index]
                );
            }

            // Probe: the texel under the object's current position is covered.
            let frame = moving.deferred_frame();
            let shadow = frame.shadow.read();
            let mut covered = false;
            for map in shadow.maps() {
                let Some((u, v, _)) = map.project(Vec3::new(4.0, 0.0, 0.0)) else {
                    continue;
                };
                let texel = map.get((u * map.size as f32) as u32, (v * map.size as f32) as u32);
                covered |= texel < 1.0;
            }
            assert!(
                covered,
                "the shadow must cover the object's current position (cascades {cascade_count})"
            );
            assert!(
                moving_covered > 0,
                "the moving shadow must cover texels (cascades {cascade_count})"
            );
        }
    }

    /// A pass-local shadow map size that disagrees with the renderer's
    /// `RenderConfig` must not resize the shared frame.
    ///
    /// `Renderer::deferred_frame` sizes the frame (and its maps) from the
    /// config and replaces the whole target set when the size differs. The
    /// shadow pass used to render at `ShadowPass::shadow_map_size`, so a
    /// mismatch resized the maps and the next pass's `deferred_frame()` call
    /// silently dropped the skinned queue and every shadow map already
    /// rendered for that frame. The frame's size is now the single source, and
    /// this pins target identity, the skinned queue and the rendered maps
    /// across one full pass sequence for both a matching and a mismatched
    /// pass.
    #[test]
    fn shadow_map_size_mismatch_cannot_recreate_the_frame_mid_render() {
        for pass_size in [256u32, 1024] {
            let renderer = Renderer::new(RenderConfig {
                width: 64,
                height: 64,
                shadow_map_size: 256,
                ..RenderConfig::default()
            });
            renderer.add_camera(shadow_camera());
            renderer.add_light(
                Light::new("sun", LightType::Directional)
                    .with_shadows(true)
                    .with_direction(Vec3::new(0.4, -1.0, 0.3)),
            );
            let anchor = renderer.register_mesh(bounds_anchor());
            renderer.add_object(RenderObject::new(anchor, Mat4::identity()));
            // The skinned path takes the mesh itself, not a registered id.
            let mesh = influenced_quad();

            let frame = renderer.deferred_frame();
            frame.submit_skinned(SkinnedObject::new(mesh, Mat4::identity()));

            let pass = ShadowPass::new(pass_size, 2);
            assert_eq!(pass.shadow_map_size(), pass_size);
            pass.execute(&renderer);

            // The target set every later pass shares must still be the one
            // sized from the renderer's config, not the pass's request.
            assert_eq!(
                frame.shadow.read().size,
                256,
                "pass size {pass_size}: execute resized the shared frame's maps"
            );
            let shadowed = shadow_snapshot(&renderer);
            assert!(
                shadowed.1 > 0,
                "pass size {pass_size}: the shadow pass must render the skinned caster"
            );
            assert_eq!(
                renderer.deferred_frame().shadow.read().size,
                256,
                "pass size {pass_size}: the frame keeps the renderer's map size"
            );

            // The rest of the production pipeline asks the renderer for the
            // frame again.
            GeometryPass::new().execute(&renderer);
            LightingPass::new().execute(&renderer);
            PostProcessPass::new().execute(&renderer);

            let after = renderer.deferred_frame();
            assert!(
                std::sync::Arc::ptr_eq(&frame, &after),
                "pass size {pass_size}: a pass recreated the frame mid-render"
            );
            assert_eq!(
                after.skinned_count(),
                1,
                "pass size {pass_size}: the skinned queue must survive the frame"
            );
            assert_eq!(
                shadow_snapshot(&renderer),
                shadowed,
                "pass size {pass_size}: the shadow maps rendered for this frame must survive"
            );
        }
    }

    /// Without skinned objects the pass renders exactly the unskinned scene
    /// and queues nothing.
    #[test]
    fn geometry_pass_keeps_the_unskinned_path_unchanged() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(facing_camera());
        let mesh = renderer.register_mesh(influenced_quad());
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()));

        let frame = renderer.deferred_frame();
        frame.render_geometry(&renderer);
        let direct_image = gbuffer_snapshot(&renderer);

        GeometryPass::new().execute(&renderer);
        assert_eq!(frame.skinned_count(), 0, "no skinned draw is invented");
        assert_eq!(
            gbuffer_snapshot(&renderer),
            direct_image,
            "the unskinned path must render the same image through the pass"
        );
    }

    /// Culling is scoped to the camera geometry submission: in the production
    /// `ShadowPass -> GeometryPass` order a caster behind the camera is not
    /// submitted for geometry (and counted exactly once) while its shadow is
    /// still cast, and neither pass leaks the caller's flag.
    #[test]
    fn culling_is_scoped_to_the_geometry_submission() {
        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        renderer.add_camera(shadow_camera());
        renderer.add_light(
            Light::new("sun", LightType::Directional)
                .with_shadows(true)
                .with_direction(Vec3::new(0.0, 0.0, -1.0)),
        );
        let mesh = renderer.register_mesh(influenced_quad());
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()));
        // Behind the camera (at z = 10 looking down -Z) but inside the light
        // volume, which is fitted around every caster.
        renderer.add_object(RenderObject::new(
            mesh,
            Mat4::translation(Vec3::new(3.0, 0.0, 20.0)),
        ));

        // Leave culling on: each pass must scope it itself and restore it.
        renderer.set_culling_enabled(true);
        ShadowPass::new(256, 1).execute(&renderer);
        assert!(
            renderer.culling_enabled(),
            "the shadow pass must restore the caller's flag"
        );
        {
            let frame = renderer.deferred_frame();
            let shadow = frame.shadow.read();
            let map = shadow.first();
            let (u, v, _) = map
                .project(Vec3::new(3.0, 0.0, 20.0))
                .expect("the behind-the-camera caster must be inside the light volume");
            let texel = map.get((u * map.size as f32) as u32, (v * map.size as f32) as u32);
            assert!(
                texel < 1.0,
                "the caster behind the camera cast no shadow: texel depth {texel}"
            );
        }

        GeometryPass::new().execute(&renderer);
        assert!(
            renderer.culling_enabled(),
            "the geometry pass must restore the caller's flag"
        );
        assert_eq!(
            renderer.cull_stats(),
            CullStats { tested: 2, culled: 1, visible: 1 },
            "exactly the behind-the-camera object is rejected, once"
        );
    }
}
