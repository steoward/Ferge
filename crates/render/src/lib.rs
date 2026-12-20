//! Ferge renderer: cameras, meshes, materials, shaders and the deferred
//! software/GPU pipelines.
//!
//! # Public surface
//!
//! Module paths are canonical: every public item stays reachable as
//! `ow_render::<module>::<item>`. The crate root additionally re-exports each
//! subsystem's primary types and, once a family is represented there, its
//! remaining public types and free helpers too (the particle instancing types
//! beside `Particle`, `compute_tangents_into` beside `compute_tangents`,
//! `GlError` beside `GpuMesh`). A caller of a root type meets its siblings in
//! that type's fields, methods and results, so they live at the root as well.
//!
//! Not re-exported on purpose: the GLSL validation/diagnostic machinery, the
//! software rasterizer's vertex stages and the low-level [`gpu_deferred`]
//! pipeline stay module-qualified (`gpu_deferred` is not represented at the
//! root at all). Where two modules define the same name only one can be at the
//! root: `TextureFormat` there is [`texture_streamer::TextureFormat`], while
//! the material texture format stays [`material::TextureFormat`].
//!
//! A re-export is an additive alias - removing one would break callers that
//! use the root path - so the surface only grows.

pub mod camera;
pub mod mesh;
pub mod material;
pub mod shader;
pub mod light;
pub mod renderer;
pub mod deferred;
pub mod gpu_deferred;
pub mod pass;
pub mod texture_streamer;
pub mod particles;
pub mod rasterizer;
pub mod gpu_mesh;
pub mod shadow_map;
pub mod pbr_pipeline;

pub use camera::{Camera, CameraType, Viewport};
pub use mesh::{
    Mesh, Vertex, IndexBuffer, VertexBuffer, compute_tangents, compute_tangents_into,
};
pub use material::{Material, MaterialProperty, Texture};
pub use gpu_mesh::{GpuMesh, MeshBatch, InstancedMeshBatch, GlError};
pub use shadow_map::{ShadowMapFbo, Cascade, CascadeConfig, CascadeParams};
pub use pbr_pipeline::{MODERN_PBR_VERTEX_SHADER, MODERN_PBR_FRAGMENT_SHADER};
pub use shader::{
    Shader, ShaderStage, ShaderProgram, Uniform, UniformType,
    PBR_VERTEX_SHADER, PBR_FRAGMENT_SHADER,
    SKY_DOME_VERTEX_SHADER, SKY_DOME_FRAGMENT_SHADER,
    GROUND_SHADOW_VERTEX_SHADER, GROUND_SHADOW_FRAGMENT_SHADER,
};
pub use light::{Light, LightType, LightParams, DirectionalLight, PointLight, SpotLight};
pub use renderer::{
    Renderer, RenderConfig, RenderStats, RenderObject, SkinnedRenderObject,
    MeshLod, LodMetric, MeshLodGroup, ObjectInstance, ObjectBatchKey, ObjectDrawBatch,
    ObjectBatch, ObjectHistory, ObjectFrame, Frustum, CullStats, FRUSTUM_PLANES,
};
pub use deferred::{
    DeferredFrame, SkinnedObject, GBuffer, ShadowMap, CubeShadowMap, RenderTarget, DepthTarget,
    PostTargets, FogSettings, ShadowCascades, MaterialScalar, BLOOM_MIPS,
    cube_face_uv, select_cascade_position, shadow_normal_offset, cube_face_texel_world,
    perspective_texel_world, cascade_shadow_parameters, material_scalar_property, wrinkle_strength,
    skin_vertex,
};
pub use pass::{
    RenderPass, RenderPassType, ShadowPass, GeometryPass, LightingPass, PostProcessPass,
    PostProcessEffect,
};
pub use texture_streamer::{
    TextureStreamer, StreamableTexture, TextureId, TextureFormat, TextureStreamingStats,
};
pub use particles::{
    Particle, ParticleEmitterConfig, ParticleSystem, ParticleVertex,
    ParticleInstance, ParticleQuadVertex, ParticleBatch,
    sort_instances_back_to_front, batch_instances,
};
pub use rasterizer::{
    FrameBuffer, Rasterizer, SoftwareRasterPass, DepthTest, ShadingModel, CullMode,
    RasterizerStats, rgba_to_u32, u32_to_rgba, vec4_to_u32, u32_to_vec4,
};

