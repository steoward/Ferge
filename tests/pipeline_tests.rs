//! End-to-end cross-subsystem integration tests.
//!
//! Each test drives one pipeline through every subsystem it touches:
//!
//! 1. RAGE asset decoding -> animation skinning -> render mesh.
//! 2. Terrain chunk -> streaming manager -> physics heightfield.
//! 3. Script bytecode VM -> fiber scheduler (including a frame wait).
//! 4. Audio voices -> occlusion -> reverb zones -> software mixer.
//!
//! Everything is synthetic and deterministic, so the tests run without game
//! assets, a window, a GPU or an audio device.

use std::sync::{Arc, Mutex};

use ow_animation::clip::{AnimationClip, WrapMode};
use ow_animation::skeleton::local_to_model;
use ow_animation::skinning::{apply_skinning, compute_skinning_matrices, total_warp};
use ow_animation::track::{Interpolation, Keyframe, TransformTrack};
use ow_animation::{Skin, Skeleton};
use ow_asset::rage::{
    BoneChannelMask, RageBone, RageDrawable, RageGeometry, RageImage, RageSkeleton, RageVertex,
    VertexSemantic, RAGE_GRAPHICS_BASE, RAGE_PAGE_SIZE, RAGE_SYSTEM_BASE, RSC7_MAGIC,
    RSC7_VERSION_DRAWABLE,
};
use ow_asset::rage_bridge::{rage_skeleton, rage_skin, skin_is_normalised, skin_weight_total};
use ow_asset::rsc7::{create_synthetic_rsc7_drawable, Rsc7Drawable};
use ow_audio::mixer::{occlusion_effect, OcclusionParams};
use ow_audio::reverb_zone::ReverbZone;
use ow_audio::sound::{PlaybackMode, Sound, SoundFormat};
use ow_audio::{AudioConfig, AudioSystem};
use ow_gameplay::script::{
    Instruction, NativeContext, NativeRegistry, ScriptManager, ScriptProgramBuilder, ScriptValue,
    ScriptVm,
};
use ow_math::{Quat, Vec2, Vec3, Vec4};
use ow_physics::{Heightfield, Ray};
use ow_render::mesh::{Mesh, Vertex};
use ow_world::streaming::{SectorId, StreamingBudget, StreamingConfig};
use ow_world::terrain::{TerrainChunk, TerrainStreamer};

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Asserts two floats are within `epsilon` of each other.
fn approx(a: f32, b: f32, epsilon: f32, what: &str) {
    assert!(
        (a - b).abs() <= epsilon,
        "{what}: {a} != {b} (epsilon {epsilon})"
    );
}

/// Wraps `payload` in raw-DEFLATE *stored* blocks.
///
/// Stored blocks are valid DEFLATE without any compression, which lets the
/// tests build decodable RSC7 containers with nothing but `std` (the asset
/// crate's own inflater accepts them like any other stream).
fn stored_deflate(payload: &[u8]) -> Vec<u8> {
    assert!(!payload.is_empty(), "an empty payload needs no blocks");
    let mut out = Vec::with_capacity(payload.len() + payload.len() / 0xFFFF * 5 + 5);
    let mut offset = 0;
    while offset < payload.len() {
        let len = (payload.len() - offset).min(0xFFFF);
        let final_block = offset + len == payload.len();
        out.push(if final_block { 0x01 } else { 0x00 });
        let len = len as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&payload[offset..offset + len as usize]);
        offset += len as usize;
    }
    out
}

