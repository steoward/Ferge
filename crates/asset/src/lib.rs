//! glTF 2.0 asset loading, including the binary container (GLB).
//!
//! Only a hand-written JSON reader is used — no `serde`, no external crate.
//! glTF documents are small (a few hundred kilobytes at most, and the heavy
//! data lives in the binary buffers), so the fact that this reader is O(n²) in
//! the number of object members is irrelevant in practice.
//!
//! The loader covers what an engine actually needs to render a skinned mesh:
//! accessors, bufferViews, buffers, meshes (positions, normals, uvs, joints,
//! weights), skins, and animation samplers/channels. Cameras are parsed and
//! kept as node references. What is *not* implemented is reported as
//! [`LoadError::Unsupported`] instead of being silently ignored: sparse-accessor
//! substitution fails the load rather than decoding base data as dense, and
//! external buffer URIs are never fetched.

pub mod async_streamer;
pub mod glb;
pub mod json;
pub mod model;
pub mod loader;
pub mod rpf;
pub mod rsc7;
pub mod rage;
pub mod rage_bridge;
pub mod gta;
pub mod ped_assembler;
pub mod ptfx;
pub mod smart_streamer;
pub mod texture;
pub mod vfs;
pub mod ycd;

pub use glb::{GlbHeader, GlbChunk, read_glb_chunks};
pub use json::{JsonValue, parse_json, JsonError};
pub use model::{
    GltfDocument, GltfAsset, GltfScene, GltfNode, GltfMesh, GltfPrimitive,
    GltfAccessor, GltfBufferView, GltfBuffer, GltfMaterial, GltfMaterialExtras, GltfSkin,
    GltfAnimation, GltfAnimationSampler, GltfAnimationChannel, GltfTexture,
    ComponentType, AccessorType, Interpolation as GltfInterpolation, TargetPath,
};
pub use loader::{load_glb, load_gltf_from_bytes, LoadError, LoadedModel};
pub use glb::GlbError;
pub use rpf::{
    RpfArchive, RpfEntry, RpfDirectoryEntry, RpfBinaryFileEntry, RpfResourceFileEntry,
    RpfEncryption, RpfError, create_synthetic_rpf, RPF7_MAGIC, RPF7_SECTOR_SIZE,
};
pub use rsc7::{
    Rsc7Header, Rsc7VirtualAllocation, Rsc7PrimitiveType, Rsc7VertexChannelType,
    Rsc7VertexChannelSemantic, Rsc7VertexChannel, Rsc7VertexDeclaration,
    Rsc7Vertex, Rsc7Geometry, Rsc7Mesh, Rsc7LodModel, Rsc7Shader, Rsc7ShaderGroup,
    Rsc7Drawable, Rsc7Error, Rsc7ArchiveExtractor,
    create_synthetic_rsc7_drawable,
    RSC7_MAGIC, RSC7_ALT_MAGIC, RSC7_VERSION_DRAWABLE, RSC7_SYSTEM_BASE, RSC7_GRAPHICS_BASE,
};
pub use gta::{
    GtaVertex, GtaVehicleModel, GtaAssetPipeline,
    build_authentic_adder_supercar, build_authentic_police_interceptor,
};
pub use rage::{
    RageImage, RageHeader, RageError, RageDrawable, RageDrawableDictionary, RagePedDrawable,
    RageGeometry, RageShader, RageBound, RageVertex, RageSkeleton, RageBone, RageMorphTarget,
    RageTexture, RageTextureDictionary,
    BoneChannelMask, BoneFamily, VertexDeclaration, VertexChannel, VertexSemantic, VertexFormat,
    RAGE_SYSTEM_BASE, RAGE_GRAPHICS_BASE, RAGE_PAGE_SIZE, RSC7_HEADER_SIZE, scan_bone_names,
    scan_facial_targets,
};
pub use rage_bridge::{rage_skeleton, rage_skin, skin_is_normalised, skin_weight_total};
pub use ptfx::{
    classify_ptfx_name, detect_keyframe_runs, detect_vector_keyframe_runs, scan_ptfx_name_pool,
    PtfxChannel, PtfxCurve, PtfxDictionary, PtfxEffect, PtfxEmitter, PtfxError, PtfxKeyframe,
    PtfxNameKind, PtfxRule, PtfxVectorKeyframe,
};
pub use ped_assembler::{
    AssembledPed, PedAssembler, PedComponentType, PedMaterial, PedMaterialBinding, PedPartMesh,
    PedPartSource,
};
pub use texture::{
    TextureRgba, generate_and_save_all_textures,
    generate_highway_asphalt_2048, generate_jersey_barrier_1024,
    generate_adder_atlas_2048, generate_police_atlas_2048,
    generate_skyscraper_facade_2048, generate_gantry_signs_1024,
    generate_prologue_vault_suite_2048, generate_prologue_character_atlas_2048,
    generate_ludendorff_snow_suite_2048,
};
pub use vfs::{VirtualFileSystem, VfsError};
pub use ycd::{
    jenkins_one_at_a_time, expected_frame_count, YcdChunkHeader, YcdClip, YcdDictionary, YcdError,
    YCD_CHUNK_HEADER_SIZE, YCD_FRAMES_PER_SECOND, YCD_HASH_ENTRY_SIZE, YCD_ROOT_SIZE,
};
pub use async_streamer::{AsyncStreamer, CompletedRead, ReadPriority, ReadRequest};