/// Test-only allocation probe shared by every render test module.
///
/// Rust allows exactly one `#[global_allocator]` per binary, so it lives here
/// instead of inside one module's tests (`deferred.rs` used to own it, which
/// kept `particles.rs` from counting real allocations). Counting is per thread
/// and off until a test enables it, so other tests running in parallel are
/// unaffected.
#[cfg(test)]
pub(crate) mod test_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct CountingAllocator;

    thread_local! {
        static ALLOCATION_COUNT: Cell<usize> = const { Cell::new(0) };
        static LARGEST_ALLOCATION: Cell<usize> = const { Cell::new(0) };
        static COUNT_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    }

    fn note_allocation(size: usize) {
        let _ = COUNT_ALLOCATIONS.try_with(|counting| {
            if counting.get() {
                let _ = ALLOCATION_COUNT.try_with(|count| count.set(count.get() + 1));
                let _ = LARGEST_ALLOCATION.try_with(|largest| largest.set(largest.get().max(size)));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_allocation(layout.size());
            System.alloc(layout)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_allocation(layout.size());
            System.alloc_zeroed(layout)
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_allocation(new_size);
            System.realloc(pointer, layout, new_size)
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;

    /// Heap allocations a measured closure made on this thread, and the size
    /// in bytes of the largest one.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct AllocationStats {
        pub count: usize,
        pub largest: usize,
    }

    /// Runs `work` and returns its value with the allocations it made on this
    /// thread.
    pub(crate) fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, AllocationStats) {
        ALLOCATION_COUNT.with(|count| count.set(0));
        LARGEST_ALLOCATION.with(|largest| largest.set(0));
        COUNT_ALLOCATIONS.with(|counting| counting.set(true));
        let value = work();
        COUNT_ALLOCATIONS.with(|counting| counting.set(false));
        (
            value,
            AllocationStats {
                count: ALLOCATION_COUNT.with(Cell::get),
                largest: LARGEST_ALLOCATION.with(Cell::get),
            },
        )
    }
}

#[cfg(test)]
mod public_surface_tests {
    use super::*;
    use ow_math::Vec3;

    /// The root re-exports resolve to the same items as their module paths.
    ///
    /// This is a compile-time pin: each unqualified name above resolves only
    /// through the corresponding `pub use`, so before the re-exports the
    /// module failed to compile with E0425 ("cannot find type/value in this
    /// scope") for every one of them. The bodies then exercise the items so
    /// the imports cannot be dropped as unused.
    #[test]
    fn root_re_exports_resolve_to_the_same_items_as_their_module_paths() {
        let _: Option<ParticleInstance> = None::<particles::ParticleInstance>;
        let _: Option<ParticleQuadVertex> = None::<particles::ParticleQuadVertex>;
        let _: Option<ParticleBatch> = None::<particles::ParticleBatch>;
        let _: Option<SkinnedRenderObject> = None::<renderer::SkinnedRenderObject>;
        let _: fn(&mut [ParticleInstance], Vec3) = sort_instances_back_to_front;

        let batched: Vec<ParticleBatch> =
            batch_instances(std::iter::empty::<(u32, &ParticleSystem)>(), Vec3::ZERO);
        assert!(batched.is_empty());

        let mut vertices: Vec<Vertex> = Vec::new();
        let mut tangents: Vec<Vec3> = Vec::new();
        let mut bitangents: Vec<Vec3> = Vec::new();
        compute_tangents_into(&mut vertices, &[0, 1, 2], &mut tangents, &mut bitangents);
        assert!(vertices.is_empty() && tangents.is_empty() && bitangents.is_empty());

        let mut batch = ObjectBatch::new();
        let frame: ObjectFrame<'_> = batch.begin();
        assert!(frame.is_empty());
    }

    /// Root-path pin for the rest of the documented surface.
    ///
    /// Every name is imported from the crate root, never from its module, so
    /// deleting one of the `pub use` lines above fails the build with E0432
    /// ("unresolved import") before this test can run. The bindings use each
    /// name so the imports cannot be dropped as unused.
    #[test]
    fn documented_root_surface_is_reachable() {
        use crate::{
            cascade_shadow_parameters, cube_face_texel_world, cube_face_uv,
            material_scalar_property, perspective_texel_world, select_cascade_position,
            shadow_normal_offset, skin_vertex, wrinkle_strength, Cascade, CascadeConfig,
            CascadeParams, CubeShadowMap, CullStats, FogSettings, Frustum, GlError,
            InstancedMeshBatch, LightParams, LodMetric, MaterialScalar, MeshBatch, MeshLod,
            MeshLodGroup, ObjectBatchKey, ObjectDrawBatch, ObjectHistory, ObjectInstance,
            PostProcessEffect, ShadowCascades, SkinnedObject, Uniform, UniformType,
            FRUSTUM_PLANES,
        };

        let _: Option<Frustum> = None;
        let _: Option<CullStats> = None;
        assert_eq!(FRUSTUM_PLANES, 6);
        let frustum = Frustum::everything();
        assert!(frustum.intersects_sphere(Vec3::ZERO, 0.0));
        assert_eq!(frustum.planes().len(), FRUSTUM_PLANES);

        let _: Option<MeshBatch> = None;
        let _: Option<InstancedMeshBatch> = None;
        let _: Option<GlError> = None;
        let _: Option<LightParams> = None;
        let _: Option<MeshLod> = None;
        let _: Option<LodMetric> = None;
        let _: Option<MeshLodGroup> = None;
        let _: Option<ObjectInstance> = None;
        let _: Option<ObjectBatchKey> = None;
        let _: Option<ObjectDrawBatch> = None;
        let _: Option<ObjectHistory> = None;
        let _: Option<PostProcessEffect> = None;
        let _: Option<Cascade> = None;
        let _: Option<CascadeConfig> = None;
        let _: Option<CascadeParams> = None;
        let _: Option<CubeShadowMap> = None;
        let _: Option<FogSettings> = None;
        let _: Option<ShadowCascades> = None;
        let _: Option<SkinnedObject> = None;
        let _: Option<MaterialScalar> = None;
        let _: Option<Uniform> = None;
        let _: Option<UniformType> = None;

        let _: fn(Vec3) -> (usize, f32, f32) = cube_face_uv;
        let _: fn(&[Cascade], f32) -> Option<usize> = select_cascade_position;
        let _: fn(f32) -> f32 = shadow_normal_offset;
        let _: fn(u32, f32) -> f32 = cube_face_texel_world;
        let _: fn(f32, u32, f32) -> f32 = perspective_texel_world;
        let _: fn(&Cascade, u32, f32) -> (f32, f32) = cascade_shadow_parameters;
        let _: fn(&Material, &str) -> MaterialScalar = material_scalar_property;
        let _: fn(&Material) -> f32 = wrinkle_strength;
        let _: fn(&ObjectBatch) -> &ObjectHistory = ObjectBatch::history;
        let _: fn(Mesh, ow_math::Mat4) -> SkinnedObject = SkinnedObject::new;
        let _: fn(&Vertex, &[ow_math::Mat4]) -> Vertex = skin_vertex;

        let mut history = ObjectHistory::new();
        assert!(history.is_empty());
        assert!(history.track(7, ow_math::Mat4::identity()).is_none());
        history.end_frame();
        assert!(history.get(7).is_some());

        let skinned = SkinnedObject::new(Mesh::new("pin"), ow_math::Mat4::identity());
        assert!(skinned.world_bounds().is_none());

        let vertex = Vertex::new(Vec3::ZERO);
        let identity = [ow_math::Mat4::identity()];
        assert_eq!(skin_vertex(&vertex, &identity).position, Vec3::ZERO);
    }
}