/// Builds a complete RSC7 container (16-byte header + DEFLATE body).
fn rsc7_container(payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&RSC7_MAGIC.to_le_bytes());
    bytes.extend_from_slice(&RSC7_VERSION_DRAWABLE.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&stored_deflate(payload));
    bytes
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_f32(bytes: &mut [u8], offset: usize, value: f32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_vec3(bytes: &mut [u8], offset: usize, value: Vec3) {
    put_f32(bytes, offset, value.x);
    put_f32(bytes, offset + 4, value.y);
    put_f32(bytes, offset + 8, value.z);
}

fn system_pointer(offset: usize) -> u64 {
    RAGE_SYSTEM_BASE + offset as u64
}

fn graphics_pointer(offset: usize) -> u64 {
    RAGE_GRAPHICS_BASE + offset as u64
}

// ---------------------------------------------------------------------------
// 1. Asset -> animation -> render
// ---------------------------------------------------------------------------

/// GTAV1 vertex stride: Position, BlendWeights, BlendIndices, Normal,
/// Colour0, TexCoord0, Tangent.
const GTAV1_STRIDE: usize = 60;
/// Semantic bitmask of the GTAV1 layout.
const GTAV1_FLAGS: u32 = 0x405F;
/// Packed per-semantic format nibbles observed on real GTA V declarations.
const GTAV1_PACKED_FORMATS: u64 = 0x7755_5555_5599_6996;

/// Offset of the synthetic vertex buffer inside the graphics arena.
const SKINNED_VERTEX_DATA: usize = 0x1000;
/// Offset of the synthetic index buffer inside the graphics arena.
const SKINNED_INDEX_DATA: usize = 0x1800;

/// One raw vertex exactly as it is laid out in a GTAV1 vertex buffer.
struct RawVertex {
    position: Vec3,
    weights: [u8; 4],
    indices: [u8; 4],
    normal: Vec3,
    color: [u8; 4],
    uv: Vec2,
    tangent: Vec4,
}

fn raw_vertices() -> Vec<RawVertex> {
    // Four vertices of a quad. Every weight quadruple sums to 255, the
    // normalised byte encoding of a unit skin weight.
    vec![
        RawVertex {
            position: Vec3::new(-1.0, 0.0, -1.0),
            weights: [255, 0, 0, 0],
            indices: [0, 0, 0, 0],
            normal: Vec3::UP,
            color: [255, 0, 0, 255],
            uv: Vec2::new(0.0, 0.0),
            tangent: Vec4::new(1.0, 0.0, 0.0, 1.0),
        },
        RawVertex {
            position: Vec3::new(1.0, 0.0, -1.0),
            weights: [128, 127, 0, 0],
            indices: [0, 1, 0, 0],
            normal: Vec3::new(0.0, 1.0, 0.0),
            color: [0, 255, 0, 255],
            uv: Vec2::new(1.0, 0.0),
            tangent: Vec4::new(0.0, 0.0, 1.0, 1.0),
        },
        RawVertex {
            position: Vec3::new(1.0, 0.0, 1.0),
            weights: [64, 64, 127, 0],
            indices: [0, 1, 2, 0],
            normal: Vec3::new(0.0, 1.0, 0.0),
            color: [0, 0, 255, 255],
            uv: Vec2::new(1.0, 1.0),
            tangent: Vec4::new(-1.0, 0.0, 0.0, 1.0),
        },
        RawVertex {
            position: Vec3::new(-1.0, 0.0, 1.0),
            weights: [64, 64, 64, 63],
            indices: [0, 1, 2, 0],
            normal: Vec3::UP,
            color: [255, 255, 255, 255],
            uv: Vec2::new(0.0, 1.0),
            tangent: Vec4::new(0.0, 0.0, -1.0, 1.0),
        },
    ]
}

fn raw_indices() -> Vec<u16> {
    vec![0, 1, 2, 0, 2, 3]
}

fn write_raw_vertex(bytes: &mut [u8], base: usize, vertex: &RawVertex) {
    put_vec3(bytes, base, vertex.position);
    bytes[base + 12..base + 16].copy_from_slice(&vertex.weights);
    bytes[base + 16..base + 20].copy_from_slice(&vertex.indices);
    put_vec3(bytes, base + 20, vertex.normal);
    bytes[base + 32..base + 36].copy_from_slice(&vertex.color);
    put_f32(bytes, base + 36, vertex.uv.x);
    put_f32(bytes, base + 40, vertex.uv.y);
    put_f32(bytes, base + 44, vertex.tangent.x);
    put_f32(bytes, base + 48, vertex.tangent.y);
    put_f32(bytes, base + 52, vertex.tangent.z);
    put_f32(bytes, base + 56, vertex.tangent.w);
}

/// Builds a page-aligned RAGE memory image holding one skinned drawable.
///
/// The record graph mirrors what the real reader expects: drawable -> LOD
/// array -> LOD list -> LOD -> geometry list -> geometry -> vertex / index
/// buffers -> vertex declaration.
fn synthetic_skinned_payload() -> Vec<u8> {
    let vertices = raw_vertices();
    let indices = raw_indices();
    let mut bytes = vec![0u8; RAGE_PAGE_SIZE * 3];

    // Drawable record at 0x08: LOD array pointer at +0x00.
    put_u64(&mut bytes, 0x08, system_pointer(0x100));

    // LOD array at 0x100 -> LOD list at 0x140.
    put_u64(&mut bytes, 0x100 + 0x10, system_pointer(0x140));
    // LOD list: one LOD record at 0x180, then null.
    put_u64(&mut bytes, 0x140, system_pointer(0x180));
    // LOD record at 0x180 -> geometry list at 0x1C0.
    put_u64(&mut bytes, 0x180 + 0x10, system_pointer(0x1C0));
    // Geometry list: one geometry at 0x200, then null.
    put_u64(&mut bytes, 0x1C0, system_pointer(0x200));

    // Geometry record at 0x200.
    put_u64(&mut bytes, 0x200 + 0x18, system_pointer(0x300)); // vertex buffer
    put_u64(&mut bytes, 0x200 + 0x38, system_pointer(0x380)); // index buffer
    put_u32(&mut bytes, 0x200 + 0x58, indices.len() as u32);
    put_u32(&mut bytes, 0x200 + 0x5C, vertices.len() as u32);

    // Vertex buffer at 0x300.
    put_u16(&mut bytes, 0x300 + 0x08, GTAV1_STRIDE as u16);
    put_u64(&mut bytes, 0x300 + 0x10, graphics_pointer(SKINNED_VERTEX_DATA));
    put_u32(&mut bytes, 0x300 + 0x18, vertices.len() as u32);
    put_u64(&mut bytes, 0x300 + 0x30, system_pointer(0x400)); // declaration

    // Vertex declaration at 0x400.
    put_u32(&mut bytes, 0x400, GTAV1_FLAGS);
    put_u16(&mut bytes, 0x404, GTAV1_STRIDE as u16);
    put_u64(&mut bytes, 0x408, GTAV1_PACKED_FORMATS);

    // Index buffer at 0x380.
    put_u32(&mut bytes, 0x380 + 0x08, indices.len() as u32);
    put_u64(&mut bytes, 0x380 + 0x10, graphics_pointer(SKINNED_INDEX_DATA));

    // Vertex data in the graphics arena.
    for (index, vertex) in vertices.iter().enumerate() {
        write_raw_vertex(&mut bytes, SKINNED_VERTEX_DATA + index * GTAV1_STRIDE, vertex);
    }
    // Index data (16-bit, because the vertex count is far below 65 536).
    for (index, value) in indices.iter().enumerate() {
        put_u16(&mut bytes, SKINNED_INDEX_DATA + index * 2, *value);
    }

    bytes
}

/// Decodes the synthetic skinned drawable through [`RageImage::decode`].
fn synthetic_skinned_image() -> RageImage {
    RageImage::decode(&rsc7_container(&synthetic_skinned_payload()))
        .expect("decode synthetic RAGE resource")
}

fn rage_bone(name: &str, parent_index: i32, translation: Vec3) -> RageBone {
    RageBone {
        name: Some(name.to_string()),
        tag: 0,
        index: 0,
        parent_index,
        sibling_index: -1,
        channel_mask: BoneChannelMask(0),
        translation,
        rotation: Vec4::new(0.0, 0.0, 0.0, 1.0),
        scale: Vec3::ONE,
    }
}

fn synthetic_skeleton() -> RageSkeleton {
    RageSkeleton {
        bones: vec![
            rage_bone("SKEL_ROOT", -1, Vec3::ZERO),
            rage_bone("SKEL_Spine", 0, Vec3::new(0.0, 1.0, 0.0)),
            rage_bone("SKEL_Head", 1, Vec3::new(0.0, 1.0, 0.0)),
        ],
    }
}

fn swing_clip() -> AnimationClip {
    let mut clip = AnimationClip::new("swing").with_wrap_mode(WrapMode::Once);
    clip.add_channel(
        0,
        TransformTrack::new(Interpolation::Linear).with_translation_keys(vec![
            Keyframe::new(0.0, Vec3::ZERO),
            Keyframe::new(1.0, Vec3::new(2.0, 0.0, 0.0)),
        ]),
    );
    clip.add_channel(
        1,
        TransformTrack::new(Interpolation::Linear).with_rotation_keys(vec![
            Keyframe::new(0.0, Quat::IDENTITY),
            Keyframe::new(
                1.0,
                Quat::from_axis_angle(Vec3::UP, std::f32::consts::FRAC_PI_2),
            ),
        ]),
    );
    clip
}

/// Samples `clip` at `time`, skins the mesh and returns positions and normals.
fn skinned_pose(
    skeleton: &Skeleton,
    skin: &Skin,
    clip: &AnimationClip,
    time: f32,
    base_positions: &[Vec3],
    base_normals: &[Vec3],
) -> (Vec<Vec3>, Vec<Vec3>) {
    let sample = clip.sample(time, skeleton.len());
    let model = local_to_model(skeleton, &sample.locals);
    let inverse_bind: Vec<_> = skeleton.bones.iter().map(|bone| bone.inverse_bind).collect();
    let matrices = compute_skinning_matrices(&model, &inverse_bind);
    apply_skinning(skin, base_positions, base_normals, &matrices)
}

/// Converts decoded RAGE vertices plus a deformed pose into an engine mesh.
fn render_mesh(
    name: &str,
    source: &[RageVertex],
    positions: &[Vec3],
    normals: &[Vec3],
    indices: &[u32],
) -> Mesh {
    let vertices = source
        .iter()
        .zip(positions)
        .zip(normals)
        .map(|((raw, position), normal)| {
            let mut vertex = Vertex::new(*position).with_normal(*normal).with_uv(raw.uv0);
            vertex.bone_weights = Vec4::new(
                raw.blend_weights[0],
                raw.blend_weights[1],
                raw.blend_weights[2],
                raw.blend_weights[3],
            );
            vertex.bone_indices = raw.blend_indices;
            vertex
        })
        .collect();
    Mesh::new(name)
        .with_vertices(vertices)
        .with_indices(indices.to_vec())
}

#[test]
fn asset_animation_render_pipeline() {
    // -- The existing RSC7 helper still decodes into a render mesh ----------
    let rsc7_bytes = create_synthetic_rsc7_drawable("pipeline_cube.ydr", "cube");
    let rsc7 = Rsc7Drawable::from_bytes(&rsc7_bytes).expect("decode synthetic RSC7 drawable");
    let lod = rsc7.primary_lod().expect("synthetic drawable has a LOD");
    let rsc7_geometry = &lod.submeshes[0];
    let rsc7_mesh = Mesh::new("rsc7_cube")
        .with_vertices(
            rsc7_geometry
                .to_vertex_buffer()
                .into_iter()
                .map(|vertex| {
                    Vertex::new(vertex.position)
                        .with_normal(vertex.normal)
                        .with_uv(vertex.uv0)
                        .with_color(vertex.color)
                })
                .collect(),
        )
        .with_indices(rsc7_geometry.to_indices());
    assert_eq!(rsc7.name, "pipeline_cube.ydr");
    assert_eq!(rsc7_mesh.vertex_count(), 24, "cube has four vertices per face");
    assert_eq!(rsc7_mesh.triangle_count(), 12, "six faces, two triangles each");

    // -- Skinned RAGE drawable, decoded through RageImage -------------------
    let image = synthetic_skinned_image();
    assert_eq!(image.header.version, RSC7_VERSION_DRAWABLE);
    assert_eq!(image.len() % RAGE_PAGE_SIZE, 0, "RAGE images are page aligned");

    let drawable = RageDrawable::parse(&image).expect("parse synthetic skinned drawable");
    assert_eq!(drawable.lods.len(), 1);
    let geometry: &RageGeometry = &drawable.lods[0][0];
    assert_eq!(geometry.vertices.len(), 4);
    assert_eq!(geometry.indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(geometry.declaration.stride as usize, GTAV1_STRIDE);
    assert_eq!(
        geometry
            .declaration
            .channel(VertexSemantic::BlendWeights)
            .expect("blend weights channel")
            .offset,
        12
    );
    assert_eq!(
        geometry
            .declaration
            .channel(VertexSemantic::BlendIndices)
            .expect("blend indices channel")
            .offset,
        16
    );

    // Raw byte weights sum to exactly 255 (a normalised unit weight), and the
    // decoded normals are unit length.
    for vertex in &geometry.vertices {
        let raw_total = vertex.blend_weights.iter().sum::<f32>() * 255.0;
        approx(raw_total, 255.0, 1.0e-3, "raw blend weight total");
        approx(vertex.normal.length(), 1.0, 1.0e-5, "unit vertex normal");
    }

    // -- Bind the RAGE skeleton and skin into ow-animation ------------------
    let skeleton = rage_skeleton(&synthetic_skeleton());
    assert_eq!(skeleton.len(), 3);
    assert!(skeleton.is_valid());
    assert_eq!(skeleton.bone_index("SKEL_Head"), Some(2));

    let skin = rage_skin(geometry);
    assert_eq!(skin.vertex_count(), geometry.vertices.len());
    assert!(skin_is_normalised(geometry), "source weights are normalised");
    approx(skin_weight_total(geometry), 1.0, 1.0e-5, "max source weight total");
    for influence in &skin.influences {
        approx(influence.total_weight(), 1.0, 1.0e-5, "normalised skin weight");
    }

    // -- Sample a clip at two times and skin the mesh -----------------------
    let clip = swing_clip();
    let base_positions: Vec<Vec3> = geometry.vertices.iter().map(|v| v.position).collect();
    let base_normals: Vec<Vec3> = geometry.vertices.iter().map(|v| v.normal).collect();

    let (positions_a, normals_a) = skinned_pose(&skeleton, &skin, &clip, 0.0, &base_positions, &base_normals);
    let (positions_b, normals_b) = skinned_pose(&skeleton, &skin, &clip, 1.0, &base_positions, &base_normals);

    // The two clip times produce different skinned positions.
    let movement = positions_a
        .iter()
        .zip(&positions_b)
        .map(|(a, b)| (*a - *b).length())
        .fold(0.0f32, f32::max);
    assert!(
        movement > 0.5,
        "skinned positions must move between clip times, moved {movement}"
    );
    assert!(
        total_warp(&positions_a, &positions_b) > 0.5,
        "total warp between clip times must be non-trivial"
    );
    for normal in normals_a.iter().chain(&normals_b) {
        approx(normal.length(), 1.0, 1.0e-4, "skinned normal stays unit");
    }

    // -- Convert both poses to ow-render meshes -----------------------------
    let mesh_a = render_mesh("pose_a", &geometry.vertices, &positions_a, &normals_a, &geometry.indices);
    let mesh_b = render_mesh("pose_b", &geometry.vertices, &positions_b, &normals_b, &geometry.indices);
    assert_eq!(mesh_a.vertex_count(), geometry.vertices.len());
    assert_eq!(mesh_a.triangle_count(), geometry.indices.len() / 3);
    assert_eq!(mesh_b.vertex_count(), mesh_a.vertex_count());
    assert_ne!(
        mesh_a.bounding_box.0, mesh_b.bounding_box.0,
        "the render mesh bounds follow the animated pose"
    );
    for (a, b) in mesh_a
        .vertex_buffer
        .vertices
        .iter()
        .zip(&mesh_b.vertex_buffer.vertices)
    {
        assert!(
            (a.position - b.position).length() > 1.0e-3,
            "every skinned vertex moved between the two clip times"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Terrain -> physics -> world
// ---------------------------------------------------------------------------

fn terrain_height(x: f32, z: f32) -> f32 {
    12.0 + (x * 0.35).sin() * 3.0 + (z * 0.2).cos() * 2.0
}

#[test]
fn terrain_streaming_physics_pipeline() {
    let resolution = 9;
    let cell_size = 10.0;
    let origin = Vec3::new(100.0, 0.0, -50.0);
    let heights: Vec<f32> = (0..resolution * resolution)
        .map(|index| {
            let ix = index % resolution;
            let iz = index / resolution;
            terrain_height(ix as f32 * cell_size, iz as f32 * cell_size)
        })
        .collect();

    let chunk = TerrainChunk::new(
        SectorId::new(1, 0),
        origin,
        resolution,
        cell_size,
        heights.clone(),
    );

    // -- Stream the chunk in ----------------------------------------------
    let mut streamer = TerrainStreamer::new(
        StreamingConfig {
            sector_size: 200.0,
            high_lod_radius: 100.0,
            medium_lod_radius: 400.0,
            low_lod_radius: 800.0,
            max_streaming_radius: 2000.0,
            velocity_anticipation_seconds: 0.0,
        },
        StreamingBudget {
            max_memory_bytes: 64 * 1024 * 1024,
            current_memory_bytes: 0,
            max_loading_per_frame: 8,
        },
    );
    streamer.register_chunk(chunk.clone());
    let camera = origin + Vec3::new(40.0, 20.0, 40.0);
    streamer.update(camera, Vec3::ZERO, 1);
    assert!(streamer.is_resident(chunk.id), "chunk inside the radius streams in");
    assert_eq!(streamer.resident_chunk_ids(), vec![chunk.id]);
    assert_eq!(streamer.resident_chunk(chunk.id).map(|c| c.resolution), Some(resolution));

    // -- Derive the physics heightfield from the same heights --------------
    let field = Heightfield::new(chunk.origin, chunk.resolution, chunk.cell_size, heights);
    approx(field.extent(), chunk.extent(), 1.0e-6, "shared footprint");

    // -- Height query == heightfield raycast at sample points --------------
    let extent = chunk.extent();
    let mut state = 0x1234_5678u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / (1u32 << 24) as f32
    };
    for sample in 0..64 {
        let local_x = 0.05 + next() * (extent - 0.1);
        let local_z = 0.05 + next() * (extent - 0.1);
        let world = Vec3::new(origin.x + local_x, 0.0, origin.z + local_z);

        let chunk_height = chunk.height_at(world).expect("inside the terrain footprint");
        let streamed_height = streamer
            .height_at(world)
            .expect("resident terrain answers the query");
        approx(streamed_height, chunk_height, 1.0e-6, "streamed height");

        let field_height = field.height_at(world.x, world.z).expect("inside the field");
        approx(field_height, chunk_height, 1.0e-5, "heightfield height");

        let ray = Ray::new(Vec3::new(world.x, 200.0, world.z), Vec3::DOWN);
        let hit = field
            .raycast(&ray)
            .unwrap_or_else(|| panic!("sample {sample}: raycast must hit the terrain"));
        approx(hit.point.y, chunk_height, 1.0e-3, "raycast height");

        // The ray also reports the surface normal of the same triangle.
        assert!(hit.normal.y > 0.0, "upward-facing terrain normal");
        approx(hit.normal.length(), 1.0, 1.0e-5, "unit raycast normal");
    }

    // -- Sphere contact is non-penetrating ---------------------------------
    let probe = origin + Vec3::new(40.0, 0.0, 40.0);
    let surface = chunk.height_at(probe).expect("probe inside the chunk");

    // Floating half a unit above the surface: no contact.
    assert!(
        field.sphere_contact(Vec3::new(probe.x, surface + 1.5, probe.z), 1.0).is_none(),
        "a sphere above the surface has no contact"
    );

    let center = Vec3::new(probe.x, surface + 0.5, probe.z);
    let contact = field
        .sphere_contact(center, 1.0)
        .expect("a sphere overlapping the surface contacts it");
    assert!(contact.penetration > 0.0, "overlap means positive penetration");
    approx(contact.normal.length(), 1.0, 1.0e-5, "unit contact normal");
    assert!(contact.normal.y > 0.0, "terrain pushes the sphere up");
    approx(
        field
            .height_at(contact.point.x, contact.point.z)
            .expect("contact point is on the terrain"),
        contact.point.y,
        1.0e-3,
        "contact point lies on the surface",
    );

    // Pushing the sphere out by the reported penetration clears the overlap.
    let resolved = center + contact.normal * (contact.penetration + 1.0e-3);
    match field.sphere_contact(resolved, 1.0) {
        None => {}
        Some(residual) => assert!(
            residual.penetration <= 1.0e-3,
            "resolved sphere still penetrates by {}",
            residual.penetration
        ),
    }
}

// ---------------------------------------------------------------------------
// 3. Script VM -> manager
// ---------------------------------------------------------------------------

#[test]
fn script_vm_fiber_runs_across_frames() {
    // Program:
    //   g0 = record(1); wait 0.05s; g1 = record(2); mark();
    let mut builder = ScriptProgramBuilder::new().globals(2);
    let record = builder.native("record", 1);
    let mark = builder.native("mark", 0);
    builder.emit(Instruction::PushInt(1));
    builder.emit(Instruction::CallNative {
        index: record,
        argc: 1,
    });
    builder.emit(Instruction::StoreGlobal(0));
    builder.emit(Instruction::PushFloat(0.05));
    builder.emit(Instruction::WaitSeconds);
    builder.emit(Instruction::PushInt(2));
    builder.emit(Instruction::CallNative {
        index: record,
        argc: 1,
    });
    builder.emit(Instruction::StoreGlobal(1));
    builder.emit(Instruction::CallNative {
        index: mark,
        argc: 0,
    });
    builder.emit(Instruction::Return);

    let calls: Arc<Mutex<Vec<(u64, i64)>>> = Arc::new(Mutex::new(Vec::new()));
    let record_calls = Arc::clone(&calls);
    let mut registry = NativeRegistry::new();
    registry.register("record", 1, move |ctx: &mut NativeContext<'_>| {
        let value = ctx.int_arg(0)?;
        let frame = ctx.context.frame_count;
        record_calls.lock().expect("call log").push((frame, value));
        ctx.context.emit_event(format!("record:{value}"));
        // The program stores the returned value in a VM global.
        ctx.set_return(value * 10);
        Ok(())
    });
    registry.register("mark", 0, |ctx: &mut NativeContext<'_>| {
        let frame = ctx.context.frame_count as i64;
        let global0 = ctx.global(0).and_then(ScriptValue::as_int).unwrap_or(-1);
        let global1 = ctx.global(1).and_then(ScriptValue::as_int).unwrap_or(-1);
        ctx.context.set_global("MARKED_FRAME", frame);
        ctx.context.set_global("VM_GLOBAL0", global0);
        ctx.context.set_global("VM_GLOBAL1", global1);
        ctx.context.emit_event("mark");
        Ok(())
    });

    let mut manager = ScriptManager::new();
    let vm = ScriptVm::new(builder.build(), registry);
    let id = manager.spawn_vm("CrossFrame", vm);

    // Frame 1: the first native runs, then the VM yields on WaitSeconds.
    manager.update(0.02);
    assert_eq!(manager.active_fiber_count(), 1);
    assert_eq!(*calls.lock().expect("call log"), vec![(1, 1)]);
    assert_eq!(
        manager.vm(id).expect("vm fiber").globals().to_vec(),
        vec![ScriptValue::Int(10), ScriptValue::Int(0)],
        "the first global is written before the wait"
    );
    assert_eq!(manager.context.get_global("MARKED_FRAME"), 0);
    assert_eq!(
        manager.context.triggered_events,
        vec!["record:1".to_string()]
    );

    // Frames 2 and 3: the fiber is suspended for 0.05 s at 0.02 s per frame.
    manager.update(0.02);
    assert_eq!(manager.context.frame_count, 2);
    assert_eq!(calls.lock().expect("call log").len(), 1, "still waiting");
    assert_eq!(manager.active_fiber_count(), 1);

    manager.update(0.02);
    assert_eq!(manager.context.frame_count, 3);
    assert_eq!(calls.lock().expect("call log").len(), 1, "still waiting");

    // Frame 4: the wait expires and the rest of the program runs.
    manager.update(0.02);
    assert_eq!(manager.context.frame_count, 4);
    assert_eq!(*calls.lock().expect("call log"), vec![(1, 1), (4, 2)]);
    assert_eq!(
        manager.context.triggered_events,
        vec!["record:2".to_string(), "mark".to_string()],
        "events are gathered during the frame that emitted them"
    );
    assert_eq!(manager.context.get_global("MARKED_FRAME"), 4);
    assert_eq!(manager.context.get_global("VM_GLOBAL0"), 10);
    assert_eq!(manager.context.get_global("VM_GLOBAL1"), 20);
    assert_eq!(manager.active_fiber_count(), 0, "finished fibers are reaped");
    assert!(manager.vm(id).is_none());
}

// ---------------------------------------------------------------------------
// 4. Audio
// ---------------------------------------------------------------------------

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

fn tone(rate: u32, seconds: f32, frequency: f32) -> Sound {
    let count = (rate as f32 * seconds) as usize;
    let samples = (0..count)
        .map(|i| (i as f32 / rate as f32 * frequency * std::f32::consts::TAU).sin() * 0.4)
        .collect();
    Sound::new("tone", SoundFormat::PCM16, rate, 1).with_samples(samples)
}

/// Renders a handful of stereo buffers and returns them concatenated.
fn render_buffers(system: &AudioSystem, buffers: usize) -> Vec<f32> {
    let mut all = Vec::new();
    for _ in 0..buffers {
        let mut buffer = vec![0.0f32; 256 * 2];
        assert_eq!(system.mix_interleaved(&mut buffer), 256);
        all.extend_from_slice(&buffer);
    }
    all
}

#[test]
fn audio_occlusion_reverb_pipeline() {
    fn scene(listener: Vec3, occlusion: f32) -> (AudioSystem, u32) {
        let system = AudioSystem::new(AudioConfig {
            sample_rate: 48_000,
            channels: 2,
            ..Default::default()
        });
        let id = system.register_sound(
            tone(48_000, 1.0, 440.0).with_playback_mode(PlaybackMode::Loop),
        );
        assert!(system.play_looping_sound(id, None));
        system.set_reverb_wet(1.0);
        system.set_listener_position(listener);
        system.add_reverb_zone(
            ReverbZone::sphere(Vec3::ZERO, 10.0, 0.8).with_fade(1.0),
        );
        system.set_sound_occlusion(id, occlusion);
        (system, id)
    }

    // Inside the zone: the reverb send is the zone's 0.8.
    let (inside_system, inside_id) = scene(Vec3::ZERO, 0.5);
    assert_eq!(inside_id, 0, "first registered sound gets id 0");
    assert_eq!(inside_system.reverb_zone_count(), 1);
    approx(
        inside_system.reverb_send_at(Vec3::ZERO),
        0.8,
        1.0e-5,
        "reverb send inside the zone",
    );

    // Far outside: no zone reaches the listener.
    let (outside_system, _) = scene(Vec3::new(1000.0, 0.0, 0.0), 0.5);
    assert_eq!(
        outside_system.reverb_send_at(Vec3::new(1000.0, 0.0, 0.0)),
        0.0,
        "no reverb outside the zone"
    );

    // Mix a few buffers in each scene.
    let inside = render_buffers(&inside_system, 4);
    let outside = render_buffers(&outside_system, 4);
    for (label, samples) in [("inside", &inside), ("outside", &outside)] {
        assert!(
            samples.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
            "{label}: every mixed sample must be finite and bounded"
        );
        let level = rms(samples);
        assert!(level.is_finite(), "{label}: RMS must be finite");
        assert!(level > 0.0, "{label}: the tone must be audible");
        assert!(level <= 1.0, "{label}: RMS must stay bounded");
    }
    assert!(
        (rms(&inside) - rms(&outside)).abs() > 1.0e-3,
        "the reverb zone must change the mix: inside {} outside {}",
        rms(&inside),
        rms(&outside)
    );

    // -- Occlusion attenuates and darkens -------------------------------
    let (gain, cutoff) = occlusion_effect(0.5, OcclusionParams::default());
    assert!(gain > 0.0 && gain < 1.0, "half occlusion lowers the gain");
    assert!(cutoff < 20_000.0, "half occlusion lowers the cutoff");

    let (clear_system, _) = scene(Vec3::ZERO, 0.0);
    let clear = render_buffers(&clear_system, 4);
    // A fresh scene, so the occlusion comparison starts without a reverb tail.
    let (occluded_system, _) = scene(Vec3::ZERO, 0.5);
    let occluded = render_buffers(&occluded_system, 4);
    assert!(
        rms(&occluded) < rms(&clear),
        "occlusion must reduce the mixed level: occluded {} clear {}",
        rms(&occluded),
        rms(&clear)
    );
}