/// Test-only allocation probe shared by every asset test module.
///
/// Rust allows exactly one `#[global_allocator]` per binary, so it lives here
/// instead of inside one module's tests (the RPF sweep used to own it, which
/// kept the GLB sweep from metering peak heap). Counting is per thread, so
/// tests running in parallel are unaffected.
#[cfg(test)]
pub(crate) mod test_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Allocator that tracks live heap bytes, their peak, and the number of
    /// allocations, all per thread.
    struct PeakAllocator;

    thread_local! {
        static LIVE_BYTES: Cell<usize> = const { Cell::new(0) };
        static PEAK_BYTES: Cell<usize> = const { Cell::new(0) };
        static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    }

    fn note_alloc(size: usize) {
        let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        let _ = LIVE_BYTES.try_with(|live| {
            let now = live.get() + size;
            live.set(now);
            let _ = PEAK_BYTES.try_with(|peak| peak.set(peak.get().max(now)));
        });
    }

    fn note_dealloc(size: usize) {
        let _ = LIVE_BYTES.try_with(|live| live.set(live.get().saturating_sub(size)));
    }

    unsafe impl GlobalAlloc for PeakAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let pointer = System.alloc(layout);
            if !pointer.is_null() {
                note_alloc(layout.size());
            }
            pointer
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let pointer = System.alloc_zeroed(layout);
            if !pointer.is_null() {
                note_alloc(layout.size());
            }
            pointer
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let new_pointer = System.realloc(pointer, layout, new_size);
            if !new_pointer.is_null() {
                note_dealloc(layout.size());
                note_alloc(new_size);
            }
            new_pointer
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            note_dealloc(layout.size());
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static ALLOCATOR: PeakAllocator = PeakAllocator;

    /// Runs `work` and returns its value with the peak heap bytes it allocated
    /// on this thread above what was already live.
    pub(crate) fn measure_peak<T>(work: impl FnOnce() -> T) -> (T, usize) {
        let baseline = LIVE_BYTES.with(Cell::get);
        PEAK_BYTES.with(|peak| peak.set(baseline));
        let value = work();
        let peak = PEAK_BYTES.with(Cell::get);
        (value, peak.saturating_sub(baseline))
    }

    /// Runs `work` and returns its value with the number of heap allocations
    /// it made on this thread.
    pub(crate) fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, usize) {
        ALLOCATIONS.with(|count| count.set(0));
        let value = work();
        (value, ALLOCATIONS.with(Cell::get))
    }
}
