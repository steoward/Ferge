//! OpenGL-backed deferred rendering.
//!
//! The software pipeline in [`crate::deferred`] stays as the reference
//! implementation; this module renders the same stages on the GPU:
//!
//! ```text
//! geometry pass  -> MRT G-buffer (albedo | normal | world position | motion vector) + depth
//! lighting pass  -> full-screen shader reading the G-buffer into an HDR target
//! post pass      -> tone map + gamma into the default framebuffer
//! ```
//!
//! It requires a current OpenGL context (the Prologue window or a hidden
//! benchmark window). All GL constants that the platform binding does not
//! expose are declared locally so the pipeline stays self-contained.
//!
//! The pipeline draws from client-side vertex arrays through attribute 0-8,
//! so it needs a compatibility profile (or a pre-3.2 context) and the default
//! vertex array object for those draws: binding a named VAO makes client-array
//! setup fail with `GL_INVALID_OPERATION` on drivers that enforce the
//! core-profile rule. Instanced submissions are the exception: an
//! [`InstancedMeshBatch`] owns a VAO with buffer-backed attributes (0-5, the
//! per-instance matrix columns at 9-12 and the previous-instance columns at 6
//! and 13-15), so a frame binds it only around that batch's draw and restores
//! the previous VAO immediately. The previous-instance columns are configured
//! once with the batch and only their buffer contents are updated, so nothing
//! mutates the batch's VAO around a draw.
//!
//! Client arrays are stored in whichever VAO is bound, so a frame snapshots
//! that VAO's attribute enables, layouts, divisors and pointers (plus the VAO
//! and array buffer bindings) and restores them on every exit path. A caller
//! such as [`crate::gpu_mesh::GpuMesh`] can therefore keep its own VAO bound
//! across a deferred frame and find it untouched afterwards. Restoring
//! pointers through `glVertexAttribPointer` requires the compatibility
//! profile: the same call is `GL_INVALID_OPERATION` for a client array under a
//! core profile.
//!
//! Particle instancing stays in the software path ([`crate::particles`]): it
//! emits CPU-side instance quads, and this module has no particle vertex
//! stream or shader to consume them (qa-soft-deferred F11).

// The test module sits next to the shadow helpers it covers; the remaining
// free functions after it are GL wrappers that predate it.
#![allow(clippy::items_after_test_module)]

use ow_math::{Mat4, Vec2, Vec3, Vec4};
use ow_platform::gl;
use ow_platform::GlProgram;

use crate::gpu_mesh::InstancedMeshBatch;
use crate::mesh::Vertex;
use crate::material::{Material, MaterialProperty};

use std::cell::{Cell, RefCell};

/// Maximum bone matrices a G-buffer draw can upload through the uniform array.
///
/// 64 `mat4` is 1024 floats, the vertex uniform component minimum guaranteed
/// by OpenGL 3.0. Larger palettes (the GTA ped has 227 bones) go through
/// [`MAX_TEXTURE_BONES`] instead.
pub const MAX_GPU_BONES: usize = 64;

/// Maximum bone matrices addressable through the bone palette texture.
///
/// The palette is a 4 x `MAX_TEXTURE_BONES` RGBA32F texture: four texels per
/// bone (one per `mat4` column), one texel row per bone. 256 bones is 16 KiB,
/// covers the 227-bone GTA ped with headroom, and stays far below the OpenGL
/// 3.0 minimums for texture size (1024) and vertex texture units (16).
pub const MAX_TEXTURE_BONES: usize = 256;

/// First texel row of the previous-frame bone palette in the bone texture.
///
/// The current palette occupies rows `0..MAX_TEXTURE_BONES` and the previous
/// one the rows above it, so one draw can read both poses. The vertex shader
/// hard-codes the same offset (`index + 256`); keep them in sync.
pub const PREVIOUS_BONE_PALETTE_ROW: i32 = MAX_TEXTURE_BONES as i32;

/// Texture unit the bone palette is bound to during the geometry pass.
const BONE_TEXTURE_UNIT: u32 = 6;

/// Texture unit the detail-albedo map is bound to during the geometry pass.
const DETAIL_TEXTURE_UNIT: u32 = 7;

/// Texture unit the wrinkle-normal map is bound to during the geometry pass.
const WRINKLE_TEXTURE_UNIT: u32 = 8;

/// Frames in the TAA jitter pattern (Halton bases 2 and 3).
const TAA_JITTER_FRAMES: u32 = 16;

/// Frames over which the history weight ramps in after a reset, so the first
/// cycle averages the jitter samples uniformly instead of favouring the tail.
const TAA_ACCUMULATION_FRAMES: u32 = 16;

/// Fraction of the resolved pixel kept from the clamped history once settled,
/// at the reference frame rate [`TAA_REFERENCE_FRAME_TIME`] (60 fps).
const TAA_HISTORY_WEIGHT: f32 = 0.9;

/// Frame time the settled history weight is referenced to, in seconds.
///
/// At this frame rate [`TAA_HISTORY_WEIGHT`] keeps its original meaning (a
/// 0.15 s ghost time constant); other frame rates rescale the weight so the
/// time constant - the decay per second - matches (see
/// [`taa_history_weight_at`]).
const TAA_REFERENCE_FRAME_TIME: f32 = 1.0 / 60.0;

/// Longest frame time the history weight honours, in seconds.
///
/// A one-second frame has all but dropped the history (weight `0.9^60`); a
/// longer one is a stall or a tab-out and must not extrapolate the decay past
/// that.
const TAA_MAX_FRAME_TIME: f32 = 1.0;

/// Upper bound written into the RGBA16F history (half-float saturates at
/// 65504; leaving headroom keeps the EMA from ever storing Inf).
const TAA_MAX_HDR: f32 = 60000.0;

/// Eye translation, in metres, above which TAA history is dropped. Normal
/// motion stays far below it (a car at 60 m/s moves 1 m per 60 fps frame),
/// while a teleport or a checkpoint respawn moves tens of metres.
const TAA_CUT_TRANSLATION: f32 = 2.0;

/// Turn above which TAA history is dropped, as the cosine of the angle
/// between the two camera rotations (45 degrees). A fast turn is a few
/// degrees per frame; a camera cut snaps by much more.
const TAA_CUT_ROTATION_COSINE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Relative focal-length change above which TAA history is dropped (50%):
/// FOV and aspect jumps. A resize also recreates the pipeline, which drops
/// the history by construction.
const TAA_CUT_FOCAL_CHANGE: f32 = 0.5;

/// Point lights the lighting shader evaluates per frame.
const MAX_POINT_LIGHTS: usize = 4;

/// Spot lights the lighting shader evaluates per frame.
const MAX_SPOT_LIGHTS: usize = 4;

/// Cascades the GPU directional shadow array can hold.
///
/// Matches [`crate::deferred::MAX_SHADOW_CASCADES`] so the GPU and software
/// paths agree on the cap; each layer is one full `shadow_size` square depth
/// slice of a `GL_TEXTURE_2D_ARRAY`.
pub const MAX_GPU_CASCADES: usize = 8;

/// Largest extent, per axis, the composite output accepts.
///
/// The output is only ever the window (or a fraction of it), so this cap
/// exists to keep the `u32` request inside the signed GL viewport range: a
/// value above it - `u32::MAX` from a hostile caller - would wrap negative.
/// 16384 is the maximum texture/viewport extent of the desktop GL contexts the
/// engine targets and far above any real window, so legitimate sizes pass
/// unchanged.
pub const MAX_OUTPUT_EXTENT: u32 = 16384;

/// Warned once when more cascades are submitted than the array holds.
const CASCADE_WARNING_TRUNCATED: u32 = 1;
/// Warned once when a cascade was fitted for a different map size.
const CASCADE_WARNING_MAP_SIZE: u32 = 2;
/// Warned once when the forward-overlay depth blit is unavailable or fails.
const WARNING_DEPTH_BLIT: u32 = 4;
/// Warned once when a deferred frame leaves a GL error behind.
const WARNING_FRAME_ERROR: u32 = 8;

// Framebuffer / texture constants (core GL 3.x values).
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8CA9;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_DEPTH_COMPONENT: u32 = 0x1902;
const GL_DEPTH_COMPONENT24: i32 = 0x81A6;
const GL_RGBA16F: i32 = 0x881A;
const GL_RGBA32F: i32 = 0x8814;
const GL_FLOAT: u32 = 0x1406;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_TEXTURE_CUBE_MAP: u32 = 0x8513;
const GL_TEXTURE_CUBE_MAP_POSITIVE_X: u32 = 0x8515;
const GL_TEXTURE_WRAP_R: u32 = 0x8072;
const GL_TEXTURE_2D_ARRAY: u32 = 0x8C1A;
const GL_NONE: u32 = 0;

// State queries used to save and restore the caller's GL state.
const GL_READ_BUFFER: u32 = 0x0C02;
const GL_DEPTH_BITS: u32 = 0x0D56;
const GL_READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;
const GL_DRAW_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const GL_VIEWPORT: u32 = 0x0BA2;
const GL_ACTIVE_TEXTURE: u32 = 0x84E0;
const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
const GL_TEXTURE_BINDING_2D_ARRAY: u32 = 0x8C1D;
const GL_TEXTURE_BINDING_CUBE_MAP: u32 = 0x8514;
const GL_BLEND_SRC_RGB: u32 = 0x80C9;
const GL_BLEND_DST_RGB: u32 = 0x80C8;
const GL_BLEND_SRC_ALPHA: u32 = 0x80CB;
const GL_BLEND_DST_ALPHA: u32 = 0x80CA;
const GL_DEPTH_FUNC: u32 = 0x0B74;
const GL_COLOR_CLEAR_VALUE: u32 = 0x0C22;
const GL_DEPTH_CLEAR_VALUE: u32 = 0x0B73;
const GL_COLOR_WRITEMASK: u32 = 0x0C23;

// Vertex-array state saved and restored around the frame's client-array
// draws. Generic attribute state lives inside the bound VAO, so the frame
// snapshots that VAO instead of binding one of its own.
const GL_VERTEX_ARRAY_BINDING: u32 = 0x85B5;
const GL_ARRAY_BUFFER_BINDING: u32 = 0x8894;
const GL_VERTEX_ATTRIB_ARRAY_ENABLED: u32 = 0x8622;
const GL_VERTEX_ATTRIB_ARRAY_SIZE: u32 = 0x8623;
const GL_VERTEX_ATTRIB_ARRAY_STRIDE: u32 = 0x8624;
const GL_VERTEX_ATTRIB_ARRAY_TYPE: u32 = 0x8625;
const GL_VERTEX_ATTRIB_ARRAY_NORMALIZED: u32 = 0x886A;
const GL_VERTEX_ATTRIB_ARRAY_POINTER: u32 = 0x8645;
const GL_VERTEX_ATTRIB_ARRAY_BUFFER_BINDING: u32 = 0x889F;
const GL_VERTEX_ATTRIB_ARRAY_INTEGER: u32 = 0x88FD;
const GL_VERTEX_ATTRIB_ARRAY_DIVISOR: u32 = 0x88FE;
const GL_ELEMENT_ARRAY_BUFFER_BINDING: u32 = 0x8895;

const GEOMETRY_VERTEX: &str = r#"#version 130
in vec3 in_position;
in vec3 in_normal;
in vec4 in_color;
in vec2 in_uv0;
in vec4 in_tangent;
in vec3 in_bitangent;
in vec4 in_bone_weights;
in vec4 in_bone_indices;
uniform mat4 u_mvp;
uniform mat4 u_model;
// Previous frame's view-projection, used only to emit the motion vector
// (the camera reprojection of this vertex). Unrelated to the TAA resolve's
// uniform of the same name: this is the geometry program's copy.
uniform mat4 u_prev_view_proj;
uniform mat4 u_normal_matrix;
uniform int u_is_skinned;
// 64 mat4 = 1024 floats: the guaranteed GL 3.0 vertex uniform minimum.
uniform mat4 u_bones[64];
// Bone palette texture: 4 texels per bone (one per mat4 column), one row per
// bone, used when the palette exceeds the uniform array.
uniform sampler2D u_bone_texture;
uniform int u_use_bone_texture;
out vec3 v_world;
out vec3 v_normal;
out vec4 v_color;
out vec2 v_uv;
out vec3 v_tangent;
out vec3 v_bitangent;
// Clip-space position of this vertex in the previous frame, for the motion
// vector written to G-buffer attachment 3.
out vec4 v_prev_clip;
mat4 bone_matrix(int index) {
    if (u_use_bone_texture == 1) {
        return mat4(
            texelFetch(u_bone_texture, ivec2(0, index), 0),
            texelFetch(u_bone_texture, ivec2(1, index), 0),
            texelFetch(u_bone_texture, ivec2(2, index), 0),
            texelFetch(u_bone_texture, ivec2(3, index), 0));
    }
    return u_bones[clamp(index, 0, 63)];
}
// Previous-frame bone matrix. The previous palette always lives in the upper
// half of the bone texture (row MAX_TEXTURE_BONES + index, 256 here), so one
// draw can read both poses whatever path the current palette uses. Keep the
// offset in sync with the host's PREVIOUS_BONE_PALETTE_ROW.
mat4 previous_bone_matrix(int index) {
    return mat4(
        texelFetch(u_bone_texture, ivec2(0, index + 256), 0),
        texelFetch(u_bone_texture, ivec2(1, index + 256), 0),
        texelFetch(u_bone_texture, ivec2(2, index + 256), 0),
        texelFetch(u_bone_texture, ivec2(3, index + 256), 0));
}
// Bone index clamped in float space BEFORE the int conversion: GLSL int() of
// NaN or an out-of-range float is undefined. NaN fails the comparison and
// becomes 0, +inf saturates at the limit.
int bone_index(float x, int limit) {
    return int((x > 0.0) ? min(x, float(limit)) : 0.0);
}
// Bone weight sanitised in float space: NaN fails the comparison and becomes
// 0, a negative weight cannot subtract from the skin matrix, and a weight
// above one cannot exceed the single-bone maximum. The four weights are then
// renormalised into a convex combination below - the same policy as the
// forward PBR vertex stage and the software deferred path.
float bone_weight(float x) {
    return (x > 0.0) ? min(x, 1.0) : 0.0;
}
void main() {
    vec4 local = vec4(in_position, 1.0);
    // Previous-frame local position of this vertex: the current one unless a
    // previous bone palette was supplied (u_is_skinned == 2).
    vec4 prev_local = local;
    vec3 local_normal = in_normal;
    vec3 local_tangent = in_tangent.xyz;
    vec3 local_bitangent = in_bitangent;
    // u_is_skinned: 0 = no palette, 1 = current palette, 2 = current and
    // previous palette (the previous one in the upper half of the bone
    // texture).
    if (u_is_skinned != 0) {
        // 63/255 are MAX_GPU_BONES/MAX_TEXTURE_BONES - 1; keep in sync.
        int limit = u_use_bone_texture == 1 ? 255 : 63;
        int i0 = bone_index(in_bone_indices.x, limit);
        int i1 = bone_index(in_bone_indices.y, limit);
        int i2 = bone_index(in_bone_indices.z, limit);
        int i3 = bone_index(in_bone_indices.w, limit);
        float w0 = bone_weight(in_bone_weights.x);
        float w1 = bone_weight(in_bone_weights.y);
        float w2 = bone_weight(in_bone_weights.z);
        float w3 = bone_weight(in_bone_weights.w);
        float total = w0 + w1 + w2 + w3;
        if (total > 0.0) {
            // Convex combination: one weight policy with the forward PBR and
            // the software reference. Weights that already sum to exactly one
            // are unchanged (x / 1.0 is exact); a vertex with no usable weight
            // keeps its bind pose instead of collapsing.
            float n0 = w0 / total;
            float n1 = w1 / total;
            float n2 = w2 / total;
            float n3 = w3 / total;
            mat4 skin = n0 * bone_matrix(i0) + n1 * bone_matrix(i1)
                + n2 * bone_matrix(i2) + n3 * bone_matrix(i3);
            local = skin * vec4(in_position, 1.0);
            mat3 rotation = mat3(skin);
            local_normal = rotation * in_normal;
            local_tangent = rotation * in_tangent.xyz;
            local_bitangent = rotation * in_bitangent;
            if (u_is_skinned == 2) {
                // The same indices, weights and clamp as the current pose,
                // only the palette is last frame's: this is the vertex in its
                // previous pose, so the motion vector follows bone motion.
                mat4 previous_skin = n0 * previous_bone_matrix(i0)
                    + n1 * previous_bone_matrix(i1)
                    + n2 * previous_bone_matrix(i2)
                    + n3 * previous_bone_matrix(i3);
                prev_local = previous_skin * vec4(in_position, 1.0);
            }
        }
    }
    vec4 world = u_model * local;
    v_world = world.xyz;
    mat3 normal_matrix = mat3(u_normal_matrix);
    v_normal = normal_matrix * local_normal;
    v_tangent = normal_matrix * local_tangent;
    v_bitangent = normal_matrix * local_bitangent;
    v_color = in_color;
    v_uv = in_uv0;
    // `u_mvp` is the view-projection and `u_model` the object transform: the
    // product is formed on the GPU so an instanced draw (which swaps the
    // per-instance matrix into the same place) computes the identical
    // floating-point result.
    gl_Position = u_mvp * u_model * local;
    // Previous-frame clip position for the motion vector. The host folds the
    // object's transform into `u_prev_view_proj`: previous view-projection
    // times previous model when the object supplied one (GpuObjectHistory),
    // and previous view-projection times the current model otherwise. Static
    // geometry therefore keeps the exact camera reprojection, while a moving
    // object reprojects its actual previous position. `prev_local` is the
    // current pose unless the object also supplied a previous bone palette,
    // in which case it is the same vertex skinned with that palette.
    v_prev_clip = u_prev_view_proj * prev_local;
}
"#;

const GEOMETRY_FRAGMENT: &str = r#"#version 130
in vec3 v_world;
in vec3 v_normal;
in vec4 v_color;
in vec2 v_uv;
in vec3 v_tangent;
in vec3 v_bitangent;
// Previous-frame clip position of this fragment's surface point.
in vec4 v_prev_clip;
uniform sampler2D u_albedo_map;
uniform sampler2D u_normal_map;
uniform sampler2D u_surface_map;
// G-buffer size in pixels, to convert the reprojection delta to pixel units.
uniform vec2 u_resolution;
uniform int u_has_albedo;
uniform int u_has_normal;
uniform int u_has_surface;
uniform float u_roughness;
uniform float u_metallic;
// Zero-length vectors (degenerate triangles, opposite tangent frames) would
// make GLSL normalize undefined; keep the G-buffer finite instead.
vec3 safe_normalize(vec3 v) {
    float len = length(v);
    return len > 1.0e-5 ? v / len : vec3(0.0);
}
// Wrinkle normal, the GLSL twin of crate::deferred::perturb_normal:
//   * the raw normalized tangent/bitangent frame is used when both exist
//     (mirrored/skewed UV frames keep their authored orientation),
//   * a degenerate frame synthesizes an orthonormal basis around the normal
//     with the software path's axis choice,
//   * a fully cancelling blend keeps the pre-wrinkle normal.
// safe_normalize is the twin of the software usable_normalize (same 1e-10
// length-squared threshold); it returns zero instead of an Option, and a zero
// sum stays finite instead of normalizing to NaN.
vec3 perturb_wrinkle(vec3 base_normal, vec3 tangent_in, vec3 bitangent_in,
                     vec3 wrinkle, float strength) {
    vec3 normal = safe_normalize(base_normal);
    if (dot(normal, normal) < 1.0e-8) {
        normal = vec3(0.0, 1.0, 0.0);
    }
    wrinkle = clamp(wrinkle, -1.0, 1.0);
    strength = clamp(strength, 0.0, 1.0);
    if (strength <= 0.0 || dot(wrinkle, wrinkle) < 1.0e-8) {
        return normal;
    }
    vec3 tangent = safe_normalize(tangent_in);
    vec3 bitangent = safe_normalize(bitangent_in);
    if (dot(tangent, tangent) < 1.0e-8 || dot(bitangent, bitangent) < 1.0e-8) {
        // Degenerate frame: orthogonalize a world axis against the normal
        // rather than trusting a skewed tangent.
        vec3 axis = abs(normal.x) < 0.99 ? vec3(1.0, 0.0, 0.0) : vec3(0.0, 0.0, 1.0);
        tangent = safe_normalize(axis - normal * dot(axis, normal));
        bitangent = safe_normalize(cross(normal, tangent));
    }
    vec3 perturbed =
        safe_normalize(tangent * wrinkle.x + bitangent * wrinkle.y + normal * wrinkle.z);
    vec3 blended = normal * (1.0 - strength) + perturbed * strength;
    if (dot(blended, blended) < 1.0e-8) {
        return normal;
    }
    return safe_normalize(blended);
}
void main() {
    vec4 albedo = v_color;
    if (u_has_albedo == 1) {
        vec4 sampled = texture(u_albedo_map, v_uv);
        // Texture data is authored in sRGB; the lighting target is linear.
        sampled.rgb = pow(sampled.rgb, vec3(2.2));
        albedo *= sampled;
    }
    if (u_has_detail == 1) {
        // Software parity: the detail texel is a clamped multiplier, sampled
        // at the scaled UV, and it only modulates the albedo colour.
        vec4 detail = texture(u_detail_map, v_uv * u_detail_scale);
        albedo.rgb *= clamp(detail.rgb, 0.0, 1.0);
    }
    vec3 normal = safe_normalize(v_normal);
    if (u_has_normal == 1) {
        vec3 sampled = texture(u_normal_map, v_uv).rgb * 2.0 - 1.0;
        mat3 tbn = mat3(safe_normalize(v_tangent), safe_normalize(v_bitangent), normal);
        normal = safe_normalize(tbn * sampled);
    }
    if (u_has_wrinkle == 1) {
        // Same scaled UV as the detail fetch above: the software
        // DetailBinding::sample resolves one coordinate for both maps, and the
        // forward PBR path was brought onto that coordinate too.
        //
        // Byte-texture decode: the wrinkle map is a tangent-space normal map,
        // so its texels are encoded 0..1 and decode with *2-1 exactly like
        // u_normal_map above. This is the one canonical decode for byte
        // textures: the software reference decodes them the same way
        // (TexelSource::sample_normal in deferred.rs), so a byte texture can
        // reach the full -1..1 range in both paths. A constant Vec3/Vec4
        // property is already authored in that range and passes through
        // undecoded. Do not drop the decode here.
        vec3 wrinkle = texture(u_wrinkle_map, v_uv * u_detail_scale).rgb * 2.0 - 1.0;
        normal = perturb_wrinkle(
            normal, v_tangent, v_bitangent, wrinkle, u_wrinkle_strength);
    }
    float roughness = u_roughness;
    float metallic = u_metallic;
    if (u_has_surface == 1) {
        vec4 surface = texture(u_surface_map, v_uv);
        roughness = clamp(surface.r, 0.05, 1.0);
        metallic = clamp(surface.g, 0.0, 1.0);
    }
    gl_FragData[0] = vec4(albedo.rgb, roughness);
    gl_FragData[1] = vec4(normal, metallic);
    gl_FragData[2] = vec4(v_world, 1.0);
    // Motion vector: previous UV minus current UV in pixels, plus the
    // previous-frame clip w (view depth) and a validity flag. The TAA resolve
    // reprojects history with it and rejects on disagreement with the world
    // position. A vertex behind the previous camera has no valid previous
    // pixel; its fragment stores an invalid vector instead of a mirrored one.
    // `w` is also bounded above so an infinite clip position cannot leak into
    // the attachment (NaN fails both comparisons and stays invalid too).
    if (v_prev_clip.w > 1.0e-5 && v_prev_clip.w < 1.0e30) {
        vec2 previous_ndc = v_prev_clip.xy / v_prev_clip.w;
        vec2 current_ndc = gl_FragCoord.xy / u_resolution * 2.0 - 1.0;
        gl_FragData[3] = vec4(
            (previous_ndc - current_ndc) * 0.5 * u_resolution, v_prev_clip.w, 1.0);
    } else {
        gl_FragData[3] = vec4(0.0, 0.0, 0.0, 0.0);
    }
}
"#;

/// Geometry fragment source with the detail/wrinkle uniform declarations.
///
/// The declarations are injected next to the surface map instead of living in
/// [`GEOMETRY_FRAGMENT`] so the static uniform list in `shader.rs` (owned by
/// another module) keeps auditing the unchanged base interface;
/// `geometry_uniforms_are_declared_and_audited` audits the assembled program
/// against that same list extended with the six new names.
///
/// Wrinkle semantics are canonical to the software reference
/// ([`crate::deferred::DetailBinding::sample`] and its `perturb_normal`): both
/// maps resolve `uv * detail_scale`, a degenerate tangent frame synthesizes an
/// orthonormal basis around the normal, and a cancelling blend restores the
/// pre-wrinkle normal. Byte textures decode `* 2 - 1` like `u_normal_map` in
/// both paths - the software twin is `TexelSource::sample_normal` in
/// `deferred.rs` - while constant `Vec3`/`Vec4` properties keep their
/// documented `-1..=1` range undecoded. See the comment in the shader.
fn geometry_fragment() -> String {
    GEOMETRY_FRAGMENT.replace(
        "uniform sampler2D u_surface_map;",
        "uniform sampler2D u_surface_map;\n\
uniform sampler2D u_detail_map;\n\
uniform sampler2D u_wrinkle_map;\n\
uniform int u_has_detail;\n\
uniform int u_has_wrinkle;\n\
uniform vec2 u_detail_scale;\n\
uniform float u_wrinkle_strength;",
    )
}

/// Per-instance matrix columns the instanced G-buffer and shadow variants
/// consume: one `vec4` column each at [`INSTANCE_ATTRIBUTE_BASE`]..`+3`,
/// advancing once per instance (divisor one).
///
/// These are exactly the locations [`crate::gpu_mesh::InstancedMeshBatch`]
/// uploads, so the deferred variants read the same VAO layout as the forward
/// instanced district program.
const INSTANCE_ATTRIB_COLUMNS: [(u32, i32, usize); 4] = [
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE, 4, 0),
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + 1, 4, 16),
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + 2, 4, 32),
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + 3, 4, 48),
];

/// Attribute names of [`INSTANCE_ATTRIB_COLUMNS`], bound before linking.
const INSTANCE_ATTRIB_NAMES: [(u32, &str); 4] = [
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE, "in_instance_col0"),
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + 1, "in_instance_col1"),
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + 2, "in_instance_col2"),
    (crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + 3, "in_instance_col3"),
];

/// Attribute locations of the previous-instance matrix columns.
///
/// The current-instance columns occupy 9-12 ([`INSTANCE_ATTRIB_COLUMNS`]);
/// this layout takes the slots left inside the 16 attributes OpenGL 3.0
/// guarantees: 6 (unbound by the deferred per-vertex layout, which uses 0-5,
/// 7 and 8) and 13-15. It is the exact layout
/// [`InstancedMeshBatch`] binds on its VAO, so the shader and the buffer
/// cannot drift apart. Columns are listed in attribute order, so
/// `in_previous_instance_col0` sits at 6 and the rest follow at 13, 14, 15.
const PREVIOUS_INSTANCE_ATTRIB_COLUMNS: [(u32, i32, usize); 4] =
    crate::gpu_mesh::PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS;

/// Attribute names of [`PREVIOUS_INSTANCE_ATTRIB_COLUMNS`], bound before
/// linking the instanced G-buffer variant.
const PREVIOUS_INSTANCE_ATTRIB_NAMES: [(u32, &str); 4] = [
    (PREVIOUS_INSTANCE_ATTRIB_COLUMNS[0].0, "in_previous_instance_col0"),
    (PREVIOUS_INSTANCE_ATTRIB_COLUMNS[1].0, "in_previous_instance_col1"),
    (PREVIOUS_INSTANCE_ATTRIB_COLUMNS[2].0, "in_previous_instance_col2"),
    (PREVIOUS_INSTANCE_ATTRIB_COLUMNS[3].0, "in_previous_instance_col3"),
];

/// GLSL declarations that reconstruct one instance matrix from
/// [`INSTANCE_ATTRIB_NAMES`].
const INSTANCE_GLSL: &str = "\
in vec4 in_instance_col0;
in vec4 in_instance_col1;
in vec4 in_instance_col2;
in vec4 in_instance_col3;
mat4 instance_matrix() {
    return mat4(in_instance_col0, in_instance_col1, in_instance_col2, in_instance_col3);
}";

/// GLSL helper that transforms a normal by an instance matrix's inverse
/// transpose.
///
/// It mirrors [`normal_matrix`] operation for operation (cofactor columns
/// divided by the determinant, identity under the same `1.0e-8` threshold) so
/// an instanced normal matches the per-object CPU one.
const INSTANCE_NORMAL_GLSL: &str = "\
mat3 instance_normal_matrix(mat4 model) {
    mat3 m = mat3(model);
    vec3 c0 = cross(m[1], m[2]);
    vec3 c1 = cross(m[2], m[0]);
    vec3 c2 = cross(m[0], m[1]);
    float determinant = dot(m[0], c0);
    if (abs(determinant) < 1.0e-8) {
        return mat3(1.0);
    }
    return mat3(c0, c1, c2) / determinant;
}";

/// GLSL declarations of the optional previous-instance matrix.
///
/// `u_has_previous_instance` is one only for a batch whose previous-transform
/// slice covered it exactly: the columns are then bound from the host's
/// previous-instance buffer and the motion vector reprojects each instance's
/// actual previous position. Zero (the default, and the only value the
/// per-object draws ever see) keeps the camera-only vector built from the
/// current instance matrix.
const PREVIOUS_INSTANCE_GLSL: &str = "\
in vec4 in_previous_instance_col0;
in vec4 in_previous_instance_col1;
in vec4 in_previous_instance_col2;
in vec4 in_previous_instance_col3;
uniform int u_has_previous_instance;
mat4 previous_instance_matrix() {
    return mat4(in_previous_instance_col0, in_previous_instance_col1,
                in_previous_instance_col2, in_previous_instance_col3);
}";

/// Derives the instanced G-buffer vertex shader from [`GEOMETRY_VERTEX`].
///
/// The per-instance matrix replaces the object transform for instanced draws
/// and is the identity for ordinary ones, so both submit through one program.
/// The previous-frame matrix is additive: with no previous-instance slice the
/// derived shader reproduces the camera-only vector exactly (the current
/// instance matrix is the previous one), and a supplied slice reprojects each
/// instance through its own previous transform.
///
/// Like the forward instanced variant it is derived by anchor and returns
/// `None` when an anchor is missing - a shader that silently ignored the
/// instance columns would stack every instance on the first one.
fn geometry_vertex_instanced() -> Option<String> {
    geometry_vertex_instanced_from(GEOMETRY_VERTEX)
}

fn geometry_vertex_instanced_from(base: &str) -> Option<String> {
    const BITANGENT: &str = "in vec3 in_bitangent;";
    const WORLD: &str = "vec4 world = u_model * local;";
    const NORMAL: &str = "mat3 normal_matrix = mat3(u_normal_matrix);";
    const CLIP: &str = "gl_Position = u_mvp * u_model * local;";
    const PREV_CLIP: &str = "v_prev_clip = u_prev_view_proj * prev_local;";
    if !base.contains(BITANGENT)
        || !base.contains(WORLD)
        || !base.contains(NORMAL)
        || !base.contains(CLIP)
        || !base.contains(PREV_CLIP)
    {
        return None;
    }
    Some(
        base.replace(
            BITANGENT,
            &format!(
                "{BITANGENT}\n{INSTANCE_GLSL}\n{INSTANCE_NORMAL_GLSL}\n{PREVIOUS_INSTANCE_GLSL}"
            ),
        )
            .replace(
                WORLD,
                "mat4 instance_model = instance_matrix();\n    \
                 vec4 world = u_model * instance_model * local;",
            )
            .replace(
                NORMAL,
                "mat3 normal_matrix = mat3(u_normal_matrix) * instance_normal_matrix(instance_model);",
            )
            .replace(
                CLIP,
                "gl_Position = u_mvp * u_model * instance_model * local;",
            )
            .replace(
                PREV_CLIP,
                // The unchecked default is the current matrix, so a batch
                // without a previous slice keeps the exact camera-only vector
                // and ordinary objects keep the object-motion vector folded
                // into `u_prev_view_proj`.
                "mat4 previous_instance_model = instance_model;\n    \
                 if (u_has_previous_instance == 1) {\n        \
                 previous_instance_model = previous_instance_matrix();\n    }\n    \
                 v_prev_clip = u_prev_view_proj * previous_instance_model * prev_local;",
            ),
    )
}

/// Derives the instanced shadow vertex shader from [`SHADOW_VERTEX`].
///
/// The light matrix and the object transform stay in place; the instance
/// matrix joins them in the same left-to-right order as the per-object draw,
/// so both compute the identical clip position.
fn shadow_vertex_instanced() -> Option<String> {
    const POSITION: &str = "in vec3 in_position;";
    const CLIP: &str = "gl_Position = u_light_mvp * u_model * vec4(in_position, 1.0);";
    let base = SHADOW_VERTEX;
    if !base.contains(POSITION) || !base.contains(CLIP) {
        return None;
    }
    Some(
        base.replace(POSITION, &format!("{POSITION}\n{INSTANCE_GLSL}"))
            .replace(
                CLIP,
                "mat4 instance_model = instance_matrix();\n    \
                 gl_Position = u_light_mvp * u_model * instance_model * vec4(in_position, 1.0);",
            ),
    )
}

/// Keeps an optional shader variant's compile error out of [`GpuDeferred::new`].
///
/// The per-object programs are required, but the instanced variants only
/// accelerate draws: a driver that rejects one logs it once and keeps the
/// per-object path.
fn compile_optional_program(
    label: &str,
    program: Result<GlProgram, String>,
) -> Option<GlProgram> {
    match program {
        Ok(program) => Some(program),
        Err(error) => {
            eprintln!("[GPU] {label} disabled, keeping the per-object path: {error}");
            None
        }
    }
}

/// `glDrawElementsInstanced` entry point.
type DrawElementsInstancedFn =
    unsafe extern "system" fn(mode: u32, count: i32, ty: u32, indices: *const std::ffi::c_void, instance_count: u32);

/// `glVertexAttribDivisor` entry point.
type VertexAttribDivisorFn = unsafe extern "system" fn(index: u32, divisor: u32);

fn draw_elements_instanced_fn() -> Option<DrawElementsInstancedFn> {
    use std::sync::OnceLock;
    static FUNCTION: OnceLock<Option<DrawElementsInstancedFn>> = OnceLock::new();
    *FUNCTION.get_or_init(|| {
        let address = gl::get_proc_address("glDrawElementsInstanced");
        if address.is_null() {
            None
        } else {
            // SAFETY: a non-null address returned by the GL loader is the
            // driver's entry point for the queried name; the signature is the
            // one the OpenGL specification defines for it.
            Some(unsafe {
                std::mem::transmute::<*const std::ffi::c_void, DrawElementsInstancedFn>(address)
            })
        }
    })
}

fn vertex_attrib_divisor_fn() -> Option<VertexAttribDivisorFn> {
    use std::sync::OnceLock;
    static FUNCTION: OnceLock<Option<VertexAttribDivisorFn>> = OnceLock::new();
    *FUNCTION.get_or_init(|| {
        let address = gl::get_proc_address("glVertexAttribDivisor");
        if address.is_null() {
            None
        } else {
            // SAFETY: as for `draw_elements_instanced_fn`.
            Some(unsafe {
                std::mem::transmute::<*const std::ffi::c_void, VertexAttribDivisorFn>(address)
            })
        }
    })
}

/// Whether this driver exposes the instancing entry points.
fn instancing_entry_points() -> bool {
    draw_elements_instanced_fn().is_some() && vertex_attrib_divisor_fn().is_some()
}

const QUAD_VERTEX: &str = r#"#version 130
in vec2 in_position;
out vec2 v_uv;
void main() {
    v_uv = in_position * 0.5 + 0.5;
    gl_Position = vec4(in_position, 0.0, 1.0);
}
"#;

const LIGHTING_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_albedo;
uniform sampler2D u_normal;
uniform sampler2D u_position;
uniform sampler2D u_shadow_map;
uniform mat4 u_light_view_proj;
uniform float u_shadow_bias;
uniform vec2 u_inv_resolution;
uniform vec2 u_shadow_inv_size;
// World size of one directional shadow texel, so the receiver offset scales
// with the fitted cascade/map instead of a fixed 0.02 (qa-render-final F5).
uniform float u_shadow_texel_world;
uniform vec3 u_light_dir;
uniform vec3 u_light_color;
uniform vec3 u_eye;
uniform vec3 u_background;
uniform vec3 u_fog_color;
uniform float u_fog_density;
uniform int u_num_point_lights;
uniform vec3 u_point_light_pos[4];
uniform vec3 u_point_light_color[4];
uniform float u_point_light_intensity[4];
uniform float u_point_light_radius[4];
uniform int u_num_spot_lights;
uniform vec3 u_spot_light_pos[4];
uniform vec3 u_spot_light_dir[4];
uniform vec3 u_spot_light_color[4];
uniform float u_spot_light_intensity[4];
uniform float u_spot_light_radius[4];
uniform float u_spot_light_inner[4];
uniform float u_spot_light_outer[4];
uniform sampler2D u_spot_shadow_map;
uniform mat4 u_spot_light_vp;
uniform float u_spot_shadow_bias;
uniform vec2 u_spot_shadow_inv_size;
// World size of one spot-map texel per unit of receiver distance
// (2 tan(fov/2) / size), so the receiver offset tracks the cone's texel size.
uniform float u_spot_shadow_texel_per_unit;
// Index of the spot light whose single shadow map was rendered (-1 = none).
uniform int u_spot_shadow_index;
uniform samplerCube u_point_shadow_cube;
uniform vec3 u_point_shadow_pos;
uniform mat4 u_point_shadow_faces[6];
uniform float u_point_shadow_bias;
// World size of one cube-face texel per unit of receiver distance (2 / size).
uniform float u_point_shadow_texel_per_unit;
// Index of the point light whose single cube shadow map was rendered (-1 = none).
uniform int u_point_shadow_index;
out vec4 fragColor;

// Receiver normal offset for a shadow texel, mirroring
// crate::deferred::shadow_normal_offset: at least one texel, floored at the
// legacy offset so a very small texel still clears the depth bias.
// tests::shadow_offset_mirror_matches_the_software_formula pins both the floor
// and the expression to the Rust function; the mirror covers finite texels
// only, since GLSL max propagates +inf and leaves NaN undefined where the
// Rust function degrades non-finite input to the floor.
float shadow_normal_offset(float texel_world) {
    return max(0.02, max(texel_world, 0.0));
}

// Zero-length vectors would make GLSL normalize undefined (NaN on some
// drivers); return zero instead so downstream dots stay finite.
vec3 safe_normalize(vec3 v) {
    float len = length(v);
    return len > 1.0e-5 ? v / len : vec3(0.0);
}

float spot_shadow_factor(vec3 world) {
    vec4 clip = u_spot_light_vp * vec4(world, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    vec3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0) {
        return 1.0;
    }
    float lit = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            float stored = texture(u_spot_shadow_map, proj.xy + vec2(x, y) * u_spot_shadow_inv_size).r;
            lit += (proj.z - u_spot_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return (lit >= 5.0) ? 1.0 : 0.0;
}

vec3 shade(vec3 n, vec3 v, vec3 l, vec3 radiance, vec3 albedo, float roughness, float metallic) {
    float n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0) {
        return vec3(0.0);
    }
    float n_dot_v = max(dot(n, v), 1.0e-4);
    vec3 h = safe_normalize(l + v);
    float n_dot_h = max(dot(n, h), 0.0);
    float v_dot_h = max(dot(v, h), 0.0);

    float a = max(roughness * roughness, 1.0e-4);
    float a2 = a * a;
    float denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    float distribution = a2 / (3.14159265 * denom * denom);
    float k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    float geometry = (n_dot_l / (n_dot_l * (1.0 - k) + k))
        * (n_dot_v / (n_dot_v * (1.0 - k) + k));
    vec3 f0 = mix(vec3(0.04), albedo, metallic);
    // The base can round slightly below zero (or above one) for near-aligned
    // vectors; pow(negative, 5) is undefined in GLSL, so clamp it.
    vec3 fresnel = f0 + (vec3(1.0) - f0) * pow(clamp(1.0 - v_dot_h, 0.0, 1.0), 5.0);
    vec3 specular = fresnel * (distribution * geometry / max(4.0 * n_dot_l * n_dot_v, 1.0e-4));
    vec3 diffuse = albedo * ((1.0 - metallic) / 3.14159265);
    return (diffuse + specular) * n_dot_l * radiance;
}

int cube_face_index(vec3 direction) {
    vec3 magnitude = abs(direction);
    if (magnitude.x >= magnitude.y && magnitude.x >= magnitude.z) {
        return direction.x >= 0.0 ? 0 : 1;
    }
    if (magnitude.y >= magnitude.z) {
        return direction.y >= 0.0 ? 2 : 3;
    }
    return direction.z >= 0.0 ? 4 : 5;
}

// Samples the single cube shadow map. The map belongs to the light selected
// by u_point_shadow_index, so direction and face matrices use its position.
float point_shadow_factor(vec3 world) {
    vec3 offset = world - u_point_shadow_pos;
    vec3 direction = safe_normalize(offset);
    vec4 clip = u_point_shadow_faces[cube_face_index(direction)] * vec4(world, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    float fragment_depth = (clip.z / clip.w) * 0.5 + 0.5;
    vec3 helper = abs(direction.y) > 0.99 ? vec3(0.0, 0.0, 1.0) : vec3(0.0, 1.0, 0.0);
    vec3 tangent = safe_normalize(cross(helper, direction));
    vec3 bitangent = cross(direction, tangent);
    float lit = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            vec3 sample_dir = safe_normalize(
                direction + (tangent * float(x) + bitangent * float(y)) * 0.004);
            float stored = texture(u_point_shadow_cube, sample_dir).r;
            lit += (fragment_depth - u_point_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return (lit >= 5.0) ? 1.0 : 0.0;
}

float shadow_factor(vec3 world) {
    vec4 clip = u_light_view_proj * vec4(world, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    vec3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0) {
        return 1.0;
    }
    float lit = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            float stored = texture(u_shadow_map, proj.xy + vec2(x, y) * u_shadow_inv_size * 1.5).r;
            lit += (proj.z - u_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return lit / 9.0;
}

float ambient_occlusion(vec3 origin, vec3 normal) {
    float occlusion = 0.0;
    vec3 to_eye = u_eye - origin;
    float centre_depth = length(to_eye);
    vec3 view = -to_eye / max(centre_depth, 1.0e-5);
    // Edge-aware: a tap may only gather from the surface the centre pixel
    // belongs to. Background texels (alpha 0) and neighbours far in front of
    // or behind the centre along the view ray are silhouettes; their position
    // is not a real neighbour and must not contribute fake occlusion.
    float depth_tolerance = max(0.1, centre_depth * 0.05);
    for (int i = 0; i < 8; i++) {
        float angle = float(i) / 8.0 * 6.2831853;
        vec2 offset = vec2(cos(angle), sin(angle)) * u_inv_resolution * 3.0;
        vec4 sampled = texture(u_position, v_uv + offset);
        if (sampled.a < 0.5) {
            continue;
        }
        vec3 sample_pos = sampled.xyz;
        float sample_depth = dot(sample_pos - u_eye, view);
        if (abs(sample_depth - centre_depth) > depth_tolerance) {
            continue;
        }
        vec3 diff = sample_pos - origin;
        float distance = length(diff);
        if (distance > 0.001 && distance < 0.6) {
            occlusion += max(0.0, dot(normalize(diff), normal) - 0.1);
        }
    }
    return clamp(1.0 - 0.12 * occlusion, 0.4, 1.0);
}

void main() {
    vec4 position = texture(u_position, v_uv);
    if (position.a < 0.5) {
        fragColor = vec4(u_background, 0.0);
        return;
    }
    vec4 albedo4 = texture(u_albedo, v_uv);
    vec3 albedo = albedo4.rgb;
    float roughness = clamp(albedo4.a, 0.05, 1.0);
    vec4 normal4 = texture(u_normal, v_uv);
    vec3 normal = length(normal4.xyz) > 1.0e-5 ? normalize(normal4.xyz) : vec3(0.0, 1.0, 0.0);
    float metallic = clamp(normal4.a, 0.0, 1.0);
    vec3 world = position.xyz;
    vec3 l = safe_normalize(-u_light_dir);
    vec3 view = safe_normalize(u_eye - world);

    float shadow = shadow_factor(world + normal * shadow_normal_offset(u_shadow_texel_world));
    float ao = ambient_occlusion(world, normal);
    vec3 color = shade(normal, view, l, u_light_color, albedo, roughness, metallic) * shadow * ao;
    for (int i = 0; i < 4; i++) {
        if (i >= u_num_point_lights) {
            break;
        }
        vec3 delta = u_point_light_pos[i] - world;
        float distance = length(delta);
        if (distance >= u_point_light_radius[i] || distance < 1.0e-5) {
            continue;
        }
        float falloff = 1.0 - distance / u_point_light_radius[i];
        // Only the light that owns the single cube map samples it; every
        // other light keeps its own distance falloff.
        float point_shadow = 1.0;
        if (i == u_point_shadow_index) {
            // One cube texel at this receiver's distance (the cube face spans
            // 90 degrees, so the texel grows linearly with distance).
            float texel = u_point_shadow_texel_per_unit * distance;
            point_shadow = point_shadow_factor(world + normal * shadow_normal_offset(texel));
        }
        vec3 radiance = u_point_light_color[i] * u_point_light_intensity[i] * falloff * falloff * point_shadow;
        color += shade(normal, view, delta / distance, radiance, albedo, roughness, metallic) * ao;
    }
    for (int i = 0; i < 4; i++) {
        if (i >= u_num_spot_lights) {
            break;
        }
        vec3 delta = u_spot_light_pos[i] - world;
        float distance = length(delta);
        if (distance >= u_spot_light_radius[i] || distance < 1.0e-5) {
            continue;
        }
        vec3 to_light = delta / distance;
        float cos_angle = dot(-to_light, safe_normalize(u_spot_light_dir[i]));
        if (cos_angle <= u_spot_light_outer[i]) {
            continue;
        }
        float cone = clamp(
            (cos_angle - u_spot_light_outer[i])
                / max(u_spot_light_inner[i] - u_spot_light_outer[i], 1.0e-4),
            0.0,
            1.0);
        float falloff = 1.0 - distance / u_spot_light_radius[i];
        float spot_shadow = 1.0;
        if (i == u_spot_shadow_index) {
            // One texel of the perspective spot map at this receiver's distance.
            float texel = u_spot_shadow_texel_per_unit * distance;
            spot_shadow = spot_shadow_factor(world + normal * shadow_normal_offset(texel));
        }
        vec3 radiance = u_spot_light_color[i] * u_spot_light_intensity[i] * falloff * falloff * cone * spot_shadow;
        color += shade(normal, view, to_light, radiance, albedo, roughness, metallic) * ao;
    }

    vec3 reflected = reflect(-view, normal);
    vec3 environment = mix(
        vec3(0.05, 0.05, 0.06),
        vec3(0.35, 0.42, 0.55),
        clamp(reflected.y * 0.5 + 0.5, 0.0, 1.0));
    vec3 f0 = mix(vec3(0.04), albedo, metallic);
    float n_dot_v = max(dot(normal, view), 1.0e-4);
    vec3 f_environment = f0 + (max(vec3(1.0 - roughness), f0) - f0) * pow(clamp(1.0 - n_dot_v, 0.0, 1.0), 5.0);
    color += environment * f_environment * ao;

    color += albedo * vec3(0.04, 0.045, 0.055) * ao;
    float fog = 1.0 - exp(-u_fog_density * length(world - u_eye));
    color = mix(color, u_fog_color, clamp(fog, 0.0, 1.0));
    fragColor = vec4(color, 1.0);
}
"#;

/// Smallest world-space normal offset applied before projecting a receiver.
///
/// Canonical for both paths: the software reference exposes the same value as
/// [`crate::deferred::MIN_SHADOW_NORMAL_OFFSET`], and
/// [`tests::cascade_shader_floor_matches_the_software_shadow_offset`] asserts
/// that the two constants are equal *and* that the number reaching the
/// generated shader source is that constant, so a drift in either declaration
/// or in the substitution fails the suite. The standalone GLSL mirror in
/// [`LIGHTING_FRAGMENT`] is pinned the same way by
/// [`tests::shadow_offset_mirror_matches_the_software_formula`]. Every
/// per-light-type offset below is `max(this, one shadow texel at the
/// receiver)`. The literal is spelled out because
/// [`cascade_lighting_fragment`] substitutes this constant into the generated
/// cascade variant.
const MIN_SHADOW_NORMAL_OFFSET: f32 = 0.02;

/// The single-map directional shadow function of [`LIGHTING_FRAGMENT`].
///
/// The cascade variant replaces exactly this text; a test asserts it stays in
/// sync with the shader literal so the replacement can never silently no-op.
const SINGLE_SHADOW_FACTOR: &str = r#"float shadow_factor(vec3 world) {
    vec4 clip = u_light_view_proj * vec4(world, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    vec3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0) {
        return 1.0;
    }
    float lit = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            float stored = texture(u_shadow_map, proj.xy + vec2(x, y) * u_shadow_inv_size * 1.5).r;
            lit += (proj.z - u_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return lit / 9.0;
}"#;

/// Builds the cascade lighting variant from [`LIGHTING_FRAGMENT`].
///
/// Only the directional shadow lookup changes: the layer is selected from the
/// fragment's camera-space view depth (from the render view matrix, so it
/// cannot disagree with the matrix the splits were fitted with), the receiver
/// is offset by at least one cascade texel, and the PCF taps read the matching
/// slice of the depth array with a per-cascade depth bias. Everything else
/// (PBR, point/spot lights, fog) stays byte-for-byte the single-map shader,
/// which is also why the legacy path keeps sampling `u_shadow_map` with
/// `u_light_view_proj` unchanged.
fn cascade_lighting_fragment() -> String {
    let declarations = format!(
        r#"uniform sampler2DArray u_cascade_shadow_map;
uniform mat4 u_cascade_light_vp[{max}];
uniform float u_cascade_splits[{max}];
uniform float u_cascade_bias[{max}];
uniform float u_cascade_texel[{max}];
uniform int u_cascade_count;
uniform mat4 u_cascade_view;
// Layer of the cascade whose split range contains a camera-space view depth:
// the last cascade whose far boundary is below it (0 before the first).
int cascade_layer(float view_depth) {{
    int layer = 0;
    for (int i = 0; i < {max}; i++) {{
        if (i >= u_cascade_count) {{
            break;
        }}
        if (view_depth >= u_cascade_splits[i]) {{
            layer = i + 1;
        }}
    }}
    return min(layer, max(u_cascade_count - 1, 0));
}}
"#,
        max = MAX_GPU_CASCADES
    );
    let shadow_factor = format!(
        r#"float shadow_factor(vec3 world, vec3 normal) {{
    int layer = cascade_layer(-(u_cascade_view * vec4(world, 1.0)).z);
    vec3 offset_world = world + normal * max({normal_offset}, u_cascade_texel[layer]);
    vec4 clip = u_cascade_light_vp[layer] * vec4(offset_world, 1.0);
    if (clip.w <= 0.0) {{
        return 1.0;
    }}
    vec3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0) {{
        return 1.0;
    }}
    float lit = 0.0;
    for (int y = -1; y <= 1; y++) {{
        for (int x = -1; x <= 1; x++) {{
            float stored = texture(u_cascade_shadow_map, vec3(proj.xy + vec2(x, y) * u_shadow_inv_size * 1.5, float(layer))).r;
            lit += (proj.z - u_cascade_bias[layer] <= stored) ? 1.0 : 0.0;
        }}
    }}
    return lit / 9.0;
}}"#,
        normal_offset = MIN_SHADOW_NORMAL_OFFSET
    );
    LIGHTING_FRAGMENT
        .replace(
            "uniform sampler2D u_shadow_map;",
            &format!("uniform sampler2D u_shadow_map;\n{declarations}"),
        )
        .replace(SINGLE_SHADOW_FACTOR, &shadow_factor)
        .replace(
            "float shadow = shadow_factor(world + normal * shadow_normal_offset(u_shadow_texel_world));",
            "float shadow = shadow_factor(world, normal);",
        )
}

const POST_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_hdr;
uniform sampler2D u_bloom_half;
uniform sampler2D u_bloom_quarter;
out vec4 fragColor;
void main() {
    vec3 color = texture(u_hdr, v_uv).rgb
        + 0.6 * texture(u_bloom_half, v_uv).rgb
        + 0.6 * texture(u_bloom_quarter, v_uv).rgb;
    float alpha = texture(u_hdr, v_uv).a;
    color = color / (color + vec3(1.0));
    color = pow(color, vec3(1.0 / 2.2));
    fragColor = vec4(color, alpha);
}
"#;

const SHADOW_VERTEX: &str = r#"#version 130
in vec3 in_position;
uniform mat4 u_light_mvp;
uniform mat4 u_model;
void main() {
    gl_Position = u_light_mvp * u_model * vec4(in_position, 1.0);
}
"#;

const SHADOW_FRAGMENT: &str = r#"#version 130
void main() { }
"#;

/// Mirrors the rasterised depth into the colour attachment (a diagnostic
/// copy; the cube's depth attachment is what `samplerCube` and
/// `GpuDeferred::read_point_shadow_face` use).
const POINT_SHADOW_FRAGMENT: &str = r#"#version 130
out vec4 fragColor;
void main() {
    fragColor = vec4(gl_FragCoord.z, gl_FragCoord.z, gl_FragCoord.z, 1.0);
}
"#;

const BRIGHT_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_source;
out vec4 fragColor;
void main() {
    vec3 color = texture(u_source, v_uv).rgb;
    float luma = dot(color, vec3(0.2126, 0.7152, 0.0722));
    vec3 bright = (luma > 1.0) ? color * ((luma - 1.0) / luma) : vec3(0.0);
    fragColor = vec4(bright, 1.0);
}
"#;

const DOWNSAMPLE_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_source;
uniform vec2 u_texel;
out vec4 fragColor;
void main() {
    vec3 color = 0.25 * (
        texture(u_source, v_uv + u_texel * vec2(-0.5, -0.5)).rgb +
        texture(u_source, v_uv + u_texel * vec2( 0.5, -0.5)).rgb +
        texture(u_source, v_uv + u_texel * vec2(-0.5,  0.5)).rgb +
        texture(u_source, v_uv + u_texel * vec2( 0.5,  0.5)).rgb);
    fragColor = vec4(color, 1.0);
}
"#;

/// The bloom-downsample GLSL pair for one arm.
///
/// Both stages must come from the same arm: a `#version 450` vertex linked
/// with a `#version 130` fragment does not compile. The derived pair is the
/// two embedded goldens the port pipeline already pins; the Rust pair is this
/// file's constants.
fn downsample_sources(kind: crate::shader::ShaderSourceKind) -> (&'static str, &'static str) {
    match kind {
        crate::shader::ShaderSourceKind::RustConstant => (QUAD_VERTEX, DOWNSAMPLE_FRAGMENT),
        crate::shader::ShaderSourceKind::HlslDerived => (
            ow_shader::shipped::QUAD_VERTEX_GLSL,
            ow_shader::shipped::DOWNSAMPLE_FRAGMENT_GLSL,
        ),
    }
}

/// The sampler name each downsample arm declares.
///
/// The Rust constant names its sampler `u_source`; spirv-cross splits the HLSL
/// `Texture2D`/`SamplerState` pair and recombines it under
/// `SPIRV_Cross_Combined<texture><sampler>`, so the engine has to bind the
/// renamed one on the derived arm. `downsample_sampler_names_match_the_sources`
/// pins both against the actual shader text.
fn downsample_sampler_name(kind: crate::shader::ShaderSourceKind) -> &'static str {
    match kind {
        crate::shader::ShaderSourceKind::RustConstant => "u_source",
        crate::shader::ShaderSourceKind::HlslDerived => {
            "SPIRV_Cross_Combinedu_sourceu_source_sampler"
        }
    }
}

const FXAA_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_source;
uniform vec2 u_inv_resolution;
out vec4 fragColor;
float luma(vec3 color) { return dot(color, vec3(0.2126, 0.7152, 0.0722)); }
void main() {
    vec4 center = texture(u_source, v_uv);
    vec3 left = texture(u_source, v_uv - vec2(u_inv_resolution.x, 0.0)).rgb;
    vec3 right = texture(u_source, v_uv + vec2(u_inv_resolution.x, 0.0)).rgb;
    vec3 up = texture(u_source, v_uv - vec2(0.0, u_inv_resolution.y)).rgb;
    vec3 down = texture(u_source, v_uv + vec2(0.0, u_inv_resolution.y)).rgb;
    float lo = min(min(luma(left), luma(right)), min(luma(up), luma(down)));
    float hi = max(max(luma(left), luma(right)), max(luma(up), luma(down)));
    if (hi - lo > 0.12) {
        fragColor = vec4((left + right + up + down + center.rgb) * 0.2, center.a);
    } else {
        fragColor = center;
    }
}
"#;

/// Temporal resolve: reprojects last frame's colour with the per-pixel motion
/// vector, rejects history that no longer belongs to the same surface
/// (disocclusions, untracked motion) and clamps the rest to the current 3x3
/// neighbourhood so it cannot ghost. Non-finite colours are sanitised so one
/// NaN can never enter the history. Runs only when TAA is enabled; the parity
/// harness has a dedicated TAA-enabled variant.
///
/// The clamp also bounds what the resolve can produce: `lo..hi` contains the
/// current texel by construction, history is clamped into the same box and
/// the mix of two in-box values stays inside it, so a resolved pixel can
/// never differ from the current image by more than that pixel's local 3x3
/// shading contrast - stale history cannot leak a distant colour through.
///
/// # Motion vectors
///
/// The geometry pass writes attachment 3 (`read_velocity`):
/// `xy` = previous UV minus current UV in pixels, `z` = the previous-frame
/// clip `w` (view depth), `w` = validity. For static geometry this is the
/// exact camera reprojection from the previous view-projection. A
/// [`GpuObjectHistory`] that supplies a previous model gets its actual
/// previous position reprojected instead (`u_prev_view_proj` carries
/// previous view-projection times previous model), and one that supplies a
/// previous bone palette reprojects the same vertex skinned with that
/// palette, so object and bone motion are both tracked.
/// The documented tolerances are one pixel for the vector-vs-reprojection
/// agreement and `max(0.05, 0.02 * clip.w)` world units for the depth and
/// position agreement (one texel footprint at that depth, floored).
///
/// History acceptance follows the same split: a vector that agrees with the
/// camera reprojection must pass the original strict depth and world-position
/// tests (static surfaces), while a vector that disagrees can only come from a
/// supplied previous transform (model or bones) and is validated against the
/// surface stored at its previous pixel (the previous position buffer's own
/// clip `w` must equal the depth the vector carried). A disoccluded pixel
/// reads a different surface there and is still rejected, so a moved object
/// keeps its own history without ghosting its old position.
///
/// # Orthographic projections
///
/// Under an orthographic projection `clip.w` is a constant 1, so a `w`-only
/// guard degenerates: `abs(motion.z - clip.w)` and `previous_clip.w > 0.0`
/// accept any surface, and a point behind the camera has `w = 1`. The resolve
/// therefore tests the whole clip volume (`clip_in_view`: `w > 0` and
/// `abs(z) <= w`, which rejects behind-camera and past-far points on `z`), and
/// where a depth agreement was expressed on `w` it uses the distance past the
/// near plane recovered from `clip.z` instead (see `view_depth`: exact from
/// the matrix, with the eye's near offset the one term a combined
/// view-projection cannot recover). The
/// projection kind is read from the previous view-projection's last row
/// (`(0, 0, -1, 0)` perspective, `(0, 0, 0, 1)` ortho), never from `w` alone:
/// `clip.w` is the dot of `(position, 1)` with that row, so `w` is independent
/// of the position exactly when the row's xyz part is zero - the definition of
/// an orthographic projection. Under perspective the row is the camera's
/// forward direction, a unit vector for any rigid view. Column 3 is not a
/// projection-kind quantity: it is the clip-space image of the origin, so it
/// moves with the eye and the depth range (a far=100 ortho at eye z=8 reads
/// 0.84 there, past the 0.5 threshold, while far=20 reads 0.21 - the shipped
/// scene only passed by luck). A projection-kind change is a [`camera_cut`],
/// so a frame never resolves across a switch.
///
/// Measured on the parity scene (RX 580) against the supersampled reference
/// (the uniform mean of the 16 jitter phases): the GPU's own uniform phase
/// mean matches that reference at MAE 0.0001, so the reference is exact. One
/// jittered frame is at MAE 0.0087 (0.0080 averaged over all 16 phases); this
/// resolve is at 0.0124, with p95 0.0629, edge MAE 0.0223, interior MAE
/// 0.0048 and interior max 0.1334 - all inside their bounds (global MAE gate
/// 0.02). The gap to one sample is inherent to a single-history exponential
/// average plus neighbourhood clamp; replaying the resolve from the real GPU
/// buffers attributes it:
/// - half-float history storage is not the cause: an f32 replay gives the
///   same 0.0124 and the per-frame round-trip error is ~1e-5;
/// - the 0.9 EMA phase weights span 3.47x at the measured frame, with a
///   mean-jitter bias of only 0.009 px; raising the weight to 0.95/0.98 makes
///   the result worse (0.0136/0.0145), so the weighting is not the limiter;
/// - the clamp is load-bearing anti-ghosting (removing it: 0.0381, widening
///   to 5x5: 0.0229, union with the history's own box: 0.0381), yet it also
///   shaves a valid temporal average back toward the current sample every
///   frame: on pixels whose lighting history is smooth (temporal range
///   <= 0.05) one frame is at 0.0010 while this resolve is at 0.0075;
/// - rejection cannot replace it: reprojected world-position distances are
///   p50 0.016 m, p90 0.045 m, p99 0.474 m, and tightening the tolerance from
///   0.02*w to 0.004*w moves MAE only 0.0124 -> 0.0120;
/// - motion vectors do not close the gap either: the vector resolve measures
///   the same 0.0124 as the position resolve it replaced, its agreement and
///   depth tests rejected 0.0% of samples (the vector is the camera
///   reprojection for static geometry, so it can only diverge for object
///   motion), and a Catmull-Rom history fetch was worse (0.0230, with 80% of
///   samples clamped: the sharper kernel leaves the neighbourhood box more
///   often than bilinear).
///
/// The best replayed EMA configuration was the clamp without rejection
/// (0.0118), still behind one frame: an EMA assigns each phase the leftover of
/// a geometric series instead of 1/16. The exact-cycle accumulation above was
/// then implemented and measured on the same scene (RX 580):
/// - GPU parity against the supersampled reference: TAA MAE 0.0050 against
///   0.0087 for one jittered frame (0.0124 before), 1.73x better than one
///   sample; the 16-phase uniform mean of the same GPU frames is 0.0001.
/// - the CPU replay of the real GPU buffers measures 0.0046 for the cycle
///   resolve, and its no-clamp twin also 0.0046: the final clamp is no longer
///   the limiter.
/// - the residual is concentrated on pixels the reference's own identity mask
///   excludes (coverage < 1 or a world-position jump across the cycle):
///   replay MAE 0.0010 on stable pixels, 0.0006 interior, 0.0009 on smooth
///   lighting, against 0.0292 on excluded ones. That is the rejection reset
///   doing its anti-ghosting job at disocclusions, not a weighting error.
///
/// # Exact-cycle accumulation
///
/// When the camera is unchanged between frames the resolve switches from the
/// EMA to a bounded multi-frame history: layer 1 of the history array holds the
/// running mean of the phases in the current cycle plus their count (alpha),
/// blended as `mix(previous_mean, running_mean, count / TAA_JITTER_FRAMES)`.
/// The blend weights sum to one and both terms are uniform means over a whole
/// cycle, so a static camera converges to the uniform cycle mean - the same
/// image the supersampled reference is built from. The window is bounded to
/// exactly one jitter cycle by restarting a pixel's mean when its count reaches
/// the cycle length, so the represented history is at most
/// [`TAA_JITTER_FRAMES`] = 16 frames however long the camera stays still, and
/// the whole ring is one RGBA16F texel per pixel (layer 1 of [`TaaTargets`])
/// instead of 16 stored frames. Moving cameras keep the EMA path unchanged:
/// the cycle state is invalidated (written zero) and the resolve falls back to
/// the reprojected single history. The same fallback applies to a frame with
/// tracked object motion, which breaks the static-image premise the cycle mean
/// relies on. Both paths finish with the 3x3 clamp, so a disoccluded surface
/// restarts from its current colour instead of ghosting.
///
/// The mode travels in the sign of `u_history_weight` (a negative value
/// selects the cycle path and its magnitude is the cycle length): that
/// uniform already exists, so the shader's uniform interface - and the audit
/// that pins it in `shader.rs` - stays unchanged.
///
/// # Moving-camera weighting
///
/// While the camera moves the exact-cycle premise fails and the settled EMA
/// gives the newest jitter phase `TAA_HISTORY_WEIGHT^(phases - 1)` (4.85x at
/// 0.9 over 16 phases) the weight of the oldest, so a moving camera's average
/// is phase-biased. A phase-normalised running mean (uniform window over the
/// cycle, count saturating instead of restarting, span 2.63x) was implemented
/// and measured against the supersampled reference on the moving-camera
/// parity scene in `src/bin/benchmark.rs`: it is *worse* than the EMA
/// (MAE 0.0199 against 0.0136, p95 0.1191 against 0.0861, interior MAE 0.0199
/// against 0.0137). The flatter weights do not pay for the longer window:
/// each reprojection resamples the history bilinearly, so a window that
/// keeps samples twice as long accumulates visibly more blur on moving
/// content. The EMA stays the moving-camera weighting and the TAA-07 skew
/// remains bounded, not eliminated
/// (`taa_ema_phase_weights_stay_near_the_uniform_cycle_average`).
///
/// Attachment 0 is the resolved HDR colour, attachment 1 the world position
/// saved for next frame's rejection test (RGBA32F: it must keep its sign),
/// attachment 2 the cycle state (running mean in RGB, count in alpha).
const TAA_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_current;
// Layer 0: previous resolved colour. Layer 1: running cycle mean + count.
uniform sampler2DArray u_history;
uniform sampler2D u_position;
uniform sampler2D u_prev_position;
// Motion vector attachment: xy previous-minus-current UV in pixels, z the
// previous-frame clip w (view depth), w validity.
uniform sampler2D u_velocity;
uniform mat4 u_prev_view_proj;
uniform vec2 u_inv_resolution;
// EMA history weight; negative selects the exact-cycle path and its
// magnitude is the jitter cycle length.
uniform float u_history_weight;

// Whether a clip-space position is inside the view volume: in front of the
// camera (w > 0) and between the near and far planes (-w <= z <= w). Under a
// perspective projection w is the view depth, so the sign test is the
// behind-camera test; under an orthographic projection w is a constant 1 and
// only the z bounds reject a point behind the camera.
bool clip_in_view(vec4 clip) {
    return clip.w > 0.0 && abs(clip.z) <= clip.w;
}

// Whether the previous view-projection is orthographic. `clip.w` is the dot of
// (position, 1) with the matrix's last row, so w is independent of the position
// - the meaning of an orthographic projection here - exactly when that row's
// xyz part is zero. Under perspective the row is the camera's forward axis
// (unit length for a rigid view); under ortho it is (0, 0, 0, 1).
// GLSL is column-major: the last row is [0].w, [1].w, [2].w - NOT [3].xyz.
// Column 3 is the clip-space image of the origin and moves with the eye and
// the depth range: at eye z=8 an ortho far=100 reads 0.84 there (past the
// threshold, the measured misclassification) while far=20 reads 0.21.
bool orthographic_projection() {
    return length(vec3(u_prev_view_proj[0].w, u_prev_view_proj[1].w, u_prev_view_proj[2].w)) < 0.5;
}

// View depth of a clip position, the quantity the tolerances below are
// relative to. Under a perspective projection it is clip.w, the exact
// distance along the view axis. Under an orthographic one w is constant, so
// the depth is recovered from clip.z instead:
//
//   clip.z = m10 * z_view + m14       (the projection is affine in z)
//   depth past the near plane = -z_view - near
//                             = (clip.z + 1) * (far - near) / 2
//   far - near = 2 / length(row2.xyz) (row2 = -m10 * forward, |forward| = 1)
//
// so (clip.z + 1) / length(row2.xyz) is exact from the matrix alone. The
// distance from the eye is that plus `near`, the one offset a combined
// view-projection cannot recover: sliding the eye along the view axis and
// shifting both planes by the same amount leaves every matrix entry
// unchanged (the eye only appears in column 3 and the w entries, which the
// projection's own offsets absorb). Differences between samples are exact
// either way, which is all the tests below compare, and the tolerance is
// scaled by this near-relative value. Positive inside the view volume,
// negative behind the camera.
float view_depth(vec4 clip, bool orthographic) {
    if (!orthographic) {
        return clip.w;
    }
    return (clip.z + 1.0)
        / length(vec3(u_prev_view_proj[0].z, u_prev_view_proj[1].z, u_prev_view_proj[2].z));
}

// GLSL 1.30 has no isnan; a value is finite when it equals itself and stays
// far below the half-float ceiling.
bool finite3(vec3 c) {
    return all(equal(c, c)) && all(lessThan(abs(c), vec3(1.0e30)));
}

// Rejects NaN/Inf and clamps into the finite half-float range so the
// RGBA16F history can neither poison nor saturate.
vec3 sanitize3(vec3 c, vec3 fallback) {
    return finite3(c) ? clamp(c, vec3(0.0), vec3(60000.0)) : fallback;
}

// The world-position attachment is RGBA32F, so it only needs the non-finite
// guard: clamping it to the HDR colour range would fold every negative world
// coordinate to zero, and the next frame's rejection test would then discard
// valid history for every pixel with a negative x/y/z.
vec3 sanitize_position3(vec3 p) {
    return finite3(p) ? clamp(p, vec3(-60000.0), vec3(60000.0)) : vec3(0.0);
}

void main() {
    vec4 position = texture(u_position, v_uv);
    vec4 motion = texture(u_velocity, v_uv);
    vec4 current4 = texture(u_current, v_uv);
    vec3 current = sanitize3(current4.rgb, vec3(0.0));
    // Axis-aligned neighbourhood box of the current frame. Non-finite
    // neighbours are replaced by the centre so min/max stay defined.
    vec3 lo = current;
    vec3 hi = current;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            vec3 neighbor = sanitize3(
                texture(u_current, v_uv + vec2(x, y) * u_inv_resolution).rgb, current);
            lo = min(lo, neighbor);
            hi = max(hi, neighbor);
        }
    }
    vec3 resolved = current;
    // Written every frame: the cycle state when the cycle path runs, zero
    // otherwise, so a moving frame can never leave a stale mean behind.
    vec4 accumulation = vec4(0.0);
    bool cycle = u_history_weight < 0.0;
    float cycle_length = max(-u_history_weight, 1.0);
    if (position.a >= 0.5 && finite3(position.xyz) && u_history_weight != 0.0) {
        // Motion-vector reprojection: the attachment holds previous-minus-
        // current UV in pixels, so scaling it back to UV gives the pixel this
        // surface covered last frame. For static geometry this is the exact
        // camera reprojection; a moving object that supplied its previous
        // transform is reprojected to its own previous position instead (see
        // the acceptance tests below).
        vec2 prev_uv = v_uv + motion.xy * u_inv_resolution;
        bool motion_valid = motion.w >= 0.5
            && all(equal(motion.xy, motion.xy))
            && all(lessThan(abs(motion.xy), vec2(1.0e30)));
        bool orthographic = orthographic_projection();
        vec4 clip = u_prev_view_proj * vec4(position.xyz, 1.0);
        if (motion_valid) {
            if (prev_uv.x >= 0.0 && prev_uv.x <= 1.0 && prev_uv.y >= 0.0 && prev_uv.y <= 1.0) {
                vec4 previous = texture(u_prev_position, prev_uv);
                bool previous_valid = previous.a >= 0.5 && finite3(previous.xyz);
                vec4 previous_clip = u_prev_view_proj * vec4(previous.xyz, 1.0);
                bool accept = false;
                // The clip-volume test replaces the bare w sign: under an
                // orthographic projection w never rejects (it is a constant),
                // the z bounds do - and they also reject a point past the far
                // plane, which has no history either.
                if (clip_in_view(clip)) {
                    // Velocity agreement: the stored vector and the camera
                    // reprojection of the same world point must name the same
                    // previous pixel to within one pixel. They always agree
                    // for a static object; a disagreement means the object
                    // supplied its own previous transform, so the vector
                    // follows the surface instead of the camera.
                    vec2 expected = clip.xy / clip.w * 0.5 + 0.5;
                    float velocity_error_px = length((prev_uv - expected) / u_inv_resolution);
                    if (velocity_error_px <= 1.0) {
                        // Camera-only vector: the original strict tests.
                        // Depth-relative tolerance shared by the depth and
                        // position tests: one texel footprint of world
                        // position at this depth, floored so very near
                        // surfaces still clear interpolation. The previous
                        // surface must be this same point, so object motion
                        // and disocclusions are rejected. Under ortho w is
                        // constant, so the depth agreement is the stored
                        // surface's view depth against this fragment's.
                        float tolerance = max(0.05, 0.02 * view_depth(clip, orthographic));
                        bool depth_agrees = orthographic
                            ? (abs(view_depth(previous_clip, orthographic)
                                - view_depth(clip, orthographic)) <= tolerance)
                            : (abs(motion.z - clip.w) <= tolerance);
                        accept = depth_agrees
                            && previous_valid
                            && distance(previous.xyz, position.xyz) <= tolerance;
                    } else if (previous_valid) {
                        // Object motion: the vector names a different pixel
                        // than the camera reprojection, and that pixel must
                        // hold the surface this fragment came from. Its own
                        // clip w is the view depth the vector carried, so a
                        // correct object vector agrees exactly, while a
                        // pixel the object just uncovered reads the
                        // background there and fails by its depth gap.
                        // Ortho: w is constant, so the depth agreement is
                        // the stored surface's view depth against this
                        // fragment's under the previous camera.
                        float tolerance = max(0.05, 0.02 * abs(view_depth(previous_clip, orthographic)));
                        bool depth_agrees = orthographic
                            ? (abs(view_depth(previous_clip, orthographic)
                                - view_depth(clip, orthographic)) <= tolerance)
                            : (abs(motion.z - previous_clip.w) <= tolerance);
                        accept = clip_in_view(previous_clip) && depth_agrees;
                    }
                }
                if (accept) {
                    vec3 history = sanitize3(
                        texture(u_history, vec3(prev_uv, 0.0)).rgb, current);
                    if (cycle) {
                        // Bounded window: a pixel's mean restarts at the cycle
                        // length, so it never averages more than one cycle.
                        vec4 stored = texture(u_history, vec3(v_uv, 1.0));
                        float count = stored.a;
                        vec3 running = stored.rgb;
                        if (count >= cycle_length) {
                            count = 0.0;
                            running = vec3(0.0);
                        }
                        running += (current - running) / (count + 1.0);
                        count += 1.0;
                        // t = 1 on the last phase: the completed cycle mean.
                        float t = min(count / cycle_length, 1.0);
                        resolved = mix(history, running, t);
                        accumulation = vec4(running, count);
                    } else {
                        resolved = mix(current, clamp(history, lo, hi), u_history_weight);
                    }
                }
            }
        }
    }
    // The anti-ghosting invariant: neither path may leave the current
    // neighbourhood, whatever the history holds.
    resolved = clamp(resolved, lo, hi);
    gl_FragData[0] = vec4(sanitize3(resolved, current), current4.a);
    gl_FragData[1] = vec4(sanitize_position3(position.xyz), position.a);
    gl_FragData[2] = accumulation;
}
"#;

/// Pass-through of the LDR target when TAA already anti-aliased the image and
/// FXAA would only blur it again.
const COPY_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_source;
out vec4 fragColor;
void main() {
    fragColor = texture(u_source, v_uv);
}
"#;

/// Per-object material for the GPU deferred G-buffer.
#[derive(Clone, Copy)]
pub struct GpuMaterial {
    pub albedo: u32,
    pub normal: u32,
    /// Packed surface map: `r` = roughness, `g` = metallic.
    pub surface: u32,
    /// Detail-albedo map, sampled at `uv * detail_scale` and multiplied into
    /// the albedo like [`crate::deferred::DETAIL_ALBEDO_PROPERTY`].
    pub detail: u32,
    /// Tangent-space wrinkle normal map, applied through the raw TBN like
    /// [`crate::deferred::WRINKLE_NORMAL_PROPERTY`].
    pub wrinkle: u32,
    /// Constant fallbacks used when the maps are absent.
    pub roughness: f32,
    pub metallic: f32,
    /// UV multiplier for the detail map.
    pub detail_scale: Vec2,
    /// Wrinkle blend weight in `0..=1`.
    pub wrinkle_strength: f32,
}

impl Default for GpuMaterial {
    fn default() -> Self {
        Self {
            albedo: 0,
            normal: 0,
            surface: 0,
            detail: 0,
            wrinkle: 0,
            roughness: 0.0,
            metallic: 0.0,
            // Neutral defaults: an unscaled detail map and a fully applied
            // wrinkle when one is bound.
            detail_scale: Vec2::ONE,
            wrinkle_strength: 1.0,
        }
    }
}

impl GpuMaterial {
    pub fn flat(roughness: f32, metallic: f32) -> Self {
        Self {
            roughness,
            metallic,
            ..Self::default()
        }
    }

    /// Authors the material scalars from a [`Material`]'s authored properties.
    ///
    /// The software deferred path reads its detail inputs from the material
    /// properties [`crate::deferred::DETAIL_SCALE_PROPERTY`] and
    /// [`crate::deferred::WRINKLE_STRENGTH_PROPERTY`]. Without this
    /// constructor the GPU fields were reachable only by hand, so the same
    /// asset rendered with different detail tiling and wrinkle weight on the
    /// two back ends (roadmap item 23 L7).
    ///
    /// Property forms match the software path exactly: a `Vec2` scale, or a
    /// uniform `Float` scale applied to both axes; strength is a `Float` or an
    /// `Int`. A non-finite scale component falls back to one, a non-finite
    /// strength to zero, and the strength is clamped to `0..=1`. The flat
    /// surface scalars come from [`Material::roughness`]/[`Material::metallic`].
    ///
    /// Texture slots stay zero: the GPU path binds GL texture ids owned by the
    /// renderer, which a [`Material`] does not carry. Set them on the result,
    /// e.g. `GpuMaterial { albedo, ..GpuMaterial::from_material(&material) }`.
    pub fn from_material(material: &Material) -> Self {
        Self {
            roughness: finite_or(material.roughness, 0.0).clamp(0.0, 1.0),
            metallic: finite_or(material.metallic, 0.0).clamp(0.0, 1.0),
            detail_scale: material_vec2(material, crate::deferred::DETAIL_SCALE_PROPERTY)
                .map(|scale| Vec2::new(finite_or(scale.x, 1.0), finite_or(scale.y, 1.0)))
                .unwrap_or(Vec2::ONE),
            wrinkle_strength: crate::deferred::wrinkle_strength(material),
            ..Self::default()
        }
    }

    /// Finite, in-range detail and wrinkle scalars for the GL uniforms.
    ///
    /// Mirrors the Prologue boundary: a non-finite `detail_scale` component
    /// falls back to one, a non-finite `wrinkle_strength` to zero, and the
    /// strength is clamped to `0..=1`. Both fields are public, so without this
    /// a hostile value reaches the uniforms directly (GLSL `clamp(NaN, ..)` is
    /// undefined and a NaN scale poisons every detail lookup of the object).
    pub fn sanitized(self) -> Self {
        let finite_or = |value: f32, fallback: f32| {
            if value.is_finite() {
                value
            } else {
                fallback
            }
        };
        Self {
            detail_scale: Vec2::new(
                finite_or(self.detail_scale.x, 1.0),
                finite_or(self.detail_scale.y, 1.0),
            ),
            wrinkle_strength: finite_or(self.wrinkle_strength, 0.0).clamp(0.0, 1.0),
            ..self
        }
    }
}

/// Returns `value` when finite, `fallback` otherwise.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// A `Vec2`-or-uniform-`Float` material property, like the software path's
/// [`crate::deferred::DETAIL_SCALE_PROPERTY`] reader.
fn material_vec2(material: &Material, name: &str) -> Option<Vec2> {
    match material.get_property(name)? {
        MaterialProperty::Vec2(value) => Some(*value),
        MaterialProperty::Float(value) => Some(Vec2::new(*value, *value)),
        _ => None,
    }
}

/// One dynamic point light for the GPU lighting pass.
#[derive(Debug, Clone, Copy)]
pub struct GpuPointLight {
    pub position: Vec3,
    pub color: Vec3,
    pub intensity: f32,
    pub radius: f32,
    /// Whether this light wants cube shadows. The GPU keeps a single cube
    /// shadow map, so only the nearest casting point light of the kept set is
    /// sampled.
    pub cast_shadows: bool,
}

/// One dynamic spot light for the GPU lighting pass.
#[derive(Debug, Clone, Copy)]
pub struct GpuSpotLight {
    pub position: Vec3,
    pub direction: Vec3,
    pub color: Vec3,
    pub intensity: f32,
    pub radius: f32,
    pub inner_cone_cosine: f32,
    pub outer_cone_cosine: f32,
}

/// One directional shadow cascade handed to the GPU.
///
/// `view_projection` is the light matrix that renders casters into (and
/// projects receivers out of) this cascade's depth layer; `split_far` is the
/// camera-space view depth where the next cascade starts. `texel_world`,
/// `depth_range` and `shadow_map_size` describe the fitted map so the lighting
/// pass can scale its bias and normal offset per cascade and detect a map-size
/// mismatch. Build the slice with [`GpuCascade::from_shadow_pass`] after
/// fitting a [`crate::pass::ShadowPass`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuCascade {
    pub view_projection: Mat4,
    pub split_far: f32,
    /// World units covered by one shadow texel in this cascade.
    pub texel_world: f32,
    /// Light-space depth extent of the fitted ortho volume.
    pub depth_range: f32,
    /// Resolution the cascade was fitted for; must match the pipeline's.
    pub shadow_map_size: u32,
}

impl GpuCascade {
    /// Converts a fitted [`crate::pass::ShadowPass`] into GPU cascade inputs.
    ///
    /// Every [`crate::shadow_map::Cascade`] supplies its view-projection, far
    /// split, texel size and depth range; the shadow map size comes from
    /// [`crate::pass::ShadowPass::shadow_map_size`]. The result is empty until
    /// the pass has fitted at least one cascade.
    pub fn from_shadow_pass(pass: &crate::pass::ShadowPass) -> Vec<Self> {
        let size = pass.shadow_map_size();
        pass.cascades()
            .iter()
            .map(|cascade| Self {
                view_projection: cascade.view_projection,
                split_far: cascade.split_far,
                texel_world: cascade.texel_world,
                depth_range: (cascade.far - cascade.near).max(0.0),
                shadow_map_size: size,
            })
            .collect()
    }
}

/// Normalised depth bias for one cascade that preserves the single-map texel
/// safety margin.
///
/// The legacy map fits a `6 * radius` deep ortho volume, so `directional_bias`
/// spans `bias * 6 * shadow_map_size` texels of its depth range. A cascade's
/// depth range is far tighter, so the same normalised bias would cover only a
/// couple of texels and grazing receivers would acne (CSM-5). Scaling by
/// `texel_world / depth_range` reproduces the legacy margin; the depth range is
/// floored at the map's own footprint so a degenerate fit can grow the bias by
/// at most 6x.
pub fn cascade_shadow_bias(
    directional_bias: f32,
    texel_world: f32,
    depth_range: f32,
    shadow_map_size: u32,
) -> f32 {
    let bias = if directional_bias.is_finite() {
        directional_bias.max(0.0)
    } else {
        0.0
    };
    let texel = if texel_world.is_finite() {
        texel_world.max(0.0)
    } else {
        0.0
    };
    let size = shadow_map_size.max(1) as f32;
    let margin_texels = bias * LEGACY_SHADOW_DEPTH_FACTOR * size;
    // One map diameter is the smallest sensible depth range: clamping there
    // bounds the bias at 6x the requested value.
    let depth_range = if depth_range.is_finite() {
        depth_range.max(texel * size)
    } else {
        texel * size
    };
    let depth_range = depth_range.max(1.0e-4);
    (margin_texels * texel / depth_range).max(bias)
}

/// Depth extent of the legacy directional light volume in units of the fitted
/// ortho radius (`Mat4::orthographic(.., 0.05, radius * 6.0)`).
const LEGACY_SHADOW_DEPTH_FACTOR: f32 = 6.0;

/// Index of the cascade containing a camera-space `view_depth`, mirroring the
/// lighting shader's layer selection.
///
/// `split_fars` holds one far boundary per cascade, in increasing order. The
/// result is the last cascade whose boundary is at or below `view_depth`
/// (cascade `0` before the first boundary), clamped to the available layers.
/// An empty slice selects layer `0`.
pub fn select_cascade_layer(view_depth: f32, split_fars: &[f32]) -> usize {
    // A boundary starts the next cascade: count the boundaries at or below
    // the depth, then clamp to the last available layer.
    let layer = split_fars
        .iter()
        .filter(|split| view_depth >= **split)
        .count();
    layer.min(split_fars.len().saturating_sub(1))
}

/// Lighting inputs for one GPU deferred frame.
pub struct GpuLighting<'a> {
    pub direction: Vec3,
    pub color: Vec3,
    pub eye: Vec3,
    pub background: Vec3,
    pub fog_color: Vec3,
    pub fog_density: f32,
    /// Depth bias for the directional shadow lookup.
    pub shadow_bias: f32,
    /// Per-point-light depth bias; missing entries use [`Self::shadow_bias`].
    pub point_shadow_bias: &'a [f32],
    /// Per-spot-light depth bias; missing entries use [`Self::shadow_bias`].
    pub spot_shadow_bias: &'a [f32],
    /// Per-spot-light shadow casting. The GPU keeps a single spot shadow map,
    /// so only the first casting spot light is sampled.
    pub spot_shadow_casters: &'a [bool],
    /// Fitted directional cascades, nearest first (capped at
    /// [`MAX_GPU_CASCADES`]). Empty (the default) or a single entry keeps the
    /// legacy single-shadow-map path; two or more render and sample the
    /// `GL_TEXTURE_2D_ARRAY` cascade path.
    pub cascades: &'a [GpuCascade],
    pub point_lights: &'a [GpuPointLight],
    pub spot_lights: &'a [GpuSpotLight],
}

impl<'a> GpuLighting<'a> {
    pub fn new(direction: Vec3, color: Vec3, eye: Vec3, background: Vec3) -> Self {
        Self {
            direction,
            color,
            eye,
            background,
            fog_color: Vec3::ZERO,
            fog_density: 0.0,
            // Matches the software reference's DeferredLight default.
            shadow_bias: 0.005,
            point_shadow_bias: &[],
            spot_shadow_bias: &[],
            spot_shadow_casters: &[],
            cascades: &[],
            point_lights: &[],
            spot_lights: &[],
        }
    }

    /// Supplies fitted directional cascades, enabling the cascade path when
    /// two or more are given.
    pub fn with_cascades(mut self, cascades: &'a [GpuCascade]) -> Self {
        self.cascades = cascades;
        self
    }
}

/// One drawable submitted to the GPU deferred pipeline.
pub struct GpuObject<'a> {
    pub vertices: &'a [Vertex],
    pub indices: &'a [u32],
    pub model: Mat4,
    pub material: GpuMaterial,
    /// Optional bone palette indexed by each vertex's `bone_indices`. When
    /// present, the G-buffer vertex shader skins the vertex with the weighted
    /// sum of the referenced matrices (linear blend skinning): palettes up to
    /// [`MAX_GPU_BONES`] use the uniform array, larger ones (up to
    /// [`MAX_TEXTURE_BONES`]) the bone palette texture. The shadow vertex
    /// program has no bone inputs, so the shadow passes instead draw a
    /// CPU-posed copy of the vertices ([`shadow_posed_vertices`]) that applies
    /// the same skinning; a posed caster therefore casts its posed shadow, and
    /// the single-map light volume is fitted to the posed world bounds too
    /// ([`shadow_posed_objects`]).
    pub bones: Option<&'a [Mat4]>,
    /// Number of valid entries in `bones`; the shader only sees
    /// [`MAX_GPU_BONES`] of them through the uniform array, or
    /// [`MAX_TEXTURE_BONES`] through the bone texture. Ignored when `bones`
    /// is `None`.
    pub bone_count: u32,
}

impl<'a> GpuObject<'a> {
    /// Pairs this object with the transform it had in the previous frame.
    ///
    /// The geometry pass then emits the object's true motion vector instead of
    /// the camera-only reprojection: `v_prev_clip` becomes
    /// `previous_view_projection * previous_model * prev_local`. Submit the
    /// result through [`GpuDeferred::render_with_history`] or
    /// [`GpuDeferred::render_for_overlays_with_history`]; the plain object
    /// methods keep the old camera-only behaviour.
    ///
    /// The previous transform covers the object matrix only. Bone motion is
    /// covered too when the caller supplies a previous palette with
    /// [`GpuObjectHistory::with_previous_bones`]; without one a skinned object
    /// gets a partially correct vector (object motion tracked, bone motion
    /// not).
    pub fn with_previous_model(self, previous_model: Mat4) -> GpuObjectHistory<'a> {
        GpuObjectHistory {
            object: self,
            previous_model: Some(previous_model),
            previous_bones: None,
        }
    }
}

/// A [`GpuObject`] together with its previous-frame pose.
///
/// This is the additive object input for motion vectors: the object API
/// itself ([`GpuObject`]) keeps its fields unchanged, so existing submissions
/// keep compiling and keep the camera-only vector. A `previous_model` of
/// `None` is exactly the plain object; `Some(matrix)` makes the geometry pass
/// reproject the object's actual previous position.
///
/// `previous_bones` is the previous-frame bone palette of a skinned object,
/// indexed like `object.bones`. When present, the geometry vertex shader
/// evaluates the same weighted skinning sum for the previous pose (same bone
/// indices, weights and clamp, only the palette differs), so bone motion is
/// tracked as well as object motion. `None` keeps the previous behaviour.
pub struct GpuObjectHistory<'a> {
    pub object: GpuObject<'a>,
    pub previous_model: Option<Mat4>,
    pub previous_bones: Option<&'a [Mat4]>,
}

impl<'a> GpuObjectHistory<'a> {
    /// Wraps an object with no previous pose (the camera-only vector).
    pub fn new(object: GpuObject<'a>) -> Self {
        Self {
            object,
            previous_model: None,
            previous_bones: None,
        }
    }

    /// Builder method: sets the previous-frame model transform.
    pub fn with_previous_model(mut self, previous_model: Mat4) -> Self {
        self.previous_model = Some(previous_model);
        self
    }

    /// Builder method: sets the previous-frame bone palette of a skinned
    /// object. The palette is indexed exactly like `object.bones`; entries
    /// past its length are the identity, so a shorter palette can never read
    /// an uninitialised bone.
    pub fn with_previous_bones(mut self, previous_bones: &'a [Mat4]) -> Self {
        self.previous_bones = Some(previous_bones);
        self
    }
}

impl<'a> From<GpuObject<'a>> for GpuObjectHistory<'a> {
    fn from(object: GpuObject<'a>) -> Self {
        Self::new(object)
    }
}

/// Uniform view of a frame's object list for the deferred draw path.
///
/// [`GpuDeferred::render_instanced_for_overlays`] submits plain [`GpuObject`]s
/// and [`GpuDeferred::render_instanced_for_overlays_with_history`] submits
/// [`GpuObjectHistory`] pairs; the frame body reads either through this trait,
/// so there is exactly one draw implementation and no per-frame conversion
/// allocation.
trait ObjectFrame {
    fn object_count(&self) -> usize;
    fn object(&self, index: usize) -> &GpuObject<'_>;
    /// Previous-frame model transform of `index`, when the caller supplied one.
    fn previous_model(&self, index: usize) -> Option<Mat4> {
        let _ = index;
        None
    }
    /// Previous-frame bone palette of `index`, when the caller supplied one.
    /// An empty palette counts as none.
    fn previous_bones(&self, index: usize) -> Option<&[Mat4]> {
        let _ = index;
        None
    }
}

impl<'a> ObjectFrame for [GpuObject<'a>] {
    fn object_count(&self) -> usize {
        self.len()
    }

    fn object(&self, index: usize) -> &GpuObject<'_> {
        &self[index]
    }
}

impl<'a> ObjectFrame for [GpuObjectHistory<'a>] {
    fn object_count(&self) -> usize {
        self.len()
    }

    fn object(&self, index: usize) -> &GpuObject<'_> {
        &self[index].object
    }

    fn previous_model(&self, index: usize) -> Option<Mat4> {
        self[index].previous_model
    }

    fn previous_bones(&self, index: usize) -> Option<&[Mat4]> {
        self[index]
            .previous_bones
            .filter(|bones| !bones.is_empty())
    }
}

/// One pre-submitted instanced batch for the deferred geometry and shadow
/// passes.
///
/// The batch owns the prototype mesh and one model matrix per instance in
/// attribute locations [`crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE`]..`+3`
/// (divisor one), so the whole batch is one draw call. Submit it with
/// [`InstancedMeshBatch::submit`] first; a batch that is not ready draws
/// nothing.
pub struct GpuInstancedObject<'a> {
    pub batch: &'a InstancedMeshBatch,
    pub material: GpuMaterial,
}

/// A [`GpuInstancedObject`] together with each instance's previous-frame
/// transform.
///
/// This is the additive history input for instanced motion vectors: the
/// instanced API itself ([`GpuInstancedObject`]) keeps its shape, so existing
/// submissions keep compiling and keep the camera-only vector. A
/// `previous_instances` of `None` is exactly the plain batch; `Some(slice)`
/// makes the geometry pass reproject every instance through its own previous
/// transform.
///
/// One policy covers hostile input:
///
/// - the slice is used only when it holds exactly one matrix per instance
///   ([`InstancedMeshBatch::instance_count`]); any other length - including
///   empty - is ignored as a whole and the batch keeps the camera-only vector,
///   so a short slice is never partially read;
/// - a non-finite entry is uploaded like any other matrix; the geometry
///   fragment's existing validity guard (the previous clip `w` must lie in
///   `(1e-5, 1e30)`) then marks the vector invalid, and the TAA resolve
///   rejects an invalid vector.
///
/// The batch also keeps a CPU copy of its current instance matrices
/// ([`InstancedMeshBatch::instance_transforms`]), so the TAA cycle decision
/// compares a supplied previous slice against them bitwise like the object and
/// bone transforms: a stationary batch keeps the exact cycle mean and only a
/// genuinely moved one takes the EMA path (see [`frame_has_tracked_motion`]).
pub struct GpuInstancedObjectHistory<'a> {
    pub instanced: GpuInstancedObject<'a>,
    pub previous_instances: Option<&'a [Mat4]>,
}

impl<'a> GpuInstancedObjectHistory<'a> {
    /// Wraps a batch with no previous transforms (the camera-only vector).
    pub fn new(instanced: GpuInstancedObject<'a>) -> Self {
        Self {
            instanced,
            previous_instances: None,
        }
    }

    /// Builder method: sets the previous-frame transform of every instance,
    /// indexed like the batch's instance buffer.
    pub fn with_previous_instances(mut self, previous_instances: &'a [Mat4]) -> Self {
        self.previous_instances = Some(previous_instances);
        self
    }

    /// The previous slice when it covers the batch exactly, else `None`.
    ///
    /// This is the one length rule of [`GpuInstancedObjectHistory`], kept here
    /// so the frame body and the shadow passes read the same answer.
    fn usable_previous_instances(&self) -> Option<&'a [Mat4]> {
        self.previous_instances.filter(|previous| {
            !previous.is_empty()
                && previous.len() == self.instanced.batch.instance_count() as usize
        })
    }
}

impl<'a> From<GpuInstancedObject<'a>> for GpuInstancedObjectHistory<'a> {
    fn from(instanced: GpuInstancedObject<'a>) -> Self {
        Self::new(instanced)
    }
}

/// Uniform view of a frame's instanced batch list, the instanced twin of
/// [`ObjectFrame`].
///
/// [`GpuDeferred::render_instanced_for_overlays`] submits plain
/// [`GpuInstancedObject`]s and
/// [`GpuDeferred::render_instanced_with_instance_history`] submits
/// [`GpuInstancedObjectHistory`] pairs; the frame body reads either through
/// this trait, so there is exactly one draw implementation.
trait InstancedFrame {
    fn batch_count(&self) -> usize;
    fn instanced(&self, index: usize) -> &GpuInstancedObject<'_>;
    /// Previous instance transforms of `index`, when the caller supplied a
    /// slice that covers the batch exactly.
    fn previous_instances(&self, index: usize) -> Option<&[Mat4]> {
        let _ = index;
        None
    }
    /// Current instance transforms of `index`, the CPU copy the batch keeps
    /// of what it draws ([`InstancedMeshBatch::instance_transforms`]).
    fn current_instances(&self, index: usize) -> &[Mat4] {
        self.instanced(index).batch.instance_transforms()
    }
}

impl<'a> InstancedFrame for [GpuInstancedObject<'a>] {
    fn batch_count(&self) -> usize {
        self.len()
    }

    fn instanced(&self, index: usize) -> &GpuInstancedObject<'_> {
        &self[index]
    }
}

impl<'a> InstancedFrame for [GpuInstancedObjectHistory<'a>] {
    fn batch_count(&self) -> usize {
        self.len()
    }

    fn instanced(&self, index: usize) -> &GpuInstancedObject<'_> {
        &self[index].instanced
    }

    fn previous_instances(&self, index: usize) -> Option<&[Mat4]> {
        self[index].usable_previous_instances()
    }
}

/// Whether this frame carries a previous pose that *differs* from the current
/// one, the condition that breaks exact-cycle TAA accumulation.
///
/// A previous model is compared against the current one bitwise, like the bone
/// palette: an unchanged transform is a static image and must keep the cycle
/// mean (see [`matrix_changed`] for the comparison policy). A previous bone
/// palette is compared the same way (see [`bone_palette_changed`]), and a
/// previous instance slice against the batch's current matrices
/// ([`instance_transforms_changed`]).
fn frame_has_tracked_motion(
    objects: &(impl ObjectFrame + ?Sized),
    instanced: &(impl InstancedFrame + ?Sized),
) -> bool {
    let objects_moved = (0..objects.object_count()).any(|index| {
        let object = objects.object(index);
        if let Some(previous) = objects.previous_model(index) {
            if matrix_changed(&object.model, &previous) {
                return true;
            }
        }
        let Some(previous) = objects.previous_bones(index) else {
            return false;
        };
        bone_palette_changed(
            object.bones.unwrap_or(&[]),
            previous,
            effective_bone_count(object),
        )
    });
    objects_moved
        || (0..instanced.batch_count()).any(|index| {
            instanced.previous_instances(index).is_some_and(|previous| {
                instance_transforms_changed(instanced.current_instances(index), previous)
            })
        })
}

/// Whether the exact-cycle TAA accumulation may run this frame: there is a
/// history to read, nothing tracked actually moved, and the camera (view and
/// projection, jitter excluded) is unchanged. An unchanged camera makes the
/// per-pixel cycle mean an exact temporal average; any camera or tracked
/// motion keeps the reprojected EMA instead.
fn taa_cycle_allowed(
    has_history: bool,
    tracked_motion: bool,
    previous_view: &Mat4,
    view: &Mat4,
    previous_projection: &Mat4,
    projection: &Mat4,
) -> bool {
    has_history && !tracked_motion && previous_view == view && previous_projection == projection
}

/// Draw counts of the last deferred frame's instanced submissions.
///
/// Filled by [`GpuDeferred::render_instanced_for_overlays`] and read back with
/// [`GpuDeferred::last_instanced_draws`]: ordinary objects draw once with the
/// identity instance (one entry each), and every ready instanced batch is one
/// draw covering `instances` instances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstancedDrawCounts {
    /// Ordinary objects drawn once with the identity instance.
    pub identity_objects: u32,
    /// Instanced batches drawn.
    pub batches: u32,
    /// Instances covered by those batch draws.
    pub instances: u32,
}

impl InstancedDrawCounts {
    /// Records one ordinary object drawn with the identity instance.
    fn with_identity_object(mut self) -> Self {
        self.identity_objects += 1;
        self
    }

    /// Records one instanced batch covering `instances` instances.
    fn with_batch(mut self, instances: u32) -> Self {
        self.batches += 1;
        self.instances = self.instances.saturating_add(instances);
        self
    }
}

/// One uniform location resolved once at program creation, so per-draw and
/// per-light sets skip the string-keyed lookup inside [`GlProgram`].
#[derive(Clone, Copy)]
struct UniformLocation(i32);

impl UniformLocation {
    fn resolve(program: &GlProgram, name: &str) -> Self {
        Self(program.get_uniform_location(name))
    }

    fn set_1f(self, value: f32) {
        if self.0 >= 0 {
            unsafe { gl::glUniform1f(self.0, value) }
        }
    }

    fn set_2f(self, x: f32, y: f32) {
        if self.0 >= 0 {
            unsafe { gl::glUniform2f(self.0, x, y) }
        }
    }

    fn set_3f(self, x: f32, y: f32, z: f32) {
        if self.0 >= 0 {
            unsafe { gl::glUniform3f(self.0, x, y, z) }
        }
    }

    fn set_1i(self, value: i32) {
        if self.0 >= 0 {
            unsafe { gl::glUniform1i(self.0, value) }
        }
    }

    fn set_mat4(self, matrix: &Mat4) {
        if self.0 >= 0 {
            unsafe { gl::glUniformMatrix4fv(self.0, 1, false, matrix.m.as_ptr()) }
        }
    }

    fn set_mat4_array(self, matrices: &[f32], count: i32) {
        if self.0 >= 0 {
            unsafe { gl::glUniformMatrix4fv(self.0, count, false, matrices.as_ptr()) }
        }
    }
}

/// Geometry-program locations (resolved once).
struct GeometryUniforms {
    albedo_map: UniformLocation,
    normal_map: UniformLocation,
    surface_map: UniformLocation,
    detail_map: UniformLocation,
    wrinkle_map: UniformLocation,
    bone_texture: UniformLocation,
    mvp: UniformLocation,
    model: UniformLocation,
    prev_view_proj: UniformLocation,
    /// One only for an instanced batch with a matching previous-instance
    /// slice; the base geometry program does not declare it (location -1, a
    /// no-op).
    has_previous_instance: UniformLocation,
    resolution: UniformLocation,
    normal_matrix: UniformLocation,
    is_skinned: UniformLocation,
    use_bone_texture: UniformLocation,
    bones: UniformLocation,
    has_albedo: UniformLocation,
    has_normal: UniformLocation,
    has_surface: UniformLocation,
    has_detail: UniformLocation,
    has_wrinkle: UniformLocation,
    detail_scale: UniformLocation,
    wrinkle_strength: UniformLocation,
    roughness: UniformLocation,
    metallic: UniformLocation,
}

impl GeometryUniforms {
    fn resolve(program: &GlProgram) -> Self {
        Self {
            albedo_map: UniformLocation::resolve(program, "u_albedo_map"),
            normal_map: UniformLocation::resolve(program, "u_normal_map"),
            surface_map: UniformLocation::resolve(program, "u_surface_map"),
            detail_map: UniformLocation::resolve(program, "u_detail_map"),
            wrinkle_map: UniformLocation::resolve(program, "u_wrinkle_map"),
            bone_texture: UniformLocation::resolve(program, "u_bone_texture"),
            mvp: UniformLocation::resolve(program, "u_mvp"),
            model: UniformLocation::resolve(program, "u_model"),
            prev_view_proj: UniformLocation::resolve(program, "u_prev_view_proj"),
            has_previous_instance: UniformLocation::resolve(program, "u_has_previous_instance"),
            resolution: UniformLocation::resolve(program, "u_resolution"),
            normal_matrix: UniformLocation::resolve(program, "u_normal_matrix"),
            is_skinned: UniformLocation::resolve(program, "u_is_skinned"),
            use_bone_texture: UniformLocation::resolve(program, "u_use_bone_texture"),
            bones: UniformLocation::resolve(program, "u_bones[0]"),
            has_albedo: UniformLocation::resolve(program, "u_has_albedo"),
            has_normal: UniformLocation::resolve(program, "u_has_normal"),
            has_surface: UniformLocation::resolve(program, "u_has_surface"),
            has_detail: UniformLocation::resolve(program, "u_has_detail"),
            has_wrinkle: UniformLocation::resolve(program, "u_has_wrinkle"),
            detail_scale: UniformLocation::resolve(program, "u_detail_scale"),
            wrinkle_strength: UniformLocation::resolve(program, "u_wrinkle_strength"),
            roughness: UniformLocation::resolve(program, "u_roughness"),
            metallic: UniformLocation::resolve(program, "u_metallic"),
        }
    }
}

/// Uploads one material's G-buffer uniforms and binds its maps.
///
/// Shared by the per-object loop and the instanced batch loop so the two
/// submissions shade identically.
///
/// # Safety
/// Requires the G-buffer program owning `geometry` to be bound.
unsafe fn upload_geometry_material(geometry: &GeometryUniforms, material: GpuMaterial) {
    let material = material.sanitized();
    geometry.has_albedo.set_1i(i32::from(material.albedo != 0));
    geometry.has_normal.set_1i(i32::from(material.normal != 0));
    geometry.has_surface.set_1i(i32::from(material.surface != 0));
    geometry.has_detail.set_1i(i32::from(material.detail != 0));
    geometry.has_wrinkle.set_1i(i32::from(material.wrinkle != 0));
    geometry
        .detail_scale
        .set_2f(material.detail_scale.x, material.detail_scale.y);
    geometry.wrinkle_strength.set_1f(material.wrinkle_strength);
    geometry.roughness.set_1f(material.roughness);
    geometry.metallic.set_1f(material.metallic);
    bind_unit(0, material.albedo);
    bind_unit(1, material.normal);
    bind_unit(2, material.surface);
    bind_unit(DETAIL_TEXTURE_UNIT, material.detail);
    bind_unit(WRINKLE_TEXTURE_UNIT, material.wrinkle);
}

/// Shadow-program locations (resolved once).
struct ShadowUniforms {
    light_mvp: UniformLocation,
    model: UniformLocation,
}

impl ShadowUniforms {
    fn resolve(program: &GlProgram) -> Self {
        Self {
            light_mvp: UniformLocation::resolve(program, "u_light_mvp"),
            model: UniformLocation::resolve(program, "u_model"),
        }
    }
}

/// Per-point-light locations, resolved from `u_point_light_*[index]` once.
struct PointLightUniforms {
    position: UniformLocation,
    color: UniformLocation,
    intensity: UniformLocation,
    radius: UniformLocation,
}

/// Per-spot-light locations, resolved from `u_spot_light_*[index]` once.
struct SpotLightUniforms {
    position: UniformLocation,
    direction: UniformLocation,
    color: UniformLocation,
    intensity: UniformLocation,
    radius: UniformLocation,
    inner: UniformLocation,
    outer: UniformLocation,
}

/// Lighting-program locations (resolved once).
struct LightingUniforms {
    albedo: UniformLocation,
    normal: UniformLocation,
    position: UniformLocation,
    shadow_map: UniformLocation,
    light_view_proj: UniformLocation,
    shadow_bias: UniformLocation,
    inv_resolution: UniformLocation,
    shadow_inv_size: UniformLocation,
    shadow_texel_world: UniformLocation,
    light_dir: UniformLocation,
    light_color: UniformLocation,
    eye: UniformLocation,
    background: UniformLocation,
    fog_color: UniformLocation,
    fog_density: UniformLocation,
    num_point_lights: UniformLocation,
    point_lights: [PointLightUniforms; MAX_POINT_LIGHTS],
    num_spot_lights: UniformLocation,
    spot_lights: [SpotLightUniforms; MAX_SPOT_LIGHTS],
    spot_shadow_map: UniformLocation,
    spot_light_vp: UniformLocation,
    spot_shadow_bias: UniformLocation,
    spot_shadow_inv_size: UniformLocation,
    spot_shadow_texel_per_unit: UniformLocation,
    spot_shadow_index: UniformLocation,
    point_shadow_cube: UniformLocation,
    point_shadow_pos: UniformLocation,
    point_shadow_faces: [UniformLocation; 6],
    point_shadow_bias: UniformLocation,
    point_shadow_texel_per_unit: UniformLocation,
    point_shadow_index: UniformLocation,
}

impl LightingUniforms {
    fn resolve(program: &GlProgram) -> Self {
        Self {
            albedo: UniformLocation::resolve(program, "u_albedo"),
            normal: UniformLocation::resolve(program, "u_normal"),
            position: UniformLocation::resolve(program, "u_position"),
            shadow_map: UniformLocation::resolve(program, "u_shadow_map"),
            light_view_proj: UniformLocation::resolve(program, "u_light_view_proj"),
            shadow_bias: UniformLocation::resolve(program, "u_shadow_bias"),
            inv_resolution: UniformLocation::resolve(program, "u_inv_resolution"),
            shadow_inv_size: UniformLocation::resolve(program, "u_shadow_inv_size"),
            shadow_texel_world: UniformLocation::resolve(program, "u_shadow_texel_world"),
            light_dir: UniformLocation::resolve(program, "u_light_dir"),
            light_color: UniformLocation::resolve(program, "u_light_color"),
            eye: UniformLocation::resolve(program, "u_eye"),
            background: UniformLocation::resolve(program, "u_background"),
            fog_color: UniformLocation::resolve(program, "u_fog_color"),
            fog_density: UniformLocation::resolve(program, "u_fog_density"),
            num_point_lights: UniformLocation::resolve(program, "u_num_point_lights"),
            point_lights: std::array::from_fn(|index| PointLightUniforms {
                position: UniformLocation::resolve(
                    program,
                    &format!("u_point_light_pos[{index}]"),
                ),
                color: UniformLocation::resolve(
                    program,
                    &format!("u_point_light_color[{index}]"),
                ),
                intensity: UniformLocation::resolve(
                    program,
                    &format!("u_point_light_intensity[{index}]"),
                ),
                radius: UniformLocation::resolve(
                    program,
                    &format!("u_point_light_radius[{index}]"),
                ),
            }),
            num_spot_lights: UniformLocation::resolve(program, "u_num_spot_lights"),
            spot_lights: std::array::from_fn(|index| SpotLightUniforms {
                position: UniformLocation::resolve(
                    program,
                    &format!("u_spot_light_pos[{index}]"),
                ),
                direction: UniformLocation::resolve(
                    program,
                    &format!("u_spot_light_dir[{index}]"),
                ),
                color: UniformLocation::resolve(program, &format!("u_spot_light_color[{index}]")),
                intensity: UniformLocation::resolve(
                    program,
                    &format!("u_spot_light_intensity[{index}]"),
                ),
                radius: UniformLocation::resolve(
                    program,
                    &format!("u_spot_light_radius[{index}]"),
                ),
                inner: UniformLocation::resolve(
                    program,
                    &format!("u_spot_light_inner[{index}]"),
                ),
                outer: UniformLocation::resolve(
                    program,
                    &format!("u_spot_light_outer[{index}]"),
                ),
            }),
            spot_shadow_map: UniformLocation::resolve(program, "u_spot_shadow_map"),
            spot_light_vp: UniformLocation::resolve(program, "u_spot_light_vp"),
            spot_shadow_bias: UniformLocation::resolve(program, "u_spot_shadow_bias"),
            spot_shadow_inv_size: UniformLocation::resolve(program, "u_spot_shadow_inv_size"),
            spot_shadow_texel_per_unit: UniformLocation::resolve(
                program,
                "u_spot_shadow_texel_per_unit",
            ),
            spot_shadow_index: UniformLocation::resolve(program, "u_spot_shadow_index"),
            point_shadow_cube: UniformLocation::resolve(program, "u_point_shadow_cube"),
            point_shadow_pos: UniformLocation::resolve(program, "u_point_shadow_pos"),
            point_shadow_faces: std::array::from_fn(|face| {
                UniformLocation::resolve(program, &format!("u_point_shadow_faces[{face}]"))
            }),
            point_shadow_bias: UniformLocation::resolve(program, "u_point_shadow_bias"),
            point_shadow_texel_per_unit: UniformLocation::resolve(
                program,
                "u_point_shadow_texel_per_unit",
            ),
            point_shadow_index: UniformLocation::resolve(program, "u_point_shadow_index"),
        }
    }
}

/// Locations unique to the cascade lighting variant. The common uniforms are
/// resolved through [`LightingUniforms`] on the same program.
struct CascadeLightingUniforms {
    shadow_map: UniformLocation,
    light_vp: [UniformLocation; MAX_GPU_CASCADES],
    splits: [UniformLocation; MAX_GPU_CASCADES],
    bias: [UniformLocation; MAX_GPU_CASCADES],
    texel: [UniformLocation; MAX_GPU_CASCADES],
    count: UniformLocation,
    view: UniformLocation,
}

impl CascadeLightingUniforms {
    fn resolve(program: &GlProgram) -> Self {
        Self {
            shadow_map: UniformLocation::resolve(program, "u_cascade_shadow_map"),
            light_vp: std::array::from_fn(|index| {
                UniformLocation::resolve(program, &format!("u_cascade_light_vp[{index}]"))
            }),
            splits: std::array::from_fn(|index| {
                UniformLocation::resolve(program, &format!("u_cascade_splits[{index}]"))
            }),
            bias: std::array::from_fn(|index| {
                UniformLocation::resolve(program, &format!("u_cascade_bias[{index}]"))
            }),
            texel: std::array::from_fn(|index| {
                UniformLocation::resolve(program, &format!("u_cascade_texel[{index}]"))
            }),
            count: UniformLocation::resolve(program, "u_cascade_count"),
            view: UniformLocation::resolve(program, "u_cascade_view"),
        }
    }
}

/// The cascade lighting program together with its cached locations.
///
/// Compiled on first use rather than in [`GpuDeferred::new`], so a driver that
/// rejects the variant only disables the cascade path instead of breaking
/// single-map users (CSM-12).
struct CascadeLighting {
    program: GlProgram,
    uniforms: LightingUniforms,
    cascade: CascadeLightingUniforms,
}

/// Values shared by the single-map and cascade lighting programs, collected
/// once per frame so both paths upload through the same code.
struct LightingUpload<'a> {
    shadow_bias: f32,
    point_shadow_bias: &'a [f32],
    spot_shadow_bias: &'a [f32],
    point_lights: &'a [GpuPointLight],
    spot_lights: &'a [GpuSpotLight],
    light_direction: Vec3,
    light_color: Vec3,
    eye: Vec3,
    background: Vec3,
    fog_color: Vec3,
    fog_density: f32,
    spot_shadow_index: Option<usize>,
    spot_view_projection: Option<Mat4>,
    point_shadow_index: Option<usize>,
}

/// TAA-resolve locations (resolved once).
struct TaaUniforms {
    current: UniformLocation,
    history: UniformLocation,
    position: UniformLocation,
    prev_position: UniformLocation,
    velocity: UniformLocation,
    prev_view_proj: UniformLocation,
    inv_resolution: UniformLocation,
    history_weight: UniformLocation,
}

impl TaaUniforms {
    fn resolve(program: &GlProgram) -> Self {
        Self {
            current: UniformLocation::resolve(program, "u_current"),
            history: UniformLocation::resolve(program, "u_history"),
            position: UniformLocation::resolve(program, "u_position"),
            prev_position: UniformLocation::resolve(program, "u_prev_position"),
            velocity: UniformLocation::resolve(program, "u_velocity"),
            prev_view_proj: UniformLocation::resolve(program, "u_prev_view_proj"),
            inv_resolution: UniformLocation::resolve(program, "u_inv_resolution"),
            history_weight: UniformLocation::resolve(program, "u_history_weight"),
        }
    }
}

/// GL objects backing the cascade directional shadow array, allocated on the
/// first multi-cascade frame and replaced whenever the cascade count changes.
///
/// `framebuffers[layer]` has `texture`'s layer `layer` attached as its depth
/// attachment, so each cascade renders into its own FBO.
#[derive(Default)]
struct CascadeTargets {
    texture: u32,
    layers: u32,
    framebuffers: Vec<u32>,
}

/// GL objects for the TAA history ping-pong, allocated on first enable.
///
/// Each target is an MRT framebuffer: a two-layer RGBA16F array holding the
/// resolved HDR colour (layer 0) and the exact-cycle running mean plus its
/// sample count (layer 1), and the world position that next frame's
/// disocclusion test compares against.
///
/// Memory is bounded by construction: two targets of (2 layers RGBA16F +
/// RGBA32F position) = 2 * (16 + 16) = 64 bytes per pixel plus the 8-byte 2D
/// display copy = 72, independent of how many frames the accumulation
/// averages - the represented window is at most one jitter cycle
/// ([`TAA_JITTER_FRAMES`] = 16 frames) stored as one mean and one count, never
/// as 16 frames.
#[derive(Clone, Copy, Default)]
struct TaaTargets {
    framebuffers: [u32; 2],
    colors: [u32; 2],
    positions: [u32; 2],
    /// Plain 2D copy of layer 0 (the resolved colour), for the post chain.
    ///
    /// The bright, post, FXAA and copy samplers are `sampler2D`, and a layer of
    /// the history array cannot be bound to one (GL refuses the cross-target
    /// bind). The resolve blits its layer 0 here so bloom and tone mapping
    /// consume the temporal image instead of silently keeping the lighting
    /// texture bound on unit 0. One copy is enough: it is consumed in the same
    /// frame that writes it.
    display: u32,
    /// Framebuffer holding [`Self::display`].
    display_framebuffer: u32,
}

impl TaaTargets {
    /// Every texture this allocation owns, in teardown order.
    ///
    /// The display copy is part of the allocation: leaving it out is a leak
    /// (`taa_target_teardown_covers_the_display_copy`).
    fn owned_textures(&self) -> [u32; 5] {
        [
            self.colors[0],
            self.colors[1],
            self.positions[0],
            self.positions[1],
            self.display,
        ]
    }

    /// Every framebuffer this allocation owns, in teardown order.
    fn owned_framebuffers(&self) -> [u32; 3] {
        [
            self.framebuffers[0],
            self.framebuffers[1],
            self.display_framebuffer,
        ]
    }
}

/// Runs a restore action when dropped, so GL state is put back on every exit
/// path - normal return, early return or panic - instead of only the happy one.
struct RestoreGuard<F: FnMut()> {
    restore: F,
}

impl<F: FnMut()> RestoreGuard<F> {
    fn new(restore: F) -> Self {
        Self { restore }
    }
}

impl<F: FnMut()> Drop for RestoreGuard<F> {
    fn drop(&mut self) {
        (self.restore)();
    }
}

/// Number of texture units the deferred frame binds: units 0 through
/// [`WRINKLE_TEXTURE_UNIT`].
const FRAME_TEXTURE_UNITS: usize = WRINKLE_TEXTURE_UNIT as usize + 1;

/// The sampler bindings of one texture unit for the targets the frame uses.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct TextureUnitBindings {
    texture_2d: u32,
    texture_2d_array: u32,
    texture_cube: u32,
}

/// Draw state the deferred frame overwrites outside the vertex arrays.
///
/// The frame binds draw/read framebuffers, changes the viewport, program,
/// blend/depth enables and functions, clear colour/depth, colour mask, active
/// texture unit and the sampler bindings on units 0-8. [`Self::capture`] runs
/// before the first mutation and a [`RestoreGuard`] calls [`Self::restore`] on
/// every exit path, so the caller's setup survives the frame (qa-wave6 F3,
/// wave-14 F1).
struct FrameState {
    draw_framebuffer: u32,
    read_framebuffer: u32,
    viewport: [i32; 4],
    program: u32,
    blend: bool,
    depth_test: bool,
    cull_face: bool,
    blend_src_rgb: i32,
    blend_dst_rgb: i32,
    blend_src_alpha: i32,
    blend_dst_alpha: i32,
    depth_func: i32,
    clear_color: [f32; 4],
    clear_depth: f32,
    color_mask: [bool; 4],
    active_texture: u32,
    textures: [TextureUnitBindings; FRAME_TEXTURE_UNITS],
}

impl FrameState {
    /// Snapshots every piece of draw state the frame is about to overwrite.
    unsafe fn capture() -> Self {
        let mut viewport = [0i32; 4];
        gl::glGetIntegerv(GL_VIEWPORT, viewport.as_mut_ptr());
        let mut clear_color = [0f32; 4];
        get_floats(GL_COLOR_CLEAR_VALUE, &mut clear_color);
        let mut clear_depth = 0f32;
        get_floats(GL_DEPTH_CLEAR_VALUE, std::slice::from_mut(&mut clear_depth));
        let mut color_mask = [0u8; 4];
        get_booleans(GL_COLOR_WRITEMASK, &mut color_mask);
        let active_texture = get_integer(GL_ACTIVE_TEXTURE) as u32;
        let mut textures = [TextureUnitBindings::default(); FRAME_TEXTURE_UNITS];
        for (unit, bindings) in textures.iter_mut().enumerate() {
            gl::glActiveTexture(GL_TEXTURE0 + unit as u32);
            bindings.texture_2d = get_integer(GL_TEXTURE_BINDING_2D) as u32;
            bindings.texture_2d_array = get_integer(GL_TEXTURE_BINDING_2D_ARRAY) as u32;
            bindings.texture_cube = get_integer(GL_TEXTURE_BINDING_CUBE_MAP) as u32;
        }
        gl::glActiveTexture(active_texture);
        Self {
            draw_framebuffer: get_integer(GL_DRAW_FRAMEBUFFER_BINDING) as u32,
            read_framebuffer: get_integer(GL_READ_FRAMEBUFFER_BINDING) as u32,
            viewport,
            program: get_integer(gl::GL_CURRENT_PROGRAM) as u32,
            blend: get_boolean(gl::GL_BLEND),
            depth_test: get_boolean(gl::GL_DEPTH_TEST),
            cull_face: get_boolean(gl::GL_CULL_FACE),
            blend_src_rgb: get_integer(GL_BLEND_SRC_RGB),
            blend_dst_rgb: get_integer(GL_BLEND_DST_RGB),
            blend_src_alpha: get_integer(GL_BLEND_SRC_ALPHA),
            blend_dst_alpha: get_integer(GL_BLEND_DST_ALPHA),
            depth_func: get_integer(GL_DEPTH_FUNC),
            clear_color,
            clear_depth,
            color_mask: color_mask.map(|mask| mask != 0),
            active_texture,
            textures,
        }
    }

    /// Every boolean capability the frame captures and later rewrites, as
    /// `(GL constant, saved value)` pairs.
    ///
    /// [`Self::restore`] applies exactly this list, so a capability that came
    /// back with the wrong enable state, or that stopped being restored at all,
    /// is a bookkeeping bug rather than a GL one and can be pinned headlessly
    /// (`frame_state_restores_every_capability_it_captures`). The frame
    /// disables all three of these inside its passes (qa-render-final F12).
    fn capabilities(&self) -> [(u32, bool); 3] {
        [
            (gl::GL_BLEND, self.blend),
            (gl::GL_DEPTH_TEST, self.depth_test),
            (gl::GL_CULL_FACE, self.cull_face),
        ]
    }

    /// Writes every captured value back.
    unsafe fn restore(&self) {
        gl::glUseProgram(self.program);
        gl::glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.draw_framebuffer);
        gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, self.read_framebuffer);
        gl::glViewport(
            self.viewport[0],
            self.viewport[1],
            self.viewport[2],
            self.viewport[3],
        );
        for (capability, enabled) in self.capabilities() {
            set_capability(capability, enabled);
        }
        restore_blend_func(
            self.blend_src_rgb,
            self.blend_dst_rgb,
            self.blend_src_alpha,
            self.blend_dst_alpha,
        );
        gl::glDepthFunc(self.depth_func as u32);
        gl::glClearColor(
            self.clear_color[0],
            self.clear_color[1],
            self.clear_color[2],
            self.clear_color[3],
        );
        gl::glClearDepth(f64::from(self.clear_depth));
        gl::glColorMask(
            u8::from(self.color_mask[0]),
            u8::from(self.color_mask[1]),
            u8::from(self.color_mask[2]),
            u8::from(self.color_mask[3]),
        );
        for (unit, bindings) in self.textures.iter().enumerate() {
            gl::glActiveTexture(GL_TEXTURE0 + unit as u32);
            gl::glBindTexture(gl::GL_TEXTURE_2D, bindings.texture_2d);
            gl::glBindTexture(GL_TEXTURE_2D_ARRAY, bindings.texture_2d_array);
            gl::glBindTexture(GL_TEXTURE_CUBE_MAP, bindings.texture_cube);
        }
        gl::glActiveTexture(self.active_texture);
    }
}

type GlGetBooleanv = unsafe extern "system" fn(pname: u32, params: *mut u8);
type GlGetFloatv = unsafe extern "system" fn(pname: u32, params: *mut f32);
type GlBlendFuncSeparate =
    unsafe extern "system" fn(src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32);

fn get_booleanv() -> Option<GlGetBooleanv> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glGetBooleanv", &PROC)
}

fn get_floatv() -> Option<GlGetFloatv> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glGetFloatv", &PROC)
}

fn blend_func_separate() -> Option<GlBlendFuncSeparate> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glBlendFuncSeparate", &PROC)
}

/// Reads a single integer GL state value.
unsafe fn get_integer(pname: u32) -> i32 {
    let mut value = 0;
    gl::glGetIntegerv(pname, &mut value);
    value
}

/// Reads one boolean GL state value; false when the entry point is missing.
unsafe fn get_boolean(pname: u32) -> bool {
    let Some(query) = get_booleanv() else {
        return false;
    };
    let mut value = 0u8;
    query(pname, &mut value);
    value != 0
}

unsafe fn get_booleans(pname: u32, out: &mut [u8]) {
    if let Some(query) = get_booleanv() {
        query(pname, out.as_mut_ptr());
    }
}

unsafe fn get_floats(pname: u32, out: &mut [f32]) {
    if let Some(query) = get_floatv() {
        query(pname, out.as_mut_ptr());
    }
}

/// Enables or disables a GL capability.
unsafe fn set_capability(capability: u32, enabled: bool) {
    if enabled {
        gl::glEnable(capability);
    } else {
        gl::glDisable(capability);
    }
}

/// Restores the four blend factors, separating alpha when the entry point
/// exists (the frame only ever calls `glBlendFunc`, which sets all four).
unsafe fn restore_blend_func(src_rgb: i32, dst_rgb: i32, src_alpha: i32, dst_alpha: i32) {
    if let Some(set) = blend_func_separate() {
        set(
            src_rgb as u32,
            dst_rgb as u32,
            src_alpha as u32,
            dst_alpha as u32,
        );
    } else {
        gl::glBlendFunc(src_rgb as u32, dst_rgb as u32);
    }
}

/// Deferred GPU pipeline owning its framebuffers and programs.
///
/// # Context contract
/// Every GL object here belongs to the context that created it. [`Drop`]
/// deletes them only while a context is current on the dropping thread
/// ([`gl::context_is_current`]); dropping without one skips the deletes
/// instead of issuing undefined GL calls. The check is necessary, not
/// sufficient: the current context must own the objects (or share their
/// names). Keep the window/context alive until the pipeline is dropped to
/// reclaim its GPU memory.
pub struct GpuDeferred {
    width: i32,
    height: i32,
    /// Size the final composite writes into the default framebuffer.
    ///
    /// Equal to the render target size unless [`GpuDeferred::with_output_size`]
    /// or [`GpuDeferred::set_output_size`] changed it: the targets stay
    /// `width` x `height` while this is the presented size (under a
    /// supersampling render scale, the window).
    output_width: i32,
    output_height: i32,
    framebuffer: u32,
    albedo: u32,
    normal: u32,
    position: u32,
    /// Motion vector attachment: `xy` previous-minus-current UV in pixels,
    /// `z` previous-frame clip `w`, `w` validity. Consumed by the TAA resolve.
    velocity: u32,
    depth: u32,
    lighting_framebuffer: u32,
    lighting: u32,
    shadow_framebuffer: u32,
    shadow_color: u32,
    shadow_depth: u32,
    shadow_size: i32,
    /// Depth-array targets for the cascade path, allocated lazily on the first
    /// frame with two or more cascades.
    cascade_targets: RefCell<CascadeTargets>,
    spot_shadow_framebuffer: u32,
    spot_shadow_color: u32,
    spot_shadow_depth: u32,
    spot_shadow_size: i32,
    point_shadow_framebuffer: u32,
    point_shadow_color: u32,
    point_shadow_cube: u32,
    point_shadow_size: i32,
    point_shadow_program: GlProgram,
    bloom_half_framebuffer: u32,
    bloom_half: u32,
    bloom_quarter_framebuffer: u32,
    bloom_quarter: u32,
    ldr_framebuffer: u32,
    ldr: u32,
    /// RGBA32F bone palette: 4 texels per bone (mat4 columns), one row per bone.
    bone_texture: u32,
    geometry: GlProgram,
    shadow_program: GlProgram,
    lighting_program: GlProgram,
    bright_program: GlProgram,
    /// Bloom downsample, one arm chosen at creation from the driver gate.
    downsample: DownsamplePass,
    post: GlProgram,
    fxaa_program: GlProgram,
    taa_program: GlProgram,
    copy_program: GlProgram,
    /// Locations cached per program so per-object and per-light sets never
    /// hash uniform name strings.
    geometry_uniforms: GeometryUniforms,
    shadow_uniforms: ShadowUniforms,
    point_shadow_uniforms: ShadowUniforms,
    lighting_uniforms: LightingUniforms,
    /// Cascade lighting variant, compiled lazily on the first frame that
    /// actually needs it.
    cascade_lighting: RefCell<Option<CascadeLighting>>,
    /// Latches a failed cascade compile so it is not retried every frame.
    cascade_compile_failed: Cell<bool>,
    /// One-time cascade warnings, as a bitmask of `CASCADE_WARNING_*`.
    cascade_warnings: Cell<u32>,
    taa_uniforms: TaaUniforms,
    bright_source: UniformLocation,
    post_hdr: UniformLocation,
    post_bloom_half: UniformLocation,
    post_bloom_quarter: UniformLocation,
    fxaa_source: UniformLocation,
    fxaa_inv_resolution: UniformLocation,
    copy_source: UniformLocation,
    /// TAA history ping-pong, allocated lazily on first enable.
    taa_targets: Cell<TaaTargets>,
    /// TAA is opt-in: the parity harness renders whole frames without jitter.
    taa_enabled: Cell<bool>,
    /// Index of `taa_targets.colors` holding the previous resolved frame.
    taa_history: Cell<usize>,
    taa_has_history: Cell<bool>,
    /// Frame counter driving the Halton jitter sequence and the weight ramp.
    taa_frame: Cell<u32>,
    /// Duration of the last frame in seconds, used to keep the settled TAA
    /// history weight frame-rate independent. [`TAA_REFERENCE_FRAME_TIME`]
    /// until a caller reports one through
    /// [`GpuDeferred::set_taa_frame_time`].
    taa_frame_time: Cell<f32>,
    /// Jittered view-projection of the previous TAA frame, for reprojection.
    taa_prev_view_projection: Cell<Mat4>,
    /// Unjittered camera matrices of the previous TAA frame, for cut detection.
    taa_prev_view: Cell<Mat4>,
    taa_prev_projection: Cell<Mat4>,
    /// View-projection used by the most recent frame (includes TAA jitter), so
    /// forward overlays can align with the deferred image.
    ///
    /// `Mat4::IDENTITY` before the first frame and after
    /// [`GpuDeferred::reset_taa_history`]. Overlays that need the *projection*
    /// take it as the return value of [`GpuDeferred::render_for_overlays`]
    /// instead: recovering it as `last_view_projection * view⁻¹` trusts a stale
    /// cell and amplifies error at extreme eye positions (wave-16 F4).
    taa_last_view_projection: Cell<Mat4>,
    /// Jitter-cycle decision of a frame paused before its post stack, consumed
    /// by [`GpuDeferred::finish_overlay_frame`]. `None` when no frame is
    /// paused; the resolve then has nothing to continue.
    taa_pending_cycle: Cell<Option<bool>>,
    /// HDR target with the G-buffer depth attached: the surface forward
    /// overlays draw into before the TAA resolve. Sharing the depth texture
    /// means an overlay depth-tests against the exact scene it blends over,
    /// without the depth blit the post-overlay path needs.
    overlay_framebuffer: u32,
    /// Instanced variants of the geometry and shadow programs. `None` when
    /// the driver or the compiler rejects them; every draw then stays on the
    /// per-object path.
    geometry_instanced: Option<GlProgram>,
    geometry_instanced_uniforms: Option<GeometryUniforms>,
    shadow_instanced: Option<GlProgram>,
    shadow_instanced_uniforms: Option<ShadowUniforms>,
    point_shadow_instanced: Option<GlProgram>,
    point_shadow_instanced_uniforms: Option<ShadowUniforms>,
    /// One-element buffer holding the identity instance matrix, the default
    /// instance source of ordinary objects.
    identity_instance: u32,
    /// Draw counts of the last frame's instanced submissions.
    instanced_counts: Cell<InstancedDrawCounts>,
    /// Destination rect of the last forward-overlay depth blit, as
    /// `(x0, y0, x1, y1)`; zeroed until the first blit.
    ///
    /// Test-only observation point: the destination must be the output size,
    /// not the target size, or a supersampled frame's overlays depth-test
    /// against the wrong region and nothing else notices.
    #[cfg(test)]
    depth_blit_dst: Cell<(i32, i32, i32, i32)>,
    quad: [f32; 8],
}

impl GpuDeferred {
    /// Creates the pipeline. Requires a current OpenGL context.
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let width = width.max(1) as i32;
        let height = height.max(1) as i32;
        let geometry_source = geometry_fragment();
        let geometry = GlProgram::from_source_with_attribs(
            GEOMETRY_VERTEX,
            &geometry_source,
            &[
                (0, "in_position"),
                (1, "in_normal"),
                (2, "in_color"),
                (3, "in_uv0"),
                (4, "in_tangent"),
                (5, "in_bitangent"),
                (7, "in_bone_weights"),
                (8, "in_bone_indices"),
            ],
        )
        .map_err(|e| format!("geometry: {e}"))?;
        // The instanced variants are optional: a driver that lacks the
        // instancing entry points or rejects the derived shaders keeps the
        // per-object path instead of failing the whole pipeline.
        let geometry_instanced = geometry_vertex_instanced().and_then(|source| {
            let attribs = [
                (0, "in_position"),
                (1, "in_normal"),
                (2, "in_color"),
                (3, "in_uv0"),
                (4, "in_tangent"),
                (5, "in_bitangent"),
                (7, "in_bone_weights"),
                (8, "in_bone_indices"),
                INSTANCE_ATTRIB_NAMES[0],
                INSTANCE_ATTRIB_NAMES[1],
                INSTANCE_ATTRIB_NAMES[2],
                INSTANCE_ATTRIB_NAMES[3],
                PREVIOUS_INSTANCE_ATTRIB_NAMES[0],
                PREVIOUS_INSTANCE_ATTRIB_NAMES[1],
                PREVIOUS_INSTANCE_ATTRIB_NAMES[2],
                PREVIOUS_INSTANCE_ATTRIB_NAMES[3],
            ];
            compile_optional_program(
                "instanced G-buffer",
                GlProgram::from_source_with_attribs(&source, &geometry_source, &attribs),
            )
        });
        let shadow_program = GlProgram::from_source(SHADOW_VERTEX, SHADOW_FRAGMENT).map_err(|e| format!("shadow: {e}"))?;
        let point_shadow_program = GlProgram::from_source(SHADOW_VERTEX, POINT_SHADOW_FRAGMENT)
            .map_err(|e| format!("point shadow: {e}"))?;
        let shadow_instanced_attribs = [
            (0, "in_position"),
            INSTANCE_ATTRIB_NAMES[0],
            INSTANCE_ATTRIB_NAMES[1],
            INSTANCE_ATTRIB_NAMES[2],
            INSTANCE_ATTRIB_NAMES[3],
        ];
        let shadow_instanced = shadow_vertex_instanced().and_then(|source| {
            compile_optional_program(
                "instanced shadow",
                GlProgram::from_source_with_attribs(
                    &source,
                    SHADOW_FRAGMENT,
                    &shadow_instanced_attribs,
                ),
            )
        });
        let point_shadow_instanced = shadow_vertex_instanced().and_then(|source| {
            compile_optional_program(
                "instanced point shadow",
                GlProgram::from_source_with_attribs(
                    &source,
                    POINT_SHADOW_FRAGMENT,
                    &shadow_instanced_attribs,
                ),
            )
        });
        let lighting_program = GlProgram::from_source_with_attribs(
            QUAD_VERTEX,
            LIGHTING_FRAGMENT,
            &[(0, "in_position")],
        )
        .map_err(|e| format!("lighting: {e}"))?;
        let bright_program = GlProgram::from_source_with_attribs(
            QUAD_VERTEX,
            BRIGHT_FRAGMENT,
            &[(0, "in_position")],
        )
        .map_err(|e| format!("bright: {e}"))?;
        let post = GlProgram::from_source_with_attribs(QUAD_VERTEX, POST_FRAGMENT, &[(0, "in_position")])
            .map_err(|e| format!("post: {e}"))?;
        let fxaa_program =
            GlProgram::from_source_with_attribs(QUAD_VERTEX, FXAA_FRAGMENT, &[(0, "in_position")])
                .map_err(|e| format!("fxaa: {e}"))?;
        let taa_program =
            GlProgram::from_source_with_attribs(QUAD_VERTEX, TAA_FRAGMENT, &[(0, "in_position")])
                .map_err(|e| format!("taa: {e}"))?;
        let copy_program =
            GlProgram::from_source_with_attribs(QUAD_VERTEX, COPY_FRAGMENT, &[(0, "in_position")])
                .map_err(|e| format!("copy: {e}"))?;
        let geometry_uniforms = GeometryUniforms::resolve(&geometry);
        let shadow_uniforms = ShadowUniforms::resolve(&shadow_program);
        let point_shadow_uniforms = ShadowUniforms::resolve(&point_shadow_program);
        let geometry_instanced_uniforms =
            geometry_instanced.as_ref().map(GeometryUniforms::resolve);
        let shadow_instanced_uniforms = shadow_instanced.as_ref().map(ShadowUniforms::resolve);
        let point_shadow_instanced_uniforms = point_shadow_instanced
            .as_ref()
            .map(ShadowUniforms::resolve);
        let lighting_uniforms = LightingUniforms::resolve(&lighting_program);
        let taa_uniforms = TaaUniforms::resolve(&taa_program);
        // The bloom downsample is the second pass with an HLSL arm: the gate is
        // the driver's reported version, and below the floor the Rust pair is
        // what compiles.
        let driver_version = gl::get_driver_string(gl::GL_VERSION);
        let downsample_kind = crate::shader::select_downsample_program(&driver_version);
        // SAFETY: a GL context is current (the programs above just compiled on
        // it); on the derived arm this also binds the std140 block.
        let downsample = unsafe { DownsamplePass::new(downsample_kind) }?;
        let bright_source = UniformLocation::resolve(&bright_program, "u_source");
        let post_hdr = UniformLocation::resolve(&post, "u_hdr");
        let post_bloom_half = UniformLocation::resolve(&post, "u_bloom_half");
        let post_bloom_quarter = UniformLocation::resolve(&post, "u_bloom_quarter");
        let fxaa_source = UniformLocation::resolve(&fxaa_program, "u_source");
        let fxaa_inv_resolution = UniformLocation::resolve(&fxaa_program, "u_inv_resolution");
        let copy_source = UniformLocation::resolve(&copy_program, "u_source");

        unsafe {
            let mut resources = GlResources::new();
            // The default instance source of ordinary objects. Kept even when
            // the instanced variants failed: one unused static buffer is
            // cheaper than a conditional deletion path.
            let identity_instance = create_identity_instance_buffer();
            if identity_instance != 0 {
                resources.buffer(identity_instance)?;
            }
            let bone_texture = resources.texture(create_bone_texture())?;
            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            resources.framebuffer(framebuffer)?;
            gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
            let albedo = resources.texture(create_color_texture(
                width,
                height,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            ))?;
            let normal = resources.texture(create_color_texture(
                width,
                height,
                GL_RGBA16F,
                gl::GL_RGBA,
                GL_FLOAT,
            ))?;
            let position = resources.texture(create_color_texture(
                width,
                height,
                GL_RGBA32F,
                gl::GL_RGBA,
                GL_FLOAT,
            ))?;
            // Motion vectors need sub-pixel precision (the jitter is a fraction
            // of a pixel); half floats would quantise them to ~0.25 px.
            let velocity = resources.texture(create_color_texture(
                width,
                height,
                GL_RGBA32F,
                gl::GL_RGBA,
                GL_FLOAT,
            ))?;
            let depth = resources.texture(create_depth_texture(width, height))?;
            for (index, texture) in [albedo, normal, position, velocity].into_iter().enumerate() {
                gl::glFramebufferTexture2D(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0 + index as u32,
                    gl::GL_TEXTURE_2D,
                    texture,
                    0,
                );
            }
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                depth,
                0,
            );
            let attachments = [GL_COLOR_ATTACHMENT0, GL_COLOR_ATTACHMENT0 + 1, GL_COLOR_ATTACHMENT0 + 2, GL_COLOR_ATTACHMENT0 + 3];
            gl::glDrawBuffers(4, attachments.as_ptr());
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("G-buffer framebuffer incomplete ({status:#x})"));
            }

            let mut lighting_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut lighting_framebuffer);
            resources.framebuffer(lighting_framebuffer)?;
            gl::glBindFramebuffer(GL_FRAMEBUFFER, lighting_framebuffer);
            let lighting = resources.texture(create_color_texture(
                width,
                height,
                GL_RGBA16F,
                gl::GL_RGBA,
                GL_FLOAT,
            ))?;
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                lighting,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("lighting framebuffer incomplete ({status:#x})"));
            }

            // Forward overlays blend into the same HDR target the TAA resolve
            // reads, depth-testing against the G-buffer depth that target was
            // rasterised with. Two framebuffers share both attachments: the
            // lighting pass never wants a depth buffer, the overlay pass does.
            let mut overlay_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut overlay_framebuffer);
            resources.framebuffer(overlay_framebuffer)?;
            gl::glBindFramebuffer(GL_FRAMEBUFFER, overlay_framebuffer);
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                lighting,
                0,
            );
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                depth,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("overlay framebuffer incomplete ({status:#x})"));
            }
            let shadow_size = 1024i32;
            let mut shadow_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut shadow_framebuffer);
            resources.framebuffer(shadow_framebuffer)?;
            gl::glBindFramebuffer(GL_FRAMEBUFFER, shadow_framebuffer);
            let shadow_color = resources.texture(create_color_texture(
                shadow_size,
                shadow_size,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            ))?;
            let shadow_depth = resources.texture(create_depth_texture(shadow_size, shadow_size))?;
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                shadow_color,
                0,
            );
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                shadow_depth,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("shadow framebuffer incomplete ({status:#x})"));
            }

            let spot_shadow_size = 512i32;
            let mut spot_shadow_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut spot_shadow_framebuffer);
            resources.framebuffer(spot_shadow_framebuffer)?;
            gl::glBindFramebuffer(GL_FRAMEBUFFER, spot_shadow_framebuffer);
            let spot_shadow_color = resources.texture(create_color_texture(
                spot_shadow_size,
                spot_shadow_size,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            ))?;
            let spot_shadow_depth =
                resources.texture(create_depth_texture(spot_shadow_size, spot_shadow_size))?;
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                spot_shadow_color,
                0,
            );
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                spot_shadow_depth,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("spot shadow framebuffer incomplete ({status:#x})"));
            }

            let point_shadow_size = 256i32;
            let mut point_shadow_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut point_shadow_framebuffer);
            resources.framebuffer(point_shadow_framebuffer)?;
            gl::glBindFramebuffer(GL_FRAMEBUFFER, point_shadow_framebuffer);
            let point_shadow_color = resources.texture(create_color_texture(
                point_shadow_size,
                point_shadow_size,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            ))?;
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                point_shadow_color,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());

            let mut point_shadow_cube = 0u32;
            gl::glGenTextures(1, &mut point_shadow_cube);
            resources.texture(point_shadow_cube)?;
            gl::glBindTexture(GL_TEXTURE_CUBE_MAP, point_shadow_cube);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, GL_TEXTURE_WRAP_R, gl::GL_CLAMP_TO_EDGE as i32);
            for face in 0..6 {
                gl::glTexImage2D(
                    GL_TEXTURE_CUBE_MAP_POSITIVE_X + face,
                    0,
                    GL_DEPTH_COMPONENT24,
                    point_shadow_size,
                    point_shadow_size,
                    0,
                    GL_DEPTH_COMPONENT,
                    gl::GL_UNSIGNED_INT,
                    std::ptr::null(),
                );
            }
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                GL_TEXTURE_CUBE_MAP_POSITIVE_X,
                point_shadow_cube,
                0,
            );
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("point shadow framebuffer incomplete ({status:#x})"));
            }

            let (bloom_half_framebuffer, bloom_half) =
                create_target(width / 2, height / 2, true, &mut resources)?;
            let (bloom_quarter_framebuffer, bloom_quarter) =
                create_target(width / 4, height / 4, true, &mut resources)?;
            let (ldr_framebuffer, ldr) =
                create_target(width, height, false, &mut resources)?;

            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            resources.disarm();

            Ok(Self {
                width,
                height,
                output_width: width,
                output_height: height,
                framebuffer,
                albedo,
                normal,
                position,
                velocity,
                depth,
                lighting_framebuffer,
                lighting,
                shadow_framebuffer,
                shadow_color,
                shadow_depth,
                shadow_size,
                cascade_targets: RefCell::new(CascadeTargets::default()),
                spot_shadow_framebuffer,
                spot_shadow_color,
                spot_shadow_depth,
                spot_shadow_size,
                point_shadow_framebuffer,
                point_shadow_color,
                point_shadow_cube,
                point_shadow_size,
                point_shadow_program,
                bloom_half_framebuffer,
                bloom_half,
                bloom_quarter_framebuffer,
                bloom_quarter,
                ldr_framebuffer,
                ldr,
                bone_texture,
                geometry,
                shadow_program,
                lighting_program,
                bright_program,
                downsample,
                post,
                fxaa_program,
                taa_program,
                copy_program,
                geometry_uniforms,
                shadow_uniforms,
                point_shadow_uniforms,
                lighting_uniforms,
                cascade_lighting: RefCell::new(None),
                cascade_compile_failed: Cell::new(false),
                cascade_warnings: Cell::new(0),
                taa_uniforms,
                bright_source,
                post_hdr,
                post_bloom_half,
                post_bloom_quarter,
                fxaa_source,
                fxaa_inv_resolution,
                copy_source,
                taa_targets: Cell::new(TaaTargets::default()),
                taa_enabled: Cell::new(false),
                taa_history: Cell::new(0),
                taa_has_history: Cell::new(false),
                taa_frame: Cell::new(0),
                taa_frame_time: Cell::new(TAA_REFERENCE_FRAME_TIME),
                taa_prev_view_projection: Cell::new(Mat4::IDENTITY),
                taa_prev_view: Cell::new(Mat4::IDENTITY),
                taa_prev_projection: Cell::new(Mat4::IDENTITY),
                taa_last_view_projection: Cell::new(Mat4::IDENTITY),
                taa_pending_cycle: Cell::new(None),
                overlay_framebuffer,
                geometry_instanced,
                geometry_instanced_uniforms,
                shadow_instanced,
                shadow_instanced_uniforms,
                point_shadow_instanced,
                point_shadow_instanced_uniforms,
                identity_instance,
                instanced_counts: Cell::new(InstancedDrawCounts::default()),
                #[cfg(test)]
                depth_blit_dst: Cell::new((0, 0, 0, 0)),
                // Full-screen triangle strip in clip space.
                quad: [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0],
            })
        }
    }

    pub fn width(&self) -> u32 {
        self.width as u32
    }

    pub fn height(&self) -> u32 {
        self.height as u32
    }

    /// Size the final composite presents, as `(width, height)`.
    ///
    /// Defaults to the render target size ([`Self::width`],
    /// [`Self::height`]); [`Self::with_output_size`] is what makes it the
    /// window under a supersampling render scale.
    pub fn output_size(&self) -> (u32, u32) {
        (self.output_width as u32, self.output_height as u32)
    }

    pub fn output_width(&self) -> u32 {
        self.output_width as u32
    }

    pub fn output_height(&self) -> u32 {
        self.output_height as u32
    }

    /// Presents the frame at `width` x `height` instead of the render target
    /// size: the pipeline keeps rendering into its own (possibly larger)
    /// targets and the final composite resolves them down to this size.
    ///
    /// This is what makes render scales above 1.0 real supersampling: the
    /// deferred targets stay at `window x scale` and the composite writes the
    /// window-sized image into the default framebuffer, so a caller presenting
    /// into the window has nothing left to stretch on that arm.
    ///
    /// The filter is a bilinear box: each output pixel is one bilinear fetch
    /// at the centre of its source footprint. At an integer 2x reduction - the
    /// largest scale the setting allows, 2.0 - a fetch at the footprint centre
    /// weights the 2x2 source texels 1/4 each, i.e. exactly the box average;
    /// other ratios get the same kernel scaled to the footprint, the standard
    /// bilinear approximation of a box. FXAA is skipped on this arm: the
    /// supersampled image is already anti-aliased and FXAA's edge search is
    /// defined on a 1:1 image, so it would only blur the resolve.
    ///
    /// Defaults to the target size, so a caller that never sets it keeps
    /// today's exact 1:1 composite with no extra pass.
    pub fn with_output_size(mut self, width: u32, height: u32) -> Self {
        self.set_output_size(width, height);
        self
    }

    /// Sets the size the final composite presents; see [`Self::with_output_size`].
    ///
    /// Takes effect on the next frame and leaves the render targets and the
    /// TAA history (both target-space) untouched. Zero extents are clamped to
    /// one and anything above [`MAX_OUTPUT_EXTENT`] to that cap, so a hostile
    /// `u32::MAX` cannot wrap the signed GL viewport negative.
    pub fn set_output_size(&mut self, width: u32, height: u32) {
        self.output_width = output_extent(width);
        self.output_height = output_extent(height);
    }

    /// Whether instanced batches can be submitted this run.
    ///
    /// True when the driver exposes the instancing entry points and the
    /// derived G-buffer and shadow variants all compiled. A caller that gets
    /// `false` must keep submitting one [`GpuObject`] per instance: passing
    /// [`GpuInstancedObject`]s to
    /// [`Self::render_instanced_for_overlays`] would draw nothing.
    pub fn supports_instancing(&self) -> bool {
        self.identity_instance != 0
            && instancing_entry_points()
            && self.geometry_instanced.is_some()
            && self.shadow_instanced.is_some()
            && self.point_shadow_instanced.is_some()
    }

    /// Draw counts of the last frame's instanced submissions.
    ///
    /// All zero until a frame runs through the instanced variants. An
    /// ordinary object with no instance buffer is one `identity_objects`
    /// entry; each ready [`GpuInstancedObject`] batch is one `batches` entry
    /// covering its `instances`.
    pub fn last_instanced_draws(&self) -> InstancedDrawCounts {
        self.instanced_counts.get()
    }

    /// Enables or disables temporal anti-aliasing.
    ///
    /// TAA is off by default: it jitters the projection, so the GPU/software
    /// parity harness (which compares a single frame against the reference)
    /// keeps it disabled. The history targets are allocated on first enable;
    /// if allocation fails the call is a no-op and TAA stays disabled.
    /// Toggling restarts the jitter sequence and drops the history, so the
    /// first enabled frame resolves to the current image.
    pub fn set_taa_enabled(&self, enabled: bool) {
        if self.taa_enabled.get() == enabled {
            return;
        }
        if enabled && !self.allocate_taa() {
            return;
        }
        self.taa_enabled.set(enabled);
        self.reset_taa_history();
    }

    /// Whether temporal anti-aliasing is currently enabled.
    pub fn taa_enabled(&self) -> bool {
        self.taa_enabled.get()
    }

    /// Sets the duration of the last frame, in seconds, so the settled TAA
    /// history weight keeps the same ghost time constant at any frame rate.
    ///
    /// The default is the 60 fps reference ([`TAA_REFERENCE_FRAME_TIME`]).
    /// Call it once per frame with the measured frame time; the first jitter
    /// cycle is unaffected (it is the exact running mean over the jitter
    /// samples). Non-finite or negative values are ignored - the last value is
    /// kept - and values above one second clamp to one second.
    pub fn set_taa_frame_time(&self, seconds: f32) {
        if seconds.is_finite() && seconds >= 0.0 {
            self.taa_frame_time.set(seconds.min(TAA_MAX_FRAME_TIME));
        }
    }

    /// Drops the temporal history: the next frame resolves at weight zero.
    /// Call this on camera cuts, teleports, FOV changes or scene swaps.
    ///
    /// [`Self::render`] already calls it when the camera itself jumps (see
    /// [`camera_cut`]), so an explicit request is for changes the camera
    /// cannot show: a checkpoint restart, a level swap or a settings change
    /// that replaces the scene under a stationary view.
    ///
    /// Also clears the frame projection report so a caller cannot read the
    /// previous camera's matrices as if they described the next frame.
    pub fn reset_taa_history(&self) {
        self.taa_has_history.set(false);
        self.taa_history.set(0);
        self.taa_frame.set(0);
        self.taa_prev_view_projection.set(Mat4::IDENTITY);
        self.taa_prev_view.set(Mat4::IDENTITY);
        self.taa_prev_projection.set(Mat4::IDENTITY);
        self.taa_last_view_projection.set(Mat4::IDENTITY);
    }

    /// The view-projection used by the most recent frame, TAA jitter included.
    /// Forward overlays can use it to stay aligned with the deferred image.
    pub fn last_view_projection(&self) -> Mat4 {
        self.taa_last_view_projection.get()
    }

    /// Allocates the TAA history targets on first use. Returns false (leaving
    /// TAA disabled) when the framebuffers cannot be created.
    fn allocate_taa(&self) -> bool {
        if self.taa_targets.get().framebuffers[0] != 0 {
            return true;
        }
        let mut resources = GlResources::new();
        let mut targets = TaaTargets::default();
        let mut complete = true;
        unsafe {
            for ((framebuffer, color), position) in targets
                .framebuffers
                .iter_mut()
                .zip(targets.colors.iter_mut())
                .zip(targets.positions.iter_mut())
            {
                match create_taa_target(self.width, self.height, &mut resources) {
                    Ok((created_framebuffer, created_color, created_position)) => {
                        *framebuffer = created_framebuffer;
                        *color = created_color;
                        *position = created_position;
                    }
                    Err(_) => {
                        complete = false;
                        break;
                    }
                }
            }
            // The 2D target holding the resolved layer the post chain samples.
            // Same format as the history, so the blit is a straight copy.
            if complete {
                match create_target(self.width, self.height, true, &mut resources) {
                    Ok((created_framebuffer, created_display)) => {
                        targets.display_framebuffer = created_framebuffer;
                        targets.display = created_display;
                    }
                    Err(_) => complete = false,
                }
            }
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
        }
        if complete {
            resources.disarm();
            self.taa_targets.set(targets);
        }
        complete
    }

    /// Runs the three deferred stages for one frame.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        objects: &[GpuObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
    ) {
        let bounds = object_bounds(objects);
        self.render_with_bounds(objects, view, projection, lighting, bounds);
    }

    /// Renders with explicit scene bounds, avoiding a per-vertex scan when the
    /// caller already knows the world extents.
    pub fn render_with_bounds(
        &self,
        objects: &[GpuObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) {
        self.render_for_overlays(objects, view, projection, lighting, bounds);
    }

    /// Renders the scene with explicit bounds and returns the exact projection
    /// used for this frame's depth buffer, including any temporal jitter.
    pub fn render_for_overlays(
        &self,
        objects: &[GpuObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) -> Mat4 {
        self.render_instanced_for_overlays(objects, &[], view, projection, lighting, bounds)
    }

    /// Renders the scene with explicit bounds and previous transforms, returning
    /// the exact projection used for this frame's depth buffer.
    ///
    /// Same as [`Self::render_for_overlays`], but each object carries an
    /// optional previous-frame model transform ([`GpuObjectHistory`]) that the
    /// geometry pass turns into the object's true motion vector. Bounds are
    /// derived from the current transforms.
    pub fn render_with_history(
        &self,
        objects: &[GpuObjectHistory],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
    ) -> Mat4 {
        let bounds = object_bounds_of(objects);
        self.render_frame(objects, &[] as &[GpuInstancedObject], view, projection, lighting, bounds, false)
    }

    /// Renders the scene with explicit bounds and previous transforms.
    #[allow(clippy::too_many_arguments)]
    pub fn render_for_overlays_with_history(
        &self,
        objects: &[GpuObjectHistory],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) -> Mat4 {
        self.render_frame(objects, &[] as &[GpuInstancedObject], view, projection, lighting, bounds, false)
    }

    /// Renders the scene plus pre-submitted instanced batches, with an object
    /// list that carries previous-frame transforms.
    ///
    /// Same as [`Self::render_instanced_for_overlays`], but [`GpuObjectHistory`]
    /// entries may supply a previous model so the geometry pass emits real
    /// object-motion vectors. Instanced batches carry no previous instance
    /// transforms here, so their vectors stay camera-only;
    /// [`Self::render_instanced_with_instance_history`] is the variant that
    /// also reprojects instances.
    #[allow(clippy::too_many_arguments)]
    pub fn render_instanced_for_overlays_with_history(
        &self,
        objects: &[GpuObjectHistory],
        instanced: &[GpuInstancedObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) -> Mat4 {
        self.render_frame(objects, instanced, view, projection, lighting, bounds, false)
    }

    /// Renders the scene plus instanced batches that carry their instances'
    /// previous-frame transforms.
    ///
    /// Same as [`Self::render_instanced_for_overlays_with_history`], but each
    /// [`GpuInstancedObjectHistory`] may supply one previous matrix per
    /// instance. The geometry pass then reprojects every instance through its
    /// own previous transform instead of the camera alone, and the TAA resolve
    /// validates the resulting vector against the previous position buffer
    /// exactly like an object-motion vector (the same acceptance split reads
    /// the same attachment). A slice whose length differs from the batch's
    /// instance count is ignored as a whole, see [`GpuInstancedObjectHistory`].
    #[allow(clippy::too_many_arguments)]
    pub fn render_instanced_with_instance_history(
        &self,
        objects: &[GpuObjectHistory],
        instanced: &[GpuInstancedObjectHistory],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) -> Mat4 {
        self.render_frame(objects, instanced, view, projection, lighting, bounds, false)
    }

    /// Renders the scene through the HDR lighting stage and pauses before the
    /// post stack, so forward overlays can join the temporal chain.
    ///
    /// Returns the exact projection the G-buffer used (jitter included), like
    /// [`Self::render_instanced_for_overlays_with_history`]. The caller then
    /// draws its overlays with [`Self::bind_overlay_target`] bound - they
    /// blend into the HDR image and depth-test against the scene - and calls
    /// [`Self::finish_overlay_frame`], which runs the TAA resolve over the
    /// combined image, bloom, tone mapping and the final composite. Without
    /// TAA the same split is just the ordinary post stack run later; the
    /// resolve-free path is what keeps the overlay appearance unchanged when
    /// no history blends.
    ///
    /// Dropping the frame between the two calls leaves the default
    /// framebuffer without a composite; the pair is a contract, like
    /// [`Self::bind_overlay_target`]'s matching buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn render_instanced_for_overlays_with_history_into_hdr(
        &self,
        objects: &[GpuObjectHistory],
        instanced: &[GpuInstancedObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) -> Mat4 {
        self.render_frame(objects, instanced, view, projection, lighting, bounds, true)
    }

    /// Binds the HDR overlay target for the frame started by
    /// [`Self::render_instanced_for_overlays_with_history_into_hdr`].
    ///
    /// The target shares the frame's G-buffer depth, so overlays depth-test
    /// against the exact scene they blend over, and its colour is the lighting
    /// image the TAA resolve will accumulate in [`Self::finish_overlay_frame`].
    pub fn bind_overlay_target(&self) {
        unsafe {
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.overlay_framebuffer);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDepthFunc(gl::GL_LEQUAL);
            gl::glDepthMask(1);
        }
    }

    /// Runs the post stack of a frame paused by
    /// [`Self::render_instanced_for_overlays_with_history_into_hdr`] after the
    /// caller drew its overlays into [`Self::bind_overlay_target`].
    ///
    /// `view` and `projection` are the camera's untinted matrices for this
    /// frame (the same ones passed to the render call); they become the
    /// previous-frame pose the next TAA frame reprojects through. A call
    /// without a paused frame is a no-op, so a double finish cannot resolve
    /// the same image twice.
    ///
    /// Leaves the default framebuffer bound with the finished composite, like
    /// the tail of a complete frame; the HUD/UI passes set their own state.
    pub fn finish_overlay_frame(&self, view: &Mat4, projection: &Mat4) {
        let Some(cycle) = self.taa_pending_cycle.take() else {
            return;
        };
        let taa_active = self.taa_enabled.get();
        let view_projection = self.taa_last_view_projection.get();
        unsafe {
            self.resolve_and_tonemap(taa_active, cycle, &view_projection, &mut |_| {});
            self.composite_ldr(taa_active);
            // The frame-end report in `render_frame` ran before the overlays;
            // this covers the resolve and post stack that ran after it.
            self.report_gl_error(WARNING_FRAME_ERROR, "deferred frame");
        }
        if taa_active {
            self.taa_prev_view.set(*view);
            self.taa_prev_projection.set(*projection);
        }
    }

    /// Renders the scene plus pre-submitted instanced batches.
    ///
    /// When at least one batch is given and [`Self::supports_instancing`] is
    /// true, every draw of this frame goes through the instanced program:
    /// ordinary [`GpuObject`]s once with the identity instance, and each ready
    /// [`GpuInstancedObject`] once for all of its instances. The counts of
    /// that split are reported by [`Self::last_instanced_draws`]. Without
    /// batches (or without instancing support) the frame is exactly
    /// [`Self::render_for_overlays`] and instanced batches draw nothing.
    ///
    /// `bounds` must cover the instances too: the batch only exposes its
    /// prototype, so the caller is the one that knows where the instances are.
    #[allow(clippy::too_many_arguments)]
    pub fn render_instanced_for_overlays(
        &self,
        objects: &[GpuObject],
        instanced: &[GpuInstancedObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) -> Mat4 {
        self.render_frame(objects, instanced, view, projection, lighting, bounds, false)
    }

    /// The one frame implementation: both the plain and the history object
    /// lists are read through [`ObjectFrame`], and both the plain and the
    /// history instance lists through [`InstancedFrame`], so they share every
    /// draw.
    ///
    /// `defer_post` stops after the HDR lighting stage, leaves the overlay
    /// target bound and records the jitter-cycle decision for
    /// [`Self::finish_overlay_frame`]. Every other caller passes `false` and
    /// gets the complete frame.
    #[allow(clippy::too_many_arguments)]
    fn render_frame<F: ObjectFrame + ?Sized, I: InstancedFrame + ?Sized>(
        &self,
        objects: &F,
        instanced: &I,
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
        defer_post: bool,
    ) -> Mat4 {
        let instancing = instanced.batch_count() > 0 && self.supports_instancing();
        self.instanced_counts.set(InstancedDrawCounts::default());
        let light_direction = lighting.direction;
        let light_color = lighting.color;
        let eye = lighting.eye;
        let background = lighting.background;
        let fog_color = lighting.fog_color;
        let fog_density = lighting.fog_density;
        let point_lights = lighting.point_lights;
        let spot_lights = lighting.spot_lights;
        // The shader arrays hold only the nearest lights of each kind. Order
        // the candidates nearest first - distance from the camera eye to the
        // light position, exact ties by submission index (the stable id) -
        // before the cap, and carry the parallel per-light arrays (bias,
        // casters) along, so the shadow owner is searched, rendered and
        // sampled in that same kept set. The software path caps with the
        // identical rule (`crate::deferred::capped_lights`).
        let mut point_order: Vec<usize> = (0..point_lights.len()).collect();
        crate::deferred::sort_lights_nearest_first(&mut point_order, eye, |index| {
            point_lights[index].position
        });
        point_order.truncate(MAX_POINT_LIGHTS);
        let point_shadow_bias: Vec<f32> = point_order
            .iter()
            .map(|&index| {
                lighting
                    .point_shadow_bias
                    .get(index)
                    .copied()
                    .unwrap_or(lighting.shadow_bias)
            })
            .collect();
        let point_lights: Vec<GpuPointLight> =
            point_order.iter().map(|&index| point_lights[index]).collect();
        let mut spot_order: Vec<usize> = (0..spot_lights.len()).collect();
        crate::deferred::sort_lights_nearest_first(&mut spot_order, eye, |index| {
            spot_lights[index].position
        });
        spot_order.truncate(MAX_SPOT_LIGHTS);
        let spot_shadow_bias: Vec<f32> = spot_order
            .iter()
            .map(|&index| {
                lighting
                    .spot_shadow_bias
                    .get(index)
                    .copied()
                    .unwrap_or(lighting.shadow_bias)
            })
            .collect();
        let spot_shadow_casters: Vec<bool> = spot_order
            .iter()
            .map(|&index| {
                lighting
                    .spot_shadow_casters
                    .get(index)
                    .copied()
                    .unwrap_or(false)
            })
            .collect();
        let spot_lights: Vec<GpuSpotLight> =
            spot_order.iter().map(|&index| spot_lights[index]).collect();
        // TAA jitters the projection by a sub-pixel Halton offset; the parity
        // harness leaves it disabled and gets the plain projection back.
        let taa_active = self.taa_enabled.get();
        // A teleport/FOV jump invalidates history before it is sampled: the
        // automatic cut and the explicit request share one reset path.
        if taa_active
            && self.taa_has_history.get()
            && camera_cut(
                &self.taa_prev_view.get(),
                &self.taa_prev_projection.get(),
                view,
                projection,
            )
        {
            self.reset_taa_history();
        }
        let jitter = if taa_active {
            taa_jitter(self.taa_frame.get())
        } else {
            Vec2::ZERO
        };
        let render_projection = jittered_projection(projection, jitter, self.width, self.height);
        let view_projection = render_projection * *view;
        self.taa_last_view_projection.set(view_projection);
        // One shadow map per light type: the nearest casting light of the
        // kept set owns it.
        let spot_shadow_index = spot_shadow_light_index(&spot_lights, &spot_shadow_casters);
        let point_shadow_index = point_shadow_light_index(&point_lights);
        let trace = trace_enabled();
        let mut mark = std::time::Instant::now();
        let mut stage = |name: &str| {
            if trace {
                eprintln!("[GPU-STAGE] {name}: {:?}", mark.elapsed());
            }
            mark = std::time::Instant::now();
        };
        // The shadow passes draw a skinned object from its CPU-posed copy, so
        // the single-map light volume is fitted to the posed world bounds as
        // well - the same union the software fit performs over queued skinned
        // submits (`DeferredFrame::render_shadows`). With nothing posed the
        // caller's bounds are used unchanged, bit for bit.
        let (shadow_posed, shadow_bounds) = shadow_posed_objects(objects, bounds);
        let (light_view_projection, light_texel_world) =
            light_view_projection(shadow_bounds, light_direction, self.shadow_size as u32);
        // Cascades past the array cap are dropped; one cascade (or none)
        // keeps the legacy single-map path untouched.
        let submitted_cascades = lighting.cascades.len();
        let cascade_count = submitted_cascades.min(MAX_GPU_CASCADES);
        if submitted_cascades > MAX_GPU_CASCADES {
            self.warn_once(CASCADE_WARNING_TRUNCATED, || {
                format!(
                    "[GPU] {submitted_cascades} directional cascades submitted, only \
                     {MAX_GPU_CASCADES} fit the shadow array: receivers past split {:.1} clamp \
                     to the last layer and may lose shadows",
                    lighting.cascades[MAX_GPU_CASCADES - 1].split_far
                )
            });
        }
        stage("light-volume");
        unsafe {
            // The frame overwrites the caller's draw state (framebuffers,
            // viewport, program, enables, blend/depth functions, clear values,
            // colour mask, active unit and sampler bindings) and the vertex
            // arrays inside the caller's VAO. Snapshot both before the first
            // GL mutation and hand them back on every exit path, including a
            // panic (qa-wave6 F3, qa-render-final F12).
            let frame_state = FrameState::capture();
            let vertex_state =
                VertexArrayState::capture(&GlVertexArrayApi, instancing_entry_points());
            let draw_state = RestoreGuard::new(move || {
                if let Some(vertex_state) = &vertex_state {
                    vertex_state.restore(&GlVertexArrayApi);
                }
                frame_state.restore();
            });
            // Client-index draws take the indices pointer as a byte offset
            // when the caller's VAO has an element buffer bound; bind 0 for
            // the frame and let the vertex-state restore put it back
            // (wave-14 F1).
            gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, 0);

            // Cascade setup binds framebuffers and the shadow texture array,
            // so it runs after the guard captured the caller's state. Unit 0
            // is active so its texture binding stays inside the captured set.
            gl::glActiveTexture(GL_TEXTURE0);
            let cascades_active = cascade_count >= 2
                && self.ensure_cascade_program()
                && self.ensure_cascade_targets(cascade_count as u32);
            if cascades_active {
                let gpu_size = self.shadow_size as u32;
                if let Some(mismatched) = lighting.cascades[..cascade_count]
                    .iter()
                    .find(|cascade| cascade.shadow_map_size != gpu_size)
                {
                    let fitted = mismatched.shadow_map_size;
                    self.warn_once(CASCADE_WARNING_MAP_SIZE, || {
                        format!(
                            "[GPU] cascades fitted for a {fitted}px shadow map but rendered at \
                             {gpu_size}px: texel snapping no longer aligns with the GPU grid"
                        )
                    });
                }
            }

            // -- Directional shadow map(s) --
            // `shadow_posed` was computed once before the light-volume fit:
            // every shadow map below (directional, spot, cube faces) consumes
            // the same copy. The G-buffer keeps the GPU skinning path.
            if cascades_active {
                self.render_cascade_shadows(
                    objects,
                    &shadow_posed,
                    instanced,
                    instancing,
                    lighting.cascades,
                );
            } else {
                gl::glBindFramebuffer(GL_FRAMEBUFFER, self.shadow_framebuffer);
                gl::glViewport(0, 0, self.shadow_size, self.shadow_size);
                gl::glEnable(gl::GL_DEPTH_TEST);
                gl::glDisable(gl::GL_BLEND);
                gl::glDisable(gl::GL_CULL_FACE);
                gl::glColorMask(0, 0, 0, 0);
                gl::glClearColor(0.0, 0.0, 0.0, 1.0);
                gl::glClearDepth(1.0);
                gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                if instancing {
                    self.shadow_instanced.as_ref().expect("instancing is supported").bind();
                    self.draw_shadow_casters(
                        objects,
                        &shadow_posed,
                        instanced,
                        instancing,
                        self.shadow_instanced_uniforms.as_ref().expect("instancing is supported"),
                        &light_view_projection,
                    );
                } else {
                    self.shadow_program.bind();
                    self.draw_shadow_casters(
                        objects,
                        &shadow_posed,
                        instanced,
                        instancing,
                        &self.shadow_uniforms,
                        &light_view_projection,
                    );
                }
                disable_vertex_layout();
                gl::glColorMask(1, 1, 1, 1);
            }
            stage("shadow");

            // -- Spot shadow map (perspective from the cone apex) --
            let spot_view_projection = spot_shadow_index.map(|index| {
                let light = spot_lights[index];
                let direction = light.direction.normalize();
                let fov = spot_cone_fov(light.outer_cone_cosine);
                let projection = Mat4::perspective(fov, 1.0, 0.1, light.radius.max(1.0));
                let up = if direction.dot(&Vec3::UP).abs() > 0.99 {
                    Vec3::FORWARD
                } else {
                    Vec3::UP
                };
                let view = Mat4::look_at(light.position, light.position + direction, up);
                projection * view
            });
            if let Some(spot_view_projection) = spot_view_projection {
                gl::glBindFramebuffer(GL_FRAMEBUFFER, self.spot_shadow_framebuffer);
                gl::glViewport(0, 0, self.spot_shadow_size, self.spot_shadow_size);
                gl::glEnable(gl::GL_DEPTH_TEST);
                gl::glColorMask(0, 0, 0, 0);
                gl::glClearColor(0.0, 0.0, 0.0, 1.0);
                gl::glClearDepth(1.0);
                gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                if instancing {
                    self.shadow_instanced.as_ref().expect("instancing is supported").bind();
                    self.draw_shadow_casters(
                        objects,
                        &shadow_posed,
                        instanced,
                        instancing,
                        self.shadow_instanced_uniforms.as_ref().expect("instancing is supported"),
                        &spot_view_projection,
                    );
                } else {
                    self.shadow_program.bind();
                    self.draw_shadow_casters(
                        objects,
                        &shadow_posed,
                        instanced,
                        instancing,
                        &self.shadow_uniforms,
                        &spot_view_projection,
                    );
                }
                disable_vertex_layout();
                gl::glColorMask(1, 1, 1, 1);
            }
            stage("spot-shadow");

            // -- Point shadow map (cube, first shadow-casting point light) --
            if let Some(point) = point_shadow_index.map(|index| point_lights[index]) {
                let faces =
                    cube_face_view_projections(point.position, 0.1, point.radius.max(1.0));
                gl::glBindFramebuffer(GL_FRAMEBUFFER, self.point_shadow_framebuffer);
                gl::glViewport(0, 0, self.point_shadow_size, self.point_shadow_size);
                gl::glEnable(gl::GL_DEPTH_TEST);
                gl::glColorMask(1, 1, 1, 1);
                gl::glClearColor(0.0, 0.0, 0.0, 1.0);
                gl::glClearDepth(1.0);
                for (face, matrix) in faces.iter().enumerate() {
                    gl::glFramebufferTexture2D(
                        GL_FRAMEBUFFER,
                        GL_DEPTH_ATTACHMENT,
                        GL_TEXTURE_CUBE_MAP_POSITIVE_X + face as u32,
                        self.point_shadow_cube,
                        0,
                    );
                    gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                    if instancing {
                        self.point_shadow_instanced
                            .as_ref()
                            .expect("instancing is supported")
                            .bind();
                        self.draw_shadow_casters(
                            objects,
                            &shadow_posed,
                            instanced,
                            instancing,
                            self.point_shadow_instanced_uniforms
                                .as_ref()
                                .expect("instancing is supported"),
                            matrix,
                        );
                    } else {
                        self.point_shadow_program.bind();
                        self.draw_shadow_casters(
                            objects,
                            &shadow_posed,
                            instanced,
                            instancing,
                            &self.point_shadow_uniforms,
                            matrix,
                        );
                    }
                    disable_vertex_layout();
                }
                gl::glColorMask(1, 1, 1, 1);
            }
            stage("point-shadow");

            // -- Geometry into the G-buffer --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.framebuffer);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);
            gl::glClearColor(0.0, 0.0, 0.0, 0.0);
            gl::glClearDepth(1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);

            // One program covers both submissions: ordinary objects bind the
            // identity instance, batches their own instance buffer.
            let geometry_program = if instancing {
                self.geometry_instanced
                    .as_ref()
                    .expect("instancing is supported")
            } else {
                &self.geometry
            };
            let geometry = if instancing {
                self.geometry_instanced_uniforms
                    .as_ref()
                    .expect("instancing is supported")
            } else {
                &self.geometry_uniforms
            };
            geometry_program.bind();
            geometry.albedo_map.set_1i(0);
            geometry.normal_map.set_1i(1);
            geometry.surface_map.set_1i(2);
            geometry.detail_map.set_1i(DETAIL_TEXTURE_UNIT as i32);
            geometry.wrinkle_map.set_1i(WRINKLE_TEXTURE_UNIT as i32);
            geometry.bone_texture.set_1i(BONE_TEXTURE_UNIT as i32);
            // The motion vector reprojects each vertex through the previous
            // frame's view-projection (or the current one when there is no
            // previous TAA frame, so the vector is a valid zero rather than a
            // reprojection through the identity). The object's transform is
            // folded in per object below: its previous model when the caller
            // supplied one, the current model otherwise (camera-only vector).
            let previous_view_projection = if taa_active && self.taa_has_history.get() {
                self.taa_prev_view_projection.get()
            } else {
                view_projection
            };
            geometry
                .resolution
                .set_2f(self.width as f32, self.height as f32);
            bind_unit(BONE_TEXTURE_UNIT, self.bone_texture);
            let mut bone_palette: Vec<f32> = Vec::new();
            // The object loop writes the same client-array layout for every
            // draw: objects sharing a vertex slice (and the identity instance
            // source) then skip the repeated attribute pointers entirely. The
            // cache never outlives this loop, and nothing inside it rebinds
            // the VAO or disables the arrays.
            let vertex_layout = VertexLayoutCache::default();
            for index in 0..objects.object_count() {
                let object = objects.object(index);
                if object.vertices.is_empty() || object.indices.is_empty() {
                    continue;
                }
                // The vertex shader multiplies `u_mvp * u_model * local`, so
                // the object transform goes through `u_model` alone - the
                // same order an instanced draw evaluates.
                geometry.mvp.set_mat4(&view_projection);
                geometry.model.set_mat4(&object.model);
                geometry.normal_matrix.set_mat4(&normal_matrix(&object.model));
                // `u_prev_view_proj` carries the whole previous transform of
                // this vertex: previous view-projection times the object's
                // previous model, or its current model when no previous pose
                // is known. The shader then emits `v_prev_clip = u_prev_view_proj
                // * prev_local`, where prev_local is the current pose unless a
                // previous bone palette was supplied - then it is the same
                // vertex skinned with that palette. So a moving object
                // reprojects its actual previous position and a static one
                // keeps the exact camera reprojection.
                let previous_model = objects.previous_model(index).unwrap_or(object.model);
                geometry
                    .prev_view_proj
                    .set_mat4(&(previous_view_projection * previous_model));
                let previous_bones = objects.previous_bones(index);
                let bone_count = effective_bone_count(object);
                // Small palettes keep using the uniform array; anything past
                // its 64 matrices (the GTA ped has 227 bones) goes through the
                // palette texture.
                let use_bone_texture = bone_count > MAX_GPU_BONES;
                let has_previous_bones = bone_count > 0 && previous_bones.is_some();
                // 0 = no palette, 1 = current, 2 = current and previous (the
                // shader's contract, see GEOMETRY_VERTEX).
                geometry.is_skinned.set_1i(match (bone_count > 0, has_previous_bones) {
                    (false, _) => 0,
                    (true, false) => 1,
                    (true, true) => 2,
                });
                geometry
                    .use_bone_texture
                    .set_1i(i32::from(use_bone_texture));
                if bone_count > 0 {
                    let bones = &object.bones.unwrap_or(&[])[..bone_count];
                    // One scratch buffer for both upload paths: the uniform
                    // array and the palette texture share the same layout.
                    pack_bone_palette_into(bones, &mut bone_palette);
                    if use_bone_texture {
                        bind_unit(BONE_TEXTURE_UNIT, self.bone_texture);
                        gl::glTexSubImage2D(
                            gl::GL_TEXTURE_2D,
                            0,
                            0,
                            0,
                            4,
                            bone_count as i32,
                            gl::GL_RGBA,
                            GL_FLOAT,
                            bone_palette.as_ptr() as *const _,
                        );
                    } else {
                        geometry.bones.set_mat4_array(&bone_palette, bone_count as i32);
                    }
                    if let Some(previous) = previous_bones {
                        // The previous palette always travels through the
                        // upper half of the bone texture, so the shader can read
                        // both poses in one draw even when the current one fits
                        // the uniform array. Missing entries are the identity:
                        // an index the current palette allows must never read
                        // an uninitialised row.
                        pack_previous_bone_palette(previous, bone_count, &mut bone_palette);
                        bind_unit(BONE_TEXTURE_UNIT, self.bone_texture);
                        gl::glTexSubImage2D(
                            gl::GL_TEXTURE_2D,
                            0,
                            0,
                            PREVIOUS_BONE_PALETTE_ROW,
                            4,
                            bone_count as i32,
                            gl::GL_RGBA,
                            GL_FLOAT,
                            bone_palette.as_ptr() as *const _,
                        );
                    }
                }
                upload_geometry_material(geometry, object.material);
                // Ordinary objects never use the previous-instance columns:
                // their previous pose travels in `u_prev_view_proj` instead.
                geometry.has_previous_instance.set_1i(0);
                self.draw_object_arrays(object.vertices, object.indices, instancing, &vertex_layout);
                if instancing {
                    self.instanced_counts
                        .set(self.instanced_counts.get().with_identity_object());
                }
            }
            if instancing {
                // The per-instance matrix replaces the object transform; the
                // view-projection stays in `u_mvp` so the product is formed in
                // the same order as the per-object draw above. `u_prev_view_proj`
                // is the previous view-projection alone: the shader applies the
                // current instance matrix for a camera-only vector, or the
                // previous-instance matrix (bound per batch below) when the
                // caller supplied one.
                geometry.mvp.set_mat4(&view_projection);
                geometry.model.set_mat4(&Mat4::IDENTITY);
                geometry.normal_matrix.set_mat4(&Mat4::IDENTITY);
                geometry
                    .prev_view_proj
                    .set_mat4(&previous_view_projection);
                geometry.is_skinned.set_1i(0);
                geometry.use_bone_texture.set_1i(0);
                for index in 0..instanced.batch_count() {
                    let batch = instanced.instanced(index);
                    if !batch.batch.is_ready() {
                        continue;
                    }
                    upload_geometry_material(geometry, batch.material);
                    self.draw_instanced_batch(
                        batch.batch,
                        instanced.previous_instances(index),
                        &geometry.has_previous_instance,
                    );
                    self.instanced_counts
                        .set(self.instanced_counts.get().with_batch(batch.batch.instance_count()));
                }
                // Leave the shared program in its default state for the next
                // frame's ordinary object draws.
                geometry.has_previous_instance.set_1i(0);
            }
            disable_vertex_layout();

            // -- Lighting into the HDR target --
            stage("geometry");
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.lighting_framebuffer);
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glClearColor(0.0, 0.0, 0.0, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);

            let upload = LightingUpload {
                shadow_bias: lighting.shadow_bias,
                point_shadow_bias: &point_shadow_bias,
                spot_shadow_bias: &spot_shadow_bias,
                point_lights: &point_lights,
                spot_lights: &spot_lights,
                light_direction,
                light_color,
                eye,
                background,
                fog_color,
                fog_density,
                spot_shadow_index,
                spot_view_projection,
                point_shadow_index,
            };
            if cascades_active {
                let cascade_lighting = self.cascade_lighting.borrow();
                let cascade_lighting = cascade_lighting
                    .as_ref()
                    .expect("the cascade program exists once cascades are active");
                cascade_lighting.program.bind();
                self.upload_lighting(&cascade_lighting.uniforms, &upload);
                // Declared by both variants; the cascade shader derives its
                // offset from `u_cascade_texel[layer]` instead.
                cascade_lighting
                    .uniforms
                    .shadow_texel_world
                    .set_1f(light_texel_world);
                bind_array_unit(3, self.cascade_targets.borrow().texture);
                cascade_lighting.cascade.shadow_map.set_1i(3);
                let gpu_size = self.shadow_size as u32;
                for (layer, cascade) in lighting.cascades.iter().take(cascade_count).enumerate() {
                    cascade_lighting.cascade.light_vp[layer]
                        .set_mat4(&cascade.view_projection);
                    cascade_lighting.cascade.splits[layer].set_1f(cascade.split_far);
                    cascade_lighting.cascade.texel[layer].set_1f(cascade.texel_world);
                    cascade_lighting.cascade.bias[layer].set_1f(cascade_shadow_bias(
                        lighting.shadow_bias,
                        cascade.texel_world,
                        cascade.depth_range,
                        gpu_size,
                    ));
                }
                cascade_lighting.cascade.count.set_1i(cascade_count as i32);
                // The view matrix is authoritative for the split distances,
                // so layer selection uses it rather than a separate eye.
                cascade_lighting.cascade.view.set_mat4(view);
            } else {
                self.lighting_program.bind();
                bind_unit(3, self.shadow_depth);
                self.lighting_uniforms.shadow_map.set_1i(3);
                self.lighting_uniforms
                    .light_view_proj
                    .set_mat4(&light_view_projection);
                self.lighting_uniforms
                    .shadow_texel_world
                    .set_1f(light_texel_world);
                self.upload_lighting(&self.lighting_uniforms, &upload);
            }
            draw_quad(&self.quad);
            stage("lighting");

            // -- Temporal resolve (optional) --
            // An unchanged camera makes the per-pixel cycle mean an exact
            // temporal average; any camera motion keeps the reprojected EMA.
            // Tracked object, bone or instance motion breaks the same premise
            // (the cycle mean would mix colours from different poses), so a
            // frame whose previous pose actually differs also falls back to
            // the EMA. A previous pose that equals the current one is a static
            // image and keeps the cycle: the mere presence of a previous
            // transform is not motion.
            let cycle = taa_active
                && taa_cycle_allowed(
                    self.taa_has_history.get(),
                    frame_has_tracked_motion(objects, instanced),
                    &self.taa_prev_view.get(),
                    view,
                    &self.taa_prev_projection.get(),
                    projection,
                );
            if defer_post {
                // Hand the frame to the caller with the HDR target (and the
                // scene depth) bound: forward overlays blend into the image
                // the resolve below will accumulate, instead of being painted
                // over the resolved result.
                self.taa_pending_cycle.set(Some(cycle));
                gl::glBindFramebuffer(GL_FRAMEBUFFER, self.overlay_framebuffer);
                gl::glViewport(0, 0, self.width, self.height);
                gl::glEnable(gl::GL_DEPTH_TEST);
                gl::glDepthFunc(gl::GL_LEQUAL);
                gl::glDepthMask(1);
                gl::glDisable(gl::GL_BLEND);
                drop(draw_state);
                self.report_gl_error(WARNING_FRAME_ERROR, "deferred frame");
                return render_projection;
            }
            self.resolve_and_tonemap(taa_active, cycle, &view_projection, &mut stage);

            // -- Copy depth for forward overlays, then FXAA over the image --
            // A window without a depth buffer silently drops the blit, so
            // check the destination first and report GL failures instead of
            // leaving overlays to depth-test against stale depth. The query
            // reads the default framebuffer, not the last FBO rendered into.
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            let mut depth_bits = 0;
            gl::glGetIntegerv(GL_DEPTH_BITS, &mut depth_bits);
            if can_blit_depth(depth_bits) {
                gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, self.framebuffer);
                gl::glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
                // Only errors raised by the blit itself are attributed to it.
                let _ = take_gl_error();
                // The destination is the output-sized default framebuffer;
                // at the 1:1 arm this is the source rect unchanged.
                let (dst_width, dst_height) = depth_blit_destination(
                    (self.width, self.height),
                    (self.output_width, self.output_height),
                );
                #[cfg(test)]
                self.depth_blit_dst.set((0, 0, dst_width, dst_height));
                gl::glBlitFramebuffer(
                    0,
                    0,
                    self.width,
                    self.height,
                    0,
                    0,
                    dst_width,
                    dst_height,
                    gl::GL_DEPTH_BUFFER_BIT,
                    gl::GL_NEAREST,
                );
                self.report_gl_error(WARNING_DEPTH_BLIT, "forward-overlay depth blit");
            } else {
                self.warn_once(WARNING_DEPTH_BLIT, || {
                    "[GPU] default framebuffer has no depth buffer: forward overlays \
                     cannot depth-test against the deferred image"
                        .to_string()
                });
            }
            self.composite_ldr(taa_active);
            stage("fxaa");
            // Put the caller's state back before the error check so a failure
            // inside the restore is reported against this frame too (on a
            // panic the guard still runs while unwinding).
            drop(draw_state);
            self.report_gl_error(WARNING_FRAME_ERROR, "deferred frame");
        }
        if taa_active {
            self.taa_prev_view.set(*view);
            self.taa_prev_projection.set(*projection);
        }
        render_projection
    }

    /// Draws one object's indexed geometry.
    ///
    /// With `instancing` the instanced program is bound and the object draws
    /// once with the identity instance (attributes 9-12 read the one-element
    /// identity buffer); without it the original client-array draw runs
    /// unchanged.
    ///
    /// `layout` is the pass's vertex-layout cache: consecutive objects that
    /// share a vertex slice (and instance source) skip rewriting the same
    /// attribute pointers.
    unsafe fn draw_object_arrays(
        &self,
        vertices: &[Vertex],
        indices: &[u32],
        instancing: bool,
        layout: &VertexLayoutCache,
    ) {
        draw_object_arrays(
            &GlVertexArrayApi,
            self.identity_instance,
            vertices,
            indices,
            instancing,
            layout,
            |instancing, indices| {
                if instancing {
                    if let Some(draw) = draw_elements_instanced_fn() {
                        draw(
                            gl::GL_TRIANGLES,
                            indices.len() as i32,
                            gl::GL_UNSIGNED_INT,
                            indices.as_ptr() as *const _,
                            1,
                        );
                    }
                } else {
                    gl::glDrawElements(
                        gl::GL_TRIANGLES,
                        indices.len() as i32,
                        gl::GL_UNSIGNED_INT,
                        indices.as_ptr() as *const _,
                    );
                }
            },
        );
    }

    /// Draws one ready instanced batch, optionally reprojecting its instances
    /// through their previous transforms.
    ///
    /// `previous` is the usable slice (exactly one matrix per instance and
    /// non-empty) or `None` for the plain [`InstancedMeshBatch::draw`]. The
    /// helper also owns `has_previous_instance`: it sets the uniform from the
    /// same upload that fills the batch's previous-instance buffer, so the
    /// shader reads the columns exactly when they hold this frame's matrices.
    /// The buffer and its [`PREVIOUS_INSTANCE_ATTRIB_COLUMNS`] bindings belong
    /// to the batch - the columns are configured once at creation - so the
    /// draw neither attaches nor restores any VAO state.
    ///
    /// # Safety
    /// Requires a current GL context and the instanced geometry program bound.
    unsafe fn draw_instanced_batch(
        &self,
        batch: &InstancedMeshBatch,
        previous: Option<&[Mat4]>,
        has_previous_instance: &UniformLocation,
    ) {
        let uploaded = previous.is_some_and(|previous| batch.upload_previous_instances(previous));
        has_previous_instance.set_1i(i32::from(uploaded));
        batch.draw();
    }

    /// Draws every caster of one shadow pass: the objects, then each ready
    /// instanced batch.
    ///
    /// `posed` runs parallel to `objects` and holds the CPU-posed vertices of a
    /// skinned object ([`shadow_posed_vertices`]); the shadow vertex program
    /// has no bone inputs, so this copy is what makes a posed caster cast its
    /// pose. Other objects draw their own vertices. Shadows use the current
    /// transforms only: a batch's previous-instance slice never reaches them.
    ///
    /// The caller binds the matching program (`shadow_instanced` when
    /// `instancing`, the per-object one otherwise) and passes its resolved
    /// uniforms. Depth writes are order-independent, so batches come last.
    unsafe fn draw_shadow_casters<F: ObjectFrame + ?Sized, I: InstancedFrame + ?Sized>(
        &self,
        objects: &F,
        posed: &[Option<Vec<Vertex>>],
        instanced: &I,
        instancing: bool,
        uniforms: &ShadowUniforms,
        light_mvp: &Mat4,
    ) {
        uniforms.light_mvp.set_mat4(light_mvp);
        // Shared by every caster of this pass: a repeated vertex slice (the
        // same mesh submitted twice, or a posed copy reused) skips the
        // attribute pointers. Scoped to the loop; the batch draws below bind
        // their own VAOs and the cache is gone by then.
        let vertex_layout = VertexLayoutCache::default();
        for index in 0..objects.object_count() {
            let object = objects.object(index);
            let vertices = posed
                .get(index)
                .and_then(|posed| posed.as_deref())
                .unwrap_or(object.vertices);
            if vertices.is_empty() || object.indices.is_empty() {
                continue;
            }
            uniforms.model.set_mat4(&object.model);
            self.draw_object_arrays(vertices, object.indices, instancing, &vertex_layout);
        }
        if !instancing {
            return;
        }
        // The instance matrix replaces the object transform; leaving the last
        // object's `u_model` here would transform every instance twice.
        uniforms.model.set_mat4(&Mat4::IDENTITY);
        for index in 0..instanced.batch_count() {
            let batch = instanced.instanced(index);
            if batch.batch.is_ready() {
                batch.batch.draw();
            }
        }
    }

    /// Uploads the uniforms shared by the single-map and cascade lighting
    /// programs: G-buffer samplers, sun, fog, point/spot lights and their
    /// shadow maps. Both shaders use the same names for these, so one
    /// implementation keeps them in lockstep.
    unsafe fn upload_lighting(&self, uniforms: &LightingUniforms, upload: &LightingUpload<'_>) {
        bind_unit(0, self.albedo);
        bind_unit(1, self.normal);
        bind_unit(2, self.position);
        uniforms.albedo.set_1i(0);
        uniforms.normal.set_1i(1);
        uniforms.position.set_1i(2);
        uniforms.shadow_bias.set_1f(upload.shadow_bias);
        uniforms
            .inv_resolution
            .set_2f(1.0 / self.width as f32, 1.0 / self.height as f32);
        uniforms.shadow_inv_size.set_2f(
            1.0 / self.shadow_size as f32,
            1.0 / self.shadow_size as f32,
        );
        uniforms.light_dir.set_3f(
            upload.light_direction.x,
            upload.light_direction.y,
            upload.light_direction.z,
        );
        uniforms.light_color.set_3f(
            upload.light_color.x,
            upload.light_color.y,
            upload.light_color.z,
        );
        uniforms.eye.set_3f(upload.eye.x, upload.eye.y, upload.eye.z);
        uniforms.background.set_3f(
            upload.background.x,
            upload.background.y,
            upload.background.z,
        );
        uniforms.fog_color.set_3f(
            upload.fog_color.x,
            upload.fog_color.y,
            upload.fog_color.z,
        );
        uniforms.fog_density.set_1f(upload.fog_density);
        uniforms
            .num_point_lights
            .set_1i(upload.point_lights.len().min(MAX_POINT_LIGHTS) as i32);
        for (index, light) in upload
            .point_lights
            .iter()
            .take(MAX_POINT_LIGHTS)
            .enumerate()
        {
            let point = &uniforms.point_lights[index];
            point
                .position
                .set_3f(light.position.x, light.position.y, light.position.z);
            point
                .color
                .set_3f(light.color.x, light.color.y, light.color.z);
            point.intensity.set_1f(light.intensity);
            point.radius.set_1f(light.radius);
        }
        uniforms
            .num_spot_lights
            .set_1i(upload.spot_lights.len().min(MAX_SPOT_LIGHTS) as i32);
        for (index, light) in upload.spot_lights.iter().take(MAX_SPOT_LIGHTS).enumerate() {
            let spot = &uniforms.spot_lights[index];
            spot.position
                .set_3f(light.position.x, light.position.y, light.position.z);
            spot.direction
                .set_3f(light.direction.x, light.direction.y, light.direction.z);
            spot.color
                .set_3f(light.color.x, light.color.y, light.color.z);
            spot.intensity.set_1f(light.intensity);
            spot.radius.set_1f(light.radius);
            spot.inner.set_1f(cone_cosine(light.inner_cone_cosine));
            spot.outer.set_1f(cone_cosine(light.outer_cone_cosine));
        }
        uniforms
            .spot_shadow_index
            .set_1i(upload.spot_shadow_index.map_or(-1, |index| index as i32));
        if let (Some(index), Some(spot_view_projection)) =
            (upload.spot_shadow_index, upload.spot_view_projection)
        {
            bind_unit(4, self.spot_shadow_depth);
            uniforms.spot_shadow_map.set_1i(4);
            uniforms.spot_light_vp.set_mat4(&spot_view_projection);
            uniforms.spot_shadow_bias.set_1f(
                upload
                    .spot_shadow_bias
                    .get(index)
                    .copied()
                    .unwrap_or(upload.shadow_bias),
            );
            uniforms.spot_shadow_inv_size.set_2f(
                1.0 / self.spot_shadow_size as f32,
                1.0 / self.spot_shadow_size as f32,
            );
            // Same texel-per-unit-distance the software path derives for the
            // owner spot light, so both offset receivers by one texel.
            uniforms.spot_shadow_texel_per_unit.set_1f(
                crate::deferred::perspective_texel_world(
                    spot_cone_fov(upload.spot_lights[index].outer_cone_cosine),
                    self.spot_shadow_size as u32,
                    1.0,
                ),
            );
        }
        uniforms
            .point_shadow_index
            .set_1i(upload.point_shadow_index.map_or(-1, |index| index as i32));
        if let Some(index) = upload.point_shadow_index {
            let point = upload.point_lights[index];
            // A cube map must be bound to GL_TEXTURE_CUBE_MAP; binding it as a
            // 2D texture leaves the sampler reading unit 0's 2D target.
            bind_cube_unit(5, self.point_shadow_cube);
            uniforms.point_shadow_cube.set_1i(5);
            uniforms.point_shadow_pos.set_3f(
                point.position.x,
                point.position.y,
                point.position.z,
            );
            let faces = cube_face_view_projections(point.position, 0.1, point.radius.max(1.0));
            for (face, matrix) in faces.iter().enumerate() {
                uniforms.point_shadow_faces[face].set_mat4(matrix);
            }
            uniforms.point_shadow_bias.set_1f(
                upload
                    .point_shadow_bias
                    .get(index)
                    .copied()
                    .unwrap_or(upload.shadow_bias),
            );
            // A cube face spans 90 degrees: one texel is `2 * distance / size`.
            uniforms.point_shadow_texel_per_unit.set_1f(
                crate::deferred::perspective_texel_world(
                    std::f32::consts::FRAC_PI_2,
                    self.point_shadow_size as u32,
                    1.0,
                ),
            );
        }
    }

    /// Rasterises every object once per cascade layer into its depth-array
    /// slice. Each layer's framebuffer has that slice attached, so layers can
    /// never alias each other.
    unsafe fn render_cascade_shadows<F: ObjectFrame + ?Sized, I: InstancedFrame + ?Sized>(
        &self,
        objects: &F,
        posed: &[Option<Vec<Vertex>>],
        instanced: &I,
        instancing: bool,
        cascades: &[GpuCascade],
    ) {
        let targets = self.cascade_targets.borrow();
        gl::glEnable(gl::GL_DEPTH_TEST);
        gl::glDisable(gl::GL_BLEND);
        gl::glDisable(gl::GL_CULL_FACE);
        gl::glColorMask(0, 0, 0, 0);
        gl::glClearDepth(1.0);
        for (layer, framebuffer) in targets.framebuffers.iter().enumerate() {
            let Some(cascade) = cascades.get(layer) else {
                break;
            };
            gl::glBindFramebuffer(GL_FRAMEBUFFER, *framebuffer);
            gl::glViewport(0, 0, self.shadow_size, self.shadow_size);
            gl::glClear(gl::GL_DEPTH_BUFFER_BIT);
            if instancing {
                self.shadow_instanced.as_ref().expect("instancing is supported").bind();
                self.draw_shadow_casters(
                    objects,
                    posed,
                    instanced,
                    instancing,
                    self.shadow_instanced_uniforms.as_ref().expect("instancing is supported"),
                    &cascade.view_projection,
                );
            } else {
                self.shadow_program.bind();
                self.draw_shadow_casters(
                    objects,
                    posed,
                    instanced,
                    instancing,
                    &self.shadow_uniforms,
                    &cascade.view_projection,
                );
            }
            disable_vertex_layout();
        }
        gl::glColorMask(1, 1, 1, 1);
    }

    /// Prints a warning at most once per `flag`.
    fn warn_once(&self, flag: u32, message: impl FnOnce() -> String) {
        let warned = self.cascade_warnings.get();
        if warned & flag != 0 {
            return;
        }
        self.cascade_warnings.set(warned | flag);
        eprintln!("{}", message());
    }

    /// Drains the GL error queue and warns once per `flag`; used where a GL
    /// call can fail silently instead of returning an error.
    fn report_gl_error(&self, flag: u32, scope: &str) {
        let error = unsafe { take_gl_error() };
        if !error.is_clean() {
            self.warn_once(flag, || format!("[GPU] {scope} failed: {}", error.summary()));
        }
    }

    /// Compiles the cascade lighting variant on first use.
    ///
    /// A driver that rejects it disables the cascade path instead of failing
    /// [`GpuDeferred::new`], so single-map users are unaffected (CSM-12). The
    /// failure is latched: the program is not retried every frame.
    fn ensure_cascade_program(&self) -> bool {
        if self.cascade_lighting.borrow().is_some() {
            return true;
        }
        if self.cascade_compile_failed.get() {
            return false;
        }
        match GlProgram::from_source_with_attribs(
            QUAD_VERTEX,
            &cascade_lighting_fragment(),
            &[(0, "in_position")],
        ) {
            Ok(program) => {
                let uniforms = LightingUniforms::resolve(&program);
                let cascade = CascadeLightingUniforms::resolve(&program);
                *self.cascade_lighting.borrow_mut() = Some(CascadeLighting {
                    program,
                    uniforms,
                    cascade,
                });
                true
            }
            Err(error) => {
                self.cascade_compile_failed.set(true);
                eprintln!(
                    "[GPU] cascade lighting disabled, keeping the single shadow map: {error}"
                );
                false
            }
        }
    }

    /// Makes the cascade depth array hold `layers` slices, recreating it when
    /// the count changed.
    ///
    /// The new array and its per-layer framebuffers are built and checked
    /// completely before the old ones are swapped out and deleted, so a failed
    /// allocation leaves the previous cascade set usable (and the caller falls
    /// back to the single-map path). Returns false when the GL entry points or
    /// the framebuffer are unavailable.
    fn ensure_cascade_targets(&self, layers: u32) -> bool {
        let layers = layers.clamp(1, MAX_GPU_CASCADES as u32);
        let current = self.cascade_targets.borrow();
        let allocated = current.texture != 0 && current.layers == layers;
        drop(current);
        if allocated {
            return true;
        }
        let (Some(tex_image_3d), Some(framebuffer_texture_layer)) =
            (tex_image_3d(), framebuffer_texture_layer())
        else {
            return false;
        };
        let mut resources = GlResources::new();
        let mut targets = CascadeTargets {
            layers,
            ..CascadeTargets::default()
        };
        let mut complete = true;
        unsafe {
            let mut texture = 0u32;
            gl::glGenTextures(1, &mut texture);
            if resources.texture(texture).is_err() {
                return false;
            }
            gl::glBindTexture(GL_TEXTURE_2D_ARRAY, texture);
            for (parameter, value) in [
                (gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32),
                (gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32),
                (gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32),
                (gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32),
            ] {
                gl::glTexParameteri(GL_TEXTURE_2D_ARRAY, parameter, value);
            }
            tex_image_3d(
                GL_TEXTURE_2D_ARRAY,
                0,
                GL_DEPTH_COMPONENT24,
                self.shadow_size,
                self.shadow_size,
                layers as i32,
                0,
                GL_DEPTH_COMPONENT,
                gl::GL_UNSIGNED_INT,
                std::ptr::null(),
            );
            for layer in 0..layers {
                let mut framebuffer = 0u32;
                gl::glGenFramebuffers(1, &mut framebuffer);
                if resources.framebuffer(framebuffer).is_err() {
                    complete = false;
                    break;
                }
                gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
                framebuffer_texture_layer(
                    GL_FRAMEBUFFER,
                    GL_DEPTH_ATTACHMENT,
                    texture,
                    0,
                    layer as i32,
                );
                gl::glDrawBuffers(1, [GL_NONE].as_ptr());
                if gl::glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                    complete = false;
                    break;
                }
                targets.framebuffers.push(framebuffer);
            }
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            targets.texture = texture;
        }
        if !complete {
            return false;
        }
        resources.disarm();
        let previous = self.cascade_targets.replace(targets);
        unsafe { delete_cascade_targets(&previous) };
        true
    }

    /// Layers currently allocated in the cascade shadow array (`0` until the
    /// first multi-cascade frame).
    pub fn cascade_layer_count(&self) -> u32 {
        self.cascade_targets.borrow().layers
    }

    /// Reads the legacy single-map directional shadow depth as top-down rows
    /// (`1.0` = nothing rendered), the orientation the software
    /// [`ShadowMap`](crate::deferred::ShadowMap) indexes its depth buffer with.
    ///
    /// A frame with two or more cascades renders into the cascade array
    /// instead, so this returns the last single-map frame (all ones before
    /// one); the cascade layers are read with [`Self::read_cascade_depth`].
    pub fn read_shadow_depth(&self) -> Vec<f32> {
        let size = self.shadow_size.max(1) as usize;
        let mut raw = vec![0f32; size * size];
        unsafe {
            with_read_framebuffer(self.shadow_framebuffer, || {
                gl::glReadPixels(
                    0,
                    0,
                    self.shadow_size,
                    self.shadow_size,
                    GL_DEPTH_COMPONENT,
                    GL_FLOAT,
                    raw.as_mut_ptr() as *mut _,
                );
            });
        }
        // GL rows are bottom-up; the software maps index top-down.
        let mut out = vec![0f32; size * size];
        for y in 0..size {
            out[y * size..(y + 1) * size]
                .copy_from_slice(&raw[(size - 1 - y) * size..(size - y) * size]);
        }
        out
    }

    /// Reads one depth texel from a cascade layer (`1.0` = nothing rendered).
    pub fn read_cascade_depth(&self, layer: usize, x: i32, y: i32) -> f32 {
        let targets = self.cascade_targets.borrow();
        let Some(framebuffer) = targets.framebuffers.get(layer).copied() else {
            return 1.0;
        };
        let mut depth = 0f32;
        unsafe {
            with_read_framebuffer(framebuffer, || {
                gl::glReadPixels(
                    x,
                    y,
                    1,
                    1,
                    GL_DEPTH_COMPONENT,
                    GL_FLOAT,
                    &mut depth as *mut f32 as *mut _,
                );
            });
        }
        depth
    }

    /// Runs the HDR half of the post stack: the TAA resolve when enabled, then
    /// bloom and tone mapping, leaving the LDR image in [`Self::ldr`].
    ///
    /// `stage` receives the pass names the traced frame always printed, so
    /// splitting the chain between [`Self::render_frame`] and
    /// [`Self::finish_overlay_frame`] does not change the trace.
    ///
    /// # Safety
    /// Requires the GL context the frame holds.
    unsafe fn resolve_and_tonemap(
        &self,
        taa_active: bool,
        cycle: bool,
        view_projection: &Mat4,
        stage: &mut dyn FnMut(&str),
    ) {
        let color_source = if taa_active {
            let resolved = self.resolve_taa(view_projection, cycle);
            stage("taa");
            resolved
        } else {
            self.lighting
        };

        // -- Bloom: bright pass + downsample --
        gl::glBindFramebuffer(GL_FRAMEBUFFER, self.bloom_half_framebuffer);
        gl::glViewport(0, 0, self.width / 2, self.height / 2);
        gl::glClearColor(0.0, 0.0, 0.0, 1.0);
        gl::glClear(gl::GL_COLOR_BUFFER_BIT);
        self.bright_program.bind();
        bind_unit(0, color_source);
        self.bright_source.set_1i(0);
        draw_quad(&self.quad);

        gl::glBindFramebuffer(GL_FRAMEBUFFER, self.bloom_quarter_framebuffer);
        gl::glViewport(0, 0, self.width / 4, self.height / 4);
        gl::glClear(gl::GL_COLOR_BUFFER_BIT);
        self.downsample.draw(
            &self.quad,
            self.bloom_half,
            (2.0 / self.width as f32, 2.0 / self.height as f32),
        );
        stage("bloom");

        // -- Tone map into the LDR target --
        gl::glBindFramebuffer(GL_FRAMEBUFFER, self.ldr_framebuffer);
        gl::glViewport(0, 0, self.width, self.height);
        gl::glClear(gl::GL_COLOR_BUFFER_BIT);
        self.post.bind();
        bind_unit(0, color_source);
        bind_unit(1, self.bloom_half);
        bind_unit(2, self.bloom_quarter);
        self.post_hdr.set_1i(0);
        self.post_bloom_half.set_1i(1);
        self.post_bloom_quarter.set_1i(2);
        draw_quad(&self.quad);
        stage("post");
    }

    /// Composites the LDR image into the default framebuffer: FXAA when TAA is
    /// off, a pass-through when TAA already accumulated the image.
    ///
    /// The composite always covers the output size ([`Self::output_size`]),
    /// which defaults to the render target size. When the two differ the pass
    /// instead resolves the larger target down through the bilinear box
    /// documented on [`Self::with_output_size`] (no FXAA: a supersampled image
    /// is already anti-aliased). At equal sizes this is exactly the 1:1 pass
    /// it always was, with no extra draw.
    ///
    /// # Safety
    /// Requires the GL context the frame holds.
    unsafe fn composite_ldr(&self, taa_active: bool) {
        gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
        gl::glViewport(0, 0, self.output_width, self.output_height);
        gl::glEnable(gl::GL_BLEND);
        gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
        let supersampled =
            needs_output_resolve((self.width, self.height), (self.output_width, self.output_height));
        bind_unit(0, self.ldr);
        // One bilinear fetch per output pixel at its footprint centre is the
        // box average at an integer reduction (2x is exact); at the 1:1 arm
        // every fetch lands on a texel centre where the filter is irrelevant.
        set_bound_texture_filter(if supersampled {
            gl::GL_LINEAR
        } else {
            gl::GL_NEAREST
        });
        if supersampled {
            self.copy_program.bind();
            self.copy_source.set_1i(0);
        } else if use_fxaa(taa_active) {
            self.fxaa_program.bind();
            self.fxaa_source.set_1i(0);
            self.fxaa_inv_resolution
                .set_2f(1.0 / self.width as f32, 1.0 / self.height as f32);
        } else {
            // TAA already accumulated the image; re-blurring it with FXAA
            // would only undo the temporal resolve. Composite the LDR target
            // with the same blend state instead.
            self.copy_program.bind();
            self.copy_source.set_1i(0);
        }
        draw_quad(&self.quad);
        gl::glDisable(gl::GL_BLEND);
        gl::glEnable(gl::GL_DEPTH_TEST);
        gl::glDepthFunc(gl::GL_LEQUAL);
    }

    /// Resolves the lighting target against the TAA history and returns the
    /// texture holding the resolved frame. The history target ping-pongs, so
    /// the returned texture becomes the history of the next frame.
    ///
    /// `cycle` is true when the camera is unchanged since the previous frame:
    /// the resolve then averages the per-pixel phases instead of the
    /// reprojected EMA (see [`TAA_FRAGMENT`]). It is forced off when there is
    /// no history, so a reset frame always resolves to the current image.
    fn resolve_taa(&self, view_projection: &Mat4, cycle: bool) -> u32 {
        let targets = self.taa_targets.get();
        let history = self.taa_history.get();
        let target = 1 - history;
        let has_history = self.taa_has_history.get();
        let frame = self.taa_frame.get();
        unsafe {
            gl::glBindFramebuffer(GL_FRAMEBUFFER, targets.framebuffers[target]);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glClearColor(0.0, 0.0, 0.0, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);
            self.taa_program.bind();
            let uniforms = &self.taa_uniforms;
            bind_unit(0, self.lighting);
            // The history is a two-layer array: resolved colour and the
            // cycle mean the exact-cycle path reads.
            bind_array_unit(1, targets.colors[history]);
            bind_unit(2, self.position);
            bind_unit(3, targets.positions[history]);
            bind_unit(4, self.velocity);
            uniforms.current.set_1i(0);
            uniforms.history.set_1i(1);
            uniforms.position.set_1i(2);
            uniforms.prev_position.set_1i(3);
            uniforms.velocity.set_1i(4);
            let previous = self.taa_prev_view_projection.get();
            uniforms.prev_view_proj.set_mat4(&previous);
            uniforms.inv_resolution.set_2f(
                1.0 / self.width as f32,
                1.0 / self.height as f32,
            );
            // A negative weight selects the exact-cycle path and carries the
            // cycle length (the shader's contract, see TAA_FRAGMENT).
            uniforms.history_weight.set_1f(if !has_history {
                0.0
            } else if cycle {
                -(TAA_JITTER_FRAMES as f32)
            } else {
                taa_history_weight_at(frame, self.taa_frame_time.get())
            });
            draw_quad(&self.quad);
            // The post chain's samplers are `sampler2D`; layer 0 of the
            // history array cannot be bound to one. Copy the resolved layer
            // into its plain 2D display target so bloom and tone mapping read
            // the temporal image (the TAA fragment is mirrored by a shipped
            // golden, so the layer cannot simply be exposed as another output).
            gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, targets.framebuffers[target]);
            gl::glBindFramebuffer(GL_DRAW_FRAMEBUFFER, targets.display_framebuffer);
            gl::glBlitFramebuffer(
                0,
                0,
                self.width,
                self.height,
                0,
                0,
                self.width,
                self.height,
                gl::GL_COLOR_BUFFER_BIT,
                gl::GL_NEAREST,
            );
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
        }
        self.taa_history.set(target);
        self.taa_has_history.set(true);
        self.taa_prev_view_projection.set(*view_projection);
        self.taa_frame.set(frame.wrapping_add(1));
        targets.display
    }

    /// Reads the world-position G-buffer attachment (RGBA32F) as top-down
    /// RGBA rows: the exact buffer the TAA resolve reprojects and rejects on.
    pub fn read_position(&self) -> Vec<Vec4> {
        read_attachment_rows(self.framebuffer, 2, self.width, self.height)
    }

    /// Reads the motion-vector G-buffer attachment (RGBA32F) as top-down RGBA
    /// rows: `xy` previous-minus-current UV in pixels, `z` the previous-frame
    /// clip `w`, `w` validity (0 for background or a surface behind the
    /// previous camera).
    pub fn read_velocity(&self) -> Vec<Vec4> {
        read_attachment_rows(self.framebuffer, 3, self.width, self.height)
    }

    /// Reads the last TAA-resolved HDR target as top-down RGBA rows, or `None`
    /// when TAA has never been enabled (the history is allocated lazily).
    pub fn read_taa_resolved(&self) -> Option<Vec<Vec4>> {
        self.read_taa_attachment(0)
    }

    /// Reads the exact-cycle state (running mean in RGB, sample count in
    /// alpha) that the resolve wrote on the last frame, or `None` before the
    /// first enable.
    pub fn read_taa_accumulation(&self) -> Option<Vec<Vec4>> {
        self.read_taa_attachment(2)
    }

    /// Reads one colour attachment of the current TAA history target.
    fn read_taa_attachment(&self, attachment: u32) -> Option<Vec<Vec4>> {
        let targets = self.taa_targets.get();
        if targets.framebuffers[0] == 0 {
            return None;
        }
        let width = self.width as usize;
        let height = self.height as usize;
        let mut raw = vec![0f32; width * height * 4];
        unsafe {
            with_read_framebuffer(targets.framebuffers[self.taa_history.get()], || {
                gl::glReadBuffer(GL_COLOR_ATTACHMENT0 + attachment);
                gl::glReadPixels(
                    0,
                    0,
                    self.width,
                    self.height,
                    gl::GL_RGBA,
                    GL_FLOAT,
                    raw.as_mut_ptr() as *mut _,
                );
            });
        }
        let mut out = vec![Vec4::ZERO; width * height];
        for y in 0..height {
            let source = (height - 1 - y) * width;
            for x in 0..width {
                let at = (source + x) * 4;
                out[y * width + x] = Vec4::new(raw[at], raw[at + 1], raw[at + 2], raw[at + 3]);
            }
        }
        Some(out)
    }

    /// Reads the HDR lighting target as top-down RGBA rows.
    pub fn read_lighting(&self) -> Vec<Vec4> {
        let width = self.width as usize;
        let height = self.height as usize;
        let mut raw = vec![0f32; width * height * 4];
        unsafe {
            with_read_framebuffer(self.lighting_framebuffer, || {
                gl::glReadPixels(
                    0,
                    0,
                    self.width,
                    self.height,
                    gl::GL_RGBA,
                    GL_FLOAT,
                    raw.as_mut_ptr() as *mut _,
                );
            });
        }
        let mut out = vec![Vec4::ZERO; width * height];
        for y in 0..height {
            let source = (height - 1 - y) * width;
            for x in 0..width {
                let at = (source + x) * 4;
                out[y * width + x] = Vec4::new(raw[at], raw[at + 1], raw[at + 2], raw[at + 3]);
            }
        }
        out
    }

    /// Reads one pixel from each G-buffer attachment (albedo, normal, position).
    pub fn read_gbuffer_pixel(&self, x: i32, y: i32) -> [Vec4; 3] {
        let mut out = [Vec4::ZERO; 3];
        unsafe {
            with_read_framebuffer(self.framebuffer, || {
                for (index, slot) in out.iter_mut().enumerate() {
                    gl::glReadBuffer(GL_COLOR_ATTACHMENT0 + index as u32);
                    let mut pixel = [0f32; 4];
                    gl::glReadPixels(
                        x,
                        y,
                        1,
                        1,
                        gl::GL_RGBA,
                        GL_FLOAT,
                        pixel.as_mut_ptr() as *mut _,
                    );
                    *slot = Vec4::new(pixel[0], pixel[1], pixel[2], pixel[3]);
                }
            });
        }
        out
    }

    /// Reads the stored depth of one cube face pixel (`1.0` if it cannot be
    /// read).
    ///
    /// The face is attached to a scratch depth-only framebuffer instead of the
    /// pipeline's point-shadow framebuffer and read back as
    /// `GL_DEPTH_COMPONENT`, so the renderer's attached face is never
    /// disturbed. The shared 2D colour attachment only holds the most recently
    /// rasterised face, so it cannot answer per-face queries; the depth
    /// attachment is exactly the value the cube sampler reads anyway.
    ///
    /// Out-of-range faces and texel coordinates return `1.0` instead of
    /// querying an attachment the cube does not have.
    pub fn read_point_shadow_face(&self, face: u32, x: i32, y: i32) -> f32 {
        let Some(attachment) = cube_face_attachment(face) else {
            return 1.0;
        };
        if !pixel_in_bounds(x, y, self.point_shadow_size) {
            return 1.0;
        }
        let mut depth = 0f32;
        let read = unsafe {
            with_depth_readback(self.point_shadow_cube, attachment, || {
                gl::glReadPixels(
                    x,
                    y,
                    1,
                    1,
                    gl::GL_DEPTH_COMPONENT,
                    GL_FLOAT,
                    &mut depth as *mut f32 as *mut _,
                );
            })
        };
        if read.is_none() {
            return 1.0;
        }
        depth
    }

    /// Blocks until the GPU is idle (used for benchmark timing).
    pub fn finish(&self) {
        unsafe { gl::glFinish() }
    }

    /// Reads one RGBA pixel from the final framebuffer.
    pub fn read_pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let mut pixel = [0u8; 4];
        unsafe {
            gl::glReadPixels(
                x,
                y,
                1,
                1,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                pixel.as_mut_ptr() as *mut _,
            );
        }
        pixel
    }
}

/// Reads one colour attachment of `framebuffer` as top-down RGBA rows.
///
/// GL reads rows bottom-up; the rest of the readback API returns top-down rows
/// matching the parity harness's image indexing, so this flips them once.
fn read_attachment_rows(framebuffer: u32, attachment: u32, width: i32, height: i32) -> Vec<Vec4> {
    let width = width.max(1) as usize;
    let height = height.max(1) as usize;
    let mut raw = vec![0f32; width * height * 4];
    unsafe {
        with_read_framebuffer(framebuffer, || {
            gl::glReadBuffer(GL_COLOR_ATTACHMENT0 + attachment);
            gl::glReadPixels(
                0,
                0,
                width as i32,
                height as i32,
                gl::GL_RGBA,
                GL_FLOAT,
                raw.as_mut_ptr() as *mut _,
            );
        });
    }
    let mut out = vec![Vec4::ZERO; width * height];
    for y in 0..height {
        let source = (height - 1 - y) * width;
        for x in 0..width {
            let at = (source + x) * 4;
            out[y * width + x] = Vec4::new(raw[at], raw[at + 1], raw[at + 2], raw[at + 3]);
        }
    }
    out
}

/// Upper bound on the GL errors one drain reads.
///
/// A driver that keeps returning an error would otherwise spin forever; the
/// mesh upload drains in `gpu_mesh.rs` use the same cap.
const MAX_GL_ERRORS_PER_DRAIN: usize = 32;

/// Errors read from the GL queue by one bounded drain.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct GlErrorDrain {
    /// First error code read, or `GL_NO_ERROR` when the queue was clean.
    first: u32,
    /// How many further errors were read after the first.
    additional: usize,
    /// Whether the cap was reached, leaving errors queued for the next check.
    truncated: bool,
}

impl GlErrorDrain {
    /// Whether the queue was empty.
    fn is_clean(self) -> bool {
        self.first == 0
    }

    /// One-line diagnostic: the first error's name and code, then how much of
    /// the queue was folded into it.
    fn summary(self) -> String {
        let mut text = format!("{} ({:#x})", gl_error_name(self.first), self.first);
        if self.additional > 0 {
            text.push_str(&format!(" +{} more", self.additional));
        }
        if self.truncated {
            text.push_str(" (truncated)");
        }
        text
    }
}

/// Reads the GL error queue up to [`MAX_GL_ERRORS_PER_DRAIN`] entries, keeping
/// the first error.
///
/// GL errors are sticky until read, so every check must clear the whole queue
/// or a later check would report an older failure. The drain is bounded so a
/// stuck driver cannot hang the process; when the cap is hit the remaining
/// errors stay queued and the report is marked truncated.
fn drain_gl_errors(mut get_error: impl FnMut() -> u32) -> GlErrorDrain {
    let mut drain = GlErrorDrain::default();
    for _ in 0..MAX_GL_ERRORS_PER_DRAIN {
        let error = get_error();
        if error == 0 {
            return drain;
        }
        if drain.is_clean() {
            drain.first = error;
        } else {
            drain.additional += 1;
        }
    }
    drain.truncated = true;
    drain
}

/// Drains the GL error queue (bounded), returning the first error and how
/// many more were folded into it.
unsafe fn take_gl_error() -> GlErrorDrain {
    drain_gl_errors(|| gl::glGetError())
}

/// Name of a GL error code, for actionable diagnostics.
fn gl_error_name(error: u32) -> &'static str {
    match error {
        0 => "GL_NO_ERROR",
        0x0500 => "GL_INVALID_ENUM",
        0x0501 => "GL_INVALID_VALUE",
        0x0502 => "GL_INVALID_OPERATION",
        0x0503 => "GL_STACK_OVERFLOW",
        0x0504 => "GL_STACK_UNDERFLOW",
        0x0505 => "GL_OUT_OF_MEMORY",
        0x0506 => "GL_INVALID_FRAMEBUFFER_OPERATION",
        _ => "unknown GL error",
    }
}

// =============================================================================
// Uniform block uploads (std140)
//
// The HLSL-derived ground-shadow pair addresses its uniforms through two
// `cbuffer`-derived uniform blocks, so `glUniform*` has nowhere to write once a
// buffer is bound: the values must be packed into a uniform buffer object
// (UBO) at the std140 offsets the linked program reports. `ow_platform::gl`
// exposes no UBO entry points (nothing in the engine used one before this
// path), so they are resolved here through its public `get_proc_address`,
// exactly as the shim resolves its own.
// =============================================================================

/// `GL_UNIFORM_BUFFER` (core since GL 3.1).
const GL_UNIFORM_BUFFER: u32 = 0x8A11;
/// `GL_UNIFORM_BUFFER_BINDING`, for restoring the caller's binding.
const GL_UNIFORM_BUFFER_BINDING: u32 = 0x8A28;
/// `GL_UNIFORM_BLOCK_BINDING`.
const GL_UNIFORM_BLOCK_BINDING: u32 = 0x8A3F;
/// `GL_UNIFORM_BLOCK_DATA_SIZE`.
const GL_UNIFORM_BLOCK_DATA_SIZE: u32 = 0x8A40;
/// What `glGetUniformBlockIndex` returns for a block the program lacks.
const GL_INVALID_INDEX: u32 = u32::MAX;

type GlGetUniformBlockIndex =
    unsafe extern "system" fn(u32, *const std::os::raw::c_char) -> u32;
type GlUniformBlockBinding = unsafe extern "system" fn(u32, u32, u32);
type GlBindBufferBase = unsafe extern "system" fn(u32, u32, u32);
type GlGetActiveUniformBlockiv = unsafe extern "system" fn(u32, u32, u32, *mut i32);

/// Loads one GL entry point through the cached [`gl_proc`] helper.
macro_rules! gl_entry_point {
    ($name:ident, $gl:literal, $type:ty) => {
        fn $name() -> Option<$type> {
            use std::sync::atomic::AtomicPtr;
            static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
            gl_proc($gl, &PROC)
        }
    };
}

gl_entry_point!(
    get_uniform_block_index,
    "glGetUniformBlockIndex",
    GlGetUniformBlockIndex
);
gl_entry_point!(
    uniform_block_binding,
    "glUniformBlockBinding",
    GlUniformBlockBinding
);
gl_entry_point!(bind_buffer_base, "glBindBufferBase", GlBindBufferBase);
gl_entry_point!(
    get_active_uniform_blockiv,
    "glGetActiveUniformBlockiv",
    GlGetActiveUniformBlockiv
);

/// Whether the driver exposes everything the uniform-buffer upload needs.
fn uniform_buffer_supported() -> bool {
    get_uniform_block_index().is_some()
        && uniform_block_binding().is_some()
        && bind_buffer_base().is_some()
        && get_active_uniform_blockiv().is_some()
}

unsafe fn gl_get_uniform_block_index(program: u32, name: &str) -> u32 {
    let (Some(function), Ok(name)) =
        (get_uniform_block_index(), std::ffi::CString::new(name))
    else {
        return GL_INVALID_INDEX;
    };
    function(program, name.as_ptr())
}

unsafe fn gl_uniform_block_binding(program: u32, block_index: u32, binding: u32) {
    if let Some(function) = uniform_block_binding() {
        function(program, block_index, binding);
    }
}

unsafe fn gl_bind_buffer_base(target: u32, index: u32, buffer: u32) {
    if let Some(function) = bind_buffer_base() {
        function(target, index, buffer);
    }
}

unsafe fn gl_get_active_uniform_blockiv(
    program: u32,
    block_index: u32,
    property: u32,
    value: &mut i32,
) {
    if let Some(function) = get_active_uniform_blockiv() {
        function(program, block_index, property, value);
    }
}

/// One std140 uniform block backed by a GL uniform buffer object.
///
/// Created from the block metadata in [`crate::shader`], it allocates the
/// buffer, binds it at the block's `layout(binding = N)` point and points the
/// program's block there. Values are written with [`UniformBlock::upload`];
/// once the buffer is bound, `glUniform*` on the block's members no longer
/// reaches the shader.
///
/// # Context contract
/// The buffer belongs to the context that created it. [`Drop`] deletes it only
/// while a context is current on the dropping thread
/// ([`gl::context_is_current`]); without one it skips the delete instead of
/// issuing an undefined GL call, and the buffer dies with its context. The
/// check is necessary, not sufficient: the current context must own the buffer
/// (or share its name). Keep the window/context alive until the block is
/// dropped to reclaim its GPU memory.
pub struct UniformBlock {
    binding: u32,
    buffer: u32,
    /// Bytes the driver reports for the block; may exceed the packed size for
    /// its own tail padding.
    allocation: usize,
    /// Bytes the table packs; the prefix of the buffer that is uploaded.
    packed: usize,
}

impl UniformBlock {
    /// Allocates and binds the buffer for `block` in `program`.
    ///
    /// The driver's reported block size and binding are checked against the
    /// table first: a mismatch means the golden and the packing disagree, and
    /// uploading anyway would write the wrong bytes at the wrong point.
    ///
    /// # Safety
    /// Requires a current OpenGL context with `program` linked.
    pub unsafe fn new(
        program: &GlProgram,
        block: &crate::shader::UniformBlockLayout,
    ) -> Result<Self, String> {
        if !uniform_buffer_supported() {
            return Err("the driver does not expose uniform buffer objects".to_string());
        }
        let block_index = gl_get_uniform_block_index(program.id(), block.block_name);
        if block_index == GL_INVALID_INDEX {
            return Err(format!(
                "program declares no uniform block `{}`",
                block.block_name
            ));
        }
        let mut size = 0i32;
        gl_get_active_uniform_blockiv(
            program.id(),
            block_index,
            GL_UNIFORM_BLOCK_DATA_SIZE,
            &mut size,
        );
        // The driver's size must hold the packed members; a larger value is
        // its own tail padding (std140 fixes the member offsets, not the
        // block's storage granularity), a smaller one means the table is wrong.
        if (size as usize) < block.size {
            return Err(format!(
                "`{}` is {size} bytes on the driver, the table packs {}",
                block.block_name, block.size
            ));
        }
        let mut binding = 0i32;
        gl_get_active_uniform_blockiv(
            program.id(),
            block_index,
            GL_UNIFORM_BLOCK_BINDING,
            &mut binding,
        );
        if binding as u32 != block.binding {
            return Err(format!(
                "`{}` is linked at binding {binding}, the golden says {}",
                block.block_name, block.binding
            ));
        }
        gl_uniform_block_binding(program.id(), block_index, block.binding);
        let mut buffer = 0u32;
        gl::glGenBuffers(1, &mut buffer);
        if buffer == 0 {
            return Err("glGenBuffers returned no uniform buffer".to_string());
        }
        gl::glBindBuffer(GL_UNIFORM_BUFFER, buffer);
        gl::glBufferData(
            GL_UNIFORM_BUFFER,
            size as isize,
            std::ptr::null(),
            gl::GL_DYNAMIC_DRAW,
        );
        gl::glBindBuffer(GL_UNIFORM_BUFFER, 0);
        gl_bind_buffer_base(GL_UNIFORM_BUFFER, block.binding, buffer);
        Ok(Self {
            binding: block.binding,
            buffer,
            allocation: size as usize,
            packed: block.size,
        })
    }

    /// Binding point this block is bound to.
    pub fn binding(&self) -> u32 {
        self.binding
    }

    /// Writes `bytes` (exactly the block's std140 size) into the buffer.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    pub unsafe fn upload(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() != self.packed || bytes.len() > self.allocation {
            return Err(format!(
                "block takes {} packed bytes ({} allocated), got {}",
                self.packed,
                self.allocation,
                bytes.len()
            ));
        }
        let mut previous = 0i32;
        gl::glGetIntegerv(GL_UNIFORM_BUFFER_BINDING, &mut previous);
        gl::glBindBuffer(GL_UNIFORM_BUFFER, self.buffer);
        gl::glBufferSubData(
            GL_UNIFORM_BUFFER,
            0,
            bytes.len() as isize,
            bytes.as_ptr() as *const _,
        );
        gl::glBindBuffer(GL_UNIFORM_BUFFER, previous as u32);
        Ok(())
    }

    /// Deletes the owned buffer through `deleter` only when a context is
    /// current, clearing the handle so a second release deletes nothing.
    ///
    /// Returns whether the delete was issued. Without a current context the
    /// handle is kept: the buffer still belongs to the context that created
    /// it, and a later release on that context may still reclaim it.
    fn release_if_current(
        &mut self,
        context_is_current: bool,
        deleter: &mut impl GlObjectDeleter,
    ) -> bool {
        if self.buffer == 0 || !context_is_current {
            return false;
        }
        deleter.delete_buffer(self.buffer);
        self.buffer = 0;
        true
    }
}

impl Drop for UniformBlock {
    fn drop(&mut self) {
        // Context contract (see the type docs): never call GL without a
        // current context; the buffer dies with the context that owns it.
        self.release_if_current(gl::context_is_current(), &mut CurrentGlContext);
    }
}

/// Both uniform blocks of the HLSL-derived ground-shadow program.
///
/// Constructing this binds the two UBOs, so from then on the program reads its
/// uniforms from the buffers: upload through [`GroundShadowBlocks::upload`] or
/// the pass draws with the block defaults (zero).
pub struct GroundShadowBlocks {
    pub frame: UniformBlock,
    pub params: UniformBlock,
}

impl GroundShadowBlocks {
    /// Binds both blocks of the linked ground-shadow program.
    ///
    /// # Safety
    /// Requires a current OpenGL context with `program` linked.
    pub unsafe fn new(program: &GlProgram) -> Result<Self, String> {
        let frame = UniformBlock::new(program, &crate::shader::GROUND_SHADOW_FRAME_BLOCK)?;
        match UniformBlock::new(program, &crate::shader::GROUND_SHADOW_PARAMS_BLOCK) {
            Ok(params) => Ok(Self { frame, params }),
            // `frame` drops here, deleting its buffer.
            Err(error) => Err(error),
        }
    }

    /// Uploads one frame's matrices and shadow parameters.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    pub unsafe fn upload(
        &self,
        model: &Mat4,
        view: &Mat4,
        proj: &Mat4,
        intensity: f32,
        kind: i32,
    ) -> Result<(), String> {
        self.frame
            .upload(&ground_shadow_frame_bytes(model, view, proj))?;
        self.params
            .upload(&ground_shadow_params_bytes(intensity, kind))
    }
}

/// std140 byte offsets of `u_model`, `u_view` and `u_proj`.
pub const GROUND_SHADOW_FRAME_MATRIX_OFFSETS: [usize; 3] = [0, 64, 128];
/// std140 byte offset of `u_shadow_intensity`.
pub const GROUND_SHADOW_INTENSITY_OFFSET: usize = 0;
/// std140 byte offset of `u_shadow_type`.
pub const GROUND_SHADOW_TYPE_OFFSET: usize = 4;

/// Writes one `f32` at `offset` in native byte order (what GL reads).
fn write_f32(bytes: &mut [u8], offset: usize, value: f32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
}

/// Packs the `GroundShadowFrame` std140 block.
///
/// The matrices are stored column-major, the same 16 floats
/// `glUniformMatrix4fv(..., GL_FALSE, ...)` reads on the Rust arm; the golden's
/// `layout(row_major)` qualifier is what makes those bytes mean the original
/// `u_proj * u_view * u_model * v`.
pub fn ground_shadow_frame_bytes(
    model: &Mat4,
    view: &Mat4,
    proj: &Mat4,
) -> [u8; crate::shader::GROUND_SHADOW_FRAME_SIZE] {
    let mut bytes = [0u8; crate::shader::GROUND_SHADOW_FRAME_SIZE];
    for (offset, matrix) in GROUND_SHADOW_FRAME_MATRIX_OFFSETS
        .into_iter()
        .zip([model, view, proj])
    {
        for (index, value) in matrix.m.iter().enumerate() {
            write_f32(&mut bytes, offset + index * 4, *value);
        }
    }
    bytes
}

/// Packs the `GroundShadowParams` std140 block (`float` then `int`).
pub fn ground_shadow_params_bytes(
    intensity: f32,
    kind: i32,
) -> [u8; crate::shader::GROUND_SHADOW_PARAMS_SIZE] {
    let mut bytes = [0u8; crate::shader::GROUND_SHADOW_PARAMS_SIZE];
    write_f32(&mut bytes, GROUND_SHADOW_INTENSITY_OFFSET, intensity);
    bytes[GROUND_SHADOW_TYPE_OFFSET..GROUND_SHADOW_TYPE_OFFSET + 4]
        .copy_from_slice(&kind.to_ne_bytes());
    bytes
}

/// The uniform block of the HLSL-derived bloom-downsample program.
///
/// Constructing it binds the UBO at the golden's binding point, so from then on
/// the program reads `u_texel` from the buffer: upload through
/// [`DownsampleBlock::upload`] or the pass draws with the block's defaults
/// (zero), which collapses all four taps onto one texel.
pub struct DownsampleBlock {
    params: UniformBlock,
}

impl DownsampleBlock {
    /// Binds the block of the linked downsample program.
    ///
    /// # Safety
    /// Requires a current OpenGL context with `program` linked.
    pub unsafe fn new(program: &GlProgram) -> Result<Self, String> {
        Ok(Self {
            params: UniformBlock::new(program, &crate::shader::DOWNSAMPLE_PARAMS_BLOCK)?,
        })
    }

    /// Uploads the source texel size.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    pub unsafe fn upload(&self, texel_x: f32, texel_y: f32) -> Result<(), String> {
        self.params.upload(&downsample_params_bytes(texel_x, texel_y))
    }
}

/// Packs the `DownsampleParams` std140 block.
///
/// `u_texel` is a `vec2` at offset 0; the pad member is left zero, which is
/// what the golden's unused `_downsample_pad0` expects.
pub fn downsample_params_bytes(
    texel_x: f32,
    texel_y: f32,
) -> [u8; crate::shader::DOWNSAMPLE_PARAMS_SIZE] {
    let mut bytes = [0u8; crate::shader::DOWNSAMPLE_PARAMS_SIZE];
    write_f32(&mut bytes, crate::shader::DOWNSAMPLE_TEXEL_OFFSET, texel_x);
    write_f32(&mut bytes, crate::shader::DOWNSAMPLE_TEXEL_OFFSET + 4, texel_y);
    bytes
}

/// The bloom-downsample program with everything needed to feed it.
///
/// One instance per arm. The sampler is a loose uniform in both arms but under
/// a different name, and `u_texel` is a plain uniform on the Rust arm and a
/// std140 block member on the derived one, so both are resolved once here
/// instead of per draw.
struct DownsamplePass {
    program: GlProgram,
    source: UniformLocation,
    /// `u_texel`'s location on the Rust arm; `-1` on the derived arm, where the
    /// member is written through [`DownsamplePass::block`] instead.
    texel: UniformLocation,
    block: Option<DownsampleBlock>,
}

impl DownsamplePass {
    /// Compiles one arm and resolves its upload state.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    unsafe fn new(kind: crate::shader::ShaderSourceKind) -> Result<Self, String> {
        let (vertex, fragment) = downsample_sources(kind);
        let program = GlProgram::from_source_with_attribs(vertex, fragment, &[(0, "in_position")])
            .map_err(|e| format!("downsample: {e}"))?;
        let source = UniformLocation::resolve(&program, downsample_sampler_name(kind));
        let texel = UniformLocation::resolve(&program, "u_texel");
        let block = match kind {
            crate::shader::ShaderSourceKind::HlslDerived => Some(DownsampleBlock::new(&program)?),
            crate::shader::ShaderSourceKind::RustConstant => None,
        };
        Ok(Self {
            program,
            source,
            texel,
            block,
        })
    }

    /// Binds `source` to unit 0, uploads the texel size and draws the quad.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    unsafe fn draw(&self, quad: &[f32; 8], source: u32, texel: (f32, f32)) {
        self.program.bind();
        bind_unit(0, source);
        self.source.set_1i(0);
        match &self.block {
            Some(block) => {
                if let Err(e) = block.upload(texel.0, texel.1) {
                    eprintln!("[GPU] downsample block upload failed: {e}");
                }
            }
            None => self.texel.set_2f(texel.0, texel.1),
        }
        draw_quad(quad);
    }
}

/// Whether the default framebuffer can receive the forward-overlay depth
/// blit. A window created without a depth buffer silently discards it.
fn can_blit_depth(depth_bits: i32) -> bool {
    depth_bits > 0
}

/// Whether per-stage GPU timing is requested (cached once per process).
fn trace_enabled() -> bool {
    use std::sync::OnceLock;
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("FERGE_GPU_TRACE").is_some())
}

/// Inverse-transpose of the upper-left 3x3, for transforming normals.
fn normal_matrix(model: &Mat4) -> Mat4 {
    let m = &model.m;
    let a = [m[0], m[1], m[2]];
    let b = [m[4], m[5], m[6]];
    let c = [m[8], m[9], m[10]];
    let cross = |u: [f32; 3], v: [f32; 3]| {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    };
    let bc = cross(b, c);
    let ca = cross(c, a);
    let ab = cross(a, b);
    let determinant = a[0] * bc[0] + a[1] * bc[1] + a[2] * bc[2];
    if determinant.abs() < 1.0e-8 {
        return Mat4::IDENTITY;
    }
    let inverse_columns = [bc, ca, ab];
    let inverse_determinant = 1.0 / determinant;
    let mut out = Mat4::IDENTITY;
    for (column, inverse_column) in inverse_columns.iter().enumerate() {
        for (row, value) in inverse_column.iter().enumerate() {
            out.m[column * 4 + row] = value * inverse_determinant;
        }
    }
    out
}

/// Cube map face order used everywhere: +X, -X, +Y, -Y, +Z, -Z (GL order).
pub const CUBE_FACE_DIRECTIONS: [Vec3; 6] = [
    Vec3::new(1.0, 0.0, 0.0),
    Vec3::new(-1.0, 0.0, 0.0),
    Vec3::new(0.0, 1.0, 0.0),
    Vec3::new(0.0, -1.0, 0.0),
    Vec3::new(0.0, 0.0, 1.0),
    Vec3::new(0.0, 0.0, -1.0),
];

/// GL texture target of cube face `face` (GL's +X, -X, +Y, -Y, +Z, -Z order),
/// or `None` past the six faces.
fn cube_face_attachment(face: u32) -> Option<u32> {
    if face < 6 {
        Some(GL_TEXTURE_CUBE_MAP_POSITIVE_X + face)
    } else {
        None
    }
}

/// Whether `(x, y)` is a texel of a `size` x `size` attachment.
fn pixel_in_bounds(x: i32, y: i32, size: i32) -> bool {
    x >= 0 && y >= 0 && x < size && y < size
}

/// Index of the cube face a world direction points at.
pub fn cube_face_for_direction(direction: Vec3) -> usize {
    let (x, y, z) = (
        direction.x.abs(),
        direction.y.abs(),
        direction.z.abs(),
    );
    if x >= y && x >= z {
        if direction.x >= 0.0 { 0 } else { 1 }
    } else if y >= z {
        if direction.y >= 0.0 { 2 } else { 3 }
    } else if direction.z >= 0.0 {
        4
    } else {
        5
    }
}

/// The (right, up) world axes of a cube face's image, from the OpenGL
/// cube-map `(sc, tc)` table: `right` is the direction of increasing `s` and
/// `up` the direction of increasing `t`. Because `t` is an ordinary texture
/// coordinate it grows with the framebuffer's y axis, so `up` is *not* the
/// world up for the X and Z faces.
pub fn cube_face_axes(face: usize) -> (Vec3, Vec3) {
    match face {
        0 => (Vec3::BACKWARD, Vec3::DOWN),  // +X: sc = -rz, tc = -ry
        1 => (Vec3::FORWARD, Vec3::DOWN),   // -X: sc = +rz, tc = -ry
        2 => (Vec3::RIGHT, Vec3::FORWARD),  // +Y: sc = +rx, tc = +rz
        3 => (Vec3::RIGHT, Vec3::BACKWARD), // -Y: sc = +rx, tc = -rz
        4 => (Vec3::RIGHT, Vec3::DOWN),     // +Z: sc = +rx, tc = -ry
        _ => (Vec3::LEFT, Vec3::DOWN),      // -Z: sc = -rx, tc = -ry
    }
}

/// The six 90-degree view-projection matrices used to render a point light's
/// cube shadow map. Face order matches [`CUBE_FACE_DIRECTIONS`].
///
/// The view is built directly from [`cube_face_axes`] instead of
/// [`Mat4::look_at`]: `look_at` derives `right` as `up × forward`, which is
/// the mirror of the OpenGL convention, so no single up vector can line the
/// rendered image up with what `samplerCube` reads back on both axes.
pub fn cube_face_view_projections(position: Vec3, near: f32, far: f32) -> [Mat4; 6] {
    let projection = Mat4::perspective(
        std::f32::consts::FRAC_PI_2,
        1.0,
        near.max(0.01),
        far.max(near + 0.01),
    );
    let mut out = [Mat4::IDENTITY; 6];
    for face in 0..6 {
        let forward = CUBE_FACE_DIRECTIONS[face];
        let (right, up) = cube_face_axes(face);
        // Rows (right, up, -forward) with the eye translated to the origin;
        // the camera looks down its local -Z, so world `forward` maps to it.
        let view = Mat4::from_cols([
            Vec4::new(right.x, up.x, -forward.x, 0.0),
            Vec4::new(right.y, up.y, -forward.y, 0.0),
            Vec4::new(right.z, up.z, -forward.z, 0.0),
            Vec4::new(
                -right.dot(&position),
                -up.dot(&position),
                forward.dot(&position),
                1.0,
            ),
        ]);
        out[face] = projection * view;
    }
    out
}

/// Index of the point light that owns the single cube shadow map, if any.
///
/// `lights` is expected in the order the shader evaluates them: nearest
/// first and already capped. [`GpuDeferred::render`] builds that order with
/// `crate::deferred::sort_lights_nearest_first` (distance from the camera eye,
/// exact ties by submission index) and the GPU uploads the same slice, so the
/// returned index is a position in the kept set the shader samples.
///
/// Only the first [`MAX_POINT_LIGHTS`] lights are shaded, so a caster beyond
/// that cap would trigger a full six-face shadow render that no shader loop
/// iteration ever samples. The search is truncated to the sampled range.
pub fn point_shadow_light_index(lights: &[GpuPointLight]) -> Option<usize> {
    lights
        .iter()
        .take(MAX_POINT_LIGHTS)
        .position(|light| light.cast_shadows)
}

/// Index of the spot light that owns the single spot shadow map, if any.
///
/// Like [`point_shadow_light_index`], `lights` (and the parallel `casters`)
/// are expected in the shader's nearest-first kept order and the search stops
/// at [`MAX_SPOT_LIGHTS`]: a caster past the shader array is never sampled.
pub fn spot_shadow_light_index(lights: &[GpuSpotLight], casters: &[bool]) -> Option<usize> {
    (0..lights.len().min(MAX_SPOT_LIGHTS))
        .find(|index| casters.get(*index).copied().unwrap_or(false))
}

/// Finite, in-range cone cosine.
///
/// `GpuSpotLight`'s cone cosines are public fields: a NaN or out-of-range value
/// would make `acos` (spot shadow FOV) NaN and poison the shader's cone test
/// (`cos_angle <= NaN` is false, then the cone ratio is NaN). Non-finite values
/// fall back to `0.0` (a 90° half-angle), finite ones are clamped to the valid
/// `-1..=1` domain.
fn cone_cosine(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Perspective FOV of the spot shadow cone, safe for out-of-range cosines.
///
/// Shared with the software reference, which derives the same per-unit texel
/// size for the owner spot light's receiver offset.
pub fn spot_cone_fov(outer_cone_cosine: f32) -> f32 {
    (2.0 * cone_cosine(outer_cone_cosine).acos()).clamp(0.1, 3.0)
}

/// Radical inverse of `index` in `base`: the Halton low-discrepancy sample.
pub fn halton(index: u32, base: u32) -> f32 {
    let mut index = index;
    let mut fraction = 1.0;
    let mut result = 0.0;
    while index > 0 {
        fraction /= base as f32;
        result += fraction * (index % base) as f32;
        index /= base;
    }
    result
}

/// Sub-pixel TAA jitter in pixels for `frame`, centred on zero.
///
/// Two Halton sequences (bases 2 and 3) decorrelate the axis offsets; the
/// `- 0.5` centres each sample in `[-0.5, 0.5)`, so the jitter never moves a
/// sample more than half a pixel.
pub fn taa_jitter(frame: u32) -> Vec2 {
    let sample = frame % TAA_JITTER_FRAMES + 1;
    Vec2::new(halton(sample, 2) - 0.5, halton(sample, 3) - 0.5)
}

/// History weight for `frame` at the 60 fps reference frame rate: `n / (n + 1)`
/// over the first jitter cycle is the running-mean weight for uninterrupted,
/// unmodified history. Reprojection, rejection and neighbourhood clipping can
/// change a pixel's actual history. From the next cycle on the weight caps at
/// [`TAA_HISTORY_WEIGHT`] so the image can still adapt.
///
/// This is [`taa_history_weight_at`] with a frame time of
/// [`TAA_REFERENCE_FRAME_TIME`]; frame-rate-correct callers pass their own.
pub fn taa_history_weight(frame: u32) -> f32 {
    taa_history_weight_at(frame, TAA_REFERENCE_FRAME_TIME)
}

/// History weight for `frame` when the previous frame took `frame_time`
/// seconds: the same ghost time constant at any frame rate.
///
/// The first jitter cycle keeps the exact running mean `n / (n + 1)`
/// unchanged: it averages the [`TAA_JITTER_FRAMES`] Halton samples, a
/// frame-counted window tied to the jitter pattern, not a time window. Only
/// the settled cap is rescaled: `w = TAA_HISTORY_WEIGHT^(frame_time * 60)`, so
/// the per-second decay `exp(frame_time * 60 * ln 0.9)` is the 60 fps one at
/// 20, 60 or 144 fps.
///
/// A non-finite or negative frame time falls back to the reference; anything
/// above [`TAA_MAX_FRAME_TIME`] clamps to it. A zero frame time keeps the
/// history unchanged (`w = 1`), the consistent limit of no elapsed time.
pub fn taa_history_weight_at(frame: u32, frame_time: f32) -> f32 {
    if frame < TAA_ACCUMULATION_FRAMES {
        let accumulated = frame as f32;
        return accumulated / (accumulated + 1.0);
    }
    let frame_time = if frame_time.is_finite() && frame_time >= 0.0 {
        frame_time.min(TAA_MAX_FRAME_TIME)
    } else {
        TAA_REFERENCE_FRAME_TIME
    };
    TAA_HISTORY_WEIGHT.powf(frame_time / TAA_REFERENCE_FRAME_TIME)
}

/// Applies a pixel-space jitter to a projection matrix.
///
/// The offset is expressed in NDC and scaled by the projection's `w` row, so
/// `clip.x += jitter.x * clip.w` holds for perspective and orthographic
/// projections alike (a constant NDC shift at every depth).
pub fn jittered_projection(projection: &Mat4, jitter: Vec2, width: i32, height: i32) -> Mat4 {
    let mut out = *projection;
    if width <= 0 || height <= 0 {
        return out;
    }
    let ndc = Vec2::new(
        jitter.x * 2.0 / width as f32,
        jitter.y * 2.0 / height as f32,
    );
    for column in 0..4 {
        let w = projection.m[column * 4 + 3];
        out.m[column * 4] += ndc.x * w;
        out.m[column * 4 + 1] += ndc.y * w;
    }
    out
}

/// Whether a previous-frame clip position is inside the view volume: in
/// front of the camera (`w > 0`) and between the near and far planes
/// (`-w <= z <= w`), the CPU mirror of the resolve's `clip_in_view`.
///
/// Under a perspective projection `w` is the view depth, so the sign test is
/// the behind-camera test. Under an orthographic projection `w` is a constant
/// 1, so only the `z` bounds reject a point behind the camera.
pub fn clip_in_view(clip: Vec4) -> bool {
    clip.w > 0.0 && clip.z.abs() <= clip.w
}

/// Whether a view-projection matrix describes an orthographic projection,
/// the CPU mirror of the resolve's `orthographic_projection`.
///
/// `clip.w` is the dot of `(position, 1)` with the matrix's last row, so `w` is
/// independent of the position exactly when that row's xyz part is zero - the
/// definition of an orthographic projection. The last row is `(0, 0, -1, 0)`
/// for a perspective projection (the camera's forward axis, a unit vector for
/// any rigid view) and `(0, 0, 0, 1)` for an orthographic one.
/// [`Mat4`] is column-major (`m[column * 4 + row]`), so that row is
/// `m[3], m[7], m[11]` - never `m[12..=14]` (column 3), which is the clip-space
/// image of the origin and varies with the eye and the depth range rather than
/// the projection kind. The `w` entry alone does not distinguish them either:
/// on a perspective view-projection it is the eye's z, not 0.
pub fn orthographic_projection(view_projection: &Mat4) -> bool {
    Vec3::new(
        view_projection.m[3],
        view_projection.m[7],
        view_projection.m[11],
    )
    .length()
        < 0.5
}

/// View depth of a clip position, the CPU mirror of the resolve's
/// `view_depth`: `clip.w` under a perspective projection (the exact distance
/// along the view axis), and under an orthographic one (constant `w`) the
/// distance past the near plane, recovered from `clip.z`.
///
/// The derivation: an orthographic projection is affine in z and a rigid view
/// keeps `w = 1`, so `clip.z = m10 * z_view + m14` and the depth past the near
/// plane is `-z_view - near = (clip.z + 1) * (far - near) / 2`. Row 2 of the
/// matrix is `-m10 * forward` with `|forward| = 1`, so
/// `far - near = 2 / |row2.xyz|` is recoverable and `(clip.z + 1) / |row2.xyz|`
/// is exact.
///
/// The missing `near` is not recoverable from a combined view-projection:
/// sliding the eye along the view axis and shifting both planes by the same
/// amount compensates in every matrix entry (the eye only appears in column 3
/// and the `w` entries, which the projection's offsets absorb). Differences
/// between samples are exact regardless, which is what the TAA resolve
/// compares, and [`view_depth_in_projection`] returns the true distance
/// when the projection itself is available. Positive inside the view volume,
/// negative behind the camera - the pre-fix form `-(clip.z - m14) / m10`
/// divided by the forward axis's z and could report a front point as negative.
pub fn view_depth(view_projection: &Mat4, clip: Vec4) -> f32 {
    if orthographic_projection(view_projection) {
        let depth_scale =
            Vec3::new(view_projection.m[2], view_projection.m[6], view_projection.m[10]).length();
        (clip.z + 1.0) / depth_scale
    } else {
        clip.w
    }
}

/// The true signed distance of a clip position in front of the camera when
/// the projection itself is available: the camera-space z through the inverse
/// projection, negated (the camera looks down view-space `-z`), i.e.
/// `-(P^-1 clip).z`.
///
/// For an orthographic projection that is `-(clip.z - m14) / m10`; for a
/// perspective one it equals `clip.w`, returned bit for bit from `clip.w`.
/// This is the reference [`view_depth`] misses by exactly the near plane.
pub fn view_depth_in_projection(projection: &Mat4, clip: Vec4) -> f32 {
    if orthographic_projection(projection) {
        -(clip.z - projection.m[14]) / projection.m[10]
    } else {
        clip.w
    }
}

/// Projects a world point into the previous frame's UV space, mirroring the
/// TAA resolve shader. Returns `None` outside the clip volume (behind the
/// camera or past the near/far range) or outside the view.
pub fn reproject_previous(prev_view_projection: &Mat4, world: Vec3) -> Option<Vec2> {
    let clip = *prev_view_projection * Vec4::new(world.x, world.y, world.z, 1.0);
    // The clip-volume test, not just `w > 0`: under an orthographic
    // projection `w` is a constant 1, so a point behind the camera has a
    // positive `w` and a mirrored UV that may still land on screen - its clip
    // `z` is what rejects it.
    if !clip_in_view(clip) {
        return None;
    }
    let uv = Vec2::new(
        clip.x / clip.w * 0.5 + 0.5,
        clip.y / clip.w * 0.5 + 0.5,
    );
    if !(0.0..=1.0).contains(&uv.x) || !(0.0..=1.0).contains(&uv.y) {
        return None;
    }
    Some(uv)
}

/// CPU mirror of the motion-vector G-buffer attachment for static geometry:
/// previous-minus-current UV in pixels, plus the previous-frame clip `w`.
///
/// The geometry pass computes it per vertex as
/// `(prev_ndc - current_ndc) * 0.5 * resolution` from the previous and current
/// view-projections; this is the same expression at an exact world point.
/// Returns `None` when either projection puts the point behind its camera.
pub fn motion_vector(
    prev_view_projection: &Mat4,
    current_view_projection: &Mat4,
    world: Vec3,
    resolution: Vec2,
) -> Option<(Vec2, f32)> {
    motion_vector_between(
        prev_view_projection,
        current_view_projection,
        world,
        world,
        resolution,
    )
}

/// CPU mirror of the motion-vector attachment for a surface point that moved
/// between frames: `previous_world` is its previous-frame position (previous
/// model applied) and `current_world` its current one.
///
/// It is the same expression the geometry pass evaluates per vertex
/// (`v_prev_clip` from the previous transform, `gl_Position` from the current
/// one), so a [`GpuObjectHistory`] pin can compare the stored vector against
/// it. [`motion_vector`] is the special case of one point for both frames.
/// Returns `None` when either projection puts its point outside the clip
/// volume (behind the camera or past the near/far range).
pub fn motion_vector_between(
    prev_view_projection: &Mat4,
    current_view_projection: &Mat4,
    previous_world: Vec3,
    current_world: Vec3,
    resolution: Vec2,
) -> Option<(Vec2, f32)> {
    let previous =
        *prev_view_projection * Vec4::new(previous_world.x, previous_world.y, previous_world.z, 1.0);
    let current =
        *current_view_projection * Vec4::new(current_world.x, current_world.y, current_world.z, 1.0);
    // The clip-volume test, not just the sign of `w`: under an orthographic
    // projection `w` is a constant 1, so a point behind the camera has a
    // positive `w` and a mirrored NDC that may still land on screen - its
    // clip `z` is what rejects it. This is the resolve's rule
    // (`TAA_FRAGMENT`'s `clip_in_view`) and the one `reproject_previous`
    // already applies.
    if !clip_in_view(previous) || !clip_in_view(current) {
        return None;
    }
    let prev_ndc = Vec2::new(previous.x / previous.w, previous.y / previous.w);
    let current_ndc = Vec2::new(current.x / current.w, current.y / current.w);
    Some((
        Vec2::new(
            (prev_ndc.x - current_ndc.x) * 0.5 * resolution.x,
            (prev_ndc.y - current_ndc.y) * 0.5 * resolution.y,
        ),
        previous.w,
    ))
}

/// CPU mirror of the resolve's motion-vector reprojection: the current UV plus
/// the pixel-space vector scaled back to UV, or `None` when that leaves the
/// screen (the shader's bounds test).
pub fn reproject_with_velocity(uv: Vec2, velocity_px: Vec2, inv_resolution: Vec2) -> Option<Vec2> {
    let previous = Vec2::new(
        uv.x + velocity_px.x * inv_resolution.x,
        uv.y + velocity_px.y * inv_resolution.y,
    );
    if !(0.0..=1.0).contains(&previous.x) || !(0.0..=1.0).contains(&previous.y) {
        return None;
    }
    Some(previous)
}

/// CPU mirror of the TAA resolve's motion-history acceptance (`accept` in
/// [`TAA_FRAGMENT`]) for one pixel.
///
/// `prev_view_projection` is the previous view-projection the resolve binds
/// (camera only, no model), `current` the world position of this fragment,
/// `previous` the world position stored at `prev_uv` (`None` when that pixel
/// holds no finite surface), `motion_w` the clip `w` the motion vector carried
/// (`motion.z`) and `prev_uv` the pixel the vector names.
///
/// The two branches are the shader's: a vector that agrees with the camera
/// reprojection of `current` within one pixel is validated as a static
/// surface (depth and world-position agreement), and a disagreeing vector is
/// validated as a tracked surface by the depth of the surface stored at
/// `prev_uv`. Under an orthographic projection `clip.w` is constant, so both
/// depth tests compare view depths recovered from `clip.z` instead.
pub fn motion_history_accepts(
    prev_view_projection: &Mat4,
    current: Vec3,
    previous: Option<Vec3>,
    motion_w: f32,
    prev_uv: Vec2,
    inv_resolution: Vec2,
) -> bool {
    if !(0.0..=1.0).contains(&prev_uv.x) || !(0.0..=1.0).contains(&prev_uv.y) {
        return false;
    }
    let clip = *prev_view_projection * Vec4::new(current.x, current.y, current.z, 1.0);
    if !clip_in_view(clip) {
        return false;
    }
    let Some(previous) = previous else {
        return false;
    };
    let previous_clip =
        *prev_view_projection * Vec4::new(previous.x, previous.y, previous.z, 1.0);
    let orthographic = orthographic_projection(prev_view_projection);
    let expected = Vec2::new(clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5);
    let velocity_error_px = Vec2::new(
        (prev_uv.x - expected.x) / inv_resolution.x,
        (prev_uv.y - expected.y) / inv_resolution.y,
    )
    .length();
    if velocity_error_px <= 1.0 {
        let depth = view_depth(prev_view_projection, clip);
        let tolerance = 0.05f32.max(0.02 * depth);
        let depth_agrees = if orthographic {
            (view_depth(prev_view_projection, previous_clip) - depth).abs() <= tolerance
        } else {
            (motion_w - clip.w).abs() <= tolerance
        };
        depth_agrees && (previous - current).length() <= tolerance
    } else {
        let previous_depth = view_depth(prev_view_projection, previous_clip);
        let tolerance = 0.05f32.max(0.02 * previous_depth.abs());
        let depth_agrees = if orthographic {
            (previous_depth - view_depth(prev_view_projection, clip)).abs() <= tolerance
        } else {
            (motion_w - previous_depth).abs() <= tolerance
        };
        clip_in_view(previous_clip) && depth_agrees
    }
}

/// Clamps a history colour to the current frame's neighbourhood box.
pub fn clamp_history(history: Vec3, minimum: Vec3, maximum: Vec3) -> Vec3 {
    Vec3::new(
        history.x.clamp(minimum.x, maximum.x),
        history.y.clamp(minimum.y, maximum.y),
        history.z.clamp(minimum.z, maximum.z),
    )
}

/// Rejects non-finite colours and clamps into the finite half-float range,
/// mirroring the TAA resolve shader's `sanitize3`. A NaN or Inf component
/// falls back wholesale so it can never enter the history.
pub fn sanitize_color(color: Vec3, fallback: Vec3) -> Vec3 {
    if !color.x.is_finite() || !color.y.is_finite() || !color.z.is_finite() {
        return fallback;
    }
    Vec3::new(
        color.x.clamp(0.0, TAA_MAX_HDR),
        color.y.clamp(0.0, TAA_MAX_HDR),
        color.z.clamp(0.0, TAA_MAX_HDR),
    )
}

/// CPU mirror of the TAA resolve blend: sanitise both inputs, clamp the
/// history to the current neighbourhood and blend. A non-finite history is
/// replaced by the current colour, so it never survives into the next frame.
pub fn resolve_history(
    current: Vec3,
    history: Vec3,
    minimum: Vec3,
    maximum: Vec3,
    weight: f32,
) -> Vec3 {
    let current = sanitize_color(current, Vec3::ZERO);
    let history = sanitize_color(history, current);
    current.lerp(&clamp_history(history, minimum, maximum), weight.clamp(0.0, 1.0))
}

/// One step of the exact-cycle TAA accumulation, mirroring the resolve: a
/// pixel whose count reached `cycle` restarts (so the represented window never
/// exceeds one jitter cycle), then `current` is folded into the running mean
/// and the count grows by one.
pub fn cycle_accumulate(running: Vec3, count: f32, current: Vec3, cycle: u32) -> (Vec3, f32) {
    let (mut running, mut count) = if count >= cycle.max(1) as f32 {
        (Vec3::ZERO, 0.0)
    } else {
        (running, count)
    };
    running += (current - running) / (count + 1.0);
    count += 1.0;
    (running, count)
}

/// Blend weight of the running cycle mean, `count / cycle`, saturating at one
/// on the last phase. The complementary weight goes to the previous resolved
/// mean; both terms are uniform means over a cycle, so their convex
/// combination is uniform too and the resolve converges to the cycle mean.
pub fn cycle_weight(count: f32, cycle: u32) -> f32 {
    (count / cycle.max(1) as f32).clamp(0.0, 1.0)
}

/// CPU mirror of the exact-cycle blend in the resolve: at full count it is
/// exactly the running mean.
pub fn resolve_cycle(previous_mean: Vec3, running: Vec3, count: f32, cycle: u32) -> Vec3 {
    previous_mean.lerp(&running, cycle_weight(count, cycle))
}

/// Whether the camera jumped enough to invalidate TAA history: a translation
/// over [`TAA_CUT_TRANSLATION`], a turn over [`TAA_CUT_ROTATION_COSINE`], a
/// focal-length change over [`TAA_CUT_FOCAL_CHANGE`] or a change of the
/// projection's kind row (perspective to orthographic and back).
///
/// Reprojection is exact for visible static geometry under any camera motion,
/// so a cut is not about a wrong reprojection: after a jump this large almost
/// every pixel is a disocclusion, and blending the old view at up to
/// [`TAA_HISTORY_WEIGHT`] paints a ghost of the previous world into the new
/// one. Ordinary motion stays below the thresholds and keeps accumulating.
/// A non-finite matrix is always a cut: NaN comparisons are all false, and a
/// garbage camera must never blend stale history.
pub fn camera_cut(
    previous_view: &Mat4,
    previous_projection: &Mat4,
    view: &Mat4,
    projection: &Mat4,
) -> bool {
    if [previous_view, previous_projection, view, projection]
        .iter()
        .any(|matrix| !matrix.m.iter().all(|value| value.is_finite()))
    {
        return true;
    }
    // The view matrix is R * T(-eye), so the eye is -R^T * translation.
    let eye = |m: &Mat4| {
        Vec3::new(
            -(m.m[0] * m.m[12] + m.m[1] * m.m[13] + m.m[2] * m.m[14]),
            -(m.m[4] * m.m[12] + m.m[5] * m.m[13] + m.m[6] * m.m[14]),
            -(m.m[8] * m.m[12] + m.m[9] * m.m[13] + m.m[10] * m.m[14]),
        )
    };
    let moved = (eye(view) - eye(previous_view)).length() > TAA_CUT_TRANSLATION;
    // The upper-left 3x3 of a view matrix is the camera rotation. For two
    // orthonormal rotations A and B, trace(A^T B) = 1 + 2 cos(angle), and
    // that trace is exactly the element-wise dot of the two blocks: this is
    // the full turn angle, including roll, which a forward-vector dot
    // cannot see.
    let mut rotation_trace = 0.0;
    for column in 0..3 {
        for row in 0..3 {
            rotation_trace += previous_view.m[column * 4 + row] * view.m[column * 4 + row];
        }
    }
    let turned = ((rotation_trace - 1.0) * 0.5).clamp(-1.0, 1.0) < TAA_CUT_ROTATION_COSINE;
    let focal_changed = |current: f32, previous: f32| {
        (current - previous).abs() > previous.abs() * TAA_CUT_FOCAL_CHANGE
    };
    let zoomed = focal_changed(projection.m[0], previous_projection.m[0])
        || focal_changed(projection.m[5], previous_projection.m[5]);
    // The projection kind lives in the matrix's last row: `(0, 0, -1, 0)` for
    // a perspective projection, `(0, 0, 0, 1)` for an orthographic one. A
    // switch between the two (or any edit of that row) flips what `clip.w`
    // means - depth versus a constant - so it is a cut even when the focal
    // entries happen to match, and the resolve's depth tests depend on it.
    let kind_changed = [3usize, 7, 11, 15]
        .iter()
        .any(|&index| projection.m[index] != previous_projection.m[index]);
    moved || turned || zoomed || kind_changed
}

/// Clamps one composite-output extent into the signed GL viewport range.
///
/// Zero is not a valid framebuffer extent, and anything above
/// [`MAX_OUTPUT_EXTENT`] would not fit an `i32`; both collapse into the
/// documented range instead of wrapping.
fn output_extent(value: u32) -> i32 {
    value.clamp(1, MAX_OUTPUT_EXTENT) as i32
}

/// Destination rect size of the depth blit that hands the deferred depth to
/// forward overlays.
///
/// The colour image is presented at the output size, so the depth has to land
/// there too: a target-sized destination drawn into a window-sized default
/// framebuffer is clipped and, when the sizes differ, misaligns the depth the
/// overlays test against. `target` is only the source rect (the first
/// argument documents which of the two sizes the source uses); at the 1:1 arm
/// both are equal and the blit is the source rect unchanged.
fn depth_blit_destination(_target: (i32, i32), output: (i32, i32)) -> (i32, i32) {
    output
}

/// Whether the final composite resolves the render target into a different
/// output size, i.e. the supersampled arm.
///
/// Equal sizes keep the exact 1:1 FXAA/copy pass of every existing caller; a
/// distinct output size swaps it for the bilinear box resolve documented on
/// [`GpuDeferred::with_output_size`].
fn needs_output_resolve(target: (i32, i32), output: (i32, i32)) -> bool {
    target != output
}

/// FXAA is skipped when TAA already accumulated the image.
fn use_fxaa(taa_active: bool) -> bool {
    !taa_active
}

/// CPU mirror of the lighting shader's point-light attenuation: squared
/// distance falloff scaled by the light's shadow factor.
pub fn point_light_attenuation(distance: f32, radius: f32, shadow: f32) -> f32 {
    if radius <= 0.0 || distance >= radius {
        return 0.0;
    }
    let falloff = (1.0 - distance / radius).max(0.0);
    falloff * falloff * shadow
}

/// CPU mirror of the lighting shader's edge-aware ambient-occlusion tap.
///
/// Returns the tap's occlusion contribution, or `None` when the tap is
/// rejected: background (`sample_alpha < 0.5`), outside the `0.001..0.6`
/// distance window, or on a different surface than the centre (the sampled
/// position is too far from the centre along the view ray, i.e. a silhouette).
pub fn ao_tap_contribution(
    origin: Vec3,
    normal: Vec3,
    eye: Vec3,
    sample: Vec3,
    sample_alpha: f32,
) -> Option<f32> {
    if sample_alpha < 0.5 {
        return None;
    }
    let to_eye = eye - origin;
    let centre_depth = to_eye.length();
    if centre_depth <= 1.0e-5 {
        return None;
    }
    let view = -to_eye / centre_depth;
    let sample_depth = (sample - eye).dot(&view);
    let depth_tolerance = (centre_depth * 0.05).max(0.1);
    if (sample_depth - centre_depth).abs() > depth_tolerance {
        return None;
    }
    let diff = sample - origin;
    let distance = diff.length();
    if distance <= 0.001 || distance >= 0.6 {
        return None;
    }
    Some(((diff / distance).dot(&normal) - 0.1).max(0.0))
}

/// Kind of GL object owned by [`GlResources`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GlObjectKind {
    Texture,
    Framebuffer,
    Buffer,
}

impl GlObjectKind {
    /// The GL entry point that creates this kind of object.
    fn generator(self) -> &'static str {
        match self {
            Self::Texture => "glGenTextures",
            Self::Framebuffer => "glGenFramebuffers",
            Self::Buffer => "glGenBuffers",
        }
    }

    /// Noun that names the resource in an error.
    fn noun(self) -> &'static str {
        match self {
            Self::Texture => "texture",
            Self::Framebuffer => "framebuffer",
            Self::Buffer => "buffer",
        }
    }
}

/// A `glGen*` call returned the zero name, so the resource was not created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GlNameError {
    kind: GlObjectKind,
}

impl std::fmt::Display for GlNameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} returned no {} name",
            self.kind.generator(),
            self.kind.noun()
        )
    }
}

impl From<GlNameError> for String {
    fn from(error: GlNameError) -> Self {
        error.to_string()
    }
}

/// Receives the deletes of one [`GlResources`] release.
///
/// The registry owns names, not the driver: separating the two lets the
/// ownership rule (each name released exactly once) be pinned by a counting
/// backend in a unit test that needs no GL context.
trait GlObjectDeleter {
    fn delete_framebuffer(&mut self, name: u32);
    fn delete_texture(&mut self, name: u32);
    fn delete_buffer(&mut self, name: u32);
    /// Runs once after the objects, so a release leaves nothing bound.
    fn unbind_framebuffer(&mut self);
}

/// Deletes through the GL context that is current on this thread.
struct CurrentGlContext;

impl GlObjectDeleter for CurrentGlContext {
    fn delete_framebuffer(&mut self, name: u32) {
        unsafe { gl::glDeleteFramebuffers(1, &name) };
    }

    fn delete_texture(&mut self, name: u32) {
        unsafe { gl::glDeleteTextures(1, &name) };
    }

    fn delete_buffer(&mut self, name: u32) {
        unsafe { gl::glDeleteBuffers(1, &name) };
    }

    fn unbind_framebuffer(&mut self) {
        unsafe { gl::glBindFramebuffer(GL_FRAMEBUFFER, 0) };
    }
}

/// Deletes partially created GL objects when [`GpuDeferred::new`] fails.
///
/// Resources are registered as soon as they are created; on success the guard
/// is disarmed because the pipeline takes ownership, on any error return its
/// `Drop` deletes everything.
///
/// Registration is checked and idempotent: a zero name is a [`GlNameError`]
/// and is never stored, and a name registered twice (the same framebuffer
/// reached from two build paths) is deleted once. Release deletes
/// framebuffers before textures: a texture must not be deleted while a live
/// FBO still references it (CSM-18).
///
/// # Context contract
/// GL objects belong to the context that created them, and every GL call
/// needs that context current on the calling thread. `Drop` therefore
/// releases only when [`gl::context_is_current`] reports a current context;
/// without one it does nothing instead of issuing undefined calls (which can
/// crash the driver). The objects die with their context anyway. The check is
/// necessary, not sufficient: the current context must be the one that
/// created the objects (or share their names). Keep the context current and
/// alive until the registry is dropped to reclaim them.
struct GlResources {
    textures: Vec<u32>,
    framebuffers: Vec<u32>,
    buffers: Vec<u32>,
}

impl GlResources {
    fn new() -> Self {
        Self {
            textures: Vec::new(),
            framebuffers: Vec::new(),
            buffers: Vec::new(),
        }
    }

    /// Registers `name` as owned, rejecting the zero name GL returns on
    /// failure instead of storing it.
    fn register(&mut self, kind: GlObjectKind, name: u32) -> Result<u32, GlNameError> {
        if name == 0 {
            return Err(GlNameError { kind });
        }
        let owned = match kind {
            GlObjectKind::Texture => &mut self.textures,
            GlObjectKind::Framebuffer => &mut self.framebuffers,
            GlObjectKind::Buffer => &mut self.buffers,
        };
        if !owned.contains(&name) {
            owned.push(name);
        }
        Ok(name)
    }

    fn texture(&mut self, texture: u32) -> Result<u32, GlNameError> {
        self.register(GlObjectKind::Texture, texture)
    }

    fn framebuffer(&mut self, framebuffer: u32) -> Result<u32, GlNameError> {
        self.register(GlObjectKind::Framebuffer, framebuffer)
    }

    fn buffer(&mut self, buffer: u32) -> Result<u32, GlNameError> {
        self.register(GlObjectKind::Buffer, buffer)
    }

    fn disarm(&mut self) {
        self.textures.clear();
        self.framebuffers.clear();
        self.buffers.clear();
    }

    /// Deletes every owned object through `deleter`, exactly once per name,
    /// and empties the registry.
    fn release(&mut self, deleter: &mut impl GlObjectDeleter) {
        if self.textures.is_empty() && self.framebuffers.is_empty() && self.buffers.is_empty() {
            return;
        }
        for framebuffer in self.framebuffers.drain(..) {
            deleter.delete_framebuffer(framebuffer);
        }
        for texture in self.textures.drain(..) {
            deleter.delete_texture(texture);
        }
        for buffer in self.buffers.drain(..) {
            deleter.delete_buffer(buffer);
        }
        deleter.unbind_framebuffer();
    }

    /// [`Self::release`] gated on the context decision `Drop` makes: without a
    /// current context no GL call is issued. Returns whether release ran.
    fn release_if_current(
        &mut self,
        context_is_current: bool,
        deleter: &mut impl GlObjectDeleter,
    ) -> bool {
        if !context_is_current {
            return false;
        }
        self.release(deleter);
        true
    }
}

impl Drop for GlResources {
    fn drop(&mut self) {
        self.release_if_current(gl::context_is_current(), &mut CurrentGlContext);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records the deletes a [`GlResources`] release issues, so ownership can
    /// be checked without a GL context or a driver.
    #[derive(Default)]
    struct CountingGlDeleter {
        framebuffers: Vec<u32>,
        textures: Vec<u32>,
        buffers: Vec<u32>,
        unbinds: usize,
    }

    impl GlObjectDeleter for CountingGlDeleter {
        fn delete_framebuffer(&mut self, name: u32) {
            self.framebuffers.push(name);
        }

        fn delete_texture(&mut self, name: u32) {
            self.textures.push(name);
        }

        fn delete_buffer(&mut self, name: u32) {
            self.buffers.push(name);
        }

        fn unbind_framebuffer(&mut self) {
            self.unbinds += 1;
        }
    }

    /// A zero `glGen*` result is a typed failure naming the resource, and it
    /// is never stored: what was registered before stays owned.
    #[test]
    fn gl_resources_rejects_zero_names_and_names_the_resource() {
        let mut resources = GlResources::new();
        assert_eq!(resources.texture(7).unwrap(), 7);

        let error = resources.texture(0).unwrap_err();
        assert_eq!(error.kind, GlObjectKind::Texture);
        assert_eq!(error.to_string(), "glGenTextures returned no texture name");
        assert_eq!(
            resources.framebuffer(0).unwrap_err().to_string(),
            "glGenFramebuffers returned no framebuffer name"
        );
        assert_eq!(
            resources.buffer(0).unwrap_err().to_string(),
            "glGenBuffers returned no buffer name"
        );

        assert_eq!(
            resources.textures,
            vec![7],
            "a rejected name must not be stored"
        );
        assert!(resources.framebuffers.is_empty());
        assert!(resources.buffers.is_empty());
    }

    /// Every owned name is deleted exactly once, even when two build paths
    /// register the same name, and a second release deletes nothing.
    #[test]
    fn gl_resources_deletes_each_owned_name_exactly_once() {
        let mut resources = GlResources::new();
        // The G-buffer registers its framebuffer right after glGen and could
        // reach it again through its attachment list; duplicates collapse.
        resources.framebuffer(5).unwrap();
        resources.framebuffer(5).unwrap();
        resources.texture(3).unwrap();
        resources.texture(3).unwrap();
        resources.texture(4).unwrap();
        resources.buffer(9).unwrap();

        let mut deleter = CountingGlDeleter::default();
        resources.release(&mut deleter);

        assert_eq!(deleter.framebuffers, vec![5]);
        assert_eq!(deleter.textures, vec![3, 4]);
        assert_eq!(deleter.buffers, vec![9]);
        assert_eq!(deleter.unbinds, 1);

        resources.release(&mut deleter);
        assert_eq!(
            (
                deleter.framebuffers.len(),
                deleter.textures.len(),
                deleter.buffers.len(),
                deleter.unbinds
            ),
            (1, 2, 1, 1),
            "a drained registry owns nothing and must not delete again"
        );
    }

    /// The `Drop` decision: without a current context no GL call is issued;
    /// with one the registry releases. `disarm` transfers ownership instead.
    #[test]
    fn gl_resources_releases_only_with_a_current_context() {
        let mut resources = GlResources::new();
        resources.texture(3).unwrap();

        let mut deleter = CountingGlDeleter::default();
        assert!(!resources.release_if_current(false, &mut deleter));
        assert!(deleter.textures.is_empty());
        assert_eq!(deleter.unbinds, 0);

        assert!(resources.release_if_current(true, &mut deleter));
        assert_eq!(deleter.textures, vec![3]);
        assert_eq!(deleter.unbinds, 1);

        let mut disarmed = GlResources::new();
        disarmed.texture(4).unwrap();
        disarmed.disarm();
        assert!(disarmed.release_if_current(true, &mut deleter));
        assert_eq!(
            deleter.textures,
            vec![3],
            "disarmed resources belong to the caller"
        );
    }

    /// A uniform block owns one buffer: the context-gated release deletes it
    /// exactly once, keeps the handle when no context is current, and a
    /// second release is a no-op.
    #[test]
    fn uniform_block_releases_its_buffer_only_once_and_only_with_a_context() {
        let mut block = UniformBlock {
            binding: 2,
            buffer: 11,
            allocation: 64,
            packed: 48,
        };
        let mut deleter = CountingGlDeleter::default();

        assert!(!block.release_if_current(false, &mut deleter));
        assert!(
            deleter.buffers.is_empty(),
            "no GL call may be issued without a current context"
        );
        assert_eq!(
            block.buffer, 11,
            "a skipped delete keeps the handle for the context that owns it"
        );

        assert!(block.release_if_current(true, &mut deleter));
        assert_eq!(deleter.buffers, vec![11], "exactly one delete per owned name");
        assert_eq!(block.buffer, 0);

        assert!(!block.release_if_current(true, &mut deleter));
        assert_eq!(
            deleter.buffers,
            vec![11],
            "a double release must not delete again"
        );
    }

    /// The lazily allocated TAA history owns the display copy and its
    /// framebuffer too; teardown must cover every name, or each TAA enable
    /// leaks two GL objects.
    #[test]
    fn taa_target_teardown_covers_the_display_copy() {
        let targets = TaaTargets {
            framebuffers: [1, 2],
            colors: [3, 4],
            positions: [5, 6],
            display: 7,
            display_framebuffer: 8,
        };
        assert_eq!(targets.owned_framebuffers(), [1, 2, 8]);
        assert_eq!(targets.owned_textures(), [3, 4, 5, 6, 7]);
    }

    /// The receiver-offset floor is declared twice - once here for the GLSL and
    /// once in the software reference - so this test is the only thing keeping
    /// them equal. It checks both the constant pair and the number that
    /// actually reaches the generated shader source, because a substitution
    /// that silently stops happening would otherwise keep the constants equal
    /// while the shader kept an old literal.
    #[test]
    fn cascade_shader_floor_matches_the_software_shadow_offset() {
        assert_eq!(
            MIN_SHADOW_NORMAL_OFFSET,
            crate::deferred::MIN_SHADOW_NORMAL_OFFSET,
            "the GPU and software receiver-offset floors must be one value"
        );

        let source = cascade_lighting_fragment();
        let line = source
            .lines()
            .find(|line| line.contains("offset_world = world + normal * max("))
            .expect("the cascade shader must offset the receiver by the floor");
        let literal = line
            .split("max(")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .map(str::trim)
            .expect("the offset is `max(<floor>, one cascade texel)`");
        let emitted: f32 = literal
            .parse()
            .expect("the emitted floor must be a plain decimal literal");
        assert_eq!(
            emitted,
            crate::deferred::MIN_SHADOW_NORMAL_OFFSET,
            "the GLSL that reaches the compiler must use the software floor: {line}"
        );
    }

    /// The single-map `shadow_normal_offset` is a second, standalone GLSL copy
    /// of the floor (the cascade variant generates its line from
    /// [`MIN_SHADOW_NORMAL_OFFSET`] instead). Pin it to the Rust canonical
    /// function: the exact expression, the exact floor, and the resulting
    /// numbers for the finite texels a fitted map can produce.
    #[test]
    fn shadow_offset_mirror_matches_the_software_formula() {
        let body = LIGHTING_FRAGMENT
            .split("float shadow_normal_offset(float texel_world) {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the lighting shader must declare the normal-offset mirror");
        let compact: String = body.chars().filter(|ch| !ch.is_whitespace()).collect();
        let floor = crate::deferred::MIN_SHADOW_NORMAL_OFFSET;
        assert_eq!(
            compact,
            format!("returnmax({floor},max(texel_world,0.0));"),
            "the GLSL mirror must stay `max(floor, max(texel, 0))` with the software floor"
        );

        // Same formula, same numbers: for every finite texel the shader's
        // expression and the Rust function agree exactly. Non-finite input is
        // deliberately outside the claim: Rust floors it, while GLSL max
        // propagates +inf and leaves NaN undefined.
        let glsl = |texel: f32| floor.max(texel.max(0.0));
        for texel in [
            -1.0,
            0.0,
            1.0e-9,
            0.01,
            0.019_999,
            0.02,
            0.020_001,
            0.25,
            1.0,
            1.0e9,
            f32::MIN_POSITIVE,
            f32::MAX,
        ] {
            assert_eq!(
                glsl(texel),
                crate::deferred::shadow_normal_offset(texel),
                "texel {texel}"
            );
        }
    }

    /// Item 23 L7: the GPU material must read the same authored detail
    /// properties as the software deferred path, instead of only ever seeing
    /// its hard-coded defaults.
    #[test]
    fn gpu_material_authors_detail_inputs_from_material_properties() {
        let mut material = Material::new("authored");
        material.set_property(
            crate::deferred::DETAIL_SCALE_PROPERTY,
            MaterialProperty::Vec2(Vec2::new(4.0, 2.0)),
        );
        material.set_property(
            crate::deferred::WRINKLE_STRENGTH_PROPERTY,
            MaterialProperty::Float(0.25),
        );

        let gpu = GpuMaterial::from_material(&material);
        assert_eq!(gpu.detail_scale, Vec2::new(4.0, 2.0));
        assert_eq!(gpu.wrinkle_strength, 0.25);
        // Texture ids are the renderer's, not the material's.
        assert_eq!((gpu.albedo, gpu.normal, gpu.surface, gpu.detail, gpu.wrinkle), (0, 0, 0, 0, 0));
    }

    /// Absent properties keep the neutral defaults the shader expects, and the
    /// surface scalars follow the material's own roughness/metallic.
    #[test]
    fn gpu_material_without_detail_properties_stays_neutral() {
        let material = Material::new("plain").with_roughness(0.3).with_metallic(0.7);
        let gpu = GpuMaterial::from_material(&material);
        assert_eq!(gpu.detail_scale, Vec2::ONE);
        assert_eq!(gpu.wrinkle_strength, 1.0);
        assert!((gpu.roughness - 0.3).abs() < 1e-6 && (gpu.metallic - 0.7).abs() < 1e-6);
    }

    /// A uniform `Float` scale applies to both axes (as on the software path),
    /// and hostile values sanitise instead of reaching the GL uniforms.
    #[test]
    fn gpu_material_accepts_uniform_scale_and_sanitizes_hostile_values() {
        let mut uniform = Material::new("uniform");
        uniform.set_property(crate::deferred::DETAIL_SCALE_PROPERTY, MaterialProperty::Float(3.0));
        assert_eq!(GpuMaterial::from_material(&uniform).detail_scale, Vec2::new(3.0, 3.0));

        let mut hostile = Material::new("hostile");
        hostile.set_property(
            crate::deferred::DETAIL_SCALE_PROPERTY,
            MaterialProperty::Vec2(Vec2::new(f32::NAN, f32::INFINITY)),
        );
        hostile.set_property(
            crate::deferred::WRINKLE_STRENGTH_PROPERTY,
            MaterialProperty::Float(f32::NAN),
        );
        let gpu = GpuMaterial::from_material(&hostile);
        assert_eq!(gpu.detail_scale, Vec2::ONE, "non-finite scales fall back to one");
        assert_eq!(gpu.wrinkle_strength, 0.0, "non-finite strength falls back to zero");

        let mut over = Material::new("over");
        over.set_property(crate::deferred::WRINKLE_STRENGTH_PROPERTY, MaterialProperty::Float(4.0));
        assert_eq!(GpuMaterial::from_material(&over).wrinkle_strength, 1.0);
    }

    /// Wave-16 F4: an overlay must be drawn with the *jittered* projection the
    /// deferred pass rendered with, never the camera's raw projection.
    ///
    /// `render_for_overlays` hands that matrix back by value, so no caller has
    /// to invert a view-projection to recover it (a stale cell plus an inverse
    /// is what made the old path wrong). This pins the property on the pure
    /// helper the two paths share: composing the returned projection with the
    /// view reproduces the frame's view-projection exactly, and using the raw
    /// projection instead would visibly shift the overlay.
    #[test]
    fn overlay_projection_carries_the_taa_jitter() {
        let view = Mat4::look_at(Vec3::new(3.0, 2.0, 6.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 16.0 / 9.0, 0.1, 100.0);
        let (width, height) = (1920.0f32, 1080.0f32);

        let jitter = taa_jitter(0);
        assert_ne!(jitter, Vec2::ZERO, "the TAA jitter is non-zero at frame 0");
        let jittered = jittered_projection(&projection, jitter, 1920, 1080);
        let frame_vp = jittered * view;

        for sample in [
            Vec3::new(0.5, -0.25, 0.75),
            Vec3::new(-4.0, 3.0, 9.0),
            Vec3::new(1.0, -2.0, 0.5),
        ] {
            let direct = frame_vp * Vec4::new(sample.x, sample.y, sample.z, 1.0);
            let composed = jittered * (view * Vec4::new(sample.x, sample.y, sample.z, 1.0));
            assert!(
                (direct.x - composed.x).abs() < 1e-3
                    && (direct.y - composed.y).abs() < 1e-3
                    && (direct.z - composed.z).abs() < 1e-3,
                "the overlay projection must compose to the frame VP at {sample:?}"
            );
        }

        // The raw projection is off by this frame's jitter: an overlay built
        // from it would be drawn a fraction of a pixel away from the image.
        let to_pixels = |matrix: Mat4| {
            let clip = matrix * Vec4::new(0.5, -0.25, 0.75, 1.0);
            (clip.x / clip.w * 0.5 * width, clip.y / clip.w * 0.5 * height)
        };
        let (jittered_x, jittered_y) = to_pixels(frame_vp);
        let (raw_x, raw_y) = to_pixels(projection * view);
        assert!(
            (jittered_x - raw_x).abs() > 1e-3 || (jittered_y - raw_y).abs() > 1e-3,
            "a raw overlay projection must not match the jittered frame"
        );
    }

    #[test]
    fn cube_faces_cover_each_axis_direction() {
        let position = Vec3::new(10.0, -4.0, 3.0);
        let faces = cube_face_view_projections(position, 0.1, 100.0);
        for (index, direction) in CUBE_FACE_DIRECTIONS.iter().enumerate() {
            assert_eq!(cube_face_for_direction(*direction), index);
            // A point straight down the face axis lands in the face centre.
            let point = position + *direction * 5.0;
            let clip = faces[index] * Vec4::new(point.x, point.y, point.z, 1.0);
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            assert!(
                ndc.x.abs() < 0.01 && ndc.y.abs() < 0.01,
                "face {index} centre ndc {ndc:?}"
            );
            assert!((-1.0..=1.0).contains(&ndc.z), "face {index} depth {ndc:?}");
        }
    }

    #[test]
    fn direction_picks_the_dominant_axis() {
        assert_eq!(cube_face_for_direction(Vec3::new(0.1, -3.0, 0.2)), 3);
        assert_eq!(cube_face_for_direction(Vec3::new(2.0, 1.0, 0.5)), 0);
        assert_eq!(cube_face_for_direction(Vec3::new(-1.0, 1.0, 2.5)), 4);
    }

    /// GL cube-map (s, t) for a direction, per the OpenGL specification.
    fn gl_cube_uv(direction: Vec3) -> (usize, f32, f32) {
        let (x, y, z) = (direction.x, direction.y, direction.z);
        let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
        if ax >= ay && ax >= az {
            if x >= 0.0 {
                (0, (-z / ax + 1.0) * 0.5, (-y / ax + 1.0) * 0.5)
            } else {
                (1, (z / ax + 1.0) * 0.5, (-y / ax + 1.0) * 0.5)
            }
        } else if ay >= az {
            if y >= 0.0 {
                (2, (x / ay + 1.0) * 0.5, (z / ay + 1.0) * 0.5)
            } else {
                (3, (x / ay + 1.0) * 0.5, (-z / ay + 1.0) * 0.5)
            }
        } else if z >= 0.0 {
            (4, (x / az + 1.0) * 0.5, (-y / az + 1.0) * 0.5)
        } else {
            (5, (-x / az + 1.0) * 0.5, (-y / az + 1.0) * 0.5)
        }
    }

    #[test]
    fn face_projections_match_the_gl_cubemap_convention() {
        let position = Vec3::new(1.0, 2.0, -3.0);
        let faces = cube_face_view_projections(position, 0.1, 100.0);
        // Probe directions around every face with asymmetric offsets, so a
        // vertically mirrored face cannot pass. `gl_cube_uv` returns the
        // specification's (s, t); t is an ordinary texture coordinate that
        // grows with the framebuffer's y axis (row 0 is t = 0), so the view
        // ndc maps to t as (ndc.y + 1) / 2 - not (1 - ndc.y) / 2.
        let mut probes = Vec::new();
        for (face, direction) in CUBE_FACE_DIRECTIONS.iter().enumerate() {
            let (right, up) = cube_face_axes(face);
            for (tx, ty) in [(0.0, 0.0), (0.0, 0.8), (0.25, 0.1), (-0.2, 0.3)] {
                probes.push((*direction + right * tx + up * ty).normalize());
            }
        }
        for direction in probes {
            let (face, s, t) = gl_cube_uv(direction);
            let point = position + direction * 4.0;
            let clip = faces[face] * Vec4::new(point.x, point.y, point.z, 1.0);
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            let u = (ndc.x + 1.0) * 0.5;
            let v = (ndc.y + 1.0) * 0.5;
            assert!(
                (u - s).abs() < 1.0e-3 && (v - t).abs() < 1.0e-3,
                "face {face} dir {direction:?}: gl ({s:.3},{t:.3}) ours ({u:.3},{v:.3})"
            );
        }
    }

    /// Deterministic palette: one distinct affine matrix per bone.
    fn synthetic_bones(count: usize) -> Vec<Mat4> {
        (0..count)
            .map(|bone| {
                let mut m = [0.0f32; 16];
                for (index, value) in m.iter_mut().enumerate() {
                    *value = (bone * 16 + index) as f32 * 0.125 - 3.0;
                }
                m[3] = 0.0;
                m[7] = 0.0;
                m[11] = 0.0;
                m[15] = 1.0;
                Mat4 { m }
            })
            .collect()
    }

    /// Mirrors the vertex shader:
    /// `texelFetch(u_bone_texture, ivec2(column, bone), 0)` per column.
    fn fetch_bone(texels: &[f32], bone: usize) -> Mat4 {
        let mut m = [0.0f32; 16];
        for column in 0..4 {
            let texel = (bone * 4 + column) * 4;
            m[column * 4..column * 4 + 4].copy_from_slice(&texels[texel..texel + 4]);
        }
        Mat4 { m }
    }

    /// Linear blend skinning of a point, the same weighted sum the shader
    /// builds for `skin`.
    fn skin_position(
        palette: &[Mat4],
        indices: [usize; 4],
        weights: [f32; 4],
        position: Vec3,
    ) -> Vec3 {
        let mut m = [0.0f32; 16];
        for (index, weight) in indices.iter().zip(weights) {
            for (slot, value) in palette[*index].m.iter().enumerate() {
                m[slot] += weight * value;
            }
        }
        Mat4 { m }.transform_point(position)
    }

    #[test]
    fn bone_texture_layout_round_trips_every_matrix() {
        let bones = synthetic_bones(MAX_TEXTURE_BONES);
        let texels = bone_palette_texels(&bones);
        // Four texels per bone, four floats per texel, one row per bone.
        assert_eq!(texels.len(), MAX_TEXTURE_BONES * 4 * 4);
        for (index, expected) in bones.iter().enumerate() {
            assert_eq!(fetch_bone(&texels, index), *expected, "bone {index}");
        }
        // The 227-bone GTA ped fits in the documented texture limit.
        assert_eq!(fetch_bone(&texels, 227), bones[227]);
        // Column 2 of bone 227 lives at texel (2, 227).
        let texel = (227 * 4 + 2) * 4;
        assert_eq!(&texels[texel..texel + 4], &bones[227].m[8..12]);
    }

    #[test]
    fn texture_skinning_matches_cpu_reference_past_64_bones() {
        let bones = synthetic_bones(100);
        let texels = bone_palette_texels(&bones);
        let fetched: Vec<Mat4> = (0..bones.len()).map(|bone| fetch_bone(&texels, bone)).collect();
        let indices = [3usize, 42, 77, 99];
        let weights = [0.1f32, 0.2, 0.3, 0.4];
        let position = Vec3::new(0.5, -1.5, 2.0);

        let reference = skin_position(&bones, indices, weights, position);
        let from_texture = skin_position(&fetched, indices, weights, position);
        assert!(
            (reference - from_texture).length() < 1.0e-3,
            "cpu {reference:?} texture {from_texture:?}"
        );
        // Clamping the indices to the 64-bone uniform range gives a different
        // pose, so this really exercises bones past the old limit.
        let clamped = skin_position(&bones[..MAX_GPU_BONES], [3, 42, 63, 63], weights, position);
        assert!((clamped - reference).length() > 1.0e-1);
    }

    #[test]
    fn pack_into_matches_the_allocating_bone_palette() {
        let bones = synthetic_bones(80);
        let mut scratch = vec![7.0f32; 3];
        pack_bone_palette_into(&bones, &mut scratch);
        assert_eq!(scratch, bone_palette_texels(&bones));
        // Reusing the buffer clears the previous, longer contents.
        pack_bone_palette_into(&bones[..5], &mut scratch);
        assert_eq!(scratch.len(), 5 * 16);
        assert_eq!(scratch, bone_palette_texels(&bones[..5]));
    }

    /// The palette comparison reports motion only when the pose the shader
    /// reads actually changed, and a NaN never compares equal to anything -
    /// not even to the identical NaN bits.
    #[test]
    fn bone_palette_comparison_is_exact_and_nan_is_never_equal() {
        let pose = [
            Mat4::IDENTITY,
            Mat4::rotation_z(0.3),
            Mat4::translation(Vec3::new(1.0, 2.0, 3.0)),
        ];
        // An identical palette is no motion at every covered count.
        for count in 0..=pose.len() {
            assert!(
                !bone_palette_changed(&pose, &pose, count),
                "identical pose reported motion at count {count}"
            );
        }
        // One changed entry is motion at and past its index, not before it.
        let mut moved = pose;
        moved[1] = Mat4::rotation_z(0.3000001);
        assert!(!bone_palette_changed(&pose, &moved, 1));
        assert!(bone_palette_changed(&pose, &moved, 2));
        assert!(bone_palette_changed(&pose, &moved, 3));
        // The previous palette is read exactly like the upload pads it:
        // missing entries are the identity, entries past bone_count are
        // never seen.
        assert!(!bone_palette_changed(&[Mat4::IDENTITY], &[], 1));
        assert!(bone_palette_changed(&[Mat4::rotation_x(0.5)], &[], 1));
        assert!(!bone_palette_changed(&pose[..1], &pose, 1));
        let mut longer = pose.to_vec();
        longer.push(Mat4::translation(Vec3::new(9.0, 9.0, 9.0)));
        assert!(!bone_palette_changed(&pose, &longer, pose.len()));
        // A NaN entry is always motion, even against its own bit pattern,
        // and one poisoned entry is enough.
        let nan = Mat4 { m: [f32::NAN; 16] };
        assert!(
            bone_palette_changed(&[nan], &[nan], 1),
            "NaN must never count as an unchanged pose"
        );
        assert!(bone_palette_changed(&[nan], &[Mat4::IDENTITY], 1));
        assert!(bone_palette_changed(&[Mat4::IDENTITY], &[nan], 1));
        let mut poisoned = pose;
        poisoned[2] = nan;
        assert!(bone_palette_changed(&pose, &poisoned, 3));
        // Signed zero is numerically equal but has different bits: the
        // policy only keeps the cycle on an exact match.
        let zero = Mat4 { m: [0.0; 16] };
        let negative_zero = Mat4 { m: [-0.0; 16] };
        assert_eq!(zero, negative_zero);
        assert!(bone_palette_changed(&[zero], &[negative_zero], 1));
    }

    /// The effective bone count is what the draw uploads: the palette length,
    /// the requested count and the uniform/texture limit, whichever is
    /// smallest - and the pose comparison covers exactly that range.
    #[test]
    fn bone_pose_comparison_covers_only_the_uploaded_range() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let bones = synthetic_bones(MAX_TEXTURE_BONES + 8);
        fn object<'a>(
            vertices: &'a [Vertex],
            indices: &'a [u32],
            bones: &'a [Mat4],
            bone_count: u32,
        ) -> GpuObject<'a> {
            GpuObject {
                vertices,
                indices,
                model: Mat4::IDENTITY,
                material: GpuMaterial::flat(0.5, 0.0),
                bones: Some(bones),
                bone_count,
            }
        }
        assert_eq!(effective_bone_count(&object(&vertices, &indices, &bones, 2)), 2);
        assert_eq!(
            effective_bone_count(&object(&vertices, &indices, &bones, u32::MAX)),
            MAX_TEXTURE_BONES
        );
        // Past the uniform limit the texture limit applies.
        assert_eq!(
            effective_bone_count(&object(&vertices, &indices, &bones[..100], 100)),
            100
        );
        // A changed bone the shader cannot address is not motion...
        let mut moved = bones.clone();
        moved[MAX_TEXTURE_BONES] = Mat4::rotation_z(1.0);
        let full = effective_bone_count(&object(&vertices, &indices, &bones, u32::MAX));
        assert!(!bone_palette_changed(&bones, &moved, full));
        // ...while one inside the uploaded range is.
        moved[MAX_TEXTURE_BONES - 1] = Mat4::rotation_z(1.0);
        assert!(bone_palette_changed(&bones, &moved, full));
        // No current palette means the previous one is never read.
        assert_eq!(effective_bone_count(&object(&vertices, &indices, &[], 0)), 0);
        assert_eq!(effective_bone_count(&object(&vertices, &indices, &bones, 0)), 0);
    }

    /// A previous palette equal to the current pose is not tracked motion,
    /// so the exact-cycle TAA accumulation stays enabled; a changed pose, a
    /// previous model or a NaN palette is. The existing presence-only pins are
    /// unchanged for a real pose change.
    #[test]
    fn frame_motion_requires_a_changed_pose() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let bones = [Mat4::IDENTITY, Mat4::rotation_z(0.4)];
        fn history<'a>(
            vertices: &'a [Vertex],
            indices: &'a [u32],
            bones: &'a [Mat4],
            previous: Option<&'a [Mat4]>,
        ) -> GpuObjectHistory<'a> {
            let mut entry = GpuObjectHistory::new(GpuObject {
                vertices,
                indices,
                model: Mat4::IDENTITY,
                material: GpuMaterial::flat(0.5, 0.0),
                bones: Some(bones),
                bone_count: bones.len() as u32,
            });
            entry.previous_bones = previous;
            entry
        }
        let none: &[GpuInstancedObject] = &[];
        // Unchanged pose: the cycle may continue.
        let still = [history(&vertices, &indices, &bones, Some(&bones))];
        assert!(!frame_has_tracked_motion(&still[..], none));
        // Changed pose: motion.
        let moved_bones = [Mat4::IDENTITY, Mat4::rotation_z(0.5)];
        let moved = [history(&vertices, &indices, &bones, Some(&moved_bones))];
        assert!(frame_has_tracked_motion(&moved[..], none));
        // A previous model that differs is motion (an equal one is not: see
        // `stationary_tracked_object_keeps_the_cycle_mean`).
        let mut with_model = history(&vertices, &indices, &bones, Some(&bones));
        with_model.previous_model = Some(Mat4::translation(Vec3::new(0.5, 0.0, 0.0)));
        let with_model = [with_model];
        assert!(frame_has_tracked_motion(&with_model[..], none));
        // A previous palette for an object with no current palette is never
        // read by the draw, so it is not motion either.
        let unskinned = [GpuObjectHistory::new(GpuObject {
            vertices: &vertices,
            indices: &indices,
            model: Mat4::IDENTITY,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        })
        .with_previous_bones(&bones)];
        assert!(!frame_has_tracked_motion(&unskinned[..], none));
        // Hostile: an unchanged NaN palette is still motion.
        let nan = [Mat4 { m: [f32::NAN; 16] }];
        let poisoned = [history(&vertices, &indices, &nan, Some(&nan))];
        assert!(frame_has_tracked_motion(&poisoned[..], none));
    }

    /// A tracked object whose previous model equals its current one did not
    /// move: it is a static image, so the exact-cycle accumulation must stay
    /// enabled. Before the bitwise model comparison the mere presence of a
    /// previous model forced the EMA path and lost the exact cycle mean.
    #[test]
    fn stationary_tracked_object_keeps_the_cycle_mean() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let model = Mat4::translation(Vec3::new(1.0, 2.0, 3.0));
        let object = |model: Mat4| GpuObject {
            vertices: &vertices,
            indices: &indices,
            model,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        };
        let mut stationary = GpuObjectHistory::new(object(model));
        stationary.previous_model = Some(model);
        let stationary = [stationary];
        let none: &[GpuInstancedObject] = &[];
        assert!(
            !frame_has_tracked_motion(&stationary[..], none),
            "a stationary tracked object must keep the cycle mean"
        );
        // A moved model is motion and takes the EMA path instead.
        let mut moved = GpuObjectHistory::new(object(Mat4::translation(Vec3::new(1.0, 2.0, 3.5))));
        moved.previous_model = Some(model);
        assert!(frame_has_tracked_motion(&[moved][..], none));
        // The same bitwise policy as the bone palette: signed zero differs
        // numerically-equal bits, and a NaN is always motion.
        let zero = Mat4 { m: [0.0; 16] };
        let negative_zero = Mat4 { m: [-0.0; 16] };
        assert_eq!(zero, negative_zero);
        let mut signed_zero = GpuObjectHistory::new(object(zero));
        signed_zero.previous_model = Some(negative_zero);
        assert!(frame_has_tracked_motion(&[signed_zero][..], none));
        let nan = Mat4 { m: [f32::NAN; 16] };
        let mut poisoned = GpuObjectHistory::new(object(nan));
        poisoned.previous_model = Some(nan);
        assert!(frame_has_tracked_motion(&[poisoned][..], none));

        // The gate the cycle path hangs on: a stationary tracked object keeps
        // it, any tracked motion (or a camera change) drops it.
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 8.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.5, 0.1, 100.0);
        assert!(taa_cycle_allowed(true, false, &view, &view, &projection, &projection));
        assert!(!taa_cycle_allowed(true, true, &view, &view, &projection, &projection));
        assert!(!taa_cycle_allowed(false, false, &view, &view, &projection, &projection));
        assert!(!taa_cycle_allowed(
            true,
            false,
            &view,
            &view,
            &projection,
            &Mat4::orthographic(-5.0, 5.0, -5.0, 5.0, 0.1, 100.0)
        ));

        // And the mean it keeps is exact: one full cycle of distinct phase
        // colours accumulates to their uniform mean.
        let phases: Vec<Vec3> = (0..TAA_JITTER_FRAMES)
            .map(|phase| {
                Vec3::new(
                    phase as f32 * 0.1,
                    1.0 - phase as f32 * 0.05,
                    (phase % 3) as f32,
                )
            })
            .collect();
        let (mut running, mut count) = (Vec3::ZERO, 0.0f32);
        for phase in &phases {
            (running, count) = cycle_accumulate(running, count, *phase, TAA_JITTER_FRAMES);
        }
        let mean = phases
            .iter()
            .fold(Vec3::ZERO, |sum, phase| sum + *phase)
            / phases.len() as f32;
        assert!(
            (running - mean).length() < 1.0e-5,
            "the cycle mean drifted: {running:?} vs {mean:?}"
        );
        assert_eq!(cycle_weight(count, TAA_JITTER_FRAMES), 1.0);
        let resolved = resolve_cycle(Vec3::splat(9.0), running, count, TAA_JITTER_FRAMES);
        assert!(
            (resolved - mean).length() < 1.0e-5,
            "the last phase must resolve to the cycle mean: {resolved:?} vs {mean:?}"
        );
    }

    /// A stationary instanced batch keeps the exact-cycle TAA mean: the
    /// previous instance slice is compared bitwise against the batch's
    /// current matrices, exactly like the model and bone transforms. Before
    /// the bitwise instance comparison the mere presence of a previous slice
    /// forced the EMA path and lost the cycle mean.
    #[test]
    fn stationary_instances_keep_the_cycle_mean() {
        let batch = InstancedMeshBatch::new();
        let make = || GpuInstancedObject {
            batch: &batch,
            material: GpuMaterial::flat(0.5, 0.0),
        };
        // The batch cannot be submitted without a GL context, so this frame
        // supplies both instance slices directly; the trait's default
        // `current_instances` reads the same accessor from a real batch.
        struct TestInstancedFrame<'a> {
            instanced: GpuInstancedObject<'a>,
            current: &'a [Mat4],
            previous: Option<&'a [Mat4]>,
        }
        impl<'a> InstancedFrame for TestInstancedFrame<'a> {
            fn batch_count(&self) -> usize {
                1
            }
            fn instanced(&self, _index: usize) -> &GpuInstancedObject<'_> {
                &self.instanced
            }
            fn previous_instances(&self, _index: usize) -> Option<&[Mat4]> {
                self.previous
            }
            fn current_instances(&self, _index: usize) -> &[Mat4] {
                self.current
            }
        }

        let no_objects: &[GpuObject] = &[];
        let transforms = [
            Mat4::IDENTITY,
            Mat4::translation(Vec3::new(1.0, 0.0, 0.0)),
            Mat4::rotation_y(0.25),
        ];
        // Equal previous slice: nothing moved, the cycle may continue.
        let stationary = TestInstancedFrame {
            instanced: make(),
            current: &transforms,
            previous: Some(&transforms),
        };
        assert!(
            !frame_has_tracked_motion(no_objects, &stationary),
            "a stationary instanced batch must keep the cycle mean"
        );
        // One changed matrix is motion and takes the EMA path.
        let mut moved_transforms = transforms;
        moved_transforms[1] = Mat4::translation(Vec3::new(1.5, 0.0, 0.0));
        let moved = TestInstancedFrame {
            instanced: make(),
            current: &transforms,
            previous: Some(&moved_transforms),
        };
        assert!(frame_has_tracked_motion(no_objects, &moved));
        // The same bitwise policy as the model and bone comparisons: signed
        // zero differs although numerically equal, and a NaN is always
        // motion even against the identical NaN bit pattern.
        let zero = [Mat4 { m: [0.0; 16] }];
        let negative_zero = [Mat4 { m: [-0.0; 16] }];
        assert_eq!(zero, negative_zero);
        let signed_zero = TestInstancedFrame {
            instanced: make(),
            current: &zero,
            previous: Some(&negative_zero),
        };
        assert!(frame_has_tracked_motion(no_objects, &signed_zero));
        let nan = [Mat4 { m: [f32::NAN; 16] }];
        let poisoned = TestInstancedFrame {
            instanced: make(),
            current: &nan,
            previous: Some(&nan),
        };
        assert!(frame_has_tracked_motion(no_objects, &poisoned));
        // A previous slice that does not line up with the current matrices
        // is never read as "unchanged".
        let mismatched = TestInstancedFrame {
            instanced: make(),
            current: &transforms,
            previous: Some(&transforms[..2]),
        };
        assert!(frame_has_tracked_motion(no_objects, &mismatched));
        // Without a previous slice the batch is the plain camera-only path.
        let plain = TestInstancedFrame {
            instanced: make(),
            current: &transforms,
            previous: None,
        };
        assert!(!frame_has_tracked_motion(no_objects, &plain));

        // The gate the cycle path hangs on: stationary instances keep it,
        // any instance motion drops it.
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 8.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.5, 0.1, 100.0);
        assert!(taa_cycle_allowed(
            true,
            frame_has_tracked_motion(no_objects, &stationary),
            &view,
            &view,
            &projection,
            &projection
        ));
        assert!(!taa_cycle_allowed(
            true,
            frame_has_tracked_motion(no_objects, &moved),
            &view,
            &view,
            &projection,
            &projection
        ));
    }

    /// Under an orthographic projection `clip.w` is a constant 1, so the
    /// w-only guards accept a point behind the camera; the clip volume test
    /// on `clip.z` is what rejects it.
    #[test]
    fn ortho_motion_validation_rejects_a_behind_camera_point() {
        let eye = Vec3::new(0.0, 0.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let projection = Mat4::orthographic(-5.0, 5.0, -5.0, 5.0, 0.1, 100.0);
        let previous = projection * view;
        // 12 units behind the camera, but inside the orthographic x/y box.
        let behind = Vec3::new(0.0, 0.0, 20.0);
        let clip = previous * Vec4::new(behind.x, behind.y, behind.z, 1.0);
        assert!(
            (clip.w - 1.0).abs() < 1.0e-6,
            "an orthographic projection keeps w constant: {clip:?}"
        );
        assert!(
            clip.z.abs() > clip.w,
            "the point is outside the clip volume: {clip:?}"
        );
        assert!(
            reproject_previous(&previous, behind).is_none(),
            "a behind-camera point must not reproject under an orthographic projection"
        );
        // The same point is already rejected under a perspective projection,
        // by the sign of w: the fix must not change that path.
        let perspective = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0) * view;
        assert!(reproject_previous(&perspective, behind).is_none());
        // The projection kind is read from the last row, exactly: a point in
        // front has a unit xyz row under perspective and a zero one under
        // ortho (the w entry alone would misclassify the perspective case,
        // whose m[15] is the eye's z).
        assert!(orthographic_projection(&previous));
        assert!(!orthographic_projection(&perspective));

        // The resolve's whole acceptance, not just reprojection. Under ortho
        // a fragment behind the camera has w = 1 and a finite previous
        // position, so the w-only rule accepted it.
        let inv_resolution = Vec2::new(1.0 / 320.0, 1.0 / 240.0);
        // Document the defect: the old rule's inputs all passed - positive w
        // and a mirrored UV inside the screen.
        let old_uv = Vec2::new(clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5);
        assert!(clip.w > 0.0);
        assert!((0.0..=1.0).contains(&old_uv.x) && (0.0..=1.0).contains(&old_uv.y));
        assert!(
            !motion_history_accepts(
                &previous,
                behind,
                Some(behind),
                clip.w,
                old_uv,
                inv_resolution
            ),
            "a behind-camera fragment must not accept history"
        );

        // Object-motion branch: the fragment is in front, the surface stored
        // at the pixel its vector names is behind the camera. The w-only rule
        // accepts it (both w are 1); the clip volume does not.
        let front = Vec3::new(0.0, 0.0, 0.0);
        let front_clip = previous * Vec4::new(front.x, front.y, front.z, 1.0);
        let expected = Vec2::new(
            front_clip.x / front_clip.w * 0.5 + 0.5,
            front_clip.y / front_clip.w * 0.5 + 0.5,
        );
        // Three pixels away from the camera reprojection: the vector is an
        // object vector, not the camera-only one.
        let object_uv = Vec2::new(expected.x + 3.0 * inv_resolution.x, expected.y);
        let behind_clip = previous * Vec4::new(behind.x, behind.y, behind.z, 1.0);
        assert!(behind_clip.w > 0.0 && (behind_clip.w - front_clip.w).abs() <= 0.05);
        assert!(
            !motion_history_accepts(
                &previous,
                front,
                Some(behind),
                front_clip.w,
                object_uv,
                inv_resolution
            ),
            "a surface behind the camera must not validate an object vector"
        );
        // ...while the same pixel holding the same surface still accepts.
        assert!(motion_history_accepts(
            &previous,
            front,
            Some(Vec3::new(0.5, 0.0, 0.0)),
            front_clip.w,
            object_uv,
            inv_resolution
        ));

        // The shader really carries the tested expressions.
        for line in [
            "return clip.w > 0.0 && abs(clip.z) <= clip.w;",
            "return length(vec3(u_prev_view_proj[0].w, u_prev_view_proj[1].w, u_prev_view_proj[2].w)) < 0.5;",
            "if (clip_in_view(clip)) {",
            "accept = clip_in_view(previous_clip) && depth_agrees;",
        ] {
            assert!(
                TAA_FRAGMENT.contains(line),
                "the resolve no longer contains `{line}`"
            );
        }
    }

    /// The projection-kind classifier must test the matrix's last row, not its
    /// translation column. For a column-major `mat4`, `clip.w` is
    /// `m[3]*x + m[7]*y + m[11]*z + m[15]` - the dot with the last row - so `w`
    /// is constant exactly when that row's xyz part is zero, which is what
    /// "orthographic" means to the resolve. Column 3 (`m[12..=14]`) is the
    /// clip-space image of the origin and depends on the eye and the depth
    /// range: at eye z=8 an orthographic far=100 projection reads 0.84 there
    /// (the measured misclassification: 47,306 px of leaked history in the
    /// ortho parity scene) and far=20 reads 0.21, which is why the shipped
    /// scene happened to pass. The perspective row is a unit vector at any eye.
    #[test]
    fn projection_kind_reads_the_last_row_not_the_translation_column() {
        let eye = Vec3::new(0.0, 0.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let column = |m: &Mat4| Vec3::new(m.m[12], m.m[13], m.m[14]).length();
        let row = |m: &Mat4| Vec3::new(m.m[3], m.m[7], m.m[11]).length();

        // The measured failing case: the ortho parity view volume at far=100.
        let deep_ortho = Mat4::orthographic(-8.0, 8.0, -6.0, 6.0, 0.1, 100.0) * view;
        assert!(orthographic_projection(&deep_ortho));
        assert!(
            row(&deep_ortho) < 1.0e-6,
            "an ortho last row is exactly (0, 0, 0, 1): {deep_ortho:?}"
        );
        assert!(
            column(&deep_ortho) > 0.5,
            "the translation column is directionless here: {}",
            column(&deep_ortho)
        );
        // far=20 is the shipped scene: the column test only passed by accident.
        let shipped_ortho = Mat4::orthographic(-8.0, 8.0, -6.0, 6.0, 0.1, 20.0) * view;
        assert!(orthographic_projection(&shipped_ortho));
        assert!(column(&shipped_ortho) < 0.5);

        // A perspective view-projection stays perspective at any eye, including
        // the origin, where column 3 is only the depth translation (0.2) and the
        // column rule would call it orthographic.
        let perspective = Mat4::perspective(60f32.to_radians(), 4.0 / 3.0, 0.1, 200.0);
        for eye in [Vec3::ZERO, eye] {
            let view = Mat4::look_at(eye, Vec3::new(0.0, 0.0, -1.0), Vec3::UP);
            let view_projection = perspective * view;
            assert!(!orthographic_projection(&view_projection));
            assert!((row(&view_projection) - 1.0).abs() < 1.0e-5);
        }
        let at_origin =
            perspective * Mat4::look_at(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::UP);
        assert!(
            column(&at_origin) < 0.5,
            "column {} would flip the old rule the other way",
            column(&at_origin)
        );
    }

    /// The measured leak (47,306 px): at far=100 the old column classifier
    /// said "perspective", so the resolve validated the tracked-vector branch
    /// on `clip.w` - a constant 1 under ortho - and accepted the wall's
    /// settled history for a quad that came from behind the camera. The row
    /// classifier takes the ortho branch, which compares view depths and
    /// rejects the 6-unit gap. This pins the decision, not the GPU run: the
    /// parity scene itself is fixed at far=20 in `src/bin/benchmark.rs`.
    #[test]
    fn ortho_far_100_resolve_rejects_history_from_behind_the_camera() {
        let eye = Vec3::new(0.0, 0.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let previous = Mat4::orthographic(-8.0, 8.0, -6.0, 6.0, 0.1, 100.0) * view;
        assert!(orthographic_projection(&previous));
        let inv_resolution = Vec2::new(1.0 / 640.0, 1.0 / 480.0);
        // The crossing frame: the quad is at z=4 now; last frame it was behind
        // the camera at z=12. The pixel its vector names holds the wall at
        // z=-2 (a valid, in-volume surface).
        let current = Vec3::new(0.0, 0.0, 4.0);
        let previous_world = Vec3::new(0.0, 0.0, 12.0);
        let wall = Vec3::new(0.0, 0.0, -2.0);
        let current_clip = previous * Vec4::new(current.x, current.y, current.z, 1.0);
        let wall_clip = previous * Vec4::new(wall.x, wall.y, wall.z, 1.0);
        assert!(clip_in_view(current_clip));
        assert!(clip_in_view(wall_clip));
        // Object vector: three pixels off the camera reprojection.
        let expected = Vec2::new(
            current_clip.x / current_clip.w * 0.5 + 0.5,
            current_clip.y / current_clip.w * 0.5 + 0.5,
        );
        let object_uv = Vec2::new(expected.x + 3.0 * inv_resolution.x, expected.y);
        // The view-depth gap the row rule sees: the quad is 4 in front, the
        // wall 10, so 6 units - far past the 0.08 tolerance.
        let gap = (view_depth(&previous, wall_clip) - view_depth(&previous, current_clip)).abs();
        assert!(gap > 1.0, "unexpected depth gap {gap}");
        assert!(
            !motion_history_accepts(&previous, current, Some(wall), 1.0, object_uv, inv_resolution),
            "the wall's history must not validate a fragment that came from behind the camera"
        );
        // The old classifier's perspective branch compared w (both 1) and
        // accepted - the leak. Reproduce exactly that decision:
        let tolerance = 0.05f32.max(0.02 * 1.0);
        let perspective_branch_accepts =
            clip_in_view(wall_clip) && (1.0 - wall_clip.w).abs() <= tolerance;
        assert!(
            perspective_branch_accepts,
            "the w-based branch is the leak this test pins against"
        );
        // The previous world position is genuinely outside the previous clip
        // volume: the vector should never have been treated as a valid one.
        let previous_clip =
            previous * Vec4::new(previous_world.x, previous_world.y, previous_world.z, 1.0);
        assert!(!clip_in_view(previous_clip));
    }

    /// The ortho view depth the resolve compares is the exact distance past
    /// the near plane, not a value shifted by the eye: with `near = 0` a wall
    /// 10 in front reads exactly 10, with any near it is off by exactly that
    /// near, a front point is positive (the pre-fix formula reported the
    /// parity quad at z=4 as -4), and differences are exact for any view
    /// orientation (the pre-fix formula scaled them by 1/|forward.z|).
    #[test]
    fn ortho_view_depth_is_exact_up_to_the_near_plane() {
        let eye = Vec3::new(0.0, 0.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let wall = Vec3::new(0.0, 0.0, -2.0);
        let quad = Vec3::new(0.0, 0.0, 4.0);
        let behind = Vec3::new(0.0, 0.0, 12.0);
        let clip =
            |matrix: &Mat4, point: Vec3| *matrix * Vec4::new(point.x, point.y, point.z, 1.0);
        let true_depth = |point: Vec3| -(view * Vec4::new(point.x, point.y, point.z, 1.0)).z;

        // near = 0: the near plane is the camera plane, so the recovered depth
        // is the true distance from the camera.
        let projection = Mat4::orthographic(-8.0, 8.0, -6.0, 6.0, 0.0, 20.0);
        let previous = projection * view;
        assert!(orthographic_projection(&previous));
        assert!((view_depth(&previous, clip(&previous, wall)) - 10.0).abs() < 1.0e-5);
        assert!((view_depth(&previous, clip(&previous, wall)) - true_depth(wall)).abs() < 1.0e-5);

        // near = 0.1: shifted by exactly the near plane, independent of the
        // eye and of the depth range.
        let projection = Mat4::orthographic(-8.0, 8.0, -6.0, 6.0, 0.1, 20.0);
        let previous = projection * view;
        for point in [wall, quad] {
            let depth = view_depth(&previous, clip(&previous, point));
            assert!(
                (depth - (true_depth(point) - 0.1)).abs() < 1.0e-4,
                "{point:?}: {depth} should be {}",
                true_depth(point) - 0.1
            );
            assert!(
                depth > 0.0,
                "a point in front must be positive: {point:?} -> {depth}"
            );
        }
        // Differences between samples are exact (the TAA resolve only uses
        // those): the wall-to-quad gap is the true 6.
        let gap = view_depth(&previous, clip(&previous, wall))
            - view_depth(&previous, clip(&previous, quad));
        assert!((gap - (true_depth(wall) - true_depth(quad))).abs() < 1.0e-4);
        // Behind the camera is negative.
        assert!(view_depth(&previous, clip(&previous, behind)) < 0.0);

        // A tilted view: differences stay exact. The pre-fix formula divided
        // them by the forward axis's z, so it only matched for a z-aligned
        // camera.
        let tilted_view = Mat4::look_at(Vec3::new(3.0, 4.0, 8.0), Vec3::ZERO, Vec3::UP);
        let tilted = projection * tilted_view;
        assert!(orthographic_projection(&tilted));
        let a = Vec3::new(0.4, -0.2, 0.0);
        let b = Vec3::new(-1.0, 0.5, -3.0);
        let true_gap = -(tilted_view * Vec4::new(a.x, a.y, a.z, 1.0)).z
            + (tilted_view * Vec4::new(b.x, b.y, b.z, 1.0)).z;
        let recovered =
            view_depth(&tilted, clip(&tilted, a)) - view_depth(&tilted, clip(&tilted, b));
        assert!(
            (recovered - true_gap).abs() < 1.0e-3,
            "tilted-view gap {recovered} should be {true_gap}"
        );
    }

    /// When the projection itself is available, the depth is the true signed
    /// distance from the camera for both projection kinds: the wall 10 in
    /// front reads 10, a point 4 behind reads -4, and the perspective path
    /// stays `clip.w` bit for bit from both helpers.
    #[test]
    fn view_depth_in_projection_is_the_true_camera_distance() {
        let eye = Vec3::new(0.0, 0.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let projection = Mat4::orthographic(-8.0, 8.0, -6.0, 6.0, 0.1, 20.0);
        let view_projection = projection * view;
        let wall = Vec3::new(0.0, 0.0, -2.0);
        let behind = Vec3::new(0.0, 0.0, 12.0);
        let clip =
            |matrix: &Mat4, point: Vec3| *matrix * Vec4::new(point.x, point.y, point.z, 1.0);
        // The package's pin: the wall at z=-2 with the eye at z=8 is 10 in
        // front, and a point behind the camera is negative.
        assert!(
            (view_depth_in_projection(&projection, clip(&view_projection, wall)) - 10.0).abs()
                < 1.0e-5
        );
        assert!(view_depth_in_projection(&projection, clip(&view_projection, behind)) < 0.0);
        // This is the camera-space z through the inverse projection, negated,
        // at every point and not just on the axis.
        for point in [wall, Vec3::new(0.4, -0.2, 0.0), behind] {
            let expected = -(view * Vec4::new(point.x, point.y, point.z, 1.0)).z;
            let depth = view_depth_in_projection(&projection, clip(&view_projection, point));
            assert!(
                (depth - expected).abs() < 1.0e-4,
                "{point:?}: {depth} vs {expected}"
            );
        }
        // Perspective is unchanged: exactly clip.w, bit for bit, from both
        // helpers.
        let perspective = Mat4::perspective(60f32.to_radians(), 4.0 / 3.0, 0.1, 200.0);
        let previous = perspective * view;
        for point in [wall, Vec3::new(0.4, -0.2, 0.0), behind] {
            let clip = clip(&previous, point);
            assert_eq!(view_depth_in_projection(&perspective, clip), clip.w);
            assert_eq!(view_depth(&previous, clip), clip.w);
        }
    }

    #[test]
    fn taa_jitter_stays_sub_pixel_and_deterministic() {
        let first: Vec<Vec2> = (0..TAA_JITTER_FRAMES).map(taa_jitter).collect();
        let second: Vec<Vec2> = (0..TAA_JITTER_FRAMES).map(taa_jitter).collect();
        assert_eq!(first, second, "the jitter sequence must be deterministic");
        for (frame, jitter) in first.iter().enumerate() {
            assert!(
                jitter.x.abs() <= 0.5 && jitter.y.abs() <= 0.5,
                "frame {frame} jitters more than half a pixel: {jitter:?}"
            );
            assert!(
                jitter.x != 0.0 || jitter.y != 0.0,
                "frame {frame} repeats the centre sample"
            );
        }
        // Both axes move in both directions, and every sample is distinct.
        assert!(first.iter().any(|j| j.x > 0.0) && first.iter().any(|j| j.x < 0.0));
        assert!(first.iter().any(|j| j.y > 0.0) && first.iter().any(|j| j.y < 0.0));
        for i in 0..first.len() {
            for j in i + 1..first.len() {
                assert_ne!(first[i], first[j], "frames {i} and {j} share a sample");
            }
        }
        // The sequence is periodic.
        assert_eq!(taa_jitter(0), taa_jitter(TAA_JITTER_FRAMES));
        // Halton radical inverses stay in [0, 1).
        for index in 0..64 {
            for base in [2, 3] {
                let value = halton(index, base);
                assert!((0.0..1.0).contains(&value), "halton({index}, {base}) = {value}");
            }
        }
    }

    #[test]
    fn taa_jitter_shifts_the_projection_by_sub_pixel_amounts() {
        fn ndc(matrix: &Mat4, point: Vec3) -> Vec2 {
            let clip = *matrix * Vec4::new(point.x, point.y, point.z, 1.0);
            Vec2::new(clip.x / clip.w, clip.y / clip.w)
        }
        let jitter = Vec2::new(0.25, -0.5);
        let expected = Vec2::new(jitter.x * 2.0 / 800.0, jitter.y * 2.0 / 600.0);
        for projection in [
            Mat4::perspective(60f32.to_radians(), 4.0 / 3.0, 0.1, 100.0),
            Mat4::orthographic(-5.0, 5.0, -5.0, 5.0, 0.1, 100.0),
        ] {
            let jittered = jittered_projection(&projection, jitter, 800, 600);
            // The NDC shift is constant across depths for both projection
            // kinds (the offset scales with clip.w).
            for point in [Vec3::new(0.3, -0.2, -2.0), Vec3::new(-1.0, 0.5, -7.0)] {
                let plain = ndc(&projection, point);
                let shifted = ndc(&jittered, point);
                assert!((shifted.x - plain.x - expected.x).abs() < 1.0e-5);
                assert!((shifted.y - plain.y - expected.y).abs() < 1.0e-5);
            }
            // Zero jitter is the identity.
            assert_eq!(jittered_projection(&projection, Vec2::ZERO, 800, 600), projection);
        }
    }

    #[test]
    fn taa_reprojects_a_synthetic_frame() {
        let eye = Vec3::new(0.0, 0.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.5, 0.1, 100.0);
        let previous = jittered_projection(&projection, taa_jitter(3), 320, 240) * view;
        let current = jittered_projection(&projection, taa_jitter(4), 320, 240) * view;
        let world = Vec3::new(0.4, -0.2, 0.0);

        // Reprojection returns exactly where the previous frame drew the point.
        let clip = previous * Vec4::new(world.x, world.y, world.z, 1.0);
        let expected = Vec2::new(clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5);
        let reprojected = reproject_previous(&previous, world).expect("visible point");
        assert!((reprojected.x - expected.x).abs() < 1.0e-5);
        assert!((reprojected.y - expected.y).abs() < 1.0e-5);

        // The jitter moves it relative to the unjittered frame, which is the
        // whole point of jittered reprojection.
        let unjittered = reproject_previous(&(projection * view), world).unwrap();
        assert!(
            (reprojected.x - unjittered.x).abs() > 1.0e-5
                || (reprojected.y - unjittered.y).abs() > 1.0e-5
        );
        // The current frame's own projection is also in front of the camera.
        assert!(reproject_previous(&current, world).is_some());

        // Behind the camera and outside the frustum have no history.
        assert!(reproject_previous(&previous, Vec3::new(0.0, 0.0, 20.0)).is_none());
        assert!(reproject_previous(&previous, Vec3::new(500.0, 0.0, 0.0)).is_none());
    }

    #[test]
    fn motion_vectors_agree_with_position_reprojection() {
        let resolution = Vec2::new(320.0, 240.0);
        let inv_resolution = Vec2::new(1.0 / resolution.x, 1.0 / resolution.y);
        let view = Mat4::look_at(Vec3::new(0.3, -0.2, 8.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 4.0 / 3.0, 0.1, 100.0);
        let previous = jittered_projection(&projection, taa_jitter(5), 320, 240) * view;
        let current = jittered_projection(&projection, taa_jitter(6), 320, 240) * view;
        for world in [
            Vec3::new(0.4, -0.2, 0.0),
            Vec3::new(-1.5, 0.7, -3.0),
            Vec3::new(2.0, 1.0, 1.5),
        ] {
            // The current frame draws the point at this UV...
            let clip = current * Vec4::new(world.x, world.y, world.z, 1.0);
            let uv = Vec2::new(clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5);
            // ...and the motion vector must take it to the previous frame's UV.
            let (velocity, previous_w) =
                motion_vector(&previous, &current, world, resolution).expect("visible");
            assert!(previous_w > 0.0);
            let reprojected = reproject_with_velocity(uv, velocity, inv_resolution)
                .expect("previous position on screen");
            let expected = reproject_previous(&previous, world).expect("visible before");
            assert!((reprojected.x - expected.x).abs() < 1.0e-5);
            assert!((reprojected.y - expected.y).abs() < 1.0e-5);
        }
        // A static camera produces exactly zero motion.
        let (still, _) = motion_vector(&current, &current, Vec3::new(0.4, -0.2, 0.0), resolution)
            .expect("visible");
        assert_eq!(still, Vec2::ZERO);
        // Behind the previous camera there is no valid previous pixel.
        assert!(motion_vector(&previous, &current, Vec3::new(0.0, 0.0, 20.0), resolution).is_none());
        // A reprojection that leaves the screen is rejected like the shader.
        assert!(reproject_with_velocity(Vec2::new(0.5, 0.5), Vec2::new(1000.0, 0.0), inv_resolution)
            .is_none());
    }

    /// Under an orthographic projection `clip.w` is a constant 1, so a
    /// w-only guard accepts a point behind the camera and emits a mirrored
    /// vector; the clip-volume test on `clip.z` is what rejects it, on the
    /// previous and the current clip alike.
    #[test]
    fn ortho_motion_vector_rejects_a_behind_camera_point() {
        let resolution = Vec2::new(320.0, 240.0);
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 8.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::orthographic(-5.0, 5.0, -5.0, 5.0, 0.1, 100.0);
        let view_projection = projection * view;
        let front = Vec3::new(0.0, 0.0, 0.0);
        // 12 units behind the camera, but inside the orthographic x/y box.
        let behind = Vec3::new(0.0, 0.0, 20.0);
        let behind_clip = view_projection * Vec4::new(behind.x, behind.y, behind.z, 1.0);
        assert!(
            (behind_clip.w - 1.0).abs() < 1.0e-6,
            "an orthographic projection keeps w constant: {behind_clip:?}"
        );
        assert!(
            behind_clip.z.abs() > behind_clip.w,
            "the point is outside the clip volume: {behind_clip:?}"
        );
        // The w-only guard accepted it: the mirrored NDC is finite and lands
        // on screen, which is exactly why w alone cannot be the test.
        let mirrored = Vec2::new(
            behind_clip.x / behind_clip.w * 0.5 + 0.5,
            behind_clip.y / behind_clip.w * 0.5 + 0.5,
        );
        assert!((0.0..=1.0).contains(&mirrored.x) && (0.0..=1.0).contains(&mirrored.y));

        // Behind in both frames...
        assert_eq!(
            motion_vector(&view_projection, &view_projection, behind, resolution),
            None,
            "a behind-camera point must not produce a motion vector"
        );
        // ...and behind in only one of them: each clip is tested.
        assert_eq!(
            motion_vector_between(
                &view_projection,
                &view_projection,
                behind,
                front,
                resolution
            ),
            None,
            "a behind-camera previous point must not produce a motion vector"
        );
        assert_eq!(
            motion_vector_between(
                &view_projection,
                &view_projection,
                front,
                behind,
                resolution
            ),
            None,
            "a behind-camera current point must not produce a motion vector"
        );
        // A point in front of both cameras still produces its vector.
        let (velocity, previous_w) =
            motion_vector(&view_projection, &view_projection, front, resolution)
                .expect("a point in front of the camera");
        assert_eq!(velocity, Vec2::ZERO);
        assert!((previous_w - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn taa_history_is_clamped_to_the_current_neighbourhood() {
        let minimum = Vec3::new(0.1, 0.2, 0.3);
        let maximum = Vec3::new(0.5, 0.6, 0.7);
        // Ghosted history outside the box snaps to its nearest edge.
        assert_eq!(
            clamp_history(Vec3::new(0.9, 0.0, 0.4), minimum, maximum),
            Vec3::new(0.5, 0.2, 0.4)
        );
        // In-range history passes through untouched.
        let inside = Vec3::new(0.2, 0.3, 0.4);
        assert_eq!(clamp_history(inside, minimum, maximum), inside);
    }

    #[test]
    fn non_finite_colors_never_survive_the_history() {
        let fallback = Vec3::new(1.0, 0.5, 0.25);
        assert_eq!(
            sanitize_color(Vec3::new(f32::NAN, 0.0, 0.0), fallback),
            fallback
        );
        assert_eq!(sanitize_color(Vec3::splat(f32::INFINITY), fallback), fallback);
        assert_eq!(
            sanitize_color(Vec3::new(-2.0, 0.5, 1.0e9), fallback),
            Vec3::new(0.0, 0.5, TAA_MAX_HDR)
        );
        let current = Vec3::new(0.2, 0.4, 0.6);
        let (minimum, maximum) = (Vec3::ZERO, Vec3::ONE);
        // A NaN history falls back to the current colour instead of spreading.
        assert_eq!(
            resolve_history(current, Vec3::splat(f32::NAN), minimum, maximum, 0.9),
            current
        );
        // A NaN current is sanitised and cannot poison the next history.
        let resolved =
            resolve_history(Vec3::splat(f32::NAN), current, minimum, maximum, 0.9);
        assert!(resolved.x.is_finite() && resolved.y.is_finite() && resolved.z.is_finite());
        // Finite history is still clamped and blended normally.
        let blended = resolve_history(current, Vec3::splat(5.0), minimum, maximum, 0.5);
        assert!(
            (blended - Vec3::new(0.6, 0.7, 0.8)).length() < 1.0e-5,
            "unexpected blend {blended:?}"
        );
    }

    #[test]
    fn taa_history_weight_ramps_to_the_cap() {
        assert_eq!(taa_history_weight(0), 0.0);
        assert_eq!(taa_history_weight(1), 0.5);
        // The first cycle is the exact running mean n/(n+1): no cap may cut it
        // short, or the cycle would favour its tail.
        for frame in 0..TAA_ACCUMULATION_FRAMES {
            assert_eq!(
                taa_history_weight(frame),
                frame as f32 / (frame as f32 + 1.0),
                "frame {frame} is not the running-mean weight"
            );
        }
        for frame in 1..TAA_ACCUMULATION_FRAMES {
            assert!(
                taa_history_weight(frame) > taa_history_weight(frame - 1),
                "frame {frame} does not extend the running mean"
            );
        }
        for frame in TAA_ACCUMULATION_FRAMES..TAA_ACCUMULATION_FRAMES * 2 {
            assert_eq!(taa_history_weight(frame), TAA_HISTORY_WEIGHT);
        }
        assert_eq!(taa_history_weight(1000), TAA_HISTORY_WEIGHT);
        // The 16-sample Halton cycle is better centred than the old 8.
        let mean = |frames: u32| {
            (0..frames).fold(Vec2::ZERO, |acc, frame| acc + taa_jitter(frame))
                / frames as f32
        };
        assert!(mean(TAA_JITTER_FRAMES).length() < mean(8).length());
    }

    /// Replays one channel of the settled EMA for `seconds` at `fps` with
    /// `weight`, starting from an empty history against a step to 1, and
    /// returns the per-second log decay of the remaining error.
    ///
    /// The resolve is `mix(current, history, weight)`, so the error against a
    /// constant current shrinks by the history weight each frame.
    fn replay_decay(weight: impl Fn(u32) -> f32, fps: f32, seconds: f32) -> f32 {
        let frames = (fps * seconds).round() as u32;
        let mut error = 1.0f32;
        for frame in TAA_ACCUMULATION_FRAMES..TAA_ACCUMULATION_FRAMES + frames {
            error *= weight(frame);
        }
        error.ln() / seconds
    }

    #[test]
    fn taa_history_decay_is_frame_rate_independent() {
        // The settled weight is a per-second decay: at the 60 fps reference it
        // is `ln(0.9) * 60`, and 20/144 fps must reproduce it with the
        // rescaled weight. Two seconds is a whole number of frames at all
        // three rates, so the compared wall time is exact.
        let reference = 60.0 * TAA_HISTORY_WEIGHT.ln();
        for fps in [20.0f32, 60.0, 144.0] {
            let rate = replay_decay(|frame| taa_history_weight_at(frame, 1.0 / fps), fps, 2.0);
            assert!(
                (rate - reference).abs() <= reference.abs() * 0.005,
                "the {fps} fps replay decays at {rate} per second, the 60 fps reference at {reference}"
            );
        }
        // Failing-first: the same replay with the fixed per-frame weight is a
        // different time constant at every rate, so the assertions above are
        // exactly what a revert to a dt-less `TAA_HISTORY_WEIGHT` breaks.
        for fps in [20.0f32, 144.0] {
            let fixed = replay_decay(|_| TAA_HISTORY_WEIGHT, fps, 2.0);
            assert!(
                (fixed - reference).abs() > reference.abs() * 0.1,
                "the fixed weight already matches at {fps} fps ({fixed}), the replay is not discriminating"
            );
        }
        // The first cycle stays the exact frame-counted running mean: the
        // jitter cycle is a frame window, and rescaling it by dt would break
        // the uniform phase mean the cycle path converges to.
        for frame in 0..TAA_ACCUMULATION_FRAMES {
            let mean = frame as f32 / (frame as f32 + 1.0);
            assert_eq!(taa_history_weight(frame), mean);
            assert_eq!(taa_history_weight_at(frame, 1.0 / 144.0), mean);
            assert_eq!(taa_history_weight_at(frame, 1.0 / 20.0), mean);
        }
        // Sanitising and the clamp.
        assert_eq!(taa_history_weight_at(100, f32::NAN), TAA_HISTORY_WEIGHT);
        assert_eq!(taa_history_weight_at(100, -1.0), TAA_HISTORY_WEIGHT);
        assert_eq!(
            taa_history_weight_at(100, TAA_REFERENCE_FRAME_TIME),
            TAA_HISTORY_WEIGHT
        );
        assert_eq!(
            taa_history_weight_at(100, 10.0),
            taa_history_weight_at(100, TAA_MAX_FRAME_TIME)
        );
        assert!(taa_history_weight_at(100, 1.0 / 144.0) > TAA_HISTORY_WEIGHT);
        assert!(taa_history_weight_at(100, 1.0 / 20.0) < TAA_HISTORY_WEIGHT);
    }

    #[test]
    fn taa_half_history_stall_is_bounded() {
        // The resolved history layer is RGBA16F (create_taa_target), so every
        // resolve writes through a half store. Model one channel of the
        // settled EMA: the shader blends in f32 (resolve_history), the
        // attachment rounds the store, and the next frame reads it back. The
        // 3x3 clamp can only pull the result toward the current colour, so a
        // wide box - the most permissive case - isolates the storage.
        let weight = TAA_HISTORY_WEIGHT;
        let wide = |current: f32, history: f32| {
            resolve_history(
                Vec3::splat(current),
                Vec3::splat(history),
                Vec3::ZERO,
                Vec3::splat(1.0e9),
                weight,
            )
            .x
        };
        let mut worst_relative = 0.0f32;
        for slope in [1.0 / 2000.0f32, 1.0 / 100_000.0] {
            let mut exact = 0.8f32;
            let mut stored = round_to_half(exact);
            let (mut stalled, mut longest) = (0u32, 0u32);
            for step in 0..20_000 {
                // A lighting ramp: a sunset over a few seconds, then a very
                // slow fade where the dead zone lasts longest.
                let current = 0.8 + slope * step as f32;
                exact = wide(current, exact);
                let rounded = round_to_half(wide(current, stored));
                if rounded == stored {
                    stalled += 1;
                    longest = longest.max(stalled);
                } else {
                    stalled = 0;
                }
                stored = rounded;
                let difference = (stored - exact).abs();
                worst_relative = worst_relative.max(difference / exact.abs().max(stored.abs()));
                // One frame loses at most half an ulp to rounding while the
                // EMA shrinks the gap by (1 - w): the steady state is at most
                // ulp / (2 w) = 5 ulp. It is a bound, not drift: a slower ramp
                // stalls longer but never further.
                let ulp = half_ulp(exact.abs().max(stored.abs()));
                assert!(
                    difference <= 5.0 * ulp + 1.0e-7,
                    "slope {slope}: step {step} drifted {difference} from the f32 history, over 5 ulp ({})",
                    5.0 * ulp
                );
            }
            if slope <= 1.0e-5 {
                // A slow enough ramp really stalls - the stored half stays put
                // for roughly one ulp / slope frames - so the bound above is
                // not vacuous.
                assert!(
                    longest >= 50,
                    "slope {slope}: longest stall was only {longest} frames"
                );
            }
        }
        // The documented worst case: 5 ulp is 5/1024, 0.49 %, at the bottom of
        // a binade.
        assert!(
            worst_relative <= 5.0 / 1024.0 + 1.0e-6,
            "worst relative stall {worst_relative}"
        );
    }

    #[test]
    fn taa_cycle_converges_to_the_uniform_phase_mean() {
        let phases = TAA_JITTER_FRAMES as usize;
        // Basis test: give each phase a unit sample in turn. After one full
        // cycle the recursive blend must hand every phase the same 1/16
        // weight - the uniform cycle mean - whatever mean it started from.
        for phase in 0..phases {
            let mut previous = Vec3::new(3.0, 0.25, -1.0);
            let (mut running, mut count) = (Vec3::ZERO, 0.0f32);
            for frame in 0..phases {
                let current = if frame == phase { Vec3::ONE } else { Vec3::ZERO };
                let (next_running, next_count) =
                    cycle_accumulate(running, count, current, TAA_JITTER_FRAMES);
                running = next_running;
                count = next_count;
                previous = resolve_cycle(previous, running, count, TAA_JITTER_FRAMES);
            }
            assert!(
                (previous - Vec3::splat(1.0 / phases as f32)).length() < 1.0e-6,
                "phase {phase} did not get the uniform weight: {previous:?}"
            );
        }
        // The window is bounded to one cycle: a full count restarts.
        let (running, count) = cycle_accumulate(Vec3::splat(5.0), 16.0, Vec3::ONE, TAA_JITTER_FRAMES);
        assert_eq!(count, 1.0);
        assert_eq!(running, Vec3::ONE);
        // A mid-cycle step extends the running mean instead.
        let (running, count) = cycle_accumulate(Vec3::splat(5.0), 7.0, Vec3::ONE, TAA_JITTER_FRAMES);
        assert_eq!(count, 8.0);
        assert_eq!(running, Vec3::splat(4.5));
        // The blend weight saturates on the last phase, so it can never
        // extrapolate past the running mean.
        assert_eq!(cycle_weight(0.0, TAA_JITTER_FRAMES), 0.0);
        assert_eq!(cycle_weight(8.0, TAA_JITTER_FRAMES), 0.5);
        assert_eq!(cycle_weight(16.0, TAA_JITTER_FRAMES), 1.0);
        assert_eq!(cycle_weight(40.0, TAA_JITTER_FRAMES), 1.0);
    }

    /// The f16 encoding of an f32: round to nearest, ties to even.
    fn to_half(value: f32) -> u16 {
        let bits = value.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
        let mantissa = bits & 0x7f_ffff;
        if exponent <= 0 {
            if exponent < -10 {
                return sign;
            }
            let mantissa = mantissa | 0x80_0000;
            let shift = 14 - exponent;
            let mut half = (mantissa >> shift) as u16;
            let remainder = mantissa & ((1 << shift) - 1);
            let halfway = 1 << (shift - 1);
            if remainder > halfway || (remainder == halfway && half & 1 == 1) {
                half += 1;
            }
            sign | half
        } else if exponent >= 31 {
            sign | 0x7c00 | if mantissa == 0 { 0 } else { 0x200 }
        } else {
            let mut half = ((exponent as u16) << 10) | (mantissa >> 13) as u16;
            let remainder = mantissa & 0x1fff;
            if remainder > 0x1000 || (remainder == 0x1000 && half & 1 == 1) {
                half += 1;
            }
            sign | half
        }
    }

    /// Decode an f16; exact for every half value.
    fn from_half(half: u16) -> f32 {
        let sign = if half & 0x8000 != 0 { -1.0f32 } else { 1.0 };
        let magnitude = if (half & 0x7c00) == 0 {
            (half & 0x3ff) as f32 * 2.0f32.powi(-24)
        } else if (half & 0x7c00) == 0x7c00 {
            if half & 0x3ff == 0 { f32::INFINITY } else { f32::NAN }
        } else {
            (1.0 + (half & 0x3ff) as f32 / 1024.0)
                * 2.0f32.powi(((half >> 10) & 0x1f) as i32 - 15)
        };
        sign * magnitude
    }

    /// Round an f32 to the nearest f16 value: the RGBA16F cycle state
    /// attachment stores the running mean and the count this way between
    /// frames, so a mirror comparison that ignores it is testing a buffer the
    /// GPU never has.
    fn round_to_half(value: f32) -> f32 {
        from_half(to_half(value))
    }

    /// One f16 ulp at `value`'s magnitude: `2^(exponent - 15)` for a normal
    /// half, `2^-24` below it (the subnormal step).
    fn half_ulp(value: f32) -> f32 {
        let half = to_half(value.abs().max(f32::MIN_POSITIVE)) & 0x7fff;
        let exponent = (half >> 10) & 0x1f;
        if exponent == 0 {
            from_half(1)
        } else {
            from_half(exponent << 10)
        }
    }

    /// The pieces of the resolve's cycle branch that the CPU mirror depends
    /// on. GLSL cannot be evaluated from Rust, so the shader side of the pin
    /// is its exact text and constants; the formula they spell out is then
    /// evaluated in Rust (below) and compared with the public mirror.
    #[test]
    fn taa_glsl_cycle_branch_matches_the_cpu_mirror() {
        let branch = TAA_FRAGMENT
            .split("if (cycle) {")
            .nth(1)
            .expect("the resolve has a cycle branch")
            .split("} else {")
            .next()
            .expect("the cycle branch ends before the EMA branch");
        for line in [
            "vec4 stored = texture(u_history, vec3(v_uv, 1.0));",
            "float count = stored.a;",
            "vec3 running = stored.rgb;",
            "if (count >= cycle_length) {",
            "count = 0.0;",
            "running = vec3(0.0);",
            "running += (current - running) / (count + 1.0);",
            "count += 1.0;",
            "float t = min(count / cycle_length, 1.0);",
            "resolved = mix(history, running, t);",
            "accumulation = vec4(running, count);",
        ] {
            assert!(
                branch.contains(line),
                "the cycle branch no longer contains `{line}`:\n{branch}"
            );
        }
        // The mode and length travel in the sign and magnitude of the one
        // uniform; the CPU passes -TAA_JITTER_FRAMES to select the cycle.
        assert!(TAA_FRAGMENT.contains("bool cycle = u_history_weight < 0.0;"));
        assert!(TAA_FRAGMENT.contains("float cycle_length = max(-u_history_weight, 1.0);"));

        // The branch evaluated in f32, line by line as pinned above.
        let shader_step =
            |stored_running: Vec3, stored_count: f32, current: Vec3, cycle_length: f32| {
                let mut running = stored_running;
                let mut count = stored_count;
                if count >= cycle_length {
                    count = 0.0;
                    running = Vec3::ZERO;
                }
                running += (current - running) / (count + 1.0);
                count += 1.0;
                let t = (count / cycle_length).min(1.0);
                (running, count, t)
            };
        let largest = |v: Vec3| v.x.abs().max(v.y.abs()).max(v.z.abs());

        // Known half encodings first: the storage model itself is pinned,
        // including the round-to-nearest-even ties.
        assert_eq!(to_half(1.0), 0x3c00);
        assert_eq!(to_half(0.5), 0x3800);
        assert_eq!(to_half(-1.0), 0xbc00);
        assert_eq!(to_half(0.0), 0x0000);
        assert_eq!(to_half(0.1), 0x2e66);
        assert_eq!(to_half(2049.0), 0x6800, "2049 ties to even 2048");
        assert_eq!(to_half(2051.0), 0x6802, "2051 ties to even 2052");
        assert_eq!(to_half(1.0 / 3.0), 0x3555);
        assert_eq!(from_half(0x3c00), 1.0);
        assert_eq!(from_half(0xbc00), -1.0);
        assert_eq!(round_to_half(0.1), from_half(0x2e66));

        let runnings = [
            Vec3::ZERO,
            Vec3::new(0.1, 0.5, 0.9),
            Vec3::splat(1.0 / 3.0),
            Vec3::new(0.123, 0.456, 0.789),
            Vec3::splat(2.5),
        ];
        let counts = [0.0f32, 1.0, 7.0, 15.0, 16.0, 20.0];
        let currents = [
            Vec3::ZERO,
            Vec3::new(0.25, 0.5, 0.75),
            Vec3::ONE,
            Vec3::new(0.001, 0.999, 0.5),
        ];
        let histories = [Vec3::ZERO, Vec3::splat(0.5), Vec3::new(0.9, 0.1, 0.4)];
        let cycles = [1u32, 8, 16];
        let mut checked = 0usize;
        for &running in &runnings {
            for &count in &counts {
                for &current in &currents {
                    for &history in &histories {
                        for &cycle in &cycles {
                            // The attachment is RGBA16F: the previous frame's
                            // write is rounded on the way in, and the lighting
                            // sample is already half precision.
                            let stored_running = Vec3::new(
                                round_to_half(running.x),
                                round_to_half(running.y),
                                round_to_half(running.z),
                            );
                            let stored_count = round_to_half(count);
                            let current = Vec3::new(
                                round_to_half(current.x),
                                round_to_half(current.y),
                                round_to_half(current.z),
                            );
                            let cycle_length = cycle.max(1) as f32;
                            let (shader_running, shader_count, shader_t) = shader_step(
                                stored_running,
                                stored_count,
                                current,
                                cycle_length,
                            );
                            let (mirror_running, mirror_count) =
                                cycle_accumulate(stored_running, stored_count, current, cycle);
                            assert_eq!(
                                mirror_count, shader_count,
                                "count diverged: mirror {mirror_count} vs shader {shader_count} \
                                 (running {stored_running:?}, count {stored_count}, current {current:?}, cycle {cycle})"
                            );
                            assert!(
                                largest(mirror_running - shader_running) <= 1.0e-6,
                                "running mean diverged: mirror {mirror_running:?} vs shader \
                                 {shader_running:?} (count {stored_count}, current {current:?}, cycle {cycle})"
                            );
                            assert_eq!(
                                cycle_weight(mirror_count, cycle),
                                shader_t,
                                "blend weight diverged from the shader's t"
                            );
                            // GLSL `mix(history, running, t)` in f32 against
                            // the mirror's convex f64 lerp.
                            let shader_resolved =
                                history * (1.0 - shader_t) + shader_running * shader_t;
                            let mirror_resolved =
                                resolve_cycle(history, mirror_running, mirror_count, cycle);
                            assert!(
                                largest(mirror_resolved - shader_resolved) <= 1.0e-6,
                                "resolved blend diverged: mirror {mirror_resolved:?} vs shader \
                                 {shader_resolved:?} (t {shader_t}, history {history:?})"
                            );
                            // The restart is the branch this pin exists for.
                            if stored_count >= cycle_length {
                                assert_eq!(shader_count, 1.0, "a full count must restart at one");
                                assert_eq!(
                                    shader_running, current,
                                    "a restart must discard the old mean"
                                );
                            }
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked >= 300, "only {checked} table entries were compared");
    }

    /// Component-wise minimum of two colours.
    fn min3(a: Vec3, b: Vec3) -> Vec3 {
        Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z))
    }

    /// Component-wise maximum of two colours.
    fn max3(a: Vec3, b: Vec3) -> Vec3 {
        Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z))
    }

    #[test]
    fn taa_resolve_never_leaves_the_current_neighbourhood() {
        // The resolve builds `lo`/`hi` from the 3x3 current neighbourhood (the
        // centre is inside by construction), clamps history into it and mixes
        // two in-box values. The output is therefore always inside the box,
        // whatever the history holds: a TAA-vs-reference difference is bounded
        // by the local shading contrast, never by stale history.
        let mut state = 0x1234_5678u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / 16_777_216.0 * 8.0
        };
        for _ in 0..256 {
            let current = Vec3::new(random(), random(), random());
            let mut minimum = current;
            let mut maximum = current;
            for _ in 0..8 {
                let neighbour = Vec3::new(random(), random(), random());
                minimum = min3(minimum, neighbour);
                maximum = max3(maximum, neighbour);
            }
            // Deliberately hostile history, including negative values.
            let history = Vec3::new(random(), random(), random()) - Vec3::splat(2.0);
            let weight = random() / 8.0;
            let resolved = resolve_history(current, history, minimum, maximum, weight);
            let epsilon = 1.0e-5;
            assert!(
                resolved.x >= minimum.x - epsilon
                    && resolved.x <= maximum.x + epsilon
                    && resolved.y >= minimum.y - epsilon
                    && resolved.y <= maximum.y + epsilon
                    && resolved.z >= minimum.z - epsilon
                    && resolved.z <= maximum.z + epsilon,
                "resolved {resolved:?} escaped {minimum:?}..{maximum:?} (history {history:?}, weight {weight})"
            );
        }
        // One shadow edge (a 0.4-wide local box) already allows the 0.18
        // residual the TAA-resolved parity scene reports at weight 0.9.
        let resolved = resolve_history(
            Vec3::splat(0.2),
            Vec3::splat(0.4),
            Vec3::ZERO,
            Vec3::splat(0.4),
            TAA_HISTORY_WEIGHT,
        );
        assert!(
            (resolved.x - 0.2).abs() > 0.17,
            "a 0.4-wide box must be able to move a pixel by 0.18: {resolved:?}"
        );
    }

    #[test]
    fn taa_ema_phase_weights_stay_near_the_uniform_cycle_average() {
        let phases = TAA_JITTER_FRAMES as usize;
        // Steady-state weight of each jitter phase under the exponential
        // history: the sum of (1 - w) * w^age over the ages sharing a phase.
        let mut weights = vec![0.0f32; phases];
        let mut total = 0.0f32;
        for age in 0..2000usize {
            let weight = (1.0 - TAA_HISTORY_WEIGHT) * TAA_HISTORY_WEIGHT.powi(age as i32);
            weights[age % phases] += weight;
            total += weight;
        }
        assert!(
            (total - 1.0).abs() < 1.0e-4,
            "phase weights must be a partition of unity: {total}"
        );
        assert!(weights.iter().all(|weight| *weight > 0.0));
        let (low, high) = weights
            .iter()
            .fold((f32::MAX, 0.0f32), |(low, high), weight| {
                (low.min(*weight), high.max(*weight))
            });
        // The oldest phase weighs 0.9^(16 - 1) of the most recent one, so the
        // newest outweighs it by 4.85x.
        let expected_ratio = TAA_HISTORY_WEIGHT.powi(phases as i32 - 1);
        assert!(
            (low / high - expected_ratio).abs() < 1.0e-3,
            "phase weight ratio {low}/{high}, expected {expected_ratio}"
        );
        // Jitter centring seen through the EMA weights, for every phase the
        // readback can land on.
        let mut worst_centring = 0.0f32;
        for start in 0..phases {
            let mut mean = Vec2::ZERO;
            for phase in 0..phases {
                let weight = weights[(start + phases - phase) % phases];
                mean += taa_jitter(phase as u32) * weight;
            }
            worst_centring = worst_centring.max(mean.x.abs()).max(mean.y.abs());
        }
        assert!(
            worst_centring < 0.06,
            "EMA-weighted jitter mean {worst_centring} px is not centred"
        );
        // Step edge (full contrast) whose value follows the jitter sign:
        // compare the EMA average with the uniform cycle average and with a
        // single point sample.
        let step = |frame: u32| if taa_jitter(frame).x > 0.0 { 1.0f32 } else { 0.0 };
        let uniform =
            (0..phases).map(|phase| step(phase as u32)).sum::<f32>() / phases as f32;
        let mut worst_ema = 0.0f32;
        for start in 0..phases {
            let mut ema = 0.0f32;
            for phase in 0..phases {
                ema += step(phase as u32) * weights[(start + phases - phase) % phases];
            }
            worst_ema = worst_ema.max((ema - uniform).abs());
        }
        let worst_sample = (0..phases)
            .map(|phase| (step(phase as u32) - uniform).abs())
            .fold(0.0f32, f32::max);
        // Computed 0.0743 for the EMA bias against 0.5625 for one sample: the
        // blend contributes a small fraction of what point sampling does.
        assert!(
            worst_ema < 0.08,
            "EMA phase bias on a step edge {worst_ema}"
        );
        assert!(
            worst_ema < worst_sample * 0.2,
            "EMA bias {worst_ema} vs single-sample deviation {worst_sample}"
        );
    }

    #[test]
    fn camera_cut_detects_teleports_turns_and_zoom() {
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.5, 0.1, 100.0);
        assert!(!camera_cut(&view, &projection, &view, &projection));
        // Ordinary motion is not a cut: reprojection handles it.
        let stepped = Mat4::look_at(Vec3::new(0.5, 0.0, 10.0), Vec3::ZERO, Vec3::UP);
        assert!(!camera_cut(&view, &projection, &stepped, &projection));
        // Teleport.
        let teleported = Mat4::look_at(Vec3::new(50.0, 0.0, 10.0), Vec3::ZERO, Vec3::UP);
        assert!(camera_cut(&view, &projection, &teleported, &projection));
        // 180-degree turn.
        let turned = Mat4::look_at(
            Vec3::new(0.0, 0.0, 10.0),
            Vec3::new(0.0, 0.0, 20.0),
            Vec3::UP,
        );
        assert!(camera_cut(&view, &projection, &turned, &projection));
        // FOV jump.
        let zoomed = Mat4::perspective(20f32.to_radians(), 1.5, 0.1, 100.0);
        assert!(camera_cut(&view, &projection, &view, &zoomed));
        // A small FOV nudge is ordinary motion.
        let nudged = Mat4::perspective(55f32.to_radians(), 1.5, 0.1, 100.0);
        assert!(!camera_cut(&view, &projection, &view, &nudged));
        // A switch to an orthographic projection is a cut even when the focal
        // entries match exactly: clip.w stops meaning view depth, which the
        // resolve's depth tests depend on. The extents are picked from the
        // perspective entries so the focal test alone cannot see it.
        let ortho = Mat4::orthographic(
            -1.0 / projection.m[0],
            1.0 / projection.m[0],
            -1.0 / projection.m[5],
            1.0 / projection.m[5],
            0.1,
            100.0,
        );
        assert!((ortho.m[0] - projection.m[0]).abs() < 1.0e-6);
        assert!((ortho.m[5] - projection.m[5]).abs() < 1.0e-6);
        assert!(camera_cut(&view, &projection, &view, &ortho));
        assert!(camera_cut(&view, &ortho, &view, &projection));
        // The same orthographic projection is not a cut against itself.
        assert!(!camera_cut(&view, &ortho, &view, &ortho));
    }

    #[test]
    fn camera_cut_sees_a_roll_that_keeps_the_forward_axis() {
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.5, 0.1, 100.0);
        // Roll 90 degrees around the view axis: the eye and the forward
        // vector are unchanged (a forward-only comparison cannot see it).
        let rolled = Mat4::rotation_z(std::f32::consts::FRAC_PI_2) * view;
        let forward = |m: &Mat4| Vec3::new(-m.m[2], -m.m[6], -m.m[10]).normalize();
        assert!(
            (forward(&rolled).dot(&forward(&view)) - 1.0).abs() < 1.0e-5,
            "the roll must keep the forward axis"
        );
        assert!(
            camera_cut(&view, &projection, &rolled, &projection),
            "a 90-degree roll is a camera cut"
        );
    }

    #[test]
    fn camera_cut_treats_a_non_finite_camera_as_a_cut() {
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.5, 0.1, 100.0);
        let mut broken_view = view;
        broken_view.m[12] = f32::NAN;
        assert!(camera_cut(&view, &projection, &broken_view, &projection));
        assert!(camera_cut(&broken_view, &projection, &view, &projection));
        let mut broken_projection = projection;
        broken_projection.m[5] = f32::INFINITY;
        assert!(camera_cut(&view, &projection, &view, &broken_projection));
    }

    #[test]
    fn taa_replaces_fxaa() {
        assert!(use_fxaa(false), "FXAA is the only spatial AA when TAA is off");
        assert!(!use_fxaa(true), "FXAA must not re-blur a TAA-resolved frame");
    }

    #[test]
    fn light_direction_selects_the_face_that_contains_it() {
        let light = Vec3::new(-3.0, 2.0, 1.0);
        let faces = cube_face_view_projections(light, 0.1, 50.0);
        let probes = [
            Vec3::new(1.0, 0.2, -0.1),
            Vec3::new(-0.9, 0.1, 0.2),
            Vec3::new(0.1, 0.8, 0.1),
            Vec3::new(0.2, -0.7, 0.3),
            Vec3::new(0.1, 0.2, 0.9),
            Vec3::new(-0.2, 0.1, -0.8),
            Vec3::new(0.5, -0.4, 0.2),
        ];
        for direction in probes {
            let direction = direction.normalize();
            let face = cube_face_for_direction(direction);
            let point = light + direction * 4.0;
            let clip = faces[face] * Vec4::new(point.x, point.y, point.z, 1.0);
            assert!(clip.w > 0.0, "face {face} is behind the light");
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            assert!(
                ndc.x.abs() <= 1.0 + 1.0e-4 && ndc.y.abs() <= 1.0 + 1.0e-4,
                "direction {direction:?} falls outside face {face}: {ndc:?}"
            );
            assert!((-1.0..=1.0).contains(&ndc.z), "depth out of range: {ndc:?}");
        }
    }

    fn point_light(position: Vec3, radius: f32, cast_shadows: bool) -> GpuPointLight {
        GpuPointLight {
            position,
            color: Vec3::ONE,
            intensity: 1.0,
            radius,
            cast_shadows,
        }
    }

    fn spot_light(position: Vec3) -> GpuSpotLight {
        GpuSpotLight {
            position,
            direction: Vec3::new(0.0, -1.0, 0.0),
            color: Vec3::ONE,
            intensity: 1.0,
            radius: 10.0,
            inner_cone_cosine: 20f32.to_radians().cos(),
            outer_cone_cosine: 35f32.to_radians().cos(),
        }
    }

    #[test]
    fn every_point_light_keeps_its_own_attenuation_with_shadows() {
        let lights = [
            point_light(Vec3::new(0.0, 2.0, 0.0), 10.0, false),
            point_light(Vec3::new(5.0, 2.0, 0.0), 10.0, true),
            point_light(Vec3::new(0.0, 2.0, 5.0), 8.0, true),
        ];
        // The single cube map belongs to the first casting light, not to i == 0.
        let selected = point_shadow_light_index(&lights);
        assert_eq!(selected, Some(1));

        let world = Vec3::ZERO;
        let distances: Vec<f32> = lights
            .iter()
            .map(|light| (light.position - world).length())
            .collect();
        // Occluding the selected light zeroes only its attenuation; the other
        // lights keep their own squared falloff.
        let attenuated: Vec<f32> = lights
            .iter()
            .enumerate()
            .map(|(index, light)| {
                let shadow = if Some(index) == selected { 0.0 } else { 1.0 };
                point_light_attenuation(distances[index], light.radius, shadow)
            })
            .collect();
        assert_eq!(attenuated[1], 0.0);
        assert!(attenuated[0] > 0.0);
        assert!(attenuated[2] > 0.0);
        // With the occluder removed every light is lit again.
        let unshadowed: Vec<f32> = lights
            .iter()
            .enumerate()
            .map(|(index, light)| {
                point_light_attenuation(distances[index], light.radius, 1.0)
            })
            .collect();
        assert!(unshadowed.iter().all(|value| *value > 0.0));

        // Squared falloff and the radius cut-off.
        assert!((point_light_attenuation(2.0, 10.0, 1.0) - 0.64).abs() < 1.0e-6);
        assert_eq!(point_light_attenuation(10.0, 10.0, 1.0), 0.0);
    }

    #[test]
    fn spot_shadow_map_belongs_to_the_first_casting_spot_light() {
        let lights = [
            spot_light(Vec3::new(0.0, 5.0, 0.0)),
            spot_light(Vec3::new(2.0, 5.0, 0.0)),
            spot_light(Vec3::new(4.0, 5.0, 0.0)),
        ];
        assert_eq!(spot_shadow_light_index(&lights, &[false, true, true]), Some(1));
        assert_eq!(spot_shadow_light_index(&lights, &[false]), None);
        assert_eq!(spot_shadow_light_index(&lights, &[]), None);
        assert_eq!(spot_shadow_light_index(&[], &[true]), None);
    }

    #[test]
    fn shadow_owner_search_is_truncated_to_the_shader_light_caps() {
        // A caster past the cap is never sampled by the lighting loop, so it
        // must not own the map (the owner triggers a full shadow render).
        let mut points: Vec<GpuPointLight> = (0..MAX_POINT_LIGHTS)
            .map(|i| point_light(Vec3::new(i as f32, 2.0, 0.0), 10.0, false))
            .collect();
        assert_eq!(point_shadow_light_index(&points), None);
        points.push(point_light(Vec3::new(9.0, 2.0, 0.0), 10.0, true));
        assert_eq!(point_shadow_light_index(&points), None, "past the cap");
        points[MAX_POINT_LIGHTS - 1].cast_shadows = true;
        assert_eq!(
            point_shadow_light_index(&points),
            Some(MAX_POINT_LIGHTS - 1)
        );

        let spots: Vec<GpuSpotLight> = (0..MAX_SPOT_LIGHTS + 1)
            .map(|i| spot_light(Vec3::new(i as f32, 5.0, 0.0)))
            .collect();
        let mut casters = vec![false; spots.len()];
        casters[MAX_SPOT_LIGHTS] = true;
        assert_eq!(spot_shadow_light_index(&spots, &casters), None, "past the cap");
        casters[0] = true;
        assert_eq!(spot_shadow_light_index(&spots, &casters), Some(0));
    }

    /// The shader arrays keep the nearest lights, not the submission prefix.
    ///
    /// The order `GpuDeferred::render` builds (sort nearest first, then cap)
    /// is pinned here together with the owner search that consumes it: with
    /// cap+1 lights whose farthest one is submitted first, the nearest are
    /// kept, the owner index refers to the kept set, and exact ties stay in
    /// submission order.
    #[test]
    fn nearest_first_order_keeps_the_nearest_lights_and_their_owner() {
        let order_of = |lights: &[GpuPointLight]| {
            let mut order: Vec<usize> = (0..lights.len()).collect();
            crate::deferred::sort_lights_nearest_first(&mut order, Vec3::ZERO, |index| {
                lights[index].position
            });
            order.truncate(MAX_POINT_LIGHTS);
            order
        };

        // Farthest submitted first, nearest last; submission 1 casts.
        let submitted: Vec<GpuPointLight> = (0..MAX_POINT_LIGHTS + 1)
            .map(|index| {
                point_light(
                    Vec3::new(40.0 - index as f32 * 10.0, 0.0, 0.0),
                    10.0,
                    index == 1,
                )
            })
            .collect();
        let order = order_of(&submitted);
        assert_eq!(order, vec![4, 3, 2, 1], "the cap keeps the nearest lights");
        let kept: Vec<GpuPointLight> = order.iter().map(|&index| submitted[index]).collect();
        assert_eq!(
            point_shadow_light_index(&kept),
            Some(3),
            "submission 1 is the fourth nearest and owns the cube map"
        );

        // A caster outside the kept set owns nothing.
        let far_caster: Vec<GpuPointLight> = (0..MAX_POINT_LIGHTS + 1)
            .map(|index| {
                point_light(
                    Vec3::new(40.0 - index as f32 * 10.0, 0.0, 0.0),
                    10.0,
                    index == 0,
                )
            })
            .collect();
        let kept: Vec<GpuPointLight> = order_of(&far_caster)
            .iter()
            .map(|&index| far_caster[index])
            .collect();
        assert_eq!(point_shadow_light_index(&kept), None);

        // Exact distance ties keep submission order (the stable id).
        let tied: Vec<GpuPointLight> = (0..MAX_POINT_LIGHTS + 1)
            .map(|_| point_light(Vec3::new(2.0, 0.0, 0.0), 10.0, false))
            .collect();
        assert_eq!(order_of(&tied), vec![0, 1, 2, 3]);
    }

    /// The GPU shadow-owner search is bounded by the *software* cap, not by the
    /// GPU's own constant (qa-render-final F1).
    ///
    /// Both paths shade only the four nearest point/spot lights, so both must
    /// pick the shadow owner from the same kept set: a caster the shader never
    /// samples must not trigger a full shadow render, and a caster the software
    /// path does shade must own the map. Pinning the equality against
    /// `deferred::MAX_POINT_LIGHTS`/`MAX_SPOT_LIGHTS` fails if either side's cap
    /// drifts away from the other.
    #[test]
    fn gpu_light_caps_match_the_software_path() {
        assert_eq!(
            MAX_POINT_LIGHTS,
            crate::deferred::MAX_POINT_LIGHTS,
            "the point-light cap bounds the owner search on both paths"
        );
        assert_eq!(
            MAX_SPOT_LIGHTS,
            crate::deferred::MAX_SPOT_LIGHTS,
            "the spot-light cap bounds the owner search on both paths"
        );

        // A caster exactly one index past the software cap owns nothing on
        // either path; the same light at the last culled index owns the map.
        let cap = crate::deferred::MAX_POINT_LIGHTS;
        let mut points: Vec<GpuPointLight> = (0..=cap)
            .map(|i| point_light(Vec3::new(i as f32, 2.0, 0.0), 10.0, false))
            .collect();
        points[cap].cast_shadows = true;
        assert_eq!(
            point_shadow_light_index(&points),
            None,
            "a caster past the software cap must not own the cube map"
        );
        points[cap - 1].cast_shadows = true;
        assert_eq!(point_shadow_light_index(&points), Some(cap - 1));

        let spots: Vec<GpuSpotLight> = (0..=cap)
            .map(|i| spot_light(Vec3::new(i as f32, 5.0, 0.0)))
            .collect();
        let mut casters = vec![false; spots.len()];
        casters[cap] = true;
        assert_eq!(
            spot_shadow_light_index(&spots, &casters),
            None,
            "a spot caster past the software cap must not own the spot map"
        );
        casters[cap - 1] = true;
        assert_eq!(spot_shadow_light_index(&spots, &casters), Some(cap - 1));
    }

    /// Every capability the frame captures is restored with its own saved value
    /// (qa-render-final F12).
    ///
    /// `FrameState::restore` applies exactly `FrameState::capabilities`, so this
    /// pins the bookkeeping without a GL context: dropping cull face from the
    /// restore list, or restoring one capability from another's field, fails
    /// here instead of silently clobbering the caller's state on a desktop-only
    /// run.
    #[test]
    fn frame_state_restores_every_capability_it_captures() {
        let state = FrameState {
            draw_framebuffer: 7,
            read_framebuffer: 8,
            viewport: [1, 2, 640, 480],
            program: 9,
            blend: true,
            depth_test: false,
            cull_face: true,
            blend_src_rgb: 0x0302,
            blend_dst_rgb: 0x0303,
            blend_src_alpha: 0x0302,
            blend_dst_alpha: 0x0303,
            depth_func: 0x0201,
            clear_color: [0.1, 0.2, 0.3, 0.4],
            clear_depth: 0.75,
            color_mask: [true, true, true, false],
            active_texture: gl::GL_TEXTURE0 + 3,
            textures: std::array::from_fn(|_| TextureUnitBindings::default()),
        };
        let saved = state.capabilities();
        assert_eq!(
            saved,
            [
                (gl::GL_BLEND, true),
                (gl::GL_DEPTH_TEST, false),
                (gl::GL_CULL_FACE, true),
            ],
            "blend, depth test and cull face must all be restored"
        );
        // Values are read from their own field: a restore that used
        // `self.depth_test` for the cull-face entry cannot pass this.
        let flipped = FrameState {
            blend: false,
            depth_test: true,
            cull_face: false,
            ..state
        };
        assert_eq!(
            flipped.capabilities(),
            [
                (gl::GL_BLEND, false),
                (gl::GL_DEPTH_TEST, true),
                (gl::GL_CULL_FACE, false),
            ]
        );
        // The three constants are distinct entries, so no capability is
        // restored twice while another is dropped.
        let mut constants: Vec<u32> = saved.iter().map(|(capability, _)| *capability).collect();
        constants.sort_unstable();
        constants.dedup();
        assert_eq!(constants.len(), saved.len());
    }

    // -- HLSL ground-shadow arm through the uniform-block upload path -------

    /// Size of the offscreen probe both arms render into.
    const PROBE_SIZE: i32 = 64;
    /// Clear colour: distinguishable from the shadow fragment's own colour.
    const PROBE_BACKGROUND: [f32; 4] = [0.25, 0.5, 0.75, 1.0];
    /// The prologue's `GROUND_SHADOW_INTENSITY`; the parity holds at any value,
    /// this one keeps the probe at the shipped strength.
    const PROBE_INTENSITY: f32 = 0.78;

    /// Whether a pixel shows the shadow fragment's constant colour rather than
    /// the probe background. Blending is off, so coverage is exact.
    fn probe_covered(pixel: &[u8; 4]) -> bool {
        let background = [
            (PROBE_BACKGROUND[0] * 255.0).round() as i32,
            (PROBE_BACKGROUND[1] * 255.0).round() as i32,
            (PROBE_BACKGROUND[2] * 255.0).round() as i32,
        ];
        pixel
            .iter()
            .zip(background)
            .take(3)
            .any(|(&value, expected)| (value as i32 - expected).abs() > 8)
    }

    /// The shading signal: the fragment writes `total_shadow` into alpha.
    fn probe_alpha(pixel: &[u8; 4]) -> f32 {
        pixel[3] as f32 / 255.0
    }

    /// Renders the ground-shadow quad with `program` into `framebuffer` and
    /// returns top-down RGBA8 rows; `before_draw` performs the uniform uploads.
    ///
    /// The quad is the pass's real geometry (a unit quad at z = 0 with UVs
    /// spanning 0..1) and the matrices are non-trivial on purpose: with an
    /// identity transform a transposed matrix upload would be invisible.
    unsafe fn probe_ground_shadow(
        framebuffer: u32,
        program: &GlProgram,
        before_draw: impl FnOnce(),
    ) -> Vec<[u8; 4]> {
        gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
        gl::glViewport(0, 0, PROBE_SIZE, PROBE_SIZE);
        gl::glClearColor(
            PROBE_BACKGROUND[0],
            PROBE_BACKGROUND[1],
            PROBE_BACKGROUND[2],
            PROBE_BACKGROUND[3],
        );
        gl::glClear(gl::GL_COLOR_BUFFER_BIT);
        program.bind();
        before_draw();
        let positions: [[f32; 3]; 4] = [
            [-1.0, -1.0, 0.0],
            [1.0, -1.0, 0.0],
            [-1.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        let uvs: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
        gl::glEnableVertexAttribArray(0);
        gl::glVertexAttribPointer(0, 3, gl::GL_FLOAT, false, 0, positions.as_ptr() as *const _);
        gl::glEnableVertexAttribArray(3);
        gl::glVertexAttribPointer(3, 2, gl::GL_FLOAT, false, 0, uvs.as_ptr() as *const _);
        gl::glDrawArrays(gl::GL_TRIANGLE_STRIP, 0, 4);
        gl::glDisableVertexAttribArray(0);
        gl::glDisableVertexAttribArray(3);
        gl::glFinish();

        let width = PROBE_SIZE as usize;
        let mut raw = vec![0u8; width * width * 4];
        gl::glReadPixels(
            0,
            0,
            PROBE_SIZE,
            PROBE_SIZE,
            gl::GL_RGBA,
            gl::GL_UNSIGNED_BYTE,
            raw.as_mut_ptr() as *mut _,
        );
        let mut out = vec![[0u8; 4]; width * width];
        for y in 0..width {
            for x in 0..width {
                let source = ((width - 1 - y) * width + x) * 4;
                out[y * width + x] =
                    [raw[source], raw[source + 1], raw[source + 2], raw[source + 3]];
            }
        }
        out
    }

    /// Parity numbers of one probe pair, in the shape the benchmark's lighting
    /// parity reports them.
    #[derive(Debug)]
    struct ProbeMetrics {
        mae: f32,
        p95: f32,
        interior_mae: f32,
        edge_mae: f32,
        edge_pixels: usize,
        reference_covered: usize,
        candidate_covered: usize,
        missing: usize,
        extra: usize,
    }

    /// Compares the alpha channel (the shading signal) over every pixel either
    /// image covers, splitting interior from edge pixels by the reference's
    /// local alpha gradient.
    fn probe_metrics(reference: &[[u8; 4]], candidate: &[[u8; 4]]) -> ProbeMetrics {
        let width = PROBE_SIZE as usize;
        let height = width;
        let reference_covered: Vec<bool> = reference.iter().map(probe_covered).collect();
        let candidate_covered: Vec<bool> = candidate.iter().map(probe_covered).collect();
        let mut differences = Vec::new();
        let (mut interior_error, mut interior_count) = (0.0f32, 0usize);
        let (mut edge_error, mut edge_count) = (0.0f32, 0usize);
        for (index, (reference_pixel, candidate_pixel)) in
            reference.iter().zip(candidate).enumerate()
        {
            if !reference_covered[index] && !candidate_covered[index] {
                continue;
            }
            let difference =
                (probe_alpha(reference_pixel) - probe_alpha(candidate_pixel)).abs();
            differences.push(difference);
            let (x, y) = (index % width, index / width);
            let mut edge = false;
            for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                    edge = true;
                    break;
                }
                let neighbour = ny as usize * width + nx as usize;
                if reference_covered[neighbour] != reference_covered[index]
                    || (probe_alpha(&reference[neighbour]) - probe_alpha(reference_pixel)).abs()
                        > 0.05
                {
                    edge = true;
                    break;
                }
            }
            if edge {
                edge_error += difference;
                edge_count += 1;
            } else {
                interior_error += difference;
                interior_count += 1;
            }
        }
        let mut sorted = differences.clone();
        sorted.sort_by(f32::total_cmp);
        let p95 = sorted
            .get((sorted.len().saturating_sub(1) as f32 * 0.95).round() as usize)
            .copied()
            .unwrap_or(0.0);
        ProbeMetrics {
            mae: differences.iter().sum::<f32>() / differences.len().max(1) as f32,
            p95,
            interior_mae: interior_error / interior_count.max(1) as f32,
            edge_mae: edge_error / edge_count.max(1) as f32,
            edge_pixels: edge_count,
            reference_covered: reference_covered.iter().filter(|c| **c).count(),
            candidate_covered: candidate_covered.iter().filter(|c| **c).count(),
            missing: reference_covered
                .iter()
                .zip(&candidate_covered)
                .filter(|(reference, candidate)| **reference && !**candidate)
                .count(),
            extra: reference_covered
                .iter()
                .zip(&candidate_covered)
                .filter(|(reference, candidate)| !**reference && **candidate)
                .count(),
        }
    }

    /// Mean absolute alpha difference over every pixel either image covers.
    fn mean_alpha_difference(first: &[[u8; 4]], second: &[[u8; 4]]) -> f32 {
        let mut sum = 0.0;
        let mut count = 0usize;
        for (a, b) in first.iter().zip(second) {
            if !probe_covered(a) && !probe_covered(b) {
                continue;
            }
            sum += (probe_alpha(a) - probe_alpha(b)).abs();
            count += 1;
        }
        sum / count.max(1) as f32
    }

    /// The std140 packing is the upload path's byte contract: matrices at their
    /// offsets in column-major order, params at 0/4, tail padding zeroed.
    #[test]
    fn ground_shadow_block_packing_matches_the_std140_layout() {
        let model = Mat4::translation(Vec3::new(1.0, -2.0, 0.5))
            * Mat4::rotation_z(0.3)
            * Mat4::scaling(Vec3::new(0.5, 2.0, 1.0));
        let view = Mat4::look_at(Vec3::new(0.0, 1.0, 4.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 16.0 / 9.0, 0.1, 100.0);

        let frame = ground_shadow_frame_bytes(&model, &view, &projection);
        for (offset, matrix) in GROUND_SHADOW_FRAME_MATRIX_OFFSETS
            .into_iter()
            .zip([&model, &view, &projection])
        {
            for (index, expected) in matrix.m.iter().enumerate() {
                let at = offset + index * 4;
                let actual = f32::from_ne_bytes(frame[at..at + 4].try_into().unwrap());
                assert_eq!(
                    actual, *expected,
                    "element {index} of the matrix at offset {offset}"
                );
            }
        }
        // The last matrix ends exactly at the block size: std140 laid the
        // three mat4 back to back with no padding between them.
        assert_eq!(
            GROUND_SHADOW_FRAME_MATRIX_OFFSETS[2] + std::mem::size_of::<Mat4>(),
            crate::shader::GROUND_SHADOW_FRAME_SIZE
        );

        let params = ground_shadow_params_bytes(0.78, 1);
        assert_eq!(GROUND_SHADOW_INTENSITY_OFFSET, 0);
        assert_eq!(GROUND_SHADOW_TYPE_OFFSET, 4);
        assert_eq!(
            params.len(),
            GROUND_SHADOW_TYPE_OFFSET + std::mem::size_of::<i32>(),
            "the params block is exactly the two members, no tail"
        );
        assert_eq!(f32::from_ne_bytes(params[0..4].try_into().unwrap()), 0.78);
        assert_eq!(i32::from_ne_bytes(params[4..8].try_into().unwrap()), 1);
    }

    /// Desktop-GL oracle for the HLSL ground-shadow arm.
    ///
    /// Renders the pass's real quad with both source pairs: the Rust
    /// `#version 130` constants addressed by `glUniform*`, and the
    /// `#version 450` goldens addressed through the uniform-buffer upload path.
    /// Compares alpha (the shading signal) and reports MAE/p95/interior/edge
    /// MAE/coverage for both shadow modes. Also proves the upload is
    /// load-bearing: with the buffers bound but zeroed the pass must draw
    /// nothing, and halving the uploaded intensity must move the image.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn hlsl_ground_shadow_arm_matches_the_rust_constant() {
        use crate::shader::{GROUND_SHADOW_FRAGMENT_SHADER, GROUND_SHADOW_VERTEX_SHADER};

        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render ground-shadow parity probe".to_string(),
            width: PROBE_SIZE as u32,
            height: PROBE_SIZE as u32,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");

        let rust = GlProgram::from_source(GROUND_SHADOW_VERTEX_SHADER, GROUND_SHADOW_FRAGMENT_SHADER)
            .expect("the Rust ground-shadow pair compiles");
        let derived = GlProgram::from_source(
            ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
            ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
        )
        .expect("the HLSL-derived ground-shadow pair compiles");

        let model = Mat4::translation(Vec3::new(0.1, -0.05, 0.0))
            * Mat4::rotation_z(0.35)
            * Mat4::scaling(Vec3::new(1.2, 0.85, 1.0));
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 2.5), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 10.0);

        unsafe {
            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
            let color = create_color_texture(
                PROBE_SIZE,
                PROBE_SIZE,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            );
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                color,
                0,
            );
            assert_eq!(
                gl::glCheckFramebufferStatus(GL_FRAMEBUFFER),
                GL_FRAMEBUFFER_COMPLETE,
                "the probe target must be complete"
            );
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);

            let blocks = GroundShadowBlocks::new(&derived).expect("the derived blocks bind");
            assert_eq!(blocks.frame.binding(), 0, "GroundShadowFrame is binding 0");
            assert_eq!(blocks.params.binding(), 1, "GroundShadowParams is binding 1");

            for (kind, label, min_coverage) in
                [(0, "vehicle", 500usize), (1, "character", 200)]
            {
                // The Rust arm, uploaded exactly as the prologue does today.
                let reference = probe_ground_shadow(framebuffer, &rust, || {
                    rust.set_uniform_mat4("u_model", &model);
                    rust.set_uniform_mat4("u_view", &view);
                    rust.set_uniform_mat4("u_proj", &projection);
                    rust.set_uniform_1f("u_shadow_intensity", PROBE_INTENSITY);
                    rust.set_uniform_1i("u_shadow_type", kind);
                });
                // The derived arm through the uniform-buffer upload path.
                let uploaded = probe_ground_shadow(framebuffer, &derived, || {
                    blocks
                        .upload(&model, &view, &projection, PROBE_INTENSITY, kind)
                        .expect("the ground-shadow blocks upload");
                });

                let metrics = probe_metrics(&reference, &uploaded);
                println!(
                    "  [{label}] ground-shadow parity (derived UBO vs Rust glUniform): MAE {:.5} | p95 {:.5} | interior MAE {:.5} | edge MAE {:.5} ({} px) | coverage rust {} px, hlsl {} px, missing {}, extra {}",
                    metrics.mae,
                    metrics.p95,
                    metrics.interior_mae,
                    metrics.edge_mae,
                    metrics.edge_pixels,
                    metrics.reference_covered,
                    metrics.candidate_covered,
                    metrics.missing,
                    metrics.extra,
                );
                assert!(
                    metrics.reference_covered > min_coverage,
                    "[{label}] the probe must cover a real area: {} px",
                    metrics.reference_covered
                );
                assert!(metrics.mae < 0.02, "[{label}] MAE {:.5} exceeds 0.02", metrics.mae);
                assert!(metrics.p95 < 0.02, "[{label}] p95 {:.5} exceeds 0.02", metrics.p95);
                assert!(
                    metrics.edge_mae < 0.01,
                    "[{label}] edge MAE {:.5} exceeds 0.01",
                    metrics.edge_mae
                );

                // Teeth: the buffers are bound, so a zeroed upload must draw
                // nothing. Otherwise the pass could still be running on
                // leftover glUniform state and the comparison above would not
                // say the buffer is what the shader reads.
                let zeroed = probe_ground_shadow(framebuffer, &derived, || {
                    blocks
                        .frame
                        .upload(&[0u8; crate::shader::GROUND_SHADOW_FRAME_SIZE])
                        .expect("zero frame");
                    blocks
                        .params
                        .upload(&[0u8; crate::shader::GROUND_SHADOW_PARAMS_SIZE])
                        .expect("zero params");
                });
                assert_eq!(
                    zeroed.iter().filter(|pixel| probe_covered(pixel)).count(),
                    0,
                    "[{label}] a zeroed block must discard every fragment"
                );
                // And the uploaded intensity, not anything else, drives the result.
                let halved = probe_ground_shadow(framebuffer, &derived, || {
                    blocks
                        .upload(&model, &view, &projection, PROBE_INTENSITY * 0.5, kind)
                        .expect("half-intensity upload");
                });
                let moved = mean_alpha_difference(&reference, &halved);
                assert!(
                    moved > 0.05,
                    "[{label}] the buffer is not what the shader reads: halving the \
                     intensity moved the image by only {moved:.5}"
                );
            }

            // -- The failure mode the UBO path replaced ------------------------
            // Unbind both blocks and upload by qualified name: this is what the
            // pass did before it was wired to the blocks, and what a derived
            // program selected without them would still do. Measured rather
            // than assumed: whether `glUniform*` reaches a block member with no
            // buffer bound decides whether the named path could render at all.
            gl_bind_buffer_base(GL_UNIFORM_BUFFER, 0, 0);
            gl_bind_buffer_base(GL_UNIFORM_BUFFER, 1, 0);
            let uniform_reference = probe_ground_shadow(framebuffer, &rust, || {
                rust.set_uniform_mat4("u_model", &model);
                rust.set_uniform_mat4("u_view", &view);
                rust.set_uniform_mat4("u_proj", &projection);
                rust.set_uniform_1f("u_shadow_intensity", PROBE_INTENSITY);
                rust.set_uniform_1i("u_shadow_type", 0);
            });
            let uniform_only = probe_ground_shadow(framebuffer, &derived, || {
                derived.set_uniform_mat4("GroundShadowFrame.u_model", &model);
                derived.set_uniform_mat4("GroundShadowFrame.u_view", &view);
                derived.set_uniform_mat4("GroundShadowFrame.u_proj", &projection);
                derived.set_uniform_1f("GroundShadowParams.u_shadow_intensity", PROBE_INTENSITY);
                derived.set_uniform_1i("GroundShadowParams.u_shadow_type", 0);
            });
            let metrics = probe_metrics(&uniform_reference, &uniform_only);
            println!(
                "  [qualified glUniform, blocks unbound] ground-shadow parity: MAE {:.5} | p95 {:.5} | coverage rust {} px, hlsl {} px",
                metrics.mae, metrics.p95, metrics.reference_covered, metrics.candidate_covered
            );
            println!(
                "  [qualified glUniform, blocks unbound] locations: model {} view {} proj {} intensity {} type {}",
                derived.get_uniform_location("GroundShadowFrame.u_model"),
                derived.get_uniform_location("GroundShadowFrame.u_view"),
                derived.get_uniform_location("GroundShadowFrame.u_proj"),
                derived.get_uniform_location("GroundShadowParams.u_shadow_intensity"),
                derived.get_uniform_location("GroundShadowParams.u_shadow_type"),
            );
            assert!(
                metrics.mae >= 0.02,
                "glUniform reached the derived program's blocks after all; measured MAE {:.5}",
                metrics.mae
            );

            let error = take_gl_error();
            assert!(error.is_clean(), "GL error {}", error.summary());

            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            gl::glDeleteFramebuffers(1, &framebuffer);
            gl::glDeleteTextures(1, &color);
        }
    }

    // -- HLSL bloom-downsample arm through the uniform-block upload path -----

    /// Edge of the source texture the downsample probe samples, in pixels.
    const DOWNSAMPLE_PROBE_SOURCE: i32 = 64;
    /// Edge of the probe's render target: half the source, mirroring bloom
    /// half-resolution -> quarter-resolution.
    const DOWNSAMPLE_PROBE_TARGET: i32 = 32;

    /// A deterministic, high-frequency RGBA8 source: every texel differs
    /// enough that a 2x2 box average cannot coincide with any single tap.
    fn downsample_probe_pixels(size: i32) -> Vec<u8> {
        let mut pixels = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                pixels.push(((x * 37 + y * 11) & 0xff) as u8);
                pixels.push(((x * 5 + y * 73 + 17) & 0xff) as u8);
                pixels.push(((x * 19 + y * 29 + 91) & 0xff) as u8);
                pixels.push(255);
            }
        }
        pixels
    }

    /// The std140 packing is the downsample upload's byte contract: `u_texel`
    /// at offset 0 as two native floats, the D3D-packing pad zeroed, no tail.
    #[test]
    fn downsample_block_packing_matches_the_std140_layout() {
        assert_eq!(crate::shader::DOWNSAMPLE_TEXEL_OFFSET, 0);
        let bytes = downsample_params_bytes(0.0125, 0.025);
        assert_eq!(bytes.len(), crate::shader::DOWNSAMPLE_PARAMS_SIZE);
        assert_eq!(f32::from_ne_bytes(bytes[0..4].try_into().unwrap()), 0.0125);
        assert_eq!(f32::from_ne_bytes(bytes[4..8].try_into().unwrap()), 0.025);
        assert!(
            bytes[8..].iter().all(|byte| *byte == 0),
            "the pad member must stay zero: {:?}",
            &bytes[8..]
        );
        // The table is two vec2: the used texel and the pad. Dropping the pad
        // from the golden would shrink the block and fail here.
        assert_eq!(
            crate::shader::DOWNSAMPLE_PARAMS_BLOCK.members.len() * 8,
            crate::shader::DOWNSAMPLE_PARAMS_SIZE
        );
    }

    /// Both arms' sampler names are pinned to their actual shader text: the
    /// Rust constant's `u_source`, and the combined-sampler name spirv-cross
    /// emitted for the golden. A regenerated golden that renames the texture
    /// renames the sampler with it, and the pass would bind nothing.
    #[test]
    fn downsample_sampler_names_match_the_sources() {
        use crate::shader::{validate_glsl, ShaderSourceKind, ShaderStage};
        let rust = validate_glsl(DOWNSAMPLE_FRAGMENT, ShaderStage::Fragment)
            .expect("the Rust downsample fragment validates");
        assert!(
            rust.uniforms.contains(
                &downsample_sampler_name(ShaderSourceKind::RustConstant).to_string()
            ),
            "the Rust arm declares {}: {:?}",
            downsample_sampler_name(ShaderSourceKind::RustConstant),
            rust.uniforms
        );
        // On the Rust arm the texel is a loose uniform too; on the derived arm
        // it is a block member, which is exactly why the upload path differs.
        assert!(rust.uniforms.iter().any(|name| name == "u_texel"));
        let derived = validate_glsl(
            ow_shader::shipped::DOWNSAMPLE_FRAGMENT_GLSL,
            ShaderStage::Fragment,
        )
        .expect("the derived downsample fragment validates");
        assert_eq!(
            derived.uniforms,
            vec![downsample_sampler_name(ShaderSourceKind::HlslDerived).to_string()],
            "the derived arm's only loose uniform is its recombined sampler"
        );
        assert_ne!(
            downsample_sampler_name(ShaderSourceKind::RustConstant),
            downsample_sampler_name(ShaderSourceKind::HlslDerived),
            "the two arms cannot share a sampler name: spirv-cross renames it"
        );
    }

    /// Desktop-GL oracle for the HLSL bloom-downsample arm.
    ///
    /// Draws the pass's real quad through the same [`DownsamplePass`] the frame
    /// uses, once per arm, into an offscreen target sampling a deterministic
    /// source: the Rust `#version 130` pair with `u_texel` by name, and the
    /// `#version 450` goldens with `u_texel` through the std140 block. The
    /// derived image must equal the Rust image exactly - the port is a pure
    /// transcription of the same four-tap sum in the same order. The negative
    /// control unbinds the block: the texel reads zero, the taps collapse onto
    /// one texel and the image must move measurably.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn hlsl_downsample_arm_matches_the_rust_constant() {
        use crate::shader::ShaderSourceKind;

        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render downsample parity probe".to_string(),
            width: DOWNSAMPLE_PROBE_TARGET as u32,
            height: DOWNSAMPLE_PROBE_TARGET as u32,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        println!("  GL version: {}", gl::get_driver_string(gl::GL_VERSION));

        unsafe {
            // The probe source: NEAREST so every tap is an exact texel and the
            // comparison is about the program, not the filter.
            let mut source = 0u32;
            gl::glGenTextures(1, &mut source);
            gl::glBindTexture(gl::GL_TEXTURE_2D, source);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
            gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
            let pixels = downsample_probe_pixels(DOWNSAMPLE_PROBE_SOURCE);
            gl::glTexImage2D(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_RGBA as i32,
                DOWNSAMPLE_PROBE_SOURCE,
                DOWNSAMPLE_PROBE_SOURCE,
                0,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                pixels.as_ptr() as *const _,
            );

            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
            let color = create_color_texture(
                DOWNSAMPLE_PROBE_TARGET,
                DOWNSAMPLE_PROBE_TARGET,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            );
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                color,
                0,
            );
            assert_eq!(
                gl::glCheckFramebufferStatus(GL_FRAMEBUFFER),
                GL_FRAMEBUFFER_COMPLETE,
                "the probe target must be complete"
            );
            gl::glViewport(0, 0, DOWNSAMPLE_PROBE_TARGET, DOWNSAMPLE_PROBE_TARGET);
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);

            let quad: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
            // One source texel in UV: exactly the pass's `2.0 / width` when the
            // source is half the frame.
            let texel = (
                1.0 / DOWNSAMPLE_PROBE_SOURCE as f32,
                1.0 / DOWNSAMPLE_PROBE_SOURCE as f32,
            );

            let rust = DownsamplePass::new(ShaderSourceKind::RustConstant)
                .expect("the Rust downsample pair compiles");
            let derived = DownsamplePass::new(ShaderSourceKind::HlslDerived)
                .expect("the HLSL-derived downsample pair compiles");
            assert!(rust.block.is_none(), "the Rust arm has no uniform block");
            assert_eq!(
                derived
                    .block
                    .as_ref()
                    .expect("the derived arm binds its block")
                    .params
                    .binding(),
                crate::shader::DOWNSAMPLE_PARAMS_BLOCK.binding,
                "DownsampleParams is bound at the golden's point"
            );

            let probe = |pass: &DownsamplePass| -> Vec<[u8; 4]> {
                gl::glClearColor(0.0, 0.0, 0.0, 1.0);
                gl::glClear(gl::GL_COLOR_BUFFER_BIT);
                pass.draw(&quad, source, texel);
                gl::glFinish();
                let width = DOWNSAMPLE_PROBE_TARGET as usize;
                let mut raw = vec![0u8; width * width * 4];
                gl::glReadPixels(
                    0,
                    0,
                    DOWNSAMPLE_PROBE_TARGET,
                    DOWNSAMPLE_PROBE_TARGET,
                    gl::GL_RGBA,
                    gl::GL_UNSIGNED_BYTE,
                    raw.as_mut_ptr() as *mut _,
                );
                let mut out = vec![[0u8; 4]; width * width];
                for y in 0..width {
                    for x in 0..width {
                        let at = ((width - 1 - y) * width + x) * 4;
                        out[y * width + x] = [raw[at], raw[at + 1], raw[at + 2], raw[at + 3]];
                    }
                }
                out
            };

            let reference = probe(&rust);
            let candidate = probe(&derived);

            let mut differing_pixels = 0usize;
            let mut worst_channel = 0i32;
            let mut sum = 0f64;
            for (reference, candidate) in reference.iter().zip(&candidate) {
                let mut pixel_differs = false;
                for channel in 0..3 {
                    let difference =
                        (reference[channel] as i32 - candidate[channel] as i32).abs();
                    pixel_differs |= difference != 0;
                    worst_channel = worst_channel.max(difference);
                    sum += difference as f64;
                }
                if pixel_differs {
                    differing_pixels += 1;
                }
            }
            let mae = sum / (reference.len() * 3) as f64;
            println!(
                "  downsample parity (derived UBO vs Rust glUniform): MAE {mae:.6} | worst channel delta {worst_channel} | differing pixels {differing_pixels} / {}",
                reference.len()
            );
            assert_eq!(
                worst_channel, 0,
                "the derived program must reproduce the Rust image exactly"
            );
            assert_eq!(differing_pixels, 0);
            // The target is not trivially uniform, so equality is a real result.
            assert!(
                reference.iter().any(|pixel| *pixel != reference[0]),
                "the probe image must vary or exact equality proves nothing"
            );

            // Negative control: the same derived program with its block
            // unbound. `u_texel` then reads zero, all four taps collapse onto
            // one texel and the image must move measurably.
            gl_bind_buffer_base(
                GL_UNIFORM_BUFFER,
                crate::shader::DOWNSAMPLE_PARAMS_BLOCK.binding,
                0,
            );
            let unbound = probe(&derived);
            let mut moved = 0f64;
            let mut moved_pixels = 0usize;
            for (reference, unbound) in reference.iter().zip(&unbound) {
                let mut pixel_differs = false;
                for channel in 0..3 {
                    let difference =
                        (reference[channel] as i32 - unbound[channel] as i32).abs();
                    pixel_differs |= difference != 0;
                    moved += difference as f64;
                }
                if pixel_differs {
                    moved_pixels += 1;
                }
            }
            let moved_mae = moved / (reference.len() * 3) as f64;
            println!(
                "  [blocks unbound] downsample vs Rust: MAE {moved_mae:.6} | differing pixels {moved_pixels} / {}",
                reference.len()
            );
            assert!(
                moved_mae > 5.0,
                "unbinding the block changed almost nothing (MAE {moved_mae:.6}): \
                 the upload path is not what the shader reads"
            );

            let error = take_gl_error();
            assert!(error.is_clean(), "GL error {}", error.summary());

            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            gl::glDeleteFramebuffers(1, &framebuffer);
            gl::glDeleteTextures(1, &color);
            gl::glDeleteTextures(1, &source);
        }
    }

    #[test]
    fn spot_cone_fov_is_finite_for_out_of_range_cosines() {
        for value in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            2.0,
            -2.0,
            0.5,
        ] {
            let fov = spot_cone_fov(value);
            assert!(fov.is_finite(), "{value} -> {fov}");
            assert!((0.1..=3.0).contains(&fov), "{value} -> {fov}");
        }
        // A normal 35° half-angle cone keeps its full 70° FOV.
        let fov = spot_cone_fov(35f32.to_radians().cos());
        assert!(
            (fov - 70f32.to_radians()).abs() < 1.0e-4,
            "fov {fov} should be 70 degrees"
        );
    }

    /// End-to-end TAA check with resolved-texture readback: the weight-zero
    /// first frame must equal the lighting buffer, a static camera must
    /// converge, a camera cut must drop history, and a moved object must not
    /// leave a ghost.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn taa_resolves_jittered_frames() {
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render TAA probe".to_string(),
            width: 64,
            height: 64,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let gpu = GpuDeferred::new(64, 64).expect("GPU deferred pipeline");

        // High-frequency checker back wall plus a purple front wall that
        // moves aside; the checker makes every jitter phase a different
        // sample, so accumulation is observable.
        let mut back_vertices = Vec::new();
        let mut back_indices = Vec::new();
        let cells = 8u32;
        let extent = 8.0f32;
        for row in 0..cells {
            for column in 0..cells {
                let x0 = -extent + 2.0 * extent * column as f32 / cells as f32;
                let x1 = -extent + 2.0 * extent * (column + 1) as f32 / cells as f32;
                let y0 = -extent + 2.0 * extent * row as f32 / cells as f32;
                let y1 = -extent + 2.0 * extent * (row + 1) as f32 / cells as f32;
                let shade = if (row + column) % 2 == 0 { 0.8 } else { 0.1 };
                let color = Vec4::new(shade, shade * 0.5, 1.0 - shade, 1.0);
                let base = back_vertices.len() as u32;
                for (x, y) in [(x0, y0), (x0, y1), (x1, y1), (x1, y0)] {
                    back_vertices.push(
                        Vertex::new(Vec3::new(x, y, -2.0))
                            .with_normal(Vec3::new(0.0, 0.0, 1.0))
                            .with_color(color),
                    );
                }
                back_indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            }
        }
        let front_vertices = [
            Vertex::new(Vec3::new(-2.0, -2.0, 0.0))
                .with_normal(Vec3::new(0.0, 0.0, 1.0))
                .with_color(Vec4::new(0.45, 0.1, 0.45, 1.0)),
            Vertex::new(Vec3::new(-2.0, 2.0, 0.0))
                .with_normal(Vec3::new(0.0, 0.0, 1.0))
                .with_color(Vec4::new(0.45, 0.1, 0.45, 1.0)),
            Vertex::new(Vec3::new(2.0, 2.0, 0.0))
                .with_normal(Vec3::new(0.0, 0.0, 1.0))
                .with_color(Vec4::new(0.45, 0.1, 0.45, 1.0)),
            Vertex::new(Vec3::new(2.0, -2.0, 0.0))
                .with_normal(Vec3::new(0.0, 0.0, 1.0))
                .with_color(Vec4::new(0.45, 0.1, 0.45, 1.0)),
        ];
        let front_indices = [0u32, 1, 2, 0, 2, 3];
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let lighting = GpuLighting::new(
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::ONE,
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::ZERO,
        );
        let render_on = |gpu: &GpuDeferred, front: Mat4, view: &Mat4| {
            let objects = [
                GpuObject {
                    vertices: &back_vertices,
                    indices: &back_indices,
                    model: Mat4::IDENTITY,
                    material: GpuMaterial::flat(0.9, 0.0),
                    bones: None,
                    bone_count: 0,
                },
                GpuObject {
                    vertices: &front_vertices,
                    indices: &front_indices,
                    model: front,
                    material: GpuMaterial::flat(0.9, 0.0),
                    bones: None,
                    bone_count: 0,
                },
            ];
            let overlay =
                gpu.render_for_overlays(&objects, view, &projection, &lighting, object_bounds(&objects));
            gpu.finish();
            assert_eq!(overlay * *view, gpu.last_view_projection());
            overlay
        };
        let render = |front: Mat4, view: &Mat4| render_on(&gpu, front, view);
        let resolved = || gpu.read_taa_resolved().expect("TAA history target");
        let max_diff = |a: &[Vec4], b: &[Vec4]| {
            a.iter()
                .zip(b)
                .map(|(p, q)| {
                    (p.x - q.x).abs().max((p.y - q.y).abs()).max((p.z - q.z).abs())
                })
                .fold(0.0f32, f32::max)
        };

        assert!(!gpu.taa_enabled(), "TAA must be opt-in for the parity harness");
        assert!(
            gpu.read_taa_resolved().is_none(),
            "TAA history must not be allocated before the first enable"
        );
        gpu.set_taa_enabled(true);
        assert!(gpu.taa_enabled());

        // First frame resolves at weight zero: identical to the lighting buffer.
        let overlay = render(Mat4::IDENTITY, &view);
        assert_eq!(overlay, jittered_projection(&projection, taa_jitter(0), 64, 64));
        let lighting_first = gpu.read_lighting();
        let first = resolved();
        assert!(
            max_diff(&first, &lighting_first) < 1.0e-3,
            "weight-zero frame must equal the lighting buffer"
        );
        assert!(
            first
                .iter()
                .all(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite()),
            "resolved frame contains non-finite colours"
        );

        // Regression pin: the history position attachment is RGBA32F and must
        // keep signed world coordinates. It used to be written through the HDR
        // colour sanitiser (clamped to [0, 60000]), so every pixel with a
        // negative world coordinate failed the next frame's rejection test and
        // TAA degenerated to the plain jittered sample there - the TAA parity
        // variant's visible residual at (435, 219) was exactly such a pixel,
        // alternating between two faces with its history always rejected.
        render(Mat4::IDENTITY, &view);
        let lighting_second = gpu.read_lighting();
        let second = resolved();

        // Motion-vector attachment: every covered pixel stores a valid vector
        // whose pixel offset is the camera reprojection of its world position
        // between the two jitter phases, and background pixels store none.
        let previous_vp = jittered_projection(&projection, taa_jitter(0), 64, 64) * view;
        let current_vp = jittered_projection(&projection, taa_jitter(1), 64, 64) * view;
        let resolution = Vec2::new(64.0, 64.0);
        let positions = gpu.read_position();
        let velocity = gpu.read_velocity();
        let mut checked = 0usize;
        let mut largest = 0.0f32;
        for (index, (world, motion)) in positions.iter().zip(velocity.iter()).enumerate() {
            if world.w < 0.5 {
                assert_eq!(
                    (motion.x, motion.y, motion.z, motion.w),
                    (0.0, 0.0, 0.0, 0.0),
                    "background pixel {index} carries a motion vector"
                );
                continue;
            }
            assert!(
                motion.w >= 0.5,
                "covered pixel {index} has no valid motion vector: {motion:?}"
            );
            assert!(
                motion.z > 0.0,
                "covered pixel {index} lost its previous view depth: {motion:?}"
            );
            let (expected, expected_w) = motion_vector(
                &previous_vp,
                &current_vp,
                Vec3::new(world.x, world.y, world.z),
                resolution,
            )
            .expect("a covered point is in front of both cameras");
            assert!(
                (motion.z - expected_w).abs() <= 1.0e-2 * expected_w.max(1.0),
                "pixel {index} stores previous depth {} instead of {expected_w}",
                motion.z
            );
            let error = Vec2::new(motion.x - expected.x, motion.y - expected.y).length();
            assert!(
                error <= 0.15,
                "pixel {index} motion ({}, {}) disagrees with the reprojection ({}, {}) by {error} px",
                motion.x,
                motion.y,
                expected.x,
                expected.y
            );
            largest = largest.max(Vec2::new(motion.x, motion.y).length());
            checked += 1;
        }
        assert!(checked > 1_000, "only {checked} covered pixels were checked");
        assert!(
            largest > 0.05,
            "the motion-vector attachment is identically zero ({largest} px)"
        );
        println!(
            "  [TAA] motion vectors: {checked} covered px agree with the camera reprojection (largest {largest:.3} px)"
        );

        let read_history_position = |x: i32, y: i32| {
            let mut pixel = [0f32; 4];
            unsafe {
                with_read_framebuffer(
                    gpu.taa_targets.get().framebuffers[gpu.taa_history.get()],
                    || {
                        gl::glReadBuffer(GL_COLOR_ATTACHMENT0 + 1);
                        gl::glReadPixels(
                            x,
                            63 - y,
                            1,
                            1,
                            gl::GL_RGBA,
                            GL_FLOAT,
                            pixel.as_mut_ptr() as *mut _,
                        );
                    },
                );
            }
            pixel
        };
        // A pixel on the checker wall (z < 0, which the old clamp folded to 0)
        // whose shading changed the most between the two jitter phases.
        let mut pin = None;
        let mut best = 0.0f32;
        for y in 1..63usize {
            for x in 1..63usize {
                let index = y * 64 + x;
                let position = gpu.read_gbuffer_pixel(x as i32, 63 - y as i32)[2];
                if position.w < 0.5 || position.z >= -1.0 {
                    continue;
                }
                let change = (lighting_second[index].x - lighting_first[index].x)
                    .abs()
                    .max((lighting_second[index].y - lighting_first[index].y).abs())
                    .max((lighting_second[index].z - lighting_first[index].z).abs());
                if change > best {
                    best = change;
                    pin = Some((x, y, index, position));
                }
            }
        }
        let (x, y, index, position) = pin.expect("a negative-coordinate checker pixel");
        assert!(
            best > 0.1,
            "pin pixel does not change between jitter phases: {best}"
        );
        let stored = read_history_position(x as i32, y as i32);
        assert!(
            (stored[0] - position.x).abs() < 1.0e-3
                && (stored[1] - position.y).abs() < 1.0e-3
                && (stored[2] - position.z).abs() < 1.0e-3,
            "history position ({}, {}, {}) lost the world position ({}, {}, {})",
            stored[0],
            stored[1],
            stored[2],
            position.x,
            position.y,
            position.z
        );
        let blended = (second[index].x - lighting_second[index].x)
            .abs()
            .max((second[index].y - lighting_second[index].y).abs())
            .max((second[index].z - lighting_second[index].z).abs());
        println!(
            "  [TAA] signed-position pin ({x}, {y}): world ({:.4},{:.4},{:.4}) stored ({:.4},{:.4},{:.4}) | phase change {best:.4} | blend {blended:.4}",
            position.x, position.y, position.z, stored[0], stored[1], stored[2]
        );
        assert!(
            blended > best * 0.3,
            "resolved pixel ({x}, {y}) is not blended: |resolved - current| {blended} vs phase change {best}"
        );

        // Static camera: the accumulation settles.
        for _ in 0..24 {
            render(Mat4::IDENTITY, &view);
        }
        let settled = resolved();
        render(Mat4::IDENTITY, &view);
        let converged = resolved();
        let mean_diff = settled
            .iter()
            .zip(converged.iter())
            .map(|(a, b)| {
                ((a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()) / 3.0
            })
            .sum::<f32>()
            / settled.len() as f32;
        assert!(mean_diff < 0.01, "static TAA never converged: {mean_diff}");

        // Accumulation parity: the resolved frame must beat the worst single
        // jitter phase against the average of one full jitter cycle. Reset so
        // the 16 collected frames are exactly the phases the cycle averages:
        // the first frame seeds history at weight zero, the next 16 fill it.
        gpu.reset_taa_history();
        render(Mat4::IDENTITY, &view);
        let mut sum = vec![Vec4::ZERO; settled.len()];
        let mut frames = Vec::new();
        for _ in 0..TAA_JITTER_FRAMES {
            render(Mat4::IDENTITY, &view);
            let frame = gpu.read_lighting();
            for (accumulated, pixel) in sum.iter_mut().zip(frame.iter()) {
                *accumulated += *pixel;
            }
            frames.push(frame);
        }
        let last_frame = frames.last().expect("one jitter cycle");
        let inverse = 1.0 / TAA_JITTER_FRAMES as f32;
        let average: Vec<Vec4> = sum.iter().map(|pixel| *pixel * inverse).collect();
        let resolved_cycle = resolved();
        let cycle_state = gpu
            .read_taa_accumulation()
            .expect("cycle state after a full cycle");
        let mean_error = |a: &[Vec4], b: &[Vec4]| {
            a.iter()
                .zip(b)
                .map(|(p, q)| {
                    ((p.x - q.x).abs() + (p.y - q.y).abs() + (p.z - q.z).abs()) / 3.0
                })
                .sum::<f32>()
                / a.len() as f32
        };
        let resolved_error = mean_error(&resolved_cycle, &average);
        let worst_single_error = frames
            .iter()
            .map(|frame| mean_error(frame, &average))
            .fold(0.0f32, f32::max);
        assert!(
            resolved_error < 0.02,
            "TAA diverges from the supersampled average: {resolved_error}"
        );
        // Per-pixel bounds. The plain max is not a cycle-quality metric: it is
        // dominated by pixels whose history was rejected on the last frame
        // (count 0, so the resolve wrote the clamped history/current instead of
        // a cycle mean). Measured on the RX 580 at HEAD: overall max 0.116013
        // on the cycle path and 0.116013 with the EMA path forced - identical,
        // so the 0.2 bound can never discriminate and stays only as a gross
        // sanity bound. Two bounds that do:
        // - p95: the rejected tail is under 10% of the screen, so the 95th
        //   percentile is a cycle mean. Measured 0.001194 on the cycle path
        //   against 0.062531 on the forced EMA path; 0.01 is 8x above the
        //   cycle and 6x below the EMA.
        // - max over pixels that completed a cycle (count >= 16): measured
        //   0.001377, the half-float storage of the running mean. 0.01 leaves
        //   ~7x margin. The EMA path writes no cycle state at all, so it has no
        //   full-count pixel; the count assertion below keeps that set
        //   non-empty and this bound non-vacuous.
        let error = |p: &Vec4, q: &Vec4| {
            (p.x - q.x).abs().max((p.y - q.y).abs()).max((p.z - q.z).abs())
        };
        let resolved_max_error = resolved_cycle
            .iter()
            .zip(average.iter())
            .map(|(p, q)| error(p, q))
            .fold(0.0f32, f32::max);
        let mut errors: Vec<f32> = resolved_cycle
            .iter()
            .zip(average.iter())
            .map(|(p, q)| error(p, q))
            .collect();
        errors.sort_by(f32::total_cmp);
        // Nearest-rank 95th percentile.
        let p95_error = errors[(errors.len() - 1) * 95 / 100];
        println!(
            "  [TAA] per-pixel error vs cycle average: max {resolved_max_error:.6} | p95 {p95_error:.6}"
        );
        assert!(
            resolved_max_error < 0.2,
            "a resolved pixel is {resolved_max_error} away from the cycle average"
        );
        assert!(
            p95_error < 0.01,
            "the p95 resolved pixel is {p95_error} away from the cycle average \
             (cycle path measured 0.0012, forced EMA 0.0625)"
        );
        // The bounded multi-frame history: at the last frame of the cycle a
        // pixel that was never rejected holds exactly one jitter cycle (16
        // samples), so the window is bounded rather than growing forever.
        let full_pixels: Vec<usize> = cycle_state
            .iter()
            .enumerate()
            .filter(|(_, state)| state.w >= TAA_JITTER_FRAMES as f32 - 0.5)
            .map(|(index, _)| index)
            .collect();
        let full = full_pixels.len();
        let accumulated = cycle_state.iter().filter(|state| state.w > 0.0).count();
        println!(
            "  [TAA] cycle state at the last frame: {full} px at full count of {accumulated} accumulated px"
        );
        assert!(
            accumulated > 0 && full * 2 > accumulated,
            "the bounded cycle never filled: {full} of {accumulated} px reached {TAA_JITTER_FRAMES} samples"
        );
        let full_max_error = full_pixels
            .iter()
            .map(|&index| error(&resolved_cycle[index], &average[index]))
            .fold(0.0f32, f32::max);
        println!("  [TAA] max error over full-count px: {full_max_error:.6}");
        assert!(
            full_max_error < 0.01,
            "a full-count pixel is {full_max_error} away from the cycle average"
        );

        // The bounded window restarts at the cycle length: the 17th frame
        // must reset the count to one and restart the mean at its sample
        // instead of folding a 17th phase into the cycle. The frame after the
        // completed cycle is jitter phase 1 again, so its sample is
        // `frames[0]` in a static scene, but read it back instead of assuming.
        render(Mat4::IDENTITY, &view);
        let restart_frame = gpu.read_lighting();
        let restarted_state = gpu
            .read_taa_accumulation()
            .expect("cycle state after the restart frame");
        let mut worst_restart = 0.0f32;
        let mut largest_jump = 0.0f32;
        for &index in &full_pixels {
            assert_eq!(
                restarted_state[index].w, 1.0,
                "px {index}: the count must restart at one after {TAA_JITTER_FRAMES} samples"
            );
            let running = Vec3::new(
                restarted_state[index].x,
                restarted_state[index].y,
                restarted_state[index].z,
            );
            let current = Vec3::new(
                restart_frame[index].x,
                restart_frame[index].y,
                restart_frame[index].z,
            );
            worst_restart = worst_restart.max((running - current).length());
            let before = Vec3::new(
                cycle_state[index].x,
                cycle_state[index].y,
                cycle_state[index].z,
            );
            largest_jump = largest_jump.max((before - current).length());
        }
        println!(
            "  [TAA] restart at frame {}: |mean - sample| before {largest_jump:.4} -> after {worst_restart:.6}",
            TAA_JITTER_FRAMES + 1
        );
        assert!(
            largest_jump > 0.02,
            "the restart frame is indistinguishable from the completed mean ({largest_jump}): \
             the pin would not notice a missing restart"
        );
        // A restart writes running = current and count = 1, both exact in the
        // RGBA16F attachment (the lighting sample is already half precision).
        assert!(
            worst_restart < 1.0e-6,
            "the running mean did not restart at the current sample: {worst_restart}"
        );

        // Four more frames grow the restarted mean again, and the GPU state
        // must match the CPU mirror stepped over the same samples: the mirror
        // restarts on the first step (count 16) and then averages 2..4.
        let mut tail = vec![restart_frame];
        for _ in 0..3 {
            render(Mat4::IDENTITY, &view);
            tail.push(gpu.read_lighting());
        }
        let grown_state = gpu
            .read_taa_accumulation()
            .expect("cycle state after four frames of the new cycle");
        let mut worst_mirror = 0.0f32;
        for &index in &full_pixels {
            let mut running = Vec3::new(
                cycle_state[index].x,
                cycle_state[index].y,
                cycle_state[index].z,
            );
            let mut count = cycle_state[index].w;
            for frame in &tail {
                let current = Vec3::new(frame[index].x, frame[index].y, frame[index].z);
                let (next_running, next_count) =
                    cycle_accumulate(running, count, current, TAA_JITTER_FRAMES);
                running = next_running;
                count = next_count;
            }
            assert_eq!(
                grown_state[index].w, count,
                "px {index}: the restarted count does not match the CPU mirror"
            );
            let gpu_running = Vec3::new(
                grown_state[index].x,
                grown_state[index].y,
                grown_state[index].z,
            );
            worst_mirror = worst_mirror.max((gpu_running - running).length());
        }
        println!(
            "  [TAA] four frames after the restart: count {:.0} | GPU vs CPU mirror {worst_mirror:.6}",
            grown_state[full_pixels[0]].w
        );
        assert!(
            worst_mirror < 0.01,
            "the restarted GPU mean diverged from the CPU mirror: {worst_mirror}"
        );
        assert!(
            resolved_error < worst_single_error,
            "TAA ({resolved_error}) is no better than the worst jitter phase ({worst_single_error})"
        );
        assert!(
            max_diff(&resolved_cycle, last_frame) > 1.0e-3,
            "TAA output equals a single frame, so nothing accumulated"
        );
        // Containment: every resolved pixel must stay inside the 3x3-dilated
        // min/max of the jitter phases. Both paths are convex combinations of
        // current/clamped in-box values, so an escaped pixel would mean
        // history bypassed the clamp (indexing, rejection or weight bug), not
        // antialiasing.
        let escape = |value: f32, low: f32, high: f32| {
            (low - value).max(value - high).max(0.0)
        };
        let (mut escaped, mut worst_escape) = (0usize, 0.0f32);
        for y in 1..63usize {
            for x in 1..63usize {
                let index = y * 64 + x;
                let mut minimum = Vec4::splat(f32::MAX);
                let mut maximum = Vec4::splat(f32::MIN);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let at = ((y as i32 + dy) * 64 + (x as i32 + dx)) as usize;
                        for frame in &frames {
                            let pixel = frame[at];
                            minimum = Vec4::new(
                                minimum.x.min(pixel.x),
                                minimum.y.min(pixel.y),
                                minimum.z.min(pixel.z),
                                minimum.w.min(pixel.w),
                            );
                            maximum = Vec4::new(
                                maximum.x.max(pixel.x),
                                maximum.y.max(pixel.y),
                                maximum.z.max(pixel.z),
                                maximum.w.max(pixel.w),
                            );
                        }
                    }
                }
                let pixel = resolved_cycle[index];
                let worst_channel = escape(pixel.x, minimum.x, maximum.x)
                    .max(escape(pixel.y, minimum.y, maximum.y))
                    .max(escape(pixel.z, minimum.z, maximum.z));
                if worst_channel > 0.02 {
                    escaped += 1;
                    worst_escape = worst_escape.max(worst_channel);
                }
            }
        }
        assert_eq!(
            escaped, 0,
            "resolved escaped the local temporal range in {escaped} px (worst {worst_escape})"
        );

        // Disocclusion: the front wall leaves the scene, so the pixels it
        // covered now show the back wall. Depth rejection must drop the old
        // history instead of keeping the purple wall.
        render(Mat4::IDENTITY.translate(Vec3::new(0.0, 0.0, 100.0)), &view);
        let moved_lighting = gpu.read_lighting();
        let moved = resolved();
        // Central window fully covered by the old front wall (the wall spans
        // about 15 px at this distance).
        let mut ghosted = 0usize;
        for y in 26..38usize {
            for x in 26..38usize {
                let index = y * 64 + x;
                let (a, b) = (moved[index], moved_lighting[index]);
                let diff = (a.x - b.x).abs().max((a.y - b.y).abs()).max((a.z - b.z).abs());
                if diff > 1.0e-3 {
                    ghosted += 1;
                }
            }
        }
        assert_eq!(ghosted, 0, "removed object left a ghost in {ghosted} pixels");

        // Ordinary camera motion keeps history: a step below every cut
        // threshold reprojects instead of restarting the accumulation.
        let before_move = gpu.taa_frame.get();
        let near_view = Mat4::look_at(Vec3::new(0.4, 0.2, 6.0), Vec3::ZERO, Vec3::UP);
        render(Mat4::IDENTITY, &near_view);
        assert!(
            gpu.taa_has_history.get(),
            "a normal camera move must keep history"
        );
        assert_eq!(
            gpu.taa_frame.get(),
            before_move + 1,
            "a normal camera move must not restart the jitter ramp"
        );

        // Camera cut: history is dropped, so the resolved frame is the
        // current lighting buffer again.
        let cut_view = Mat4::look_at(Vec3::new(30.0, 0.0, 6.0), Vec3::ZERO, Vec3::UP);
        render(Mat4::IDENTITY, &cut_view);
        let cut_lighting = gpu.read_lighting();
        let cut = resolved();
        assert!(
            max_diff(&cut, &cut_lighting) < 1.0e-3,
            "camera cut must not blend stale history"
        );
        assert_eq!(
            gpu.taa_frame.get(),
            1,
            "a camera cut restarts the accumulation from the current frame"
        );

        // Explicit reset keeps the same guarantees.
        gpu.reset_taa_history();
        render(Mat4::IDENTITY, &view);
        let reset = resolved();
        let reset_lighting = gpu.read_lighting();
        assert!(max_diff(&reset, &reset_lighting) < 1.0e-3);

        // Render-target resize: Prologue's resize path recreates the pipeline
        // (`Renderer::resize` -> `GpuDeferred::new`), so the new targets cannot
        // inherit the TAA flag or a history accumulated at the old size.
        let resized = GpuDeferred::new(48, 48).expect("resized pipeline");
        assert!(!resized.taa_enabled(), "a recreated pipeline starts with TAA off");
        assert!(
            resized.read_taa_resolved().is_none(),
            "a recreated pipeline has no history to inherit"
        );
        resized.set_taa_enabled(true);
        render_on(&resized, Mat4::IDENTITY, &view);
        let resized_first = resized
            .read_taa_resolved()
            .expect("resized TAA history target");
        let resized_lighting = resized.read_lighting();
        assert!(
            max_diff(&resized_first, &resized_lighting) < 1.0e-3,
            "the first frame after a resize must resolve at weight zero"
        );

        // Disabling keeps the toggle honest; enabling again restarts.
        gpu.set_taa_enabled(false);
        assert!(!gpu.taa_enabled());
        assert_eq!(render(Mat4::IDENTITY, &view), projection);
        gpu.set_taa_enabled(true);
        assert!(gpu.taa_enabled());
    }

    /// Committed bound for the overlay crawl, in mean byte difference per
    /// channel per frame over the overlay footprint. On the RX 580 the post
    /// arm measures 4.94 and the HDR arm 1.22, so 2.5 sits between them with
    /// about 2x margin on each side. The arm ratio is asserted separately: a
    /// bound alone would admit a regression that moved both arms.
    const OVERLAY_CRAWL_BOUND: f64 = 2.5;

    /// Residual, as the largest per-channel byte difference from the
    /// overlay-free background, under which a vacated pixel counts as
    /// cleared: below the composite's dithering and half-float history noise
    /// on a flat wall, so the old overlay is no longer visible. W27-18's HDR
    /// residuals by frames since vacation were `[36, 1]` (row 6 of
    /// `docs/reviews/wave-27-gpu-gate.md`): the frame of vacation is the peak
    /// and the next frame is already at 1, so 6 clears the ghost with room to
    /// spare without calling the peak itself cleared.
    const OVERLAY_MOTION_THRESHOLD: u32 = 6;

    /// Committed sensitivity bound for the moving overlay's residual in the
    /// HDR arm, in bytes, on the first frame after a pixel is vacated. W27-18
    /// measured it on the RX 580 (row 6 of
    /// `docs/reviews/wave-27-gpu-gate.md`): the post arm peaks at 0 (it never
    /// enters the resolve) and the HDR arm at 36, so 18 sits between them with
    /// 18 bytes of margin on each side. Asserted in both directions: the HDR
    /// arm must exceed it (the history really carries a vacated overlay) and
    /// the post arm must stay under it (the negative control).
    const OVERLAY_MOTION_PEAK_BOUND: u32 = 18;

    /// Committed bound for how many frames a vacated pixel may keep a
    /// residual at or above [`OVERLAY_MOTION_THRESHOLD`]. W27-18 measured it
    /// on the RX 580 (row 6 of `docs/reviews/wave-27-gpu-gate.md`): the HDR
    /// arm clears in one frame (the 3x3 neighbourhood clamp drops the ghost
    /// as soon as the overlay is more than a pixel away) and the post arm in
    /// zero; four leaves 4x headroom while still catching a regression that
    /// let the cycle window keep a ghost for most of its 16 frames.
    const OVERLAY_MOTION_PERSISTENCE_BOUND: usize = 4;

    /// Measures the sub-pixel crawl of a forward overlay over a
    /// TAA-stabilised scene, in both chains the Prologue can take.
    ///
    /// The overlay is a flat quad in front of a wall, drawn with the exact
    /// jittered projection the deferred frame used - the same contract as the
    /// Prologue's water, particle and emissive passes:
    /// - **post** (the pre-TAA-05 chain): the frame completes through post and
    ///   composite, then the overlay blends over it in the default
    ///   framebuffer. It never enters history, so every Halton phase
    ///   rasterises it at a different sub-pixel offset.
    /// - **HDR**: the frame pauses after lighting, the overlay blends into the
    ///   target the resolve reads, and the post stack runs afterwards.
    ///
    /// Crawl is the mean per-pixel `|frame_n - frame_{n-1}|` over the second
    /// jitter cycle (the first fills the history). The post arm must exceed
    /// [`OVERLAY_CRAWL_BOUND`] - that is the defect, measured - and the HDR arm
    /// must stay under it. The last resolve of each arm is compared too: the
    /// overlay is inside the HDR history and outside the post one, which is
    /// the mechanism, not just its effect.
    ///
    /// The static case cannot see a ghost that fades instead of flickering:
    /// the overlay never leaves a pixel, so only the steady-state crawl is
    /// measured. The same quad is therefore also swept two texels per frame
    /// and the residual at vacated pixels is tracked until it clears
    /// ([`OVERLAY_MOTION_THRESHOLD`]): the peak is bounded by
    /// [`OVERLAY_MOTION_PEAK_BOUND`] and the linger by
    /// [`OVERLAY_MOTION_PERSISTENCE_BOUND`]. The post arm is the negative
    /// control there - it draws after the resolve, so its vacated pixels are
    /// clean on the first frame.
    ///
    /// # Moving-overlay policy (W26-20)
    ///
    /// Keep the HDR join. W27-18 measured a moving overlay on the RX 580
    /// (row 6 of `docs/reviews/wave-27-gpu-gate.md`): the peak residual is
    /// 36 bytes and the ghost clears in one frame, well inside
    /// [`OVERLAY_MOTION_PERSISTENCE_BOUND`], so the join that removes the
    /// static overlay's crawl stays for moving ones too. The policy
    /// alternatives cost more than the measured defect - a judgement, not a
    /// measurement: splitting short-lived particles out of the HDR chain
    /// changes the `draw_overlays` order contract, scaling overlay pixels'
    /// history weight down spends the crawl improvement, and an overlay
    /// velocity attachment is a new per-overlay input the blend passes do not
    /// write. Re-open the policy only with a measurement beyond the bound.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn overlays_join_the_taa_history_instead_of_crawling() {
        let size = 128i32;
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render overlay crawl probe".to_string(),
            width: size as u32,
            height: size as u32,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let gpu = GpuDeferred::new(size as u32, size as u32).expect("GPU deferred pipeline");

        // Background wall covering the view, two metres behind the overlay.
        let wall_vertices = [
            Vertex::new(Vec3::new(-8.0, -8.0, -2.0)).with_normal(Vec3::new(0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(8.0, -8.0, -2.0)).with_normal(Vec3::new(0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(8.0, 8.0, -2.0)).with_normal(Vec3::new(0.0, 0.0, 1.0)),
            Vertex::new(Vec3::new(-8.0, 8.0, -2.0)).with_normal(Vec3::new(0.0, 0.0, 1.0)),
        ];
        let quad_indices = [0u32, 1, 2, 0, 2, 3];
        let objects = [GpuObjectHistory::new(GpuObject {
            vertices: &wall_vertices,
            indices: &quad_indices,
            model: Mat4::IDENTITY,
            material: GpuMaterial::flat(0.9, 0.0),
            bones: None,
            bone_count: 0,
        })];
        let bounds = (Vec3::splat(-8.0), Vec3::splat(8.0));
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let lighting = GpuLighting::new(
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::ONE,
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::ZERO,
        );

        // World-space overlay quad, drawn with the frame's jittered
        // view-projection exactly like the Prologue's blended passes.
        let overlay_vertices = [
            Vertex::new(Vec3::new(-1.0, -1.0, 0.0)),
            Vertex::new(Vec3::new(1.0, -1.0, 0.0)),
            Vertex::new(Vec3::new(1.0, 1.0, 0.0)),
            Vertex::new(Vec3::new(-1.0, 1.0, 0.0)),
        ];
        let overlay_indices = [0u32, 1, 2, 0, 2, 3];
        // Escaped literals, not raw strings: the shader audit treats every
        // `r#"..."#` starting with `#version` as a shipped program literal, and
        // this probe is test-only.
        let overlay_program = GlProgram::from_source_with_attribs(
            "#version 130\n\
             in vec3 in_position;\n\
             uniform mat4 u_view_projection;\n\
             // Screen-space translation in NDC, applied after the projection\n\
             // so a moving overlay advances an exact number of pixels.\n\
             uniform vec2 u_offset;\n\
             void main() {\n\
                 gl_Position = u_view_projection * vec4(in_position, 1.0);\n\
                 gl_Position.xy += u_offset * gl_Position.w;\n\
             }\n",
            "#version 130\n\
             uniform vec4 u_color;\n\
             out vec4 fragColor;\n\
             void main() {\n\
                 fragColor = u_color;\n\
             }\n",
            &[(0, "in_position")],
        )
        .expect("the overlay probe program compiles");

        let draw_overlay = |overlay_projection: &Mat4, into_hdr: bool, offset_texels: f32| unsafe {
            if into_hdr {
                gpu.bind_overlay_target();
            } else {
                // The completed frame left the default framebuffer bound with
                // the scene depth blitted into it.
                gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
                gl::glViewport(0, 0, size, size);
                gl::glEnable(gl::GL_DEPTH_TEST);
                gl::glDepthFunc(gl::GL_LEQUAL);
            }
            gl::glEnable(gl::GL_BLEND);
            gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
            gl::glDepthMask(0);
            overlay_program.bind();
            overlay_program.set_uniform_mat4("u_view_projection", &(*overlay_projection * view));
            overlay_program.set_uniform_2f("u_offset", offset_texels * 2.0 / size as f32, 0.0);
            overlay_program.set_uniform_4f("u_color", 0.1, 0.85, 0.2, 0.8);
            // One bind per overlay draw, so a fresh cache is the honest scope:
            // the disable below clears the arrays this cache would claim.
            bind_vertex_layout(&VertexLayoutCache::default(), &overlay_vertices, None);
            gl::glDrawElements(
                gl::GL_TRIANGLES,
                overlay_indices.len() as i32,
                gl::GL_UNSIGNED_INT,
                overlay_indices.as_ptr() as *const _,
            );
            disable_vertex_layout();
            gl::glDepthMask(1);
            gl::glDisable(gl::GL_BLEND);
        };

        let read_composite = || {
            let mut pixels = vec![0u8; (size * size * 4) as usize];
            unsafe {
                gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
                gl::glReadPixels(
                    0,
                    0,
                    size,
                    size,
                    gl::GL_RGBA,
                    gl::GL_UNSIGNED_BYTE,
                    pixels.as_mut_ptr() as *mut _,
                );
            }
            pixels
        };

        let no_batches: &[GpuInstancedObject] = &[];
        let run_arm = |into_hdr: bool| {
            // Reset so both arms visit the same Halton phases from the same
            // history state.
            gpu.reset_taa_history();
            let mut frames = Vec::with_capacity(2 * TAA_JITTER_FRAMES as usize);
            for _ in 0..2 * TAA_JITTER_FRAMES {
                let overlay_projection = if into_hdr {
                    gpu.render_instanced_for_overlays_with_history_into_hdr(
                        &objects,
                        no_batches,
                        &view,
                        &projection,
                        &lighting,
                        bounds,
                    )
                } else {
                    gpu.render_instanced_for_overlays_with_history(
                        &objects,
                        no_batches,
                        &view,
                        &projection,
                        &lighting,
                        bounds,
                    )
                };
                draw_overlay(&overlay_projection, into_hdr, 0.0);
                if into_hdr {
                    gpu.finish_overlay_frame(&view, &projection);
                }
                gpu.finish();
                frames.push(read_composite());
            }
            (frames, gpu.read_taa_resolved().expect("TAA history target"))
        };

        // Conservative screen footprint of the overlay (its unjittered
        // corners plus a two-pixel margin for the sub-pixel offsets), so the
        // metric measures the overlay's own crawl instead of diluting it over
        // the whole frame.
        let mut low = (size as f32, size as f32);
        let mut high = (0.0f32, 0.0f32);
        for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let clip = projection * view * Vec4::new(x, y, 0.0, 1.0);
            let px = (clip.x / clip.w * 0.5 + 0.5) * size as f32;
            let py = (clip.y / clip.w * 0.5 + 0.5) * size as f32;
            low = (low.0.min(px), low.1.min(py));
            high = (high.0.max(px), high.1.max(py));
        }
        let (x0, y0) = ((low.0 - 2.0).max(0.0) as usize, (low.1 - 2.0).max(0.0) as usize);
        let (x1, y1) = (
            ((high.0 + 2.0) as usize).min(size as usize),
            ((high.1 + 2.0) as usize).min(size as usize),
        );
        let in_mask = |index: usize| {
            let (x, y) = (index % size as usize, index / size as usize);
            x >= x0 && x < x1 && y >= y0 && y < y1
        };

        // Mean and worst per-channel byte change between consecutive frames,
        // over the settled cycle and the overlay footprint.
        let crawl = |frames: &[Vec<u8>]| {
            let mut total = 0f64;
            let mut pairs = 0usize;
            let mut worst = 0u32;
            let mut pixels = 0usize;
            for pair in frames[TAA_JITTER_FRAMES as usize..].windows(2) {
                let mut sum = 0u64;
                pixels = 0;
                for (index, (a, b)) in pair[0]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(pair[1].as_chunks::<4>().0)
                    .enumerate()
                {
                    if !in_mask(index) {
                        continue;
                    }
                    pixels += 1;
                    for (a, b) in a.iter().zip(b) {
                        let diff = (*a as i32 - *b as i32).unsigned_abs();
                        sum += diff as u64;
                        worst = worst.max(diff);
                    }
                }
                total += sum as f64 / (pixels * 4).max(1) as f64;
                pairs += 1;
            }
            (total / pairs as f64, worst, pixels)
        };

        gpu.set_taa_enabled(true);
        assert!(
            gpu.taa_enabled(),
            "TAA history targets could not be allocated"
        );
        let (post_frames, post_resolved) = run_arm(false);
        let (hdr_frames, hdr_resolved) = run_arm(true);
        let (post_crawl, post_worst, pixels) = crawl(&post_frames);
        let (hdr_crawl, hdr_worst, _) = crawl(&hdr_frames);
        println!(
            "  [overlay crawl] {pixels} px footprint: post mean {post_crawl:.4} max {post_worst} || HDR mean {hdr_crawl:.4} max {hdr_worst} (byte diff/frame, settled cycle)"
        );
        assert!(
            post_crawl > OVERLAY_CRAWL_BOUND,
            "the post-overlay arm does not crawl ({post_crawl:.4} <= {OVERLAY_CRAWL_BOUND}): the metric cannot see the defect"
        );
        assert!(
            hdr_crawl < OVERLAY_CRAWL_BOUND,
            "overlays drawn into HDR still crawl ({hdr_crawl:.4} >= {OVERLAY_CRAWL_BOUND})"
        );
        assert!(
            hdr_crawl < post_crawl * 0.5,
            "hdr crawl {hdr_crawl:.4} is not at least half the post crawl {post_crawl:.4}"
        );

        // Mechanism pin: the centre pixel is fully under the overlay, so the
        // resolved target itself must carry it only on the HDR arm.
        let centre = (size * size / 2 + size / 2) as usize;
        let difference = |a: Vec4, b: Vec4| {
            (a.x - b.x).abs().max((a.y - b.y).abs()).max((a.z - b.z).abs())
        };
        let carried = difference(post_resolved[centre], hdr_resolved[centre]);
        println!(
            "  [overlay crawl] resolved centre: post {:?} | HDR {:?} | difference {carried:.4}",
            post_resolved[centre], hdr_resolved[centre]
        );
        assert!(
            carried > 0.1,
            "the resolved target does not carry the overlay in the HDR arm: centre difference {carried}"
        );

        // The composite must actually carry the resolved image. The centre
        // pixel is under the green overlay, so it cannot stay at the LDR clear
        // colour: with the history array bound to the post's `sampler2D` unit
        // the bind is a GL error and every following post draw is dropped,
        // leaving a constant black composite - which the crawl bound alone
        // would accept as "no crawl".
        let composite_centre = hdr_frames.last().expect("a frame")[centre * 4..centre * 4 + 4].to_vec();
        let (red, green, blue) = (composite_centre[0], composite_centre[1], composite_centre[2]);
        println!("  [overlay crawl] HDR composite centre: ({red}, {green}, {blue})");
        assert!(
            green > 20 && green > red && green > blue,
            "the composite does not carry the resolved overlay: centre ({red}, {green}, {blue})"
        );

        // --- Moving overlay ------------------------------------------------
        //
        // The static measurement above is blind to a ghost that fades rather
        // than flickers: it only compares consecutive frames while the overlay
        // covers the same pixels. Moving the same quad exposes the resolve's
        // history test instead - the overlay blends into the colour image but
        // writes no position or velocity, so a vacated pixel still reads the
        // static wall's G-buffer and the resolve accepts the wall's history at
        // a pixel whose previous colour was the overlay. The post arm draws
        // the overlay after the resolve and is the negative control: its
        // vacated pixels are clean on the first frame.
        //
        // Residual is the largest per-channel byte difference from the
        // overlay-free background of the same frame (same jitter phase and
        // history state, rendered by the same arm with the overlay skipped),
        // measured only on vacated pixels: those the overlay fully covered on
        // the previous frame and no longer covers.
        let move_texels = 2.0f32;
        let move_frames = 24usize;
        let settle_frames = 24usize;
        let total_frames = move_frames + settle_frames;
        // Centre the sweep so the overlay stays well inside the frame, then
        // park it: the last vacated band must be able to finish decaying.
        let start_offset = -(move_frames as f32 * move_texels) * 0.5;
        let offset_at =
            |frame: usize| start_offset + frame.min(move_frames) as f32 * move_texels;

        // Unjittered overlay footprint in pixels (bottom-up rows, matching
        // glReadPixels). The jitter moves the quad by up to half a pixel per
        // frame, so a pixel counts as covered only when it is at least 0.75 px
        // inside the quad, and as vacated only when it is at least 0.75 px
        // outside it on the next frame - the residual is then free of the
        // overlay's own current edge, not just of its centre.
        let mut low = (size as f32, size as f32);
        let mut high = (0.0f32, 0.0f32);
        for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let clip = projection * view * Vec4::new(x, y, 0.0, 1.0);
            let px = (clip.x / clip.w * 0.5 + 0.5) * size as f32;
            let py = (clip.y / clip.w * 0.5 + 0.5) * size as f32;
            low = (low.0.min(px), low.1.min(py));
            high = (high.0.max(px), high.1.max(py));
        }
        let centre = ((low.0 + high.0) * 0.5, (low.1 + high.1) * 0.5);
        let half = ((high.0 - low.0) * 0.5, (high.1 - low.1) * 0.5);
        let distance_px = |index: usize, frame: usize| {
            let x = (index % size as usize) as f32 + 0.5;
            let y = (index / size as usize) as f32 + 0.5;
            (
                (x - (centre.0 + offset_at(frame))).abs(),
                (y - centre.1).abs(),
            )
        };
        let solidly_covered = |index: usize, frame: usize| {
            let (dx, dy) = distance_px(index, frame);
            dx <= half.0 - 0.75 && dy <= half.1 - 0.75
        };
        let clearly_outside = |index: usize, frame: usize| {
            let (dx, dy) = distance_px(index, frame);
            dx >= half.0 + 0.75 || dy >= half.1 + 0.75
        };

        let run_motion = |into_hdr: bool, draw: bool| {
            gpu.reset_taa_history();
            let mut frames = Vec::with_capacity(total_frames);
            for frame in 0..total_frames {
                let overlay_projection = if into_hdr {
                    gpu.render_instanced_for_overlays_with_history_into_hdr(
                        &objects,
                        no_batches,
                        &view,
                        &projection,
                        &lighting,
                        bounds,
                    )
                } else {
                    gpu.render_instanced_for_overlays_with_history(
                        &objects,
                        no_batches,
                        &view,
                        &projection,
                        &lighting,
                        bounds,
                    )
                };
                if draw {
                    draw_overlay(&overlay_projection, into_hdr, offset_at(frame));
                }
                if into_hdr {
                    gpu.finish_overlay_frame(&view, &projection);
                }
                gpu.finish();
                frames.push(read_composite());
            }
            frames
        };

        // A residual under [`OVERLAY_MOTION_THRESHOLD`] is below what the
        // composite's dithering and half-float history leave on a flat wall,
        // so the old overlay is no longer visible.
        let measure = |frames: &[Vec<u8>], background: &[Vec<u8>]| {
            let pixels = (size * size) as usize;
            let mut vacated = vec![None::<usize>; pixels];
            let mut cleared = vec![None::<usize>; pixels];
            let mut peak = 0u32;
            let mut age_peak: Vec<u32> = Vec::new();
            for frame in 1..total_frames {
                for index in 0..pixels {
                    if solidly_covered(index, frame - 1) && clearly_outside(index, frame) {
                        vacated[index] = Some(frame);
                    }
                    let Some(since) = vacated[index] else {
                        continue;
                    };
                    if cleared[index].is_some() {
                        continue;
                    }
                    let at = index * 4;
                    let diff = (0..3)
                        .map(|channel| {
                            (frames[frame][at + channel] as i32
                                - background[frame][at + channel] as i32)
                                .unsigned_abs()
                        })
                        .max()
                        .unwrap();
                    peak = peak.max(diff);
                    let age = frame - since;
                    if age_peak.len() <= age {
                        age_peak.resize(age + 1, 0);
                    }
                    age_peak[age] = age_peak[age].max(diff);
                    if diff < OVERLAY_MOTION_THRESHOLD {
                        cleared[index] = Some(frame);
                    }
                }
            }
            // Frames from vacation until the residual fell under the
            // threshold, worst pixel; a pixel still over it at the end of the
            // run reports the run's remainder as a lower bound and is counted.
            let mut persistence = 0usize;
            let mut never = 0usize;
            for index in 0..pixels {
                let Some(since) = vacated[index] else {
                    continue;
                };
                match cleared[index] {
                    Some(at) => persistence = persistence.max(at - since),
                    None => {
                        never += 1;
                        persistence = persistence.max(total_frames - 1 - since);
                    }
                }
            }
            (peak, persistence, never, age_peak)
        };

        let post_background = run_motion(false, false);
        let post_motion = run_motion(false, true);
        let hdr_background = run_motion(true, false);
        let hdr_motion = run_motion(true, true);
        let (post_peak, post_persistence, post_never, _) = measure(&post_motion, &post_background);
        let (hdr_peak, hdr_persistence, hdr_never, hdr_ages) =
            measure(&hdr_motion, &hdr_background);
        println!(
            "  [overlay motion] {move_texels} texels/frame, {move_frames} moving + {settle_frames} parked frames, threshold {OVERLAY_MOTION_THRESHOLD}: post peak {post_peak} persistence {post_persistence} ({post_never} never) || HDR peak {hdr_peak} persistence {hdr_persistence} ({hdr_never} never) (byte diff vs overlay-free background; sensitivity bound {OVERLAY_MOTION_PEAK_BOUND}, persistence bound {OVERLAY_MOTION_PERSISTENCE_BOUND})"
        );
        let ages: Vec<u32> = hdr_ages.iter().take(12).copied().collect();
        println!("  [overlay motion] HDR max residual by frames since vacation: {ages:?}");

        // The HDR arm carries the vacated overlay in its history - the
        // mechanism this measurement exists for - while the post arm, which
        // never enters the resolve, stays at the clean background. The peak
        // bound is checked in both directions so the measurement cannot go
        // blind silently, and the linger must stay within its own bound.
        assert!(
            hdr_peak > OVERLAY_MOTION_PEAK_BOUND,
            "the HDR-overlay arm does not carry a vacated overlay ({hdr_peak} <= {OVERLAY_MOTION_PEAK_BOUND}): the metric cannot see the ghost"
        );
        assert!(
            post_peak < OVERLAY_MOTION_PEAK_BOUND,
            "the post-overlay arm shows a ghost ({post_peak} >= {OVERLAY_MOTION_PEAK_BOUND}): it never enters the resolve"
        );
        assert!(
            hdr_persistence <= OVERLAY_MOTION_PERSISTENCE_BOUND,
            "the moving overlay lingers {hdr_persistence} frames in the HDR arm (bound {OVERLAY_MOTION_PERSISTENCE_BOUND})"
        );
        assert_eq!(
            post_persistence, 0,
            "the post-overlay arm lingers {post_persistence} frames"
        );

        // The post stack samples the resolved image through its plain 2D
        // display copy. Binding the history array itself to a `sampler2D`
        // unit is a GL error, so a clean queue proves every pass got a
        // legal source (it failed with GL_INVALID_OPERATION on every TAA
        // frame before the copy existed).
        let error = unsafe { take_gl_error() };
        assert!(
            error.is_clean(),
            "the overlay chain raised a GL error: {}",
            error.summary()
        );
    }

    /// W27-19: the moving-overlay bounds are committed from a real run, so
    /// the record that measured them stays cited next to each bound and the
    /// constants keep agreeing with it. The record is parsed rather than
    /// restated here, so a re-run with a different ghost fails this pin
    /// until the bounds are re-justified.
    #[test]
    fn moving_overlay_bounds_match_the_committed_gpu_gate_record() {
        const RECORD: &str = include_str!("../../../docs/reviews/wave-27-gpu-gate.md");
        let row = RECORD
            .split("[overlay motion]")
            .nth(1)
            .expect("the moving-overlay row in the committed GPU gate record");
        let number = |text: &str, prefix: &str| -> u32 {
            let rest = text
                .split(prefix)
                .nth(1)
                .unwrap_or_else(|| panic!("{prefix:?} in the committed record"));
            rest.trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse()
                .unwrap_or_else(|_| panic!("a number after {prefix:?}"))
        };
        let (post, hdr) = row.split_once("||").expect("both arms in the record");
        let post_peak = number(post, "peak ");
        let post_persistence = number(post, "persistence ");
        let hdr_peak = number(hdr, "peak ");
        let hdr_persistence = number(hdr, "persistence ");
        let recorded_peak_bound = number(hdr, "sensitivity bound ");
        let recorded_persistence_bound = number(hdr, "persistence bound ");

        assert_eq!(
            recorded_peak_bound, OVERLAY_MOTION_PEAK_BOUND,
            "the committed peak bound no longer matches the run that justified it"
        );
        assert_eq!(
            recorded_persistence_bound as usize, OVERLAY_MOTION_PERSISTENCE_BOUND,
            "the committed persistence bound no longer matches the run that justified it"
        );
        assert!(
            post_peak < OVERLAY_MOTION_PEAK_BOUND && OVERLAY_MOTION_PEAK_BOUND < hdr_peak,
            "the peak bound must sit between the post control ({post_peak}) and the HDR ghost ({hdr_peak})"
        );
        assert_eq!(post_persistence, 0, "the post arm never enters the resolve");
        assert!(
            hdr_persistence as usize <= OVERLAY_MOTION_PERSISTENCE_BOUND,
            "the measured HDR linger ({hdr_persistence}) exceeds its bound"
        );

        // The residual by frames since vacation must explain the threshold:
        // the frame of vacation is the peak, and the next frame is below it.
        let ages_text = RECORD
            .split("HDR max residual by frames since vacation: ")
            .nth(1)
            .expect("the residual-by-age line in the committed record");
        let ages_text = &ages_text[..ages_text.find(']').expect("the closing bracket")];
        let ages: Vec<u32> = ages_text
            .trim_start_matches('[')
            .split(',')
            .map(|age| age.trim().parse().expect("an age residual"))
            .collect();
        assert_eq!(ages.first().copied(), Some(hdr_peak));
        assert!(
            ages.get(1).is_some_and(|age| *age < OVERLAY_MOTION_THRESHOLD),
            "the frame after vacation ({:?}) must already clear the threshold {OVERLAY_MOTION_THRESHOLD}",
            ages.get(1)
        );

        // Each bound's doc comment and the policy paragraph must name the
        // record, so no number in them is left without a source.
        let source = include_str!("gpu_deferred.rs");
        let doc_before = |declaration: &str| -> &str {
            let at = source.find(declaration).expect(declaration);
            let before = &source[..at];
            let start = before.rfind("\n\n").map_or(0, |blank| blank + 1);
            &before[start..]
        };
        for declaration in [
            "const OVERLAY_MOTION_THRESHOLD",
            "const OVERLAY_MOTION_PEAK_BOUND",
            "const OVERLAY_MOTION_PERSISTENCE_BOUND",
        ] {
            assert!(
                doc_before(declaration).contains("docs/reviews/wave-27-gpu-gate.md"),
                "{declaration} must cite the committed GPU gate record"
            );
        }
        let policy = source
            .split("# Moving-overlay policy (W26-20)")
            .nth(1)
            .expect("the moving-overlay policy paragraph");
        let policy = &policy[..policy.find("#[test]").expect("the probe after the policy")];
        assert!(
            policy.contains("docs/reviews/wave-27-gpu-gate.md"),
            "the policy paragraph must cite the committed GPU gate record"
        );
        assert!(
            policy.contains(&hdr_peak.to_string()),
            "the policy paragraph must state the measured peak {hdr_peak}"
        );
    }

    /// End-to-end check that the lighting shader actually samples the point
    /// cube map (not just that the shadow pass wrote its colour attachment):
    /// a blocker between the light and the floor must darken covered pixels.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn lighting_samples_the_point_shadow_cube() {
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render point shadow probe".to_string(),
            width: 96,
            height: 96,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let gpu = GpuDeferred::new(96, 96).expect("GPU deferred pipeline");

        // A large floor lit from above, plus a blocker between light and floor.
        let floor_vertices = [
            Vertex::new(Vec3::new(-12.0, -1.0, -12.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(12.0, -1.0, -12.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(12.0, -1.0, 12.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(-12.0, -1.0, 12.0)).with_normal(Vec3::UP),
        ];
        let floor_indices = [0u32, 1, 2, 0, 2, 3];
        let blocker_vertices = [
            Vertex::new(Vec3::new(-2.0, 1.0, -2.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(2.0, 1.0, -2.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(2.0, 1.0, 2.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(-2.0, 1.0, 2.0)).with_normal(Vec3::UP),
        ];
        let blocker_indices = [0u32, 1, 2, 0, 2, 3];
        let objects = [
            GpuObject {
                vertices: &floor_vertices,
                indices: &floor_indices,
                model: Mat4::IDENTITY,
                material: GpuMaterial::flat(0.9, 0.0),
                bones: None,
                bone_count: 0,
            },
            GpuObject {
                vertices: &blocker_vertices,
                indices: &blocker_indices,
                model: Mat4::IDENTITY,
                material: GpuMaterial::flat(0.9, 0.0),
                bones: None,
                bone_count: 0,
            },
        ];
        let view = Mat4::look_at(
            Vec3::new(0.0, 2.5, 8.0),
            Vec3::new(0.0, -1.0, 0.0),
            Vec3::UP,
        );
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let eye = Vec3::new(0.0, 2.5, 8.0);
        let mut light = point_light(Vec3::new(0.0, 4.0, 0.0), 20.0, false);
        light.intensity = 4.0;

        let mut render = |cast_shadows: bool| {
            light.cast_shadows = cast_shadows;
            let lights = [light];
            let lighting = GpuLighting {
                point_lights: &lights,
                ..GpuLighting::new(Vec3::new(0.0, -1.0, 0.0), Vec3::ZERO, eye, Vec3::ZERO)
            };
            gpu.render(&objects, &view, &projection, &lighting);
            gpu.finish();
            gpu.read_lighting()
        };
        let unshadowed = render(false);
        let shadowed = render(true);

        let brightness = |pixel: &Vec4| pixel.x + pixel.y + pixel.z;
        let mut darkened = 0usize;
        let mut brightened = 0usize;
        for (before, after) in unshadowed.iter().zip(shadowed.iter()) {
            if before.w < 0.5 || after.w < 0.5 {
                continue;
            }
            let (lit, occluded) = (brightness(before), brightness(after));
            if lit > 0.2 && occluded < lit * 0.5 {
                darkened += 1;
            }
            if occluded > lit + 0.05 {
                brightened += 1;
            }
        }
        assert!(
            darkened > 0,
            "the lighting shader never sampled the point shadow cube"
        );
        assert_eq!(brightened, 0, "enabling shadows brightened covered pixels");
    }

    /// End-to-end pin: the renderer fits the single-map light volume to a
    /// skinned caster's pose by itself. The caller passes only the bind-pose
    /// object bounds ([`GpuDeferred::render`]); the shadow map must still
    /// cover the posed extremity, and a bind-pose-only fit must fail the same
    /// coverage gate.
    ///
    /// The shadow vertex program has no bone inputs, so the cast can only come
    /// from the CPU-posed copy; a bind-pose-only draw writes a different
    /// silhouette. The fit is the other half: a pose that leaves the bind-pose
    /// box is clipped by a light volume fitted from bind-pose vertices.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser() {
        use crate::deferred::{rasterize_shadow_mesh, ShadowMap};
        use crate::mesh::Mesh;

        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render skinned shadow probe".to_string(),
            width: 128,
            height: 128,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let gpu = GpuDeferred::new(128, 128).expect("GPU deferred pipeline");

        // A tall quad whose lower edge follows bone 0 and upper edge bone 1:
        // the pose bends and lifts the silhouette out of the bind-pose box.
        let palette = [
            Mat4::IDENTITY,
            Mat4::translation(Vec3::new(0.5, 5.0, 0.0)) * Mat4::rotation_z(0.6),
        ];
        let mut vertices = [
            Vertex::new(Vec3::new(-2.0, -4.0, 0.0)),
            Vertex::new(Vec3::new(2.0, -4.0, 0.0)),
            Vertex::new(Vec3::new(2.0, 4.0, 0.0)),
            Vertex::new(Vec3::new(-2.0, 4.0, 0.0)),
        ];
        vertices[2].bone_weights = Vec4::new(0.5, 0.5, 0.0, 0.0);
        vertices[2].bone_indices = [0, 1, 0, 0];
        vertices[3].bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
        vertices[3].bone_indices = [1, 0, 0, 0];
        let indices = [0u32, 1, 2, 0, 2, 3];
        let objects = [GpuObject {
            vertices: &vertices,
            indices: &indices,
            model: Mat4::IDENTITY,
            material: GpuMaterial::flat(0.9, 0.0),
            bones: Some(&palette),
            bone_count: palette.len() as u32,
        }];
        let eye = Vec3::new(0.0, 3.0, 14.0);
        let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        // Straight down -z: the light's x/y axes are world x/y, so the posed
        // lift maps one-to-one onto the fitted volume's y extent.
        let light_direction = Vec3::new(0.0, 0.0, -1.0);
        let lighting = GpuLighting::new(light_direction, Vec3::ONE, eye, Vec3::ZERO);

        // The caller passes nothing special: `render` fits from the bind-pose
        // object bounds alone.
        let bind_bounds = object_bounds(&objects);
        let (_, fit_bounds) = shadow_posed_objects(&objects[..], bind_bounds);
        gpu.render(&objects, &view, &projection, &lighting);
        gpu.finish();
        let gpu_depth = gpu.read_shadow_depth();

        // Software references: the rasteriser the software shadow pass uses,
        // the same palette, and each competing light matrix.
        let size = gpu.shadow_size as u32;
        let mesh = Mesh::new("skinned caster")
            .with_vertices(vertices.to_vec())
            .with_indices(indices.to_vec());
        let rasterize = |bounds: (Vec3, Vec3), bone_palette: Option<&[Mat4]>| {
            let (light_vp, _) = light_view_projection(bounds, light_direction, size);
            let mut map = ShadowMap::new(size);
            map.light_view_proj = light_vp;
            rasterize_shadow_mesh(
                &mut map.depth,
                size as usize,
                0,
                &mesh,
                &Mat4::IDENTITY,
                bone_palette,
                &light_vp,
                false,
            );
            map
        };
        let software = rasterize(fit_bounds, Some(&palette));
        // What a bind-pose-only fit would have drawn the same pose through...
        let bind_fit = rasterize(bind_bounds, Some(&palette));
        // ...and what a bind-pose-only draw would have cast through the fit.
        let bind_draw = rasterize(fit_bounds, None);

        let covered = |depths: &[f32]| -> Vec<bool> {
            depths.iter().map(|depth| *depth < 1.0).collect()
        };
        let covered_gpu = covered(&gpu_depth);
        let covered_software = covered(&software.depth);
        let covered_bind_fit = covered(&bind_fit.depth);
        let covered_bind_draw = covered(&bind_draw.depth);
        let intersection_union = |a: &[bool], b: &[bool]| -> (usize, usize) {
            let intersection = a.iter().zip(b).filter(|(a, b)| **a && **b).count();
            let union = a.iter().zip(b).filter(|(a, b)| **a || **b).count();
            (intersection, union)
        };
        let iou_with = |other: &[bool]| -> f64 {
            let (intersection, union) = intersection_union(&covered_gpu, other);
            intersection as f64 / union.max(1) as f64
        };
        let iou = iou_with(&covered_software);
        let bind_fit_iou = iou_with(&covered_bind_fit);
        let bind_draw_iou = iou_with(&covered_bind_draw);
        let (mut max_diff, mut total_diff, mut compared) = (0f32, 0f64, 0usize);
        for (index, (gpu, software)) in gpu_depth.iter().zip(&software.depth).enumerate() {
            if covered_gpu[index] && covered_software[index] {
                let diff = (gpu - software).abs();
                max_diff = max_diff.max(diff);
                total_diff += diff as f64;
                compared += 1;
            }
        }
        let mean_diff = total_diff / compared.max(1) as f64;

        // The posed extremity: the posed vertex that left the bind box the
        // furthest, and the mesh interior next to it.
        let posed_positions: Vec<Vec3> = vertices
            .iter()
            .map(|vertex| crate::deferred::skin_vertex(vertex, &palette).position)
            .collect();
        let outside = |p: Vec3| -> f32 {
            let beyond =
                |value: f32, min: f32, max: f32| (min - value).max(value - max).max(0.0);
            beyond(p.x, bind_bounds.0.x, bind_bounds.1.x)
                .max(beyond(p.y, bind_bounds.0.y, bind_bounds.1.y))
                .max(beyond(p.z, bind_bounds.0.z, bind_bounds.1.z))
        };
        let (extremity_index, extremity_outside) = posed_positions
            .iter()
            .enumerate()
            .map(|(index, p)| (index, outside(*p)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .expect("the quad has vertices");
        assert!(
            extremity_outside > 1.0,
            "the pose must leave the bind box: {extremity_outside} at vertex {extremity_index}"
        );
        let extremity = posed_positions[extremity_index];
        let centroid = posed_positions
            .iter()
            .fold(Vec3::ZERO, |sum, p| sum + *p)
            * (1.0 / posed_positions.len() as f32);

        let clip = |light_vp: &Mat4, p: Vec3| -> Vec4 {
            *light_vp * Vec4::new(p.x, p.y, p.z, 1.0)
        };
        let clipped = |clip: Vec4| -> bool {
            if clip.w <= 1.0e-5 {
                return true;
            }
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            ndc.x.abs() > 1.0
                || ndc.y.abs() > 1.0
                || !(0.0..=1.0).contains(&((ndc.z + 1.0) * 0.5))
        };
        let (fit_light_vp, _) = light_view_projection(fit_bounds, light_direction, size);
        let (bind_light_vp, _) = light_view_projection(bind_bounds, light_direction, size);
        assert!(
            clipped(clip(&bind_light_vp, extremity)),
            "the bind-pose-only fit must clip the posed extremity at {extremity:?}"
        );

        // Walk from the extremity towards the interior: every sample must be
        // in the GPU map, and the bind-pose-only fit must lose most of them.
        let texel_of = |light_vp: &Mat4, point: Vec3| -> Option<(usize, f32)> {
            let clip = clip(light_vp, point);
            if clip.w <= 1.0e-5 {
                return None;
            }
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            let depth = (ndc.z + 1.0) * 0.5;
            if ndc.x.abs() > 1.0 || ndc.y.abs() > 1.0 || !(0.0..=1.0).contains(&depth) {
                return None;
            }
            let x = (((ndc.x + 1.0) * 0.5) * size as f32) as usize;
            let y = (((1.0 - ndc.y) * 0.5) * size as f32) as usize;
            Some((y * size as usize + x, depth))
        };
        let covers = |depth_map: &[f32], covered: &[bool], light_vp: &Mat4, point: Vec3| -> bool {
            texel_of(light_vp, point)
                .is_some_and(|(texel, depth)| covered[texel] && depth_map[texel] <= depth + 1.0e-4)
        };
        let mut lost_samples = 0;
        let samples = 5;
        for step in 1..=samples {
            let t = step as f32 * 0.1;
            let point = extremity + (centroid - extremity) * t;
            assert!(
                covers(&gpu_depth, &covered_gpu, &fit_light_vp, point),
                "the GPU shadow map misses the posed extremity at t={t}"
            );
            if !covers(&bind_fit.depth, &covered_bind_fit, &bind_light_vp, point) {
                lost_samples += 1;
            }
        }
        println!(
            "[skinned shadow] gpu/software IoU {iou:.4}, depth max {max_diff:.6} mean \
             {mean_diff:.8} over {compared} texels; bind-pose fit IoU {bind_fit_iou:.4}, \
             bind-pose draw IoU {bind_draw_iou:.4}; posed extremity {extremity:?} \
             {extremity_outside:.3} outside the bind box, bind-pose fit loses \
             {lost_samples}/{samples} extremity samples"
        );

        assert!(covered_software.iter().any(|covered| *covered), "software map empty");
        assert!(covered_gpu.iter().any(|covered| *covered), "GPU map empty");
        assert!(
            iou >= 0.95,
            "GPU shadow silhouette differs from the software pose: IoU {iou:.4}"
        );
        assert!(max_diff < 5.0e-3, "GPU shadow depth diverges: max {max_diff:.6}");
        assert!(
            mean_diff < 1.0e-4,
            "GPU shadow depth diverges: mean {mean_diff:.8}"
        );
        assert!(
            bind_draw_iou < 0.95,
            "the pin does not discriminate: bind pose would pass the coverage gate at IoU \
             {bind_draw_iou:.4}"
        );
        assert!(
            bind_fit_iou < 0.95,
            "the pin does not discriminate: the bind-pose-only fit would pass the coverage \
             gate at IoU {bind_fit_iou:.4}"
        );
        assert!(
            lost_samples >= 4,
            "the bind-pose-only fit still covers {}/{samples} extremity samples",
            samples - lost_samples
        );
    }

    #[test]
    fn split_to_layer_selection_follows_the_split_boundaries() {
        // Before the first boundary everything selects layer 0.
        assert_eq!(select_cascade_layer(-5.0, &[10.0, 30.0]), 0);
        assert_eq!(select_cascade_layer(9.999, &[10.0, 30.0]), 0);
        // A boundary belongs to the next cascade, exactly like select_cascade.
        assert_eq!(select_cascade_layer(10.0, &[10.0, 30.0]), 1);
        assert_eq!(select_cascade_layer(29.999, &[10.0, 30.0]), 1);
        assert_eq!(select_cascade_layer(30.0, &[10.0, 30.0]), 1);
        assert_eq!(select_cascade_layer(1.0e9, &[10.0, 30.0]), 1);
        // Without boundaries (or with one layer) layer 0 is the only answer.
        assert_eq!(select_cascade_layer(42.0, &[]), 0);
        assert_eq!(select_cascade_layer(42.0, &[10.0]), 0);
        assert_eq!(select_cascade_layer(f32::NAN, &[10.0]), 0);
    }

    #[test]
    fn layer_selection_agrees_with_the_cpu_cascade_selector() {
        let view = Mat4::look_at(Vec3::new(0.0, 4.0, 12.0), Vec3::ZERO, Vec3::UP);
        let cascades = crate::shadow_map::fit_cascades(
            &crate::shadow_map::CascadeParams {
                view,
                fov_y: 60f32.to_radians(),
                aspect: 16.0 / 9.0,
                near: 0.1,
                far: 120.0,
                light_direction: Vec3::new(-0.4, -1.0, -0.2),
                scene_bounds: None,
            },
            &crate::shadow_map::CascadeConfig {
                cascade_count: 4,
                ..Default::default()
            },
        );
        let split_fars: Vec<f32> = cascades.iter().map(|cascade| cascade.split_far).collect();
        for step in 0..=1200 {
            let depth = step as f32 * 0.1;
            let expected =
                crate::shadow_map::select_cascade(&cascades, depth).unwrap().index as usize;
            assert_eq!(
                select_cascade_layer(depth, &split_fars),
                expected,
                "depth {depth}"
            );
        }
    }

    #[test]
    fn shadow_pass_converts_to_gpu_cascades() {
        use crate::camera::{Camera, Viewport};
        use crate::pass::ShadowPass;

        let mut camera =
            Camera::new_perspective(Vec3::new(0.0, 5.0, 15.0), 60f32.to_radians(), 0.1, 200.0);
        camera.set_viewport(Viewport::new(0, 0, 1280, 720));
        camera.update();
        let mut pass = ShadowPass::new(512, 3);
        // Nothing fitted yet: the GPU gets no cascades and keeps the legacy map.
        assert!(GpuCascade::from_shadow_pass(&pass).is_empty());
        pass.update_from_camera(&camera, Vec3::new(-0.3, -1.0, -0.2));
        let converted = GpuCascade::from_shadow_pass(&pass);
        assert_eq!(converted.len(), 3);
        let matrices = pass.cascade_view_projections();
        for (index, cascade) in converted.iter().enumerate() {
            assert_eq!(cascade.view_projection, matrices[index]);
            assert_eq!(cascade.split_far, pass.cascade_splits()[index + 1]);
            let fitted = &pass.cascades()[index];
            assert_eq!(cascade.texel_world, fitted.texel_world);
            assert_eq!(cascade.depth_range, fitted.far - fitted.near);
            assert_eq!(cascade.shadow_map_size, pass.shadow_map_size());
        }
    }

    #[test]
    fn cascade_bias_preserves_the_single_map_texel_margin() {
        let size = 1024u32;
        let base = 0.005f32;
        // Legacy single map: 6 radii of depth over the map.
        let legacy_margin = base * LEGACY_SHADOW_DEPTH_FACTOR * size as f32;
        for (texel, depth_range) in [(0.01, 20.0), (0.05, 100.0), (0.2, 400.0)] {
            let bias = cascade_shadow_bias(base, texel, depth_range, size);
            let margin = bias * depth_range / texel;
            assert!(
                (margin - legacy_margin).abs() <= legacy_margin * 1.0e-3,
                "texel margin {margin} != legacy {legacy_margin} for texel {texel}, range {depth_range}"
            );
            // Never weaker than the requested bias, and bounded by the 6x
            // floor on the depth range.
            assert!(bias >= base);
            assert!(bias <= base * LEGACY_SHADOW_DEPTH_FACTOR + 1.0e-6);
        }
        // A far cascade with the same depth range needs more bias than a near
        // one: that is the whole point of the per-cascade scale.
        let near = cascade_shadow_bias(base, 0.01, 50.0, size);
        let far = cascade_shadow_bias(base, 0.1, 50.0, size);
        assert!(far > near, "far cascade {far} must bias more than near {near}");
        // Degenerate inputs stay finite and at least the requested bias.
        for (texel, range) in [(0.0, 0.0), (f32::NAN, 10.0), (0.05, f32::NAN), (0.05, 10.0)] {
            let bias = cascade_shadow_bias(base, texel, range, size);
            assert!(bias.is_finite() && bias >= base, "bad bias {bias}");
        }
    }

    #[test]
    fn cascade_lighting_shader_is_valid_and_declares_its_uniforms() {
        use crate::shader::{audit_uniforms, validate_glsl, ShaderStage};

        let source = cascade_lighting_fragment();
        let interface = validate_glsl(&source, ShaderStage::Fragment).expect("valid GLSL");
        let base = validate_glsl(LIGHTING_FRAGMENT, ShaderStage::Fragment).unwrap();
        let mut added: Vec<&str> = interface
            .uniforms
            .iter()
            .map(String::as_str)
            .filter(|name| !base.uniforms.iter().any(|base| base == name))
            .collect();
        added.sort_unstable();
        assert_eq!(
            added,
            vec![
                "u_cascade_bias",
                "u_cascade_count",
                "u_cascade_light_vp",
                "u_cascade_shadow_map",
                "u_cascade_splits",
                "u_cascade_texel",
                "u_cascade_view",
            ]
        );
        // The variant really samples the array through the selected layer and
        // keeps the shared 1.5-texel PCF kernel.
        assert!(source.contains("texture(u_cascade_shadow_map"));
        assert!(source.contains("float(layer)"));
        assert!(source.contains("* u_shadow_inv_size * 1.5"));
        // Layer selection comes from the view matrix, and the receiver offset
        // and bias are per cascade.
        assert!(source.contains("-(u_cascade_view * vec4(world, 1.0)).z"));
        assert!(source.contains("u_cascade_texel[layer]"));
        assert!(source.contains("u_cascade_bias[layer]"));
        // The single-map function really was replaced (its replacement is
        // what keeps this test honest against a shader edit).
        assert!(LIGHTING_FRAGMENT.contains(SINGLE_SHADOW_FACTOR));
        assert!(!source.contains(SINGLE_SHADOW_FACTOR));
        assert!(!source.contains("vec4 clip = u_light_view_proj * vec4(world, 1.0);"));
        // Every new uniform has a resolved location.
        let audit = audit_uniforms(
            interface.uniforms.clone(),
            &[
                "u_cascade_shadow_map",
                "u_cascade_light_vp",
                "u_cascade_splits",
                "u_cascade_bias",
                "u_cascade_texel",
                "u_cascade_count",
                "u_cascade_view",
            ],
        );
        assert!(audit.set_not_declared.is_empty(), "{audit:?}");
    }

    /// End-to-end cascade check with depth-array readback: an occluder in the
    /// far cascade must only shadow far receivers and must only appear in the
    /// far cascade's layer. The single-cascade path must stay on the legacy
    /// framebuffer, and a cascade-count change must recreate the array.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn cascade_layers_shadow_only_their_own_depth_range() {
        use crate::pass::ShadowPass;

        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render cascade shadow probe".to_string(),
            width: 128,
            height: 128,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let gpu = GpuDeferred::new(128, 128).expect("GPU deferred pipeline");
        assert_eq!(gpu.cascade_layer_count(), 0, "the array is allocated lazily");
        assert!(
            gpu.cascade_lighting.borrow().is_none(),
            "the cascade program must not compile in GpuDeferred::new"
        );

        // Ground plane plus a horizontal occluder far down -Z.
        let floor_vertices = [
            Vertex::new(Vec3::new(-80.0, -1.0, -80.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(80.0, -1.0, -80.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(80.0, -1.0, 80.0)).with_normal(Vec3::UP),
            Vertex::new(Vec3::new(-80.0, -1.0, 80.0)).with_normal(Vec3::UP),
        ];
        let floor_indices = [0u32, 1, 2, 0, 2, 3];
        let occluder_center = Vec3::new(0.0, 2.0, -30.0);
        let occluder_vertices = [
            Vertex::new(occluder_center + Vec3::new(-4.0, 0.0, -4.0)).with_normal(Vec3::UP),
            Vertex::new(occluder_center + Vec3::new(4.0, 0.0, -4.0)).with_normal(Vec3::UP),
            Vertex::new(occluder_center + Vec3::new(4.0, 0.0, 4.0)).with_normal(Vec3::UP),
            Vertex::new(occluder_center + Vec3::new(-4.0, 0.0, 4.0)).with_normal(Vec3::UP),
        ];
        let occluder_indices = [0u32, 1, 2, 0, 2, 3];

        let eye = Vec3::new(0.0, 3.0, 8.0);
        let view = Mat4::look_at(eye, Vec3::new(0.0, 0.0, -30.0), Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 120.0);
        let light_direction = Vec3::new(-0.3, -1.0, -0.2);
        let mut pass = ShadowPass::new(1024, 2);
        pass.update_cascades(&view, 60f32.to_radians(), 1.0, 0.1, 120.0, light_direction);
        let cascades = GpuCascade::from_shadow_pass(&pass);
        assert_eq!(cascades.len(), 2);
        // The occluder (~37 units out) is well past the first split.
        assert!(pass.cascade_splits()[1] < 30.0);

        let render = |with_occluder: bool, cascades: &[GpuCascade]| {
            let objects = [
                GpuObject {
                    vertices: &floor_vertices,
                    indices: &floor_indices,
                    model: Mat4::IDENTITY,
                    material: GpuMaterial::flat(0.9, 0.0),
                    bones: None,
                    bone_count: 0,
                },
                GpuObject {
                    vertices: &occluder_vertices,
                    indices: if with_occluder { &occluder_indices[..] } else { &[] },
                    model: Mat4::IDENTITY,
                    material: GpuMaterial::flat(0.9, 0.0),
                    bones: None,
                    bone_count: 0,
                },
            ];
            let lighting = GpuLighting {
                cascades,
                shadow_bias: 0.002,
                ..GpuLighting::new(light_direction, Vec3::ONE, eye, Vec3::ZERO)
            };
            gpu.render(&objects, &view, &projection, &lighting);
            gpu.finish();
            gpu.read_lighting()
        };

        // Per-layer readback: the occluder is outside cascade 0's volume and
        // inside cascade 1's, so it may only change layer 1's stored depth.
        // (The floor covers both layers, so compare the same texel before and
        // after removing the occluder rather than expecting an empty texel.)
        let texel_of = |cascade: &GpuCascade, world: Vec3| -> (i32, i32) {
            let clip = cascade.view_projection * Vec4::new(world.x, world.y, world.z, 1.0);
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            (
                (((ndc.x * 0.5 + 0.5) * 1024.0) as i32).clamp(0, 1023),
                (((ndc.y * 0.5 + 0.5) * 1024.0) as i32).clamp(0, 1023),
            )
        };
        let (near_x, near_y) = texel_of(&cascades[0], occluder_center);
        let (far_x, far_y) = texel_of(&cascades[1], occluder_center);
        let shadowed = render(true, &cascades);
        assert_eq!(gpu.cascade_layer_count(), 2);
        // The first multi-cascade frame compiled the program, and every
        // cascade uniform the host resolves exists in it (a typo would be -1).
        {
            assert!(!gpu.cascade_compile_failed.get());
            let binding = gpu.cascade_lighting.borrow();
            let cascade = &binding
                .as_ref()
                .expect("the cascade program compiles on first use")
                .cascade;
            for location in [cascade.shadow_map, cascade.count, cascade.view] {
                assert!(location.0 >= 0, "cascade uniform missing from the program");
            }
            for index in 0..2 {
                for location in [
                    cascade.light_vp[index],
                    cascade.splits[index],
                    cascade.bias[index],
                    cascade.texel[index],
                ] {
                    assert!(
                        location.0 >= 0,
                        "cascade uniform {index} missing from the program"
                    );
                }
            }
        }
        let near_with = gpu.read_cascade_depth(0, near_x, near_y);
        let far_with = gpu.read_cascade_depth(1, far_x, far_y);
        let unshadowed = render(false, &cascades);
        let near_without = gpu.read_cascade_depth(0, near_x, near_y);
        let far_without = gpu.read_cascade_depth(1, far_x, far_y);
        // The occluder is outside cascade 0's ortho volume...
        let near_clip = cascades[0].view_projection * Vec4::new(
            occluder_center.x,
            occluder_center.y,
            occluder_center.z,
            1.0,
        );
        let near_ndc = Vec3::new(
            near_clip.x / near_clip.w,
            near_clip.y / near_clip.w,
            near_clip.z / near_clip.w,
        );
        assert!(
            near_ndc.x.abs() > 1.0
                || near_ndc.y.abs() > 1.0
                || !(-1.0..=1.0).contains(&near_ndc.z),
            "the occluder must not fit in cascade 0: {near_ndc:?}"
        );
        // ...so layer 0 is untouched, while layer 1 stores it nearer than the
        // floor behind it.
        assert!(
            (near_with - near_without).abs() < 1.0e-6,
            "occluder leaked into cascade 0's layer: {near_with} vs {near_without}"
        );
        assert!(
            far_with < far_without - 1.0e-3,
            "occluder missing from cascade 1's layer: {far_with} vs floor {far_without}"
        );
        let far_clip = cascades[1].view_projection * Vec4::new(
            occluder_center.x,
            occluder_center.y,
            occluder_center.z,
            1.0,
        );
        let expected_far = far_clip.z / far_clip.w * 0.5 + 0.5;
        assert!(
            (far_with - expected_far).abs() < 0.01,
            "cascade 1 stores the occluder at {far_with}, expected {expected_far}"
        );
        println!(
            "[cascade] occluder depth | layer 0 {near_with:.4} (floor {near_without:.4}) | layer 1 {far_with:.4} (floor {far_without:.4}, expected {expected_far:.4})"
        );

        let pixel_of = |image: &[Vec4], world: Vec3| -> Vec4 {
            let clip = projection * view * Vec4::new(world.x, world.y, world.z, 1.0);
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            let x = (((ndc.x * 0.5 + 0.5) * 128.0) as i32).clamp(0, 127) as usize;
            let y = (((0.5 - ndc.y * 0.5) * 128.0) as i32).clamp(0, 127) as usize;
            image[y * 128 + x]
        };
        let brightness = |pixel: Vec4| pixel.x + pixel.y + pixel.z;

        // The far receiver is the floor point under the occluder along the sun.
        let direction = light_direction.normalize();
        let travel = (occluder_center.y + 1.0) / -direction.y;
        let far_receiver = occluder_center + direction * travel;
        let near_receiver = Vec3::new(2.0, -1.0, 5.0);

        let far_lit = brightness(pixel_of(&unshadowed, far_receiver));
        let far_shadowed = brightness(pixel_of(&shadowed, far_receiver));
        assert!(
            far_lit > 0.2,
            "far receiver must be lit without the occluder: {far_lit}"
        );
        assert!(
            far_shadowed < far_lit * 0.6,
            "far receiver not shadowed by the far cascade: {far_shadowed} vs {far_lit}"
        );
        let near_lit = brightness(pixel_of(&unshadowed, near_receiver));
        let near_shadowed = brightness(pixel_of(&shadowed, near_receiver));
        assert!(near_lit > 0.2, "near receiver must be lit: {near_lit}");
        assert!(
            (near_shadowed - near_lit).abs() < 0.02,
            "the far occluder leaked into the near cascade: {near_shadowed} vs {near_lit}"
        );
        println!(
            "[cascade] far receiver {far_lit:.4} -> {far_shadowed:.4} | near receiver {near_lit:.4} -> {near_shadowed:.4}"
        );

        // A single cascade keeps the legacy path: the array is untouched.
        render(true, &cascades[..1]);
        assert_eq!(
            gpu.cascade_layer_count(),
            2,
            "one cascade must not recreate or clear the array"
        );

        // Changing the count recreates the array.
        let mut three_pass = ShadowPass::new(1024, 3);
        three_pass.update_cascades(
            &view,
            60f32.to_radians(),
            1.0,
            0.1,
            120.0,
            light_direction,
        );
        let three = GpuCascade::from_shadow_pass(&three_pass);
        assert_eq!(three.len(), 3);
        render(true, &three);
        assert_eq!(gpu.cascade_layer_count(), 3);
        // Shrinking recreates it too instead of leaving stale layers bound.
        render(true, &cascades);
        assert_eq!(gpu.cascade_layer_count(), 2);
    }

    /// Edge-aware AO taps over a synthetic position buffer: floor taps
    /// contribute, while silhouette taps (a different surface that is close
    /// in world space, and background texels) are rejected.
    #[test]
    fn ao_taps_reject_silhouette_samples() {
        let size = 16usize;
        let mut buffer = vec![Vec4::ZERO; size * size];
        for y in 0..size {
            for x in 0..size {
                buffer[y * size + x] = match x {
                    // A slightly sloped floor: same surface as the centre.
                    0..=9 => Vec4::new(x as f32 * 0.1, x as f32 * 0.02, 0.0, 1.0),
                    // An overhang inside the 0.6 AO radius but on a surface
                    // far closer to the eye: a silhouette tap.
                    10 => Vec4::new(0.8, 0.45, 0.35, 1.0),
                    // Background texels carry no geometry (alpha 0).
                    _ => Vec4::ZERO,
                };
            }
        }
        let eye = Vec3::new(2.0, 3.0, 6.0);
        let (cx, cy) = (8usize, 8usize);
        let origin = buffer[cy * size + cx].xyz();
        let normal = Vec3::UP;
        let (mut accepted, mut rejected) = (0usize, 0usize);
        for i in 0..8 {
            let angle = i as f32 / 8.0 * std::f32::consts::TAU;
            let x = (cx as f32 + angle.cos() * 3.0)
                .round()
                .clamp(0.0, size as f32 - 1.0) as usize;
            let y = (cy as f32 + angle.sin() * 3.0)
                .round()
                .clamp(0.0, size as f32 - 1.0) as usize;
            let sample = buffer[y * size + x];
            match ao_tap_contribution(origin, normal, eye, sample.xyz(), sample.w) {
                Some(contribution) => {
                    assert!(contribution >= 0.0);
                    accepted += 1;
                }
                None => rejected += 1,
            }
        }
        assert!(accepted > 0, "same-surface floor taps must contribute");
        assert!(rejected > 0, "silhouette/background taps must be rejected");

        // The overhang would contribute without the edge test: it is above
        // the tangent plane and inside the distance window.
        let overhang = buffer[cy * size + 10].xyz();
        let diff = overhang - origin;
        let distance = diff.length();
        assert!(distance > 0.001 && distance < 0.6, "overhang distance {distance}");
        assert!((diff / distance).dot(&normal) - 0.1 > 0.5);
        assert_eq!(
            ao_tap_contribution(origin, normal, eye, overhang, 1.0),
            None,
            "the overhang tap must be rejected as a different surface"
        );
        // Background is rejected by alpha even when its position is close.
        assert_eq!(
            ao_tap_contribution(origin, normal, eye, origin + Vec3::new(0.0, 0.1, 0.0), 0.0),
            None,
            "background taps must be rejected by alpha"
        );
    }

    /// The assembled geometry shader declares every detail/wrinkle uniform the
    /// host resolves, on top of the base interface audited by `shader.rs`.
    ///
    /// The local audit mirrors the static one: the base list from `shader.rs`
    /// extended with the injected names. This is what keeps the injected
    /// declarations honest (a typo between GLSL and `GeometryUniforms` fails
    /// here).
    #[test]
    fn geometry_uniforms_are_declared_and_audited() {
        use crate::shader::{
            audit_uniforms, validate_glsl, ShaderStage, GPU_GEOMETRY_SET_UNIFORMS,
        };

        let source = geometry_fragment();
        let interface = validate_glsl(&source, ShaderStage::Fragment).expect("valid GLSL");
        let vertex = validate_glsl(GEOMETRY_VERTEX, ShaderStage::Vertex).expect("valid GLSL");
        let base = validate_glsl(GEOMETRY_FRAGMENT, ShaderStage::Fragment).unwrap();
        let mut added: Vec<&str> = interface
            .uniforms
            .iter()
            .map(String::as_str)
            .filter(|name| {
                !base.uniforms.iter().any(|base| base == name)
                    && !vertex.uniforms.iter().any(|vertex| vertex == name)
            })
            .collect();
        added.sort_unstable();
        assert_eq!(
            added,
            vec![
                "u_detail_map",
                "u_detail_scale",
                "u_has_detail",
                "u_has_wrinkle",
                "u_wrinkle_map",
                "u_wrinkle_strength",
            ]
        );

        let mut declared = interface.uniforms.clone();
        declared.extend(vertex.uniforms.iter().cloned());
        let mut set: Vec<&str> = GPU_GEOMETRY_SET_UNIFORMS.to_vec();
        set.extend_from_slice(&added);
        let audit = audit_uniforms(declared, &set);
        assert!(audit.is_clean(), "{audit:?}");
    }

    /// The geometry shader mirrors the software detail path: the detail texel
    /// modulates the albedo at the scaled UV, the wrinkle normal goes through
    /// [`perturb_wrinkle`] (raw TBN, orthonormal fallback, pre-wrinkle restore)
    /// and the existing surface-map behaviour is untouched.
    #[test]
    fn geometry_shader_matches_the_software_detail_path() {
        let source = geometry_fragment();
        // Detail: scaled UV, clamped multiplier on the albedo colour only.
        assert!(source.contains("texture(u_detail_map, v_uv * u_detail_scale)"));
        assert!(source.contains("albedo.rgb *= clamp(detail.rgb, 0.0, 1.0);"));
        // Wrinkle: same scaled UV, normal-map decode, software perturbation twin.
        assert!(source.contains("texture(u_wrinkle_map, v_uv * u_detail_scale)"));
        assert!(source
            .contains("texture(u_wrinkle_map, v_uv * u_detail_scale).rgb * 2.0 - 1.0"));
        assert!(source.contains("normal = perturb_wrinkle("));
        assert!(source.contains("wrinkle = clamp(wrinkle, -1.0, 1.0);"));
        assert!(source
            .contains("vec3 blended = normal * (1.0 - strength) + perturbed * strength;"));
        // The surface map keeps its packed roughness/metallic behaviour.
        assert!(source.contains("texture(u_surface_map, v_uv)"));
        assert!(source.contains("roughness = clamp(surface.r, 0.05, 1.0);"));
        assert!(source.contains("metallic = clamp(surface.g, 0.0, 1.0);"));
    }

    /// The wrinkle fetch resolves the same UV as the detail fetch, which is
    /// the coordinate the software [`crate::deferred::DetailBinding::sample`]
    /// uses for both maps.
    #[test]
    fn geometry_wrinkle_uv_is_scaled_like_the_detail_fetch() {
        let source = geometry_fragment();
        let uv = Vec2::new(0.25, 0.5);
        let scale = Vec2::new(2.0, 3.0);
        let wrinkle_uv = sampled_uv(&source, "u_wrinkle_map", uv, scale);
        assert_eq!(
            wrinkle_uv,
            Vec2::new(0.5, 1.5),
            "the wrinkle fetch must sample at uv * detail_scale"
        );
        assert_eq!(
            wrinkle_uv,
            sampled_uv(&source, "u_detail_map", uv, scale),
            "detail and wrinkle must resolve one coordinate"
        );
        assert_ne!(
            wrinkle_uv,
            uv,
            "an unscaled wrinkle fetch is the divergence this pins"
        );
    }

    /// The UV one texture fetch resolves, evaluated for a concrete input.
    ///
    /// Only the forms the detail/wrinkle fetches use are supported; anything
    /// else panics so a rewritten expression cannot slip past the pin.
    fn sampled_uv(source: &str, sampler: &str, uv: Vec2, detail_scale: Vec2) -> Vec2 {
        let opener = format!("texture({sampler}, ");
        let start = source
            .find(&opener)
            .unwrap_or_else(|| panic!("missing `{opener}`"))
            + opener.len();
        let rest = &source[start..];
        let end = rest.find(')').expect("closed texture call");
        let expression: String = rest[..end].split_whitespace().collect();
        match expression.as_str() {
            "v_uv" => uv,
            "v_uv*u_detail_scale" => {
                Vec2::new(uv.x * detail_scale.x, uv.y * detail_scale.y)
            }
            other => panic!("unsupported UV expression `{other}`"),
        }
    }

    /// The wrinkle helper is the GLSL twin of the software `perturb_normal`:
    /// the raw frame when both axes exist, the software's orthonormal basis
    /// otherwise, and a cancelling blend returns the saved pre-wrinkle normal
    /// (never the raw vertex normal, which would drop the normal map).
    #[test]
    fn geometry_wrinkle_helper_matches_the_software_perturbation() {
        let source = geometry_fragment();
        // Raw frame: normalized, never orthogonalized, when both axes exist.
        assert!(source.contains("vec3 tangent = safe_normalize(tangent_in);"));
        assert!(source.contains("vec3 bitangent = safe_normalize(bitangent_in);"));
        // Degenerate frame: same axis choice and basis as deferred.rs.
        assert!(source.contains(
            "vec3 axis = abs(normal.x) < 0.99 ? vec3(1.0, 0.0, 0.0) : vec3(0.0, 0.0, 1.0);"
        ));
        assert!(source.contains("axis - normal * dot(axis, normal)"));
        assert!(source.contains("bitangent = safe_normalize(cross(normal, tangent));"));
        // Cancelling blend restores the pre-wrinkle normal saved by the twin.
        assert!(source.contains("if (dot(blended, blended) < 1.0e-8) {\n        return normal;\n    }"));
        let wrinkle_block = wrinkle_call(&source);
        assert!(
            !wrinkle_block.contains("v_normal"),
            "the wrinkle call must not re-derive from the vertex normal: {wrinkle_block}"
        );
        // A zero base normal falls back to UP like the software path.
        assert!(source.contains("normal = vec3(0.0, 1.0, 0.0);"));
    }

    /// The `if (u_has_wrinkle == 1)` block of the geometry shader.
    fn wrinkle_call(source: &str) -> &str {
        let start = source.find("if (u_has_wrinkle == 1) {").expect("wrinkle block");
        let end = start + source[start..].find("float roughness = u_roughness;").expect("end");
        &source[start..end]
    }

    /// CPU twin of the GLSL `perturb_wrinkle`, line for line.
    fn wrinkle_twin(
        base_normal: Vec3,
        tangent_in: Vec3,
        bitangent_in: Vec3,
        wrinkle: Vec3,
        strength: f32,
    ) -> Vec3 {
        let safe_normalize = |v: Vec3| {
            let len = v.length();
            if len > 1.0e-5 {
                v / len
            } else {
                Vec3::ZERO
            }
        };
        let mut normal = safe_normalize(base_normal);
        if normal.dot(&normal) < 1.0e-8 {
            normal = Vec3::UP;
        }
        let wrinkle = Vec3::new(
            wrinkle.x.clamp(-1.0, 1.0),
            wrinkle.y.clamp(-1.0, 1.0),
            wrinkle.z.clamp(-1.0, 1.0),
        );
        let strength = strength.clamp(0.0, 1.0);
        if strength <= 0.0 || wrinkle.dot(&wrinkle) < 1.0e-8 {
            return normal;
        }
        let mut tangent = safe_normalize(tangent_in);
        let mut bitangent = safe_normalize(bitangent_in);
        if tangent.dot(&tangent) < 1.0e-8 || bitangent.dot(&bitangent) < 1.0e-8 {
            let axis = if normal.dot(&Vec3::RIGHT).abs() < 0.99 {
                Vec3::RIGHT
            } else {
                Vec3::FORWARD
            };
            tangent = safe_normalize(axis - normal * axis.dot(&normal));
            bitangent = safe_normalize(normal.cross(tangent));
        }
        let perturbed = safe_normalize(
            tangent * wrinkle.x + bitangent * wrinkle.y + normal * wrinkle.z,
        );
        let blended = normal * (1.0 - strength) + perturbed * strength;
        if blended.dot(&blended) < 1.0e-8 {
            return normal;
        }
        safe_normalize(blended)
    }

    /// The GLSL wrinkle math, as transcribed by [`wrinkle_twin`], produces the
    /// same G-buffer normal as the software reference for the same inputs.
    ///
    /// This is the no-GL parity assertion: the software deferred geometry pass
    /// is pure CPU, so a quad with a constant tangent frame and a constant
    /// wrinkle property exercises `perturb_normal` exactly, and the twin is
    /// pinned to the shader text by
    /// [`geometry_wrinkle_helper_matches_the_software_perturbation`]. The
    /// decode case is not covered here because it is the documented
    /// divergence (the GPU decodes byte texels, the software constant is
    /// already in -1..1).
    #[test]
    fn cpu_twin_of_the_wrinkle_helper_matches_the_software_gbuffer() {
        let cases: [(Vec3, Vec3, Vec3, Vec3, f32); 10] = [
            // Regular frame, full strength.
            (
                Vec3::FORWARD,
                Vec3::RIGHT,
                Vec3::UP,
                Vec3::new(0.3, -0.2, 0.9),
                1.0,
            ),
            // Mirrored UV frame: the authored bitangent is used as-is.
            (Vec3::FORWARD, Vec3::RIGHT, Vec3::DOWN, Vec3::new(0.0, 1.0, 0.0), 1.0),
            // Skewed tangent: normalized only, never Gram-Schmidt.
            (
                Vec3::FORWARD,
                Vec3::new(1.0, 0.0, 1.0),
                Vec3::UP,
                Vec3::new(1.0, 0.0, 0.0),
                1.0,
            ),
            // Partial blend.
            (
                Vec3::FORWARD,
                Vec3::RIGHT,
                Vec3::UP,
                Vec3::new(-0.4, 0.1, 0.8),
                0.35,
            ),
            // Exactly cancelling blend: the pre-wrinkle normal comes back.
            (Vec3::FORWARD, Vec3::RIGHT, Vec3::UP, Vec3::new(0.0, 0.0, -1.0), 0.5),
            // Degenerate tangent: synthesize the basis around the normal.
            (Vec3::FORWARD, Vec3::ZERO, Vec3::UP, Vec3::new(0.6, 0.2, 0.3), 1.0),
            // Degenerate bitangent.
            (Vec3::FORWARD, Vec3::RIGHT, Vec3::ZERO, Vec3::new(0.6, 0.2, 0.3), 1.0),
            // Degenerate frame with a normal near the first axis: the axis
            // switch mirrors deferred.rs (RIGHT -> FORWARD).
            (Vec3::RIGHT, Vec3::ZERO, Vec3::ZERO, Vec3::new(0.2, 0.9, 0.1), 1.0),
            // Zero base normal: UP fallback, then a synthesized frame.
            (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, Vec3::new(0.2, 0.4, 0.6), 1.0),
            // Non-unit inputs are normalized, zero wrinkle is a no-op.
            (
                Vec3::new(2.0, 0.0, 2.0),
                Vec3::new(0.0, 3.0, 0.0),
                Vec3::new(0.0, 0.0, 4.0),
                Vec3::ZERO,
                1.0,
            ),
        ];
        for (normal, tangent, bitangent, wrinkle, strength) in cases {
            let sampled = software_wrinkle_normal(normal, tangent, bitangent, wrinkle, strength);
            let twin = wrinkle_twin(normal, tangent, bitangent, wrinkle, strength);
            assert!(
                (sampled - twin).length() < 1.0e-5,
                "normal {normal:?} tangent {tangent:?} bitangent {bitangent:?} \
                 wrinkle {wrinkle:?} strength {strength}: software {sampled:?} twin {twin:?}"
            );
        }
    }

    /// Runs one geometry pass through the software deferred path for a quad
    /// with the given constant tangent frame and wrinkle material, and returns
    /// the G-buffer normal at the centre pixel.
    fn software_wrinkle_normal(
        normal: Vec3,
        tangent: Vec3,
        bitangent: Vec3,
        wrinkle: Vec3,
        strength: f32,
    ) -> Vec3 {
        use crate::camera::Camera;
        use crate::material::Material;
        use crate::mesh::{Mesh, Vertex};
        use crate::pass::{GeometryPass, RenderPass};
        use crate::renderer::{RenderConfig, RenderObject, Renderer};

        let renderer = Renderer::new(RenderConfig {
            width: 64,
            height: 64,
            shadow_map_size: 256,
            ..RenderConfig::default()
        });
        let mut camera = Camera::new_perspective(
            Vec3::new(0.0, 0.0, 5.0),
            60f32.to_radians(),
            0.1,
            100.0,
        );
        camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::UP);
        camera.projection_matrix = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        renderer.add_camera(camera);
        let vertex = |x: f32, y: f32| {
            let mut vertex = Vertex::new(Vec3::new(x, y, 0.0)).with_normal(normal);
            vertex.tangent = tangent;
            vertex.bitangent = bitangent;
            vertex
        };
        let mesh = renderer.register_mesh(
            Mesh::new("wrinkle_quad")
                .with_vertices(vec![
                    vertex(-1.0, -1.0),
                    vertex(1.0, -1.0),
                    vertex(1.0, 1.0),
                    vertex(-1.0, 1.0),
                ])
                .with_indices(vec![0, 1, 2, 0, 2, 3]),
        );
        let mut material = Material::new("wrinkle");
        material.set_property(
            crate::deferred::WRINKLE_NORMAL_PROPERTY,
            MaterialProperty::Vec3(wrinkle),
        );
        material.set_property(
            crate::deferred::WRINKLE_STRENGTH_PROPERTY,
            MaterialProperty::Float(strength),
        );
        let material = renderer.register_material(material);
        renderer.add_object(RenderObject::new(mesh, Mat4::identity()).with_material(material));
        let frame = renderer.deferred_frame();
        GeometryPass::new().execute(&renderer);
        let sampled = frame.gbuffer.read().normal.get(32, 32).xyz();
        sampled
    }

    /// One 1x1 RGBA8 texture holding `texel`, for the GPU wrinkle probe.
    ///
    /// # Safety
    /// Requires a current OpenGL context.
    unsafe fn probe_texture(texel: [u8; 4]) -> u32 {
        let texture =
            create_color_texture(1, 1, gl::GL_RGBA as i32, gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
        gl::glTexSubImage2D(
            gl::GL_TEXTURE_2D,
            0,
            0,
            0,
            1,
            1,
            gl::GL_RGBA,
            gl::GL_UNSIGNED_BYTE,
            texel.as_ptr() as *const _,
        );
        texture
    }

    /// The real GLSL wrinkle helper on the GPU agrees with its CPU twin for a
    /// full and a degenerate tangent frame.
    ///
    /// The G-buffer normal is read back and compared with [`wrinkle_twin`];
    /// the white texel decodes to (1,1,1), so the byte decode cannot mask the
    /// frame/blend semantics under test. This is the GPU half of the no-GL
    /// software parity pinned by
    /// `cpu_twin_of_the_wrinkle_helper_matches_the_software_gbuffer`.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn wrinkle_gbuffer_matches_the_cpu_twin() {
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render wrinkle probe".to_string(),
            width: 64,
            height: 64,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let gpu = GpuDeferred::new(64, 64).expect("GPU deferred pipeline");

        let quad = |tangent: Vec3, bitangent: Vec3| {
            let mut vertices = Vec::new();
            for (x, y, u, v) in [
                (-1.0, -1.0, 0.0, 0.0),
                (1.0, -1.0, 1.0, 0.0),
                (1.0, 1.0, 1.0, 1.0),
                (-1.0, 1.0, 0.0, 1.0),
            ] {
                let mut vertex = Vertex::new(Vec3::new(x, y, 0.0))
                    .with_normal(Vec3::FORWARD)
                    .with_uv(Vec2::new(u, v));
                vertex.tangent = tangent;
                vertex.bitangent = bitangent;
                vertices.push(vertex);
            }
            (vertices, [0u32, 1, 2, 0, 2, 3])
        };
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let lighting = GpuLighting::new(
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::ONE,
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::ZERO,
        );

        unsafe {
            let white = probe_texture([255, 255, 255, 255]);
            for (label, tangent, bitangent) in [
                ("regular frame", Vec3::RIGHT, Vec3::UP),
                ("degenerate frame", Vec3::ZERO, Vec3::ZERO),
            ] {
                let (vertices, indices) = quad(tangent, bitangent);
                let material = GpuMaterial {
                    wrinkle: white,
                    wrinkle_strength: 1.0,
                    ..GpuMaterial::flat(0.5, 0.0)
                };
                let objects = [GpuObject {
                    vertices: &vertices,
                    indices: &indices,
                    model: Mat4::IDENTITY,
                    material,
                    bones: None,
                    bone_count: 0,
                }];
                gpu.render(&objects, &view, &projection, &lighting);
                gpu.finish();
                let sampled = gpu.read_gbuffer_pixel(32, 32)[1].xyz();
                let expected = wrinkle_twin(Vec3::FORWARD, tangent, bitangent, Vec3::ONE, 1.0);
                assert!(
                    (sampled - expected).length() < 1.0e-3,
                    "{label}: gpu {sampled:?} twin {expected:?}"
                );
            }
            gl::glDeleteTextures(1, &white);
        }
    }

    // -- Instanced G-buffer on the GPU --------------------------------------

    /// A coloured quad in the XY plane facing +Z, shared by the instancing
    /// probes. Its four corners carry distinct colours so an instance that
    /// reused the wrong matrix would shift the gradient visibly.
    fn instancing_quad() -> (Vec<Vertex>, Vec<u32>) {
        let mut vertices = Vec::new();
        for (x, y, color) in [
            (-0.5, -0.5, Vec4::new(1.0, 0.0, 0.0, 1.0)),
            (0.5, -0.5, Vec4::new(0.0, 1.0, 0.0, 1.0)),
            (0.5, 0.5, Vec4::new(0.0, 0.0, 1.0, 1.0)),
            (-0.5, 0.5, Vec4::new(1.0, 1.0, 0.0, 1.0)),
        ] {
            let mut vertex = Vertex::new(Vec3::new(x, y, 0.0))
                .with_normal(Vec3::FORWARD)
                .with_color(color)
                .with_uv(Vec2::new(x + 0.5, y + 0.5));
            vertex.tangent = Vec3::RIGHT;
            vertex.bitangent = Vec3::UP;
            vertices.push(vertex);
        }
        (vertices, vec![0, 1, 2, 0, 2, 3])
    }

    /// Rotated, non-uniformly scaled and translated instances: the scale makes
    /// the inverse-transpose normal differ from the plain linear part, so the
    /// shader's normal helper is exercised against the CPU one.
    fn instancing_transforms(count: usize) -> Vec<Mat4> {
        (0..count)
            .map(|i| {
                let i = i as f32;
                Mat4::translation(Vec3::new(
                    (i % 4.0) * 0.6 - 0.9,
                    (i / 4.0).rem_euclid(3.0) * 0.6 - 0.6,
                    (i % 5.0) * 0.1 - 0.2,
                )) * Mat4::rotation_y(i * 0.37)
                    * Mat4::scaling(Vec3::new(
                        1.0 + (i % 3.0) * 0.15,
                        1.0 + ((i + 1.0) % 3.0) * 0.15,
                        1.0 + ((i + 2.0) % 3.0) * 0.15,
                    ))
            })
            .collect()
    }

    fn instancing_camera() -> (Mat4, Mat4, GpuLighting<'static>) {
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 100.0);
        let lighting = GpuLighting::new(
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::ONE,
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::ZERO,
        );
        (view, projection, lighting)
    }

    /// The final LDR target as bottom-up RGBA bytes.
    fn read_ldr(gpu: &GpuDeferred) -> Vec<u8> {
        let mut pixels = vec![0u8; (gpu.width * gpu.height * 4) as usize];
        unsafe {
            with_read_framebuffer(gpu.ldr_framebuffer, || {
                gl::glReadBuffer(GL_COLOR_ATTACHMENT0);
                gl::glReadPixels(
                    0,
                    0,
                    gpu.width,
                    gpu.height,
                    gl::GL_RGBA,
                    gl::GL_UNSIGNED_BYTE,
                    pixels.as_mut_ptr() as *mut _,
                );
            });
        }
        pixels
    }

    /// The G-buffer albedo attachment as RGBA bytes.
    fn read_gbuffer_albedo(gpu: &GpuDeferred) -> Vec<u8> {
        let mut pixels = vec![0u8; (gpu.width * gpu.height * 4) as usize];
        unsafe {
            with_read_framebuffer(gpu.framebuffer, || {
                gl::glReadBuffer(GL_COLOR_ATTACHMENT0);
                gl::glReadPixels(
                    0,
                    0,
                    gpu.width,
                    gpu.height,
                    gl::GL_RGBA,
                    gl::GL_UNSIGNED_BYTE,
                    pixels.as_mut_ptr() as *mut _,
                );
            });
        }
        pixels
    }

    /// Creates the hidden window and pipeline every instancing probe needs.
    fn instancing_pipeline() -> (ow_platform::NativeWindow, GpuDeferred) {
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render instancing probe".to_string(),
            width: 64,
            height: 64,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let gpu = GpuDeferred::new(64, 64).expect("GPU deferred pipeline");
        assert!(
            gpu.supports_instancing(),
            "this GPU/driver must expose the instancing entry points"
        );
        (window, gpu)
    }

    /// The pin: one instanced batch renders exactly the pixels the same
    /// transforms render as separate objects.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn instanced_gbuffer_matches_the_per_object_output() {
        let (_window, gpu) = instancing_pipeline();
        let (view, projection, lighting) = instancing_camera();
        let bounds = (Vec3::splat(-3.0), Vec3::splat(3.0));
        let (vertices, indices) = instancing_quad();
        let instances = instancing_transforms(8);
        let material = GpuMaterial::flat(0.6, 0.1);

        let objects: Vec<GpuObject> = instances
            .iter()
            .map(|model| GpuObject {
                vertices: &vertices,
                indices: &indices,
                model: *model,
                material,
                bones: None,
                bone_count: 0,
            })
            .collect();
        gpu.render_with_bounds(&objects, &view, &projection, &lighting, bounds);
        gpu.finish();
        assert_eq!(
            gpu.last_instanced_draws(),
            InstancedDrawCounts::default(),
            "the per-object path does not use instance attributes"
        );
        let reference = read_ldr(&gpu);
        let reference_albedo = read_gbuffer_albedo(&gpu);

        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit(&vertices, &indices, &instances));
        let batches = [GpuInstancedObject {
            batch: &batch,
            material,
        }];
        gpu.render_instanced_for_overlays(
            &[],
            &batches,
            &view,
            &projection,
            &lighting,
            bounds,
        );
        gpu.finish();
        assert_eq!(
            gpu.last_instanced_draws(),
            InstancedDrawCounts {
                identity_objects: 0,
                batches: 1,
                instances: instances.len() as u32,
            }
        );
        assert_eq!(
            reference_albedo,
            read_gbuffer_albedo(&gpu),
            "the G-buffer albedo must be identical"
        );
        let instanced = read_ldr(&gpu);
        let mut differing = 0usize;
        let mut max_diff = 0i32;
        for (a, b) in reference.iter().zip(&instanced) {
            let diff = (*a as i32 - *b as i32).abs();
            if diff != 0 {
                differing += 1;
            }
            max_diff = max_diff.max(diff);
        }
        assert_eq!(
            (differing, max_diff),
            (0, 0),
            "the rendered target must be pixel-identical"
        );
    }

    /// 1,000 instances of one mesh go through one instanced draw, not 1,000.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn a_thousand_instances_submit_as_one_gbuffer_draw() {
        let (_window, gpu) = instancing_pipeline();
        let (view, projection, lighting) = instancing_camera();
        let bounds = (Vec3::splat(-3.0), Vec3::splat(3.0));
        let (vertices, indices) = instancing_quad();
        let instances = instancing_transforms(1_000);

        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit(&vertices, &indices, &instances));
        assert_eq!(batch.instance_count(), 1_000);
        let batches = [GpuInstancedObject {
            batch: &batch,
            material: GpuMaterial::flat(0.6, 0.1),
        }];
        gpu.render_instanced_for_overlays(&[], &batches, &view, &projection, &lighting, bounds);
        gpu.finish();
        let counts = gpu.last_instanced_draws();
        assert_eq!(counts.batches, 1, "one batch, one draw");
        assert_eq!(counts.instances, 1_000, "the one draw covers every instance");
    }

    /// An object with no instance buffer draws once through the identity
    /// instance and looks exactly like the same object on the shipped path.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn an_object_without_an_instance_buffer_draws_once_with_identity() {
        let (_window, gpu) = instancing_pipeline();
        let (view, projection, lighting) = instancing_camera();
        let bounds = (Vec3::splat(-3.0), Vec3::splat(3.0));
        let (vertices, indices) = instancing_quad();
        let material = GpuMaterial::flat(0.6, 0.1);
        let model = Mat4::translation(Vec3::new(-0.5, 0.25, 0.0)) * Mat4::rotation_y(0.3);
        let objects = [GpuObject {
            vertices: &vertices,
            indices: &indices,
            model,
            material,
            bones: None,
            bone_count: 0,
        }];

        gpu.render_with_bounds(&objects, &view, &projection, &lighting, bounds);
        gpu.finish();
        let reference = read_ldr(&gpu);

        // One off-screen batch forces the frame onto the instanced program;
        // the object then has no instance buffer and must use the identity.
        let offscreen = [Mat4::translation(Vec3::new(0.0, 0.0, 1_000.0))];
        let mut batch = InstancedMeshBatch::new();
        assert!(batch.submit(&vertices, &indices, &offscreen));
        let batches = [GpuInstancedObject {
            batch: &batch,
            material,
        }];
        gpu.render_instanced_for_overlays(
            &objects,
            &batches,
            &view,
            &projection,
            &lighting,
            bounds,
        );
        gpu.finish();
        let counts = gpu.last_instanced_draws();
        assert_eq!(
            counts.identity_objects, 1,
            "one object without an instance buffer is one identity draw"
        );
        assert_eq!(counts.batches, 1);
        assert_eq!(reference, read_ldr(&gpu), "the identity instance changes nothing");
    }

    /// New material slots default to neutral values so existing callers that
    /// build a material with `..GpuMaterial::flat(..)` are unaffected.
    #[test]
    fn gpu_material_detail_defaults_are_neutral() {
        let default = GpuMaterial::default();
        assert_eq!(default.detail, 0);
        assert_eq!(default.wrinkle, 0);
        assert_eq!(default.detail_scale, Vec2::ONE);
        assert_eq!(default.wrinkle_strength, 1.0);

        let flat = GpuMaterial::flat(0.7, 0.25);
        assert_eq!(flat.roughness, 0.7);
        assert_eq!(flat.metallic, 0.25);
        assert_eq!(flat.detail, 0);
        assert_eq!(flat.wrinkle, 0);
        assert_eq!(flat.detail_scale, Vec2::ONE);
        assert_eq!(flat.wrinkle_strength, 1.0);
    }

    /// A direct `GpuDeferred` user can write the public fields, so the uniform
    /// upload sanitises them: a hostile scale/strength must never reach GLSL.
    #[test]
    fn gpu_material_detail_scalars_are_sanitized_before_the_uniforms() {
        let hostile = GpuMaterial {
            detail_scale: Vec2::new(f32::NAN, f32::INFINITY),
            wrinkle_strength: f32::NAN,
            ..GpuMaterial::default()
        }
        .sanitized();
        assert_eq!(hostile.detail_scale, Vec2::ONE);
        assert_eq!(hostile.wrinkle_strength, 0.0);

        let over = GpuMaterial {
            detail_scale: Vec2::new(2.0, -0.5),
            wrinkle_strength: 3.0,
            ..GpuMaterial::default()
        }
        .sanitized();
        assert_eq!(over.detail_scale, Vec2::new(2.0, -0.5), "finite scales are kept");
        assert_eq!(over.wrinkle_strength, 1.0, "strength is clamped to the shader range");
    }

    /// The G-buffer geometry vertex shader clamps bone indices in float space:
    /// `int(NaN)` / `int(1e30)` is undefined in GLSL and must never be indexed.
    #[test]
    fn geometry_bone_indices_are_clamped_before_the_int_conversion() {
        let vertex = GEOMETRY_VERTEX;
        assert!(vertex.contains("int bone_index(float x, int limit)"));
        assert!(vertex.contains("min(x, float(limit))"));
        assert!(
            !vertex.contains("int(in_bone_indices"),
            "the int conversion must happen after the clamp"
        );
        for axis in ["x", "y", "z", "w"] {
            assert!(
                vertex.contains(&format!("bone_index(in_bone_indices.{axis}, limit)")),
                "bone index {axis} is not clamped to the bone palette"
            );
        }
    }

    // -- Skin weight policy -------------------------------------------------

    /// CPU twin of the geometry shader's `bone_weight`: clamp to `[0, 1]`,
    /// NaN and negatives to 0.
    fn gpu_bone_weight(x: f32) -> f32 {
        if x > 0.0 {
            x.min(1.0)
        } else {
            0.0
        }
    }

    /// CPU twin of the shader's convex-combination step: sanitise the four
    /// weights, then divide each by the surviving total. `None` is the
    /// bind-pose fallback (`total == 0`).
    fn gpu_skin_weights(weights: Vec4) -> Option<[f32; 4]> {
        let sanitised = [
            gpu_bone_weight(weights.x),
            gpu_bone_weight(weights.y),
            gpu_bone_weight(weights.z),
            gpu_bone_weight(weights.w),
        ];
        let total: f32 = sanitised.iter().sum();
        if total > 0.0 {
            Some(sanitised.map(|weight| weight / total))
        } else {
            None
        }
    }

    /// The shader's weighted sum, in the shader's evaluation order
    /// (`((n0 * M0 + n1 * M1) + n2 * M2) + n3 * M3`).
    fn mirrored_gpu_skin(palette: &[Mat4; 4], weights: [f32; 4]) -> Mat4 {
        Mat4 {
            m: std::array::from_fn(|i| {
                weights[0] * palette[0].m[i]
                    + weights[1] * palette[1].m[i]
                    + weights[2] * palette[2].m[i]
                    + weights[3] * palette[3].m[i]
            }),
        }
    }

    fn exact_vec3(vector: Vec3) -> [u32; 3] {
        [vector.x.to_bits(), vector.y.to_bits(), vector.z.to_bits()]
    }

    /// W25-18: the deferred G-buffer and the software reference agree on the
    /// shared skin-weight policy - sanitise each weight into `[0, 1]`
    /// (NaN -> 0), renormalise the four into a convex combination, keep the
    /// bind pose when none survives.
    ///
    /// The pinned hostile case is unnormalised weights summing to 1.5 with one
    /// NaN and one negative entry. The software path renormalises in `f64`
    /// and this mirror in `f32`, but `0.75 / 1.5` is exactly `0.5` in both, so
    /// the weighted result must be bit-identical, not merely close.
    #[test]
    fn skin_weight_policy_agrees_with_the_software_path_on_hostile_input() {
        // The mirror above is only a mirror while these lines exist.
        for line in [
            "float bone_weight(float x) {",
            "return (x > 0.0) ? min(x, 1.0) : 0.0;",
            "float w0 = bone_weight(in_bone_weights.x);",
            "float w1 = bone_weight(in_bone_weights.y);",
            "float w2 = bone_weight(in_bone_weights.z);",
            "float w3 = bone_weight(in_bone_weights.w);",
            "float total = w0 + w1 + w2 + w3;",
            "if (total > 0.0) {",
            "float n0 = w0 / total;",
            "float n1 = w1 / total;",
            "float n2 = w2 / total;",
            "float n3 = w3 / total;",
            "mat4 skin = n0 * bone_matrix(i0) + n1 * bone_matrix(i1)",
            "mat4 previous_skin = n0 * previous_bone_matrix(i0)",
        ] {
            assert!(
                GEOMETRY_VERTEX.contains(line),
                "the geometry shader lost `{line}`"
            );
        }

        // Hostile: the usable weights sum to 1.5, one weight is NaN, one is
        // negative. NaN and the negative one drop out; 0.75 / 1.5 == 0.5.
        let weights = Vec4::new(0.75, f32::NAN, 0.75, -0.25);
        let normalised = gpu_skin_weights(weights).expect("two usable weights");
        assert_eq!(normalised, [0.5, 0.0, 0.5, 0.0]);

        // Non-negative palette entries, so the shader's zero-weight terms
        // cannot flip a -0.0 accumulator and the bit comparison is meaningful.
        let palette = [
            Mat4::translation(Vec3::new(1.0, 2.0, 3.0)),
            Mat4::translation(Vec3::new(-4.0, 0.0, 0.0)),
            Mat4::scaling(Vec3::new(2.0, 0.5, 1.0)),
            Mat4::translation(Vec3::new(0.0, 1.0, 0.0)),
        ];
        let mut vertex = Vertex::new(Vec3::new(1.0, -2.0, 3.0)).with_normal(Vec3::UP);
        vertex.bone_weights = weights;
        vertex.bone_indices = [0, 1, 2, 3];

        // The software reference: deferred.rs's f64 renormalisation.
        let software = crate::deferred::skin_vertex(&vertex, &palette);
        let mirrored =
            mirrored_gpu_skin(&palette, normalised).transform_point(vertex.position);
        assert_eq!(
            exact_vec3(mirrored),
            exact_vec3(software.position),
            "the G-buffer formula and the software path disagree: {mirrored:?} vs {:?}",
            software.position
        );

        // No usable weight: the software path keeps the bind pose, and the
        // shader's `total > 0.0` guard skips the skin matrix entirely.
        vertex.bone_weights = Vec4::new(f32::NAN, -1.0, 0.0, f32::NEG_INFINITY);
        assert_eq!(gpu_skin_weights(vertex.bone_weights), None);
        assert_eq!(
            crate::deferred::skin_vertex(&vertex, &palette).position,
            vertex.position
        );

        // Well-formed weights sum to exactly one, and x / 1.0 is exact: the
        // policy leaves them untouched, so these paths cannot change pixels.
        for well_formed in [
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.5, 0.5, 0.0, 0.0),
            Vec4::new(0.25, 0.25, 0.25, 0.25),
            Vec4::new(0.5, 0.25, 0.125, 0.125),
        ] {
            assert_eq!(
                gpu_skin_weights(well_formed),
                Some([well_formed.x, well_formed.y, well_formed.z, well_formed.w]),
                "a normalised weight set must pass through unchanged"
            );
        }
    }

    /// The shadow vertex program has no bone inputs, so a skinned object is
    /// posed on the CPU before it is drawn: the posed copy is exactly the
    /// software path's linear blend skinning, a bind-pose object is left
    /// alone, and the palette cap mirrors the G-buffer uploads (64 uniform
    /// bones, 256 through the texture) instead of clamping every index to the
    /// uniform array.
    #[test]
    fn shadow_posed_vertices_mirror_the_software_skinning() {
        let palette = [Mat4::IDENTITY, Mat4::rotation_z(0.5)];
        let mut weighted = Vertex::new(Vec3::new(-1.0, 2.0, 0.5));
        weighted.bone_weights = Vec4::new(0.5, 0.5, 0.0, 0.0);
        weighted.bone_indices = [0, 1, 0, 0];
        let mut single = Vertex::new(Vec3::new(3.0, -1.0, 2.0));
        single.bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
        single.bone_indices = [1, 0, 0, 0];
        let vertices = [weighted, single];
        fn object<'a>(
            vertices: &'a [Vertex],
            bones: Option<&'a [Mat4]>,
            bone_count: u32,
        ) -> GpuObject<'a> {
            GpuObject {
                vertices,
                indices: &[],
                model: Mat4::IDENTITY,
                material: GpuMaterial::flat(0.5, 0.0),
                bones,
                bone_count,
            }
        }

        let posed = shadow_posed_vertices(&object(&vertices, Some(&palette), palette.len() as u32))
            .expect("a skinned object is posed");
        assert_eq!(posed.len(), vertices.len());
        for (vertex, posed) in vertices.iter().zip(&posed) {
            let expected = crate::deferred::skin_vertex(vertex, &palette).position;
            assert_eq!(posed.position, expected, "shadow pose != software pose");
            // Only the position is rewritten; every other attribute feeds the
            // same vertex layout untouched.
            assert_eq!(posed.bone_indices, vertex.bone_indices);
            assert_eq!(posed.normal, vertex.normal);
        }

        // An all-identity palette is a no-op, bit for bit.
        let identity = [Mat4::IDENTITY, Mat4::IDENTITY];
        assert_eq!(
            shadow_posed_vertices(&object(&vertices, Some(&identity), 2)).expect("posed"),
            vertices.to_vec(),
            "an identity palette must not perturb a vertex"
        );

        // No palette (or none usable) keeps the object's own vertices.
        assert!(shadow_posed_vertices(&object(&vertices, None, 2)).is_none());
        assert!(shadow_posed_vertices(&object(&vertices, Some(&palette), 0)).is_none());
        assert!(shadow_posed_vertices(&object(&vertices, Some(&[]), 2)).is_none());

        // Past 64 bones the G-buffer switches to the palette texture, so the
        // shadow pose must resolve the same indices instead of clamping them
        // to the uniform array's last bone.
        let many: Vec<Mat4> = (0..100)
            .map(|bone| Mat4::translation(Vec3::new(bone as f32, 0.0, 0.0)))
            .collect();
        let mut far = Vertex::new(Vec3::new(0.0, 1.0, 0.0));
        far.bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
        far.bone_indices = [80, 0, 0, 0];
        let far_object = GpuObject {
            vertices: std::slice::from_ref(&far),
            indices: &[],
            model: Mat4::IDENTITY,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: Some(&many),
            bone_count: many.len() as u32,
        };
        let posed = shadow_posed_vertices(&far_object).expect("posed")[0].position;
        assert_eq!(posed, many[80].transform_point(far.position));
        assert_ne!(
            posed,
            many[63].transform_point(far.position),
            "bone 80 was clamped to the uniform array's last bone"
        );
    }

    /// The single-map light volume is fitted from the same posed copy the
    /// shadow passes draw: a pose that leaves the bind-pose box expands the
    /// fit, an unposed frame keeps the caller's bounds bit for bit, and the
    /// object matrix moves the posed box exactly like the shadow draw's
    /// `u_mvp * u_model`.
    #[test]
    fn shadow_fit_bounds_follow_the_posed_copy() {
        fn object<'a>(
            vertices: &'a [Vertex],
            bones: Option<&'a [Mat4]>,
            bone_count: u32,
            model: Mat4,
        ) -> GpuObject<'a> {
            GpuObject {
                vertices,
                indices: &[],
                model,
                material: GpuMaterial::flat(0.5, 0.0),
                bones,
                bone_count,
            }
        }

        let palette = [
            Mat4::IDENTITY,
            Mat4::translation(Vec3::new(0.5, 5.0, 0.0)) * Mat4::rotation_z(0.6),
        ];
        let mut vertices = [
            Vertex::new(Vec3::new(-2.0, -4.0, 0.0)),
            Vertex::new(Vec3::new(2.0, -4.0, 0.0)),
            Vertex::new(Vec3::new(2.0, 4.0, 0.0)),
            Vertex::new(Vec3::new(-2.0, 4.0, 0.0)),
        ];
        vertices[2].bone_weights = Vec4::new(0.5, 0.5, 0.0, 0.0);
        vertices[2].bone_indices = [0, 1, 0, 0];
        vertices[3].bone_weights = Vec4::new(1.0, 0.0, 0.0, 0.0);
        vertices[3].bone_indices = [1, 0, 0, 0];
        let bounds = (Vec3::new(-2.0, -3.0, -1.0), Vec3::new(1.0, 3.0, 1.0));

        // Nothing posed: the caller's bounds come back unchanged.
        let plain = [object(&vertices, None, 0, Mat4::IDENTITY)];
        let (posed, fitted) = shadow_posed_objects(&plain[..], bounds);
        assert!(posed.iter().all(Option::is_none));
        assert_eq!(fitted, bounds, "an unposed frame must keep the caller's bounds");

        // A pose expands the fit to its world AABB while keeping the caller's
        // box: it is a union, not a replacement.
        let skinned = [object(&vertices, Some(&palette), 2, Mat4::IDENTITY)];
        let (posed, fitted) = shadow_posed_objects(&skinned[..], bounds);
        let posed = posed[0].as_deref().expect("a skinned object is posed");
        assert_eq!(posed.len(), vertices.len());
        for vertex in posed {
            let p = vertex.position;
            assert!(
                p.x >= fitted.0.x
                    && p.y >= fitted.0.y
                    && p.z >= fitted.0.z
                    && p.x <= fitted.1.x
                    && p.y <= fitted.1.y
                    && p.z <= fitted.1.z,
                "the fit must contain every posed vertex: {p:?} outside {fitted:?}"
            );
        }
        // The pose lifts and bends the quad out of the bind box on +y, -x and
        // +x, while the untouched z axis keeps the caller's box.
        assert!(
            fitted.1.y > bounds.1.y + 3.0,
            "the posed lift must expand the fit: {} vs {}",
            fitted.1.y,
            bounds.1.y
        );
        assert!(fitted.0.x < bounds.0.x, "the posed bend must expand -x");
        assert!(fitted.1.x > bounds.1.x, "the posed bend must expand +x");
        assert_eq!(fitted.0.z, bounds.0.z);
        assert_eq!(fitted.1.z, bounds.1.z);

        // The object matrix is applied to the posed box, like the draw.
        let shifted = [object(
            &vertices,
            Some(&palette),
            2,
            Mat4::translation(Vec3::new(10.0, 0.0, 0.0)),
        )];
        let (_, shifted_fit) = shadow_posed_objects(&shifted[..], bounds);
        assert!(
            (shifted_fit.1.x - fitted.1.x - 10.0).abs() < 1.0e-4,
            "the model transform must move the posed box: {shifted_fit:?} vs {fitted:?}"
        );
        assert_eq!(shifted_fit.0.y, fitted.0.y);
        assert_eq!(shifted_fit.1.y, fitted.1.y);

        // A skinned object with no vertices has no posed box to add.
        let empty = [object(&[], Some(&palette), 2, Mat4::IDENTITY)];
        assert_eq!(
            shadow_posed_objects(&empty[..], bounds).1,
            bounds,
            "an empty posed copy must not move the fit"
        );
    }

    // -- Instanced G-buffer variants ----------------------------------------

    /// The instance columns are exactly the locations `InstancedMeshBatch`
    /// uploads, one `vec4` per matrix column at a 16-byte offset.
    #[test]
    fn instance_attribute_layout_reserves_locations_9_to_12() {
        assert_eq!(
            INSTANCE_ATTRIB_COLUMNS.map(|(location, ..)| location),
            [9, 10, 11, 12]
        );
        assert_eq!(
            INSTANCE_ATTRIB_NAMES.map(|(location, _)| location),
            [9, 10, 11, 12]
        );
        assert_eq!(
            INSTANCE_ATTRIB_COLUMNS.map(|(_, components, offset)| (components, offset)),
            [(4, 0), (4, 16), (4, 32), (4, 48)],
            "one vec4 column per location at the Mat4 column offsets"
        );
        // Same base the forward instanced district program uses.
        assert_eq!(
            INSTANCE_ATTRIB_COLUMNS[0].0,
            crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE
        );
    }

    /// The previous-instance columns take the free slots and stay inside the
    /// 16 attributes OpenGL 3.0 guarantees, disjoint from every current
    /// binding.
    #[test]
    fn previous_instance_attribute_layout_stays_within_sixteen() {
        let previous: Vec<u32> = PREVIOUS_INSTANCE_ATTRIB_COLUMNS
            .iter()
            .map(|(location, ..)| *location)
            .collect();
        assert_eq!(previous, [6, 13, 14, 15]);
        assert_eq!(
            PREVIOUS_INSTANCE_ATTRIB_NAMES.map(|(location, _)| location),
            [6, 13, 14, 15]
        );
        assert_eq!(
            PREVIOUS_INSTANCE_ATTRIB_COLUMNS.map(|(_, components, offset)| (components, offset)),
            [(4, 0), (4, 16), (4, 32), (4, 48)],
            "one vec4 column per location at the Mat4 column offsets"
        );
        assert!(
            previous.iter().all(|location| *location < 16),
            "the history columns must fit the GL 3.0 attribute minimum"
        );
        let mut occupied: Vec<u32> = INSTANCE_ATTRIB_COLUMNS
            .iter()
            .map(|(location, ..)| *location)
            .collect();
        occupied.extend([0, 1, 2, 3, 4, 5, 7, 8]);
        assert!(
            previous.iter().all(|location| !occupied.contains(location)),
            "a previous-instance column collides with a current binding"
        );
    }

    /// The derived variant declares the previous-instance inputs and the
    /// uniform that gates them, and the audited base literal stays free of
    /// both.
    #[test]
    fn instanced_geometry_shader_consumes_previous_instance_columns() {
        let source = geometry_vertex_instanced().expect("the shipped shader is derivable");
        for (location, name) in PREVIOUS_INSTANCE_ATTRIB_NAMES {
            assert!(
                source.contains(&format!("in vec4 {name};")),
                "missing previous instance column {location} ({name})"
            );
        }
        assert!(source.contains("uniform int u_has_previous_instance;"));
        assert!(source.contains(
            "return mat4(in_previous_instance_col0, in_previous_instance_col1,\n                \
             in_previous_instance_col2, in_previous_instance_col3);"
        ));
        assert!(
            !GEOMETRY_VERTEX.contains("in_previous_instance_col"),
            "the audited base literal must not grow previous-instance attributes"
        );
        assert!(!GEOMETRY_VERTEX.contains("u_has_previous_instance"));
        crate::shader::validate_glsl(&source, crate::shader::ShaderStage::Vertex)
            .expect("the derived G-buffer vertex shader is valid GLSL");
    }

    /// The previous-instance slice is additive and follows one length rule:
    /// used only when it covers the batch exactly, ignored as a whole
    /// otherwise (never partially read).
    #[test]
    fn previous_instances_are_additive_and_length_checked() {
        let batch = InstancedMeshBatch::new();
        let make = || GpuInstancedObject {
            batch: &batch,
            material: GpuMaterial::flat(0.5, 0.0),
        };
        let history = GpuInstancedObjectHistory::new(make());
        assert!(history.previous_instances.is_none());
        assert!(history.usable_previous_instances().is_none());
        let converted: GpuInstancedObjectHistory = make().into();
        assert!(converted.previous_instances.is_none());

        let transforms = [Mat4::IDENTITY; 3];
        let supplied = GpuInstancedObjectHistory::new(make())
            .with_previous_instances(&transforms);
        assert_eq!(supplied.previous_instances, Some(&transforms[..]));
        // The batch is not submitted, so its instance count is zero: a
        // non-empty slice cannot cover it and is ignored as a whole.
        assert!(supplied.usable_previous_instances().is_none());
        let empty: &[Mat4] = &[];
        let empty_slice = GpuInstancedObjectHistory::new(make())
            .with_previous_instances(empty);
        assert!(
            empty_slice.usable_previous_instances().is_none(),
            "an empty slice is no previous transform"
        );
        // The trait view is the same answer for both list kinds.
        let plain_frame = [make()];
        let plain_frame: &[GpuInstancedObject] = &plain_frame;
        assert_eq!(plain_frame.batch_count(), 1);
        assert!(plain_frame.previous_instances(0).is_none());
        let history_frame = [supplied];
        let history_frame: &[GpuInstancedObjectHistory] = &history_frame;
        assert_eq!(history_frame.batch_count(), 1);
        assert!(history_frame.previous_instances(0).is_none());
    }

    /// The identity instance the ordinary path binds is exactly the identity
    /// matrix: a missing instance buffer must not skew an object.
    #[test]
    fn identity_instance_columns_reconstruct_the_identity() {
        let identity = Mat4::IDENTITY;
        let mut columns = [Vec4::ZERO; 4];
        for (index, (_, _, offset)) in INSTANCE_ATTRIB_COLUMNS.iter().enumerate() {
            let start = offset / std::mem::size_of::<f32>();
            columns[index] = Vec4::new(
                identity.m[start],
                identity.m[start + 1],
                identity.m[start + 2],
                identity.m[start + 3],
            );
        }
        assert_eq!(
            columns,
            [
                Vec4::new(1.0, 0.0, 0.0, 0.0),
                Vec4::new(0.0, 1.0, 0.0, 0.0),
                Vec4::new(0.0, 0.0, 1.0, 0.0),
                Vec4::new(0.0, 0.0, 0.0, 1.0),
            ]
        );
        let reconstructed = Mat4 {
            m: [
                columns[0].x, columns[0].y, columns[0].z, columns[0].w,
                columns[1].x, columns[1].y, columns[1].z, columns[1].w,
                columns[2].x, columns[2].y, columns[2].z, columns[2].w,
                columns[3].x, columns[3].y, columns[3].z, columns[3].w,
            ],
        };
        assert_eq!(reconstructed.m, identity.m);
    }

    /// The derived G-buffer variant consumes the instance matrix everywhere
    /// the object transform was used, and the audited base literal stays free
    /// of instance attributes.
    #[test]
    fn instanced_geometry_shader_consumes_the_instance_matrix() {
        let source = geometry_vertex_instanced().expect("the shipped shader is derivable");
        for (location, name) in INSTANCE_ATTRIB_NAMES {
            assert!(
                source.contains(&format!("in vec4 {name};")),
                "missing instance column {location} ({name})"
            );
        }
        assert!(source.contains("mat4 instance_model = instance_matrix();"));
        assert!(source.contains("vec4 world = u_model * instance_model * local;"));
        assert!(source.contains(
            "mat3 normal_matrix = mat3(u_normal_matrix) * instance_normal_matrix(instance_model);"
        ));
        assert!(source.contains("gl_Position = u_mvp * u_model * instance_model * local;"));
        // The previous clip position expands by the instance too, so an
        // ordinary object's object-motion vector and an instance's camera-only
        // one both reproject the vertex actually drawn. Without a previous
        // slice the current matrix is the previous one.
        assert!(source.contains(
            "mat4 previous_instance_model = instance_model;\n    \
             if (u_has_previous_instance == 1) {\n        \
             previous_instance_model = previous_instance_matrix();\n    }\n    \
             v_prev_clip = u_prev_view_proj * previous_instance_model * prev_local;"
        ));
        // The normal helper mirrors the CPU inverse transpose.
        assert!(source.contains("vec3 c0 = cross(m[1], m[2]);"));
        assert!(source.contains("float determinant = dot(m[0], c0);"));
        assert!(source.contains("abs(determinant) < 1.0e-8"));
        assert!(
            !GEOMETRY_VERTEX.contains("in_instance_col"),
            "the audited base literal must not grow instance attributes"
        );
        // It parses as one vertex stage with no conflicting declarations.
        crate::shader::validate_glsl(&source, crate::shader::ShaderStage::Vertex)
            .expect("the derived G-buffer vertex shader is valid GLSL");
    }

    /// The derived shadow variant consumes the instance matrix after the light
    /// matrix, so a batch casts exactly the shadows its instances would.
    #[test]
    fn instanced_shadow_shader_consumes_the_instance_matrix() {
        let source = shadow_vertex_instanced().expect("the shipped shadow shader is derivable");
        assert!(source.contains("mat4 instance_model = instance_matrix();"));
        assert!(source.contains(
            "gl_Position = u_light_mvp * u_model * instance_model * vec4(in_position, 1.0);"
        ));
        crate::shader::validate_glsl(&source, crate::shader::ShaderStage::Vertex)
            .expect("the derived shadow vertex shader is valid GLSL");
        assert!(!SHADOW_VERTEX.contains("in_instance_col"));
    }

    /// A shader that lost an anchor yields no variant: silently keeping the
    /// old multiply would stack every instance on the first one.
    #[test]
    fn instanced_geometry_derivation_fails_closed_on_a_missing_anchor() {
        for anchor in [
            "in vec3 in_bitangent;",
            "vec4 world = u_model * local;",
            "mat3 normal_matrix = mat3(u_normal_matrix);",
            "gl_Position = u_mvp * u_model * local;",
            "v_prev_clip = u_prev_view_proj * prev_local;",
        ] {
            let broken = GEOMETRY_VERTEX.replace(anchor, "");
            assert!(
                geometry_vertex_instanced_from(&broken).is_none(),
                "anchor {anchor:?} removal must disable the variant"
            );
        }
    }

    /// The previous-pose input is additive (plain objects are unchanged) and
    /// the TAA resolve keeps the strict static-surface tests beside the
    /// object-motion acceptance.
    #[test]
    fn object_history_is_additive_and_taa_accepts_tracked_motion() {
        let vertices = [Vertex::new(Vec3::ZERO)];
        let indices = [0u32];
        let make = || GpuObject {
            vertices: &vertices,
            indices: &indices,
            model: Mat4::translation(Vec3::new(1.0, 0.0, 0.0)),
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        };
        let previous = Mat4::translation(Vec3::new(-0.5, 0.25, 0.0));
        let plain = GpuObjectHistory::new(make());
        assert!(plain.previous_model.is_none());
        assert!(plain.previous_bones.is_none());
        let converted: GpuObjectHistory = make().into();
        assert!(converted.previous_model.is_none());
        assert!(converted.previous_bones.is_none());
        let tracked = make().with_previous_model(previous);
        assert_eq!(tracked.previous_model, Some(previous));
        let rebuilt = plain.with_previous_model(previous);
        assert_eq!(rebuilt.previous_model, Some(previous));
        // The previous bone palette is a separate additive field: supplying it
        // does not touch the model, and the frame view exposes it only when
        // non-empty.
        let palette = [Mat4::IDENTITY, Mat4::rotation_z(0.3)];
        let posed = GpuObjectHistory::new(make()).with_previous_bones(&palette);
        assert_eq!(posed.previous_bones, Some(&palette[..]));
        assert_eq!(posed.previous_model, None);
        let frames = [posed, GpuObjectHistory::new(make())];
        let frames: &[GpuObjectHistory] = &frames;
        assert_eq!(frames.previous_bones(0), Some(&palette[..]));
        assert_eq!(frames.previous_bones(1), None);
        let empty: &[Mat4] = &[];
        let empty_frame = [GpuObjectHistory::new(make()).with_previous_bones(empty)];
        let empty_frame: &[GpuObjectHistory] = &empty_frame;
        assert_eq!(
            empty_frame.previous_bones(0),
            None,
            "an empty previous palette is no previous palette"
        );
        // The geometry pass folds the previous model into the existing
        // `u_prev_view_proj` upload, so the audited uniform list does not grow;
        // previous bones reuse the existing bone texture above the current
        // palette.
        assert!(GEOMETRY_VERTEX.contains("v_prev_clip = u_prev_view_proj * prev_local;"));
        assert_eq!(PREVIOUS_BONE_PALETTE_ROW, 256);
        assert!(
            GEOMETRY_VERTEX.contains("previous_bone_matrix(i0)"),
            "the previous pose must use the same bone indices as the current one"
        );
        assert!(GEOMETRY_VERTEX.contains("ivec2(0, index + 256)"));
        // TAA: a disagreeing vector is validated against the surface stored at
        // its previous pixel, while the camera-only branch keeps every strict
        // test that made moving objects drop history before.
        assert!(TAA_FRAGMENT
            .contains("vec4 previous_clip = u_prev_view_proj * vec4(previous.xyz, 1.0);"));
        assert!(TAA_FRAGMENT.contains("abs(motion.z - previous_clip.w) <= tolerance"));
        assert!(TAA_FRAGMENT.contains("distance(previous.xyz, position.xyz) <= tolerance"));
    }

    /// The previous-palette upload mirrors the current one: identity padding
    /// for rows the current palette can address, truncation past it, and the
    /// texel layout the shader's `texelFetch(..., index + 256)` reads.
    #[test]
    fn previous_bone_palette_upload_is_padded_and_truncated() {
        let previous = [
            Mat4::translation(Vec3::new(1.0, 0.0, 0.0)),
            Mat4::rotation_z(0.5),
            Mat4::translation(Vec3::new(0.0, 2.0, 0.0)),
        ];
        let mut packed = Vec::new();
        pack_previous_bone_palette(&previous, 2, &mut packed);
        assert_eq!(packed, bone_palette_texels(&previous[..2]));
        // A shorter previous palette pads the rows the current one can index.
        pack_previous_bone_palette(&previous[..1], 3, &mut packed);
        assert_eq!(
            packed,
            bone_palette_texels(&[
                previous[0],
                Mat4::IDENTITY,
                Mat4::IDENTITY
            ])
        );
        // A longer one is truncated to the current palette's effective size.
        pack_previous_bone_palette(&previous, 1, &mut packed);
        assert_eq!(packed, bone_palette_texels(&previous[..1]));
        // The shader reads row `index` of the previous half with the same
        // column layout as the current half.
        let mut both = bone_palette_texels(&[Mat4::IDENTITY, Mat4::rotation_x(0.2)]);
        both.extend(bone_palette_texels(&previous));
        assert_eq!(fetch_bone(&both[..16], 0), Mat4::IDENTITY);
        let previous_half = &both[2 * 16..];
        assert_eq!(fetch_bone(previous_half, 0), previous[0]);
        assert_eq!(fetch_bone(previous_half, 2), previous[2]);
    }

    /// The draw counter reports one batch draw for a thousand instances and
    /// one identity draw per ordinary object - never one per instance.
    #[test]
    fn instanced_draw_counts_are_per_submission_not_per_instance() {
        let counts = InstancedDrawCounts::default()
            .with_identity_object()
            .with_identity_object()
            .with_batch(1_000);
        assert_eq!(
            counts,
            InstancedDrawCounts {
                identity_objects: 2,
                batches: 1,
                instances: 1_000,
            }
        );
        assert_eq!(
            counts.batches + counts.identity_objects,
            3,
            "three draws cover 1,002 submissions"
        );
    }

    #[test]
    fn restore_guard_puts_state_back_on_drop_and_unwind() {
        use std::cell::Cell;
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let state = Cell::new(true);
        {
            let _guard = RestoreGuard::new(|| state.set(true));
            state.set(false);
        }
        assert!(state.get(), "drop must restore the captured state");

        let state = Cell::new(false);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = RestoreGuard::new(|| state.set(false));
            state.set(true);
            panic!("simulated pass failure");
        }));
        assert!(result.is_err());
        assert!(!state.get(), "unwind must restore the captured state");
    }

    /// Stand-in for the context's vertex-array state: attribute state is kept
    /// per bound array object, exactly like GL stores it in a VAO, so the
    /// restore can be checked for writing into the right one.
    #[derive(Default)]
    struct MockVertexArray {
        bound: Cell<u32>,
        array_buffer: Cell<u32>,
        element_buffer: Cell<u32>,
        /// `glVertexAttribPointer` calls the mock has seen, so a cache hit
        /// can be pinned as zero work.
        pointer_calls: Cell<usize>,
        arrays: RefCell<std::collections::HashMap<u32, [AttribArrayState; DRAW_ATTRIBS.len()]>>,
    }

    impl VertexArrayApi for MockVertexArray {
        fn get_integer(&self, pname: u32) -> i32 {
            match pname {
                GL_VERTEX_ARRAY_BINDING => self.bound.get() as i32,
                GL_ARRAY_BUFFER_BINDING => self.array_buffer.get() as i32,
                GL_ELEMENT_ARRAY_BUFFER_BINDING => self.element_buffer.get() as i32,
                other => panic!("unexpected GL query {other:#x}"),
            }
        }

        fn get_attrib_integer(&self, index: u32, pname: u32) -> Option<i32> {
            let state = self.arrays.borrow()[&self.bound.get()][index as usize];
            Some(match pname {
                GL_VERTEX_ATTRIB_ARRAY_ENABLED => state.enabled as i32,
                GL_VERTEX_ATTRIB_ARRAY_SIZE => state.size,
                GL_VERTEX_ATTRIB_ARRAY_TYPE => state.kind as i32,
                GL_VERTEX_ATTRIB_ARRAY_NORMALIZED => state.normalized as i32,
                GL_VERTEX_ATTRIB_ARRAY_STRIDE => state.stride,
                GL_VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => state.buffer as i32,
                GL_VERTEX_ATTRIB_ARRAY_INTEGER => state.integer as i32,
                GL_VERTEX_ATTRIB_ARRAY_DIVISOR => state.divisor,
                other => panic!("unexpected attribute query {other:#x}"),
            })
        }

        fn get_attrib_pointer(&self, index: u32) -> Option<*const std::ffi::c_void> {
            Some(self.arrays.borrow()[&self.bound.get()][index as usize].pointer)
        }

        fn bind_array_buffer(&self, buffer: u32) {
            self.array_buffer.set(buffer);
        }

        fn bind_element_buffer(&self, buffer: u32) {
            self.element_buffer.set(buffer);
        }

        fn bind_vertex_array(&self, array: u32) {
            self.arrays.borrow_mut().entry(array).or_default();
            self.bound.set(array);
        }

        fn attrib_pointer(&self, index: u32, state: &AttribArrayState) {
            self.pointer_calls.set(self.pointer_calls.get() + 1);
            let mut arrays = self.arrays.borrow_mut();
            let slot = &mut arrays.get_mut(&self.bound.get()).unwrap()[index as usize];
            // Like glVertexAttribPointer: the layout and the current array
            // buffer are recorded, the enabled bit is left alone.
            slot.size = state.size;
            slot.kind = state.kind;
            slot.normalized = state.normalized;
            slot.stride = state.stride;
            slot.buffer = self.array_buffer.get();
            slot.pointer = state.pointer;
            slot.integer = state.integer;
        }

        fn set_attrib_enabled(&self, index: u32, enabled: bool) {
            let mut arrays = self.arrays.borrow_mut();
            arrays.get_mut(&self.bound.get()).unwrap()[index as usize].enabled = enabled;
        }

        fn set_attrib_divisor(&self, index: u32, divisor: i32) {
            let mut arrays = self.arrays.borrow_mut();
            arrays.get_mut(&self.bound.get()).unwrap()[index as usize].divisor = divisor;
        }
    }

    #[test]
    fn vertex_array_state_restores_the_bound_vao() {
        let mock = MockVertexArray::default();
        // Caller state: VAO 7 with attribute 0 reading a VBO, attribute 2 a
        // disabled client array, and attribute 6 enabled (the frame clears its
        // enable bit without ever setting a pointer for it).
        mock.bind_vertex_array(7);
        mock.bind_array_buffer(9);
        mock.bind_element_buffer(11);
        mock.set_attrib_enabled(0, true);
        mock.attrib_pointer(
            0,
            &AttribArrayState {
                size: 3,
                kind: GL_FLOAT,
                stride: 32,
                pointer: 0x40 as *const _,
                ..Default::default()
            },
        );
        mock.bind_array_buffer(0);
        mock.attrib_pointer(
            2,
            &AttribArrayState {
                size: 4,
                kind: GL_FLOAT,
                normalized: true,
                stride: 16,
                pointer: 0x1234 as *const _,
                ..Default::default()
            },
        );
        mock.set_attrib_enabled(6, true);
        mock.attrib_pointer(
            6,
            &AttribArrayState {
                size: 2,
                kind: GL_FLOAT,
                stride: 8,
                pointer: 0x80 as *const _,
                ..Default::default()
            },
        );
        mock.bind_array_buffer(5);
        let before = *mock.arrays.borrow().get(&7).unwrap();

        let saved = VertexArrayState::capture(&mock, true).expect("the mock answers every query");

        // What the frame does: client arrays written into the same VAO for
        // attributes 0-5, 7 and 8 (and a divisor on the instance columns),
        // then every array disabled.
        for index in DRAW_ATTRIBS {
            mock.bind_array_buffer(0);
            mock.attrib_pointer(
                index,
                &AttribArrayState {
                    size: 3,
                    kind: GL_FLOAT,
                    stride: 40,
                    pointer: 0x2000 as *const _,
                    ..Default::default()
                },
            );
            mock.set_attrib_enabled(index, true);
            mock.set_attrib_divisor(index, 1);
        }
        for index in (0..=12u32).rev() {
            mock.set_attrib_enabled(index, false);
            mock.set_attrib_divisor(index, 0);
        }
        mock.bind_array_buffer(0);
        // The frame binds no element buffer while it draws client indices.
        mock.bind_element_buffer(0);
        // A later stage leaves another VAO bound; the restore must still
        // target the saved one.
        mock.bind_vertex_array(3);

        saved.restore(&mock);

        assert_eq!(mock.bound.get(), 7, "the caller's VAO is bound again");
        assert_eq!(
            mock.array_buffer.get(),
            5,
            "the caller's array buffer is bound again"
        );
        assert_eq!(
            mock.element_buffer.get(),
            11,
            "the caller's element buffer is bound again"
        );
        assert_eq!(
            *mock.arrays.borrow().get(&7).unwrap(),
            before,
            "every attribute array of the caller's VAO is back"
        );
        assert_eq!(
            *mock.arrays.borrow().get(&3).unwrap(),
            [AttribArrayState::default(); DRAW_ATTRIBS.len()],
            "the restore does not write into another VAO"
        );
    }

    /// The layout cache decides on the exact VAO state: a repeat binding
    /// issues zero pointer calls, any changed field issues the whole layout.
    #[test]
    fn vertex_layout_cache_skips_repeats_and_rewrites_changes() {
        let mock = MockVertexArray::default();
        mock.bind_vertex_array(1);
        let cache = VertexLayoutCache::default();
        let vertices = [Vertex::new(Vec3::ZERO); 3];

        assert!(cache.bind(&mock, &vertices, None));
        assert_eq!(
            mock.pointer_calls.get(),
            8,
            "a first binding writes all eight client attributes"
        );

        // Four more draws of the same object: before the cache that would be
        // 4 x 8 = 32 more pointer calls, after it zero.
        for _ in 0..4 {
            assert!(!cache.bind(&mock, &vertices, None));
        }
        assert_eq!(
            mock.pointer_calls.get(),
            8,
            "a repeat binding writes nothing"
        );

        // A changed array-buffer binding invalidates every client attribute.
        mock.bind_array_buffer(5);
        assert!(cache.bind(&mock, &vertices, None));
        assert_eq!(
            mock.pointer_calls.get(),
            16,
            "a changed array buffer rewrites all eight"
        );

        // A changed instance source rewrites the client attributes and the
        // four instance columns: the cache is all-or-nothing.
        mock.bind_array_buffer(0);
        assert!(cache.bind(&mock, &vertices, Some(7)));
        assert_eq!(
            mock.pointer_calls.get(),
            28,
            "a changed instance buffer rewrites all twelve"
        );

        // A different client array is a different layout even with the same
        // instance source; the heap array guarantees a distinct address.
        let other = vec![Vertex::new(Vec3::ZERO); 4];
        assert!(cache.bind(&mock, &other, Some(7)));
        assert_eq!(mock.pointer_calls.get(), 40);
        assert!(!cache.bind(&mock, &other, Some(7)));
        assert_eq!(
            mock.pointer_calls.get(),
            40,
            "a repeat after a change writes nothing"
        );
    }

    /// The cache belongs to the draw loop, not to one draw: five consecutive
    /// objects sharing a vertex slice write the attribute pointers once (eight
    /// calls), not once per object (forty). Resetting the cache inside
    /// [`draw_object_arrays`] breaks this pin, which the isolated cache test
    /// above cannot see.
    #[test]
    fn draw_object_arrays_reuses_the_layout_across_objects_sharing_a_vertex_slice() {
        let mock = MockVertexArray::default();
        mock.bind_vertex_array(1);
        let layout = VertexLayoutCache::default();
        let vertices = [Vertex::new(Vec3::ZERO); 3];
        let indices = [0u32, 1, 2];
        let mut draws = 0;
        for _ in 0..5 {
            draw_object_arrays(
                &mock,
                0,
                &vertices,
                &indices,
                false,
                &layout,
                |instancing, drawn| {
                    assert!(!instancing);
                    assert_eq!(drawn, &indices[..]);
                    draws += 1;
                },
            );
        }
        assert_eq!(draws, 5, "every object still draws");
        assert_eq!(
            mock.pointer_calls.get(),
            8,
            "five draws over one vertex slice write the layout once, not 5 x 8"
        );
    }

    /// The pure decision behind the cache: only an exact key match is
    /// reusable, and every key field participates.
    #[test]
    fn vertex_layout_decision_matches_every_key_field() {
        let bound = VertexLayoutKey {
            vertex_array: 2,
            array_buffer: 0,
            vertices: 0x1000,
            instance_buffer: Some(3),
        };
        assert!(
            vertex_layout_needs_rebind(None, bound),
            "an empty cache never matches"
        );
        assert!(
            !vertex_layout_needs_rebind(Some(bound), bound),
            "the same layout is already bound"
        );
        for changed in [
            VertexLayoutKey { vertex_array: 4, ..bound },
            VertexLayoutKey { array_buffer: 9, ..bound },
            VertexLayoutKey { vertices: 0x2000, ..bound },
            VertexLayoutKey { instance_buffer: None, ..bound },
            VertexLayoutKey { instance_buffer: Some(4), ..bound },
        ] {
            assert!(
                vertex_layout_needs_rebind(Some(bound), changed),
                "a changed key field must rebind: {changed:?}"
            );
        }
    }

    #[test]
    fn vertex_array_state_restores_when_the_frame_unwinds() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let mock = MockVertexArray::default();
        mock.bind_vertex_array(4);
        mock.bind_array_buffer(2);
        mock.set_attrib_enabled(1, true);
        mock.attrib_pointer(
            1,
            &AttribArrayState {
                size: 3,
                kind: GL_FLOAT,
                stride: 12,
                pointer: 0x60 as *const _,
                ..Default::default()
            },
        );
        let before = *mock.arrays.borrow().get(&4).unwrap();

        let saved = VertexArrayState::capture(&mock, true).expect("the mock answers every query");
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = RestoreGuard::new(|| saved.restore(&mock));
            mock.bind_array_buffer(0);
            mock.attrib_pointer(
                0,
                &AttribArrayState {
                    size: 3,
                    stride: 12,
                    ..Default::default()
                },
            );
            mock.set_attrib_enabled(0, true);
            panic!("simulated deferred stage failure");
        }));

        assert!(result.is_err());
        assert_eq!(mock.bound.get(), 4);
        assert_eq!(mock.array_buffer.get(), 2);
        assert_eq!(*mock.arrays.borrow().get(&4).unwrap(), before);
    }

    #[test]
    fn cull_state_is_restored_after_nested_passes() {
        use std::cell::Cell;

        // The caller had culling enabled; the shadow and geometry passes both
        // disable it, and only the outermost guard may restore it.
        let enabled = Cell::new(true);
        {
            let saved = enabled.get();
            let _outer = RestoreGuard::new(|| enabled.set(saved));
            enabled.set(false);
            {
                let saved = enabled.get();
                let _inner = RestoreGuard::new(|| enabled.set(saved));
                enabled.set(false);
            }
            assert!(!enabled.get(), "the inner pass restores the outer pass state");
        }
        assert!(enabled.get(), "the caller's culling state is restored");

        // A caller that had culling off must not suddenly get it enabled.
        let enabled = Cell::new(false);
        {
            let saved = enabled.get();
            let _outer = RestoreGuard::new(|| enabled.set(saved));
            enabled.set(false);
        }
        assert!(!enabled.get());
    }

    #[test]
    fn readback_restores_the_callers_bindings() {
        use std::cell::Cell;

        // Stand-in for the read framebuffer / read buffer pair: a readback
        // must put back exactly what the caller had, not the default state.
        let framebuffer = Cell::new(7u32);
        let read_buffer = Cell::new(gl::GL_BACK);
        {
            let saved = (framebuffer.get(), read_buffer.get());
            let _restore = RestoreGuard::new(|| {
                framebuffer.set(saved.0);
                read_buffer.set(saved.1);
            });
            // What a readback helper does to the state.
            framebuffer.set(42);
            read_buffer.set(GL_COLOR_ATTACHMENT0);
        }
        assert_eq!(framebuffer.get(), 7);
        assert_eq!(read_buffer.get(), gl::GL_BACK);
    }

    #[test]
    fn gl_error_names_are_distinct_and_known() {
        let codes = [0x0500, 0x0501, 0x0502, 0x0503, 0x0504, 0x0505, 0x0506];
        let names: Vec<&str> = codes.iter().map(|code| gl_error_name(*code)).collect();
        for name in &names {
            assert_ne!(*name, "unknown GL error", "unmapped GL error code");
        }
        for (index, name) in names.iter().enumerate() {
            assert!(
                !names[..index].contains(name),
                "two GL error codes share the name {name}"
            );
        }
        assert_eq!(gl_error_name(0), "GL_NO_ERROR");
        assert_eq!(gl_error_name(0xDEAD), "unknown GL error");
    }

    /// The GL error drain is bounded: a stuck driver cannot spin the process
    /// forever, the first error survives, and the rest are counted.
    #[test]
    fn gl_error_drain_is_bounded_and_keeps_the_first_error() {
        // Clean queue: one read of zero and nothing to report.
        let mut reads = 0;
        let clean = drain_gl_errors(|| {
            reads += 1;
            0
        });
        assert!(clean.is_clean());
        assert_eq!(reads, 1);
        assert_eq!(clean.summary(), "GL_NO_ERROR (0x0)");

        // Two errors then clean: both drained, the first kept.
        let mut queue = vec![0x0502u32, 0x0501].into_iter();
        let drain = drain_gl_errors(|| queue.next().unwrap_or(0));
        assert_eq!(drain.first, 0x0502);
        assert_eq!(drain.additional, 1);
        assert!(!drain.truncated);
        assert!(drain.summary().contains("+1 more"));
        assert!(!drain.summary().contains("truncated"));

        // A stuck driver: exactly the cap is read, then the drain gives up
        // instead of looping forever, and the report says so.
        let mut reads = 0;
        let stuck = drain_gl_errors(|| {
            reads += 1;
            0x0502
        });
        assert_eq!(reads, MAX_GL_ERRORS_PER_DRAIN);
        assert_eq!(stuck.first, 0x0502);
        assert_eq!(stuck.additional, MAX_GL_ERRORS_PER_DRAIN - 1);
        assert!(stuck.truncated);
        assert!(stuck.summary().contains(&format!("+{} more", MAX_GL_ERRORS_PER_DRAIN - 1)));
        assert!(stuck.summary().contains("truncated"));

        // A queue that empties inside the budget is not truncated.
        let mut reads = 0;
        let exact = drain_gl_errors(|| {
            reads += 1;
            if reads < MAX_GL_ERRORS_PER_DRAIN { 0x0500 } else { 0 }
        });
        assert_eq!(exact.additional, MAX_GL_ERRORS_PER_DRAIN - 2);
        assert!(!exact.truncated);
    }

    #[test]
    fn depth_blit_requires_a_depth_buffer() {
        assert!(!can_blit_depth(0));
        assert!(!can_blit_depth(-1));
        assert!(can_blit_depth(16));
        assert!(can_blit_depth(24));
    }

    /// The point-face readback maps exactly the six cube faces to consecutive
    /// GL attachments and rejects everything past them, and never reads a
    /// texel outside the attachment (L8).
    #[test]
    fn point_face_readback_rejects_invalid_face_and_texel() {
        let faces: Vec<u32> = (0..6).filter_map(cube_face_attachment).collect();
        assert_eq!(faces.len(), 6);
        for (index, face) in faces.iter().enumerate() {
            assert_eq!(*face, GL_TEXTURE_CUBE_MAP_POSITIVE_X + index as u32);
        }
        assert_eq!(cube_face_attachment(6), None);
        assert_eq!(cube_face_attachment(u32::MAX), None);

        assert!(pixel_in_bounds(0, 0, 512));
        assert!(pixel_in_bounds(511, 511, 512));
        assert!(!pixel_in_bounds(-1, 0, 512));
        assert!(!pixel_in_bounds(0, -1, 512));
        assert!(!pixel_in_bounds(512, 0, 512));
        assert!(!pixel_in_bounds(0, 512, 512));
        assert!(!pixel_in_bounds(0, 0, 0));
    }

    /// The GPU cascade upload and the software cascade fit consume the same
    /// configuration, so for identical settings every cascade matrix and split
    /// must agree. The benchmark parity harness only covers the single-map
    /// path (CSM-4); this is the multi-cascade parity check that needs no GL
    /// context.
    #[test]
    fn gpu_and_software_fit_the_same_multi_cascade_scheme() {
        use crate::camera::{Camera, Viewport};
        use crate::deferred::DeferredFrame;
        use crate::pass::ShadowPass;
        use crate::shadow_map::CascadeConfig;

        let mut camera = Camera::new_perspective(
            Vec3::new(4.0, 6.0, 18.0),
            55f32.to_radians(),
            0.1,
            150.0,
        );
        camera.set_viewport(Viewport::new(0, 0, 1280, 720));
        camera.update();
        let light_direction = Vec3::new(-0.35, -1.0, -0.25).normalize();
        let config = CascadeConfig {
            cascade_count: 4,
            shadow_map_size: 1024,
            ..Default::default()
        };

        // GPU side: what ShadowPass::execute fits and GpuCascade uploads.
        let mut pass = ShadowPass::new(config.shadow_map_size, config.cascade_count);
        pass.set_camera_range(camera.near, camera.far);
        pass.update_from_camera(&camera, light_direction);
        let gpu_cascades = GpuCascade::from_shadow_pass(&pass);

        // Software side: the same configuration through DeferredFrame's fit.
        let frame = DeferredFrame::new(320, 180, config.shadow_map_size);
        frame.set_cascade_config(config);
        let software = frame.update_cascades(&camera, light_direction);

        assert_eq!(gpu_cascades.len(), software.len());
        assert!(gpu_cascades.len() >= 2, "a real multi-cascade scheme");
        for (index, (gpu, cpu)) in gpu_cascades.iter().zip(&software).enumerate() {
            assert_eq!(gpu.split_far, cpu.split_far, "cascade {index} split");
            assert_eq!(gpu.shadow_map_size, config.shadow_map_size);
            for (gpu_value, cpu_value) in
                gpu.view_projection.m.iter().zip(cpu.view_projection.m.iter())
            {
                assert!(
                    (gpu_value - cpu_value).abs() <= 1.0e-5,
                    "cascade {index} matrix differs: {gpu_value} vs {cpu_value}"
                );
            }
        }
    }

    /// The 1.0 arm stays the exact pass it was: the output defaults to the
    /// target, and only a distinct output size swaps in the resolve. A scale
    /// below 1.0 is also a 1:1 composite (the presenter enlarges it later).
    #[test]
    fn output_resolve_is_the_identity_at_the_target_size() {
        // Render scale 1.0: output == target, no extra pass.
        assert!(!needs_output_resolve((1280, 720), (1280, 720)));
        // Render scale 0.5: the composite is still 1:1 at the smaller target.
        assert!(!needs_output_resolve((640, 360), (640, 360)));
        // Render scale 2.0: a 2560x1440 target resolved to the 1280x720
        // window.
        assert!(needs_output_resolve((2560, 1440), (1280, 720)));
        // An output larger than the target is a plain bilinear enlargement.
        assert!(needs_output_resolve((640, 360), (1280, 720)));
    }

    /// A hostile output extent clamps instead of wrapping the signed GL
    /// viewport: `u32::MAX as i32` is -1, and zero is not a framebuffer
    /// extent.
    #[test]
    fn output_extent_clamps_into_the_viewport_range() {
        assert_eq!(output_extent(0), 1);
        assert_eq!(output_extent(1), 1);
        assert_eq!(output_extent(1280), 1280);
        assert_eq!(output_extent(MAX_OUTPUT_EXTENT), MAX_OUTPUT_EXTENT as i32);
        assert_eq!(output_extent(MAX_OUTPUT_EXTENT + 1), MAX_OUTPUT_EXTENT as i32);
        assert_eq!(output_extent(u32::MAX), MAX_OUTPUT_EXTENT as i32);
        assert!(
            output_extent(u32::MAX) > 0,
            "the cast must not wrap negative"
        );
    }

    /// The forward-overlay depth blit follows the presented (output) size,
    /// not the render-target size: a revert to the target would be clipped
    /// into the corner of a supersampled frame.
    #[test]
    fn depth_blit_destination_is_the_output_size() {
        assert_eq!(
            depth_blit_destination((2560, 1440), (1280, 720)),
            (1280, 720)
        );
        assert_eq!(
            depth_blit_destination((1280, 720), (1280, 720)),
            (1280, 720)
        );
    }

    /// The supersample pin: a 2560x1440 target presented at 1280x720 (a
    /// 1280x720 window at render scale 2.0) resolves through the bilinear box,
    /// which at an integer 2x reduction is exactly the 2x2 average, while a
    /// nearest fetch of the same target differs by the checker's swing. A
    /// full supersampled frame also runs without latching a GL warning.
    #[test]
    #[ignore = "requires a GPU and a desktop session"]
    fn supersampled_target_resolves_to_the_output_with_a_box_filter() {
        let window = ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
            title: "ow-render supersample probe".to_string(),
            width: 1280,
            height: 720,
            visible: false,
            ..ow_platform::WindowConfig::default()
        })
        .expect("hidden window");
        window.init_gl_context().expect("GL context");
        let mut gpu = GpuDeferred::new(2560, 1440)
            .expect("GPU deferred pipeline")
            .with_output_size(1280, 720);
        assert_eq!((gpu.width(), gpu.height()), (2560, 1440), "the 2.0 target");
        assert_eq!(
            gpu.output_size(),
            (1280, 720),
            "the 2.0 output is the window"
        );
        assert!(needs_output_resolve(
            (gpu.width, gpu.height),
            (gpu.output_width, gpu.output_height)
        ));

        // Hostile extents clamp into the signed viewport range instead of
        // wrapping negative, and never touch the render targets.
        gpu.set_output_size(u32::MAX, 0);
        assert_eq!(gpu.output_size(), (MAX_OUTPUT_EXTENT, 1));
        assert_eq!(
            (gpu.width(), gpu.height()),
            (2560, 1440),
            "the output is not the target"
        );
        gpu.set_output_size(1280, 720);
        assert_eq!(gpu.output_size(), (1280, 720));

        // A real supersampled frame: the G-buffer and lighting passes run at
        // 2560x1440 and the composite at 1280x720. The scaled depth blit into
        // the window and every other pass must leave no GL error behind.
        let (vertices, indices) = instancing_quad();
        let objects = [GpuObject {
            vertices: &vertices,
            indices: &indices,
            model: Mat4::IDENTITY,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        }];
        let lighting = GpuLighting::new(
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::ONE,
            Vec3::new(0.0, 0.0, 6.0),
            Vec3::ZERO,
        );
        gpu.render(&objects, &Mat4::IDENTITY, &Mat4::IDENTITY, &lighting);
        gpu.finish();
        assert_eq!(
            gpu.cascade_warnings.get(),
            0,
            "the supersampled frame latched a GL warning"
        );
        // The depth handed to forward overlays must land in the output-sized
        // window, not the target-sized corner: a revert to the target size
        // would otherwise pass silently.
        assert_eq!(
            gpu.depth_blit_dst.get(),
            (0, 0, 1280, 720),
            "the depth blit destination must be the output, not the target"
        );

        // Deterministic source image: a smooth ramp plus a one-texel checker.
        // The checker makes a nearest fetch differ from the box average by
        // ~128 levels, so the pin cannot pass without an actual downsample.
        let (tw, th) = (gpu.width as usize, gpu.height as usize);
        let mut pattern = vec![0u8; tw * th * 4];
        for y in 0..th {
            for x in 0..tw {
                let at = (y * tw + x) * 4;
                pattern[at] = (x * 255 / (tw - 1)) as u8;
                pattern[at + 1] = (y * 255 / (th - 1)) as u8;
                pattern[at + 2] = if (x + y) % 2 == 0 { 255 } else { 0 };
                pattern[at + 3] = 255;
            }
        }
        // Put it in the LDR target, where the post chain leaves the image.
        unsafe {
            let mut texture = 0u32;
            gl::glGenTextures(1, &mut texture);
            gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
            for (parameter, value) in [
                (gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32),
                (gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32),
            ] {
                gl::glTexParameteri(gl::GL_TEXTURE_2D, parameter, value);
            }
            gl::glTexImage2D(
                gl::GL_TEXTURE_2D,
                0,
                gl::GL_RGBA as i32,
                tw as i32,
                th as i32,
                0,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                pattern.as_ptr() as *const _,
            );
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, gpu.ldr_framebuffer);
            gl::glViewport(0, 0, tw as i32, th as i32);
            gl::glDisable(gl::GL_BLEND);
            gpu.copy_program.bind();
            bind_unit(0, texture);
            gpu.copy_source.set_1i(0);
            draw_quad(&gpu.quad);
            gl::glDeleteTextures(1, &texture);
            // The code under test: the composite at the output size.
            gpu.composite_ldr(false);
            gpu.finish();
        }

        let (ow, oh) = (gpu.output_width as usize, gpu.output_height as usize);
        let mut presented = vec![0u8; ow * oh * 4];
        unsafe {
            gl::glBindFramebuffer(gl::GL_FRAMEBUFFER, 0);
            gl::glReadPixels(
                0,
                0,
                ow as i32,
                oh as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                presented.as_mut_ptr() as *mut _,
            );
        }
        // Integer 2x: every output pixel's footprint is a complete 2x2 block,
        // and a bilinear fetch at its centre is their 1/4 average.
        let (sx, sy) = (tw / ow, th / oh);
        assert_eq!((sx, sy), (2, 2), "the pin is the integer 2x reduction");
        let mut max_error = 0i32;
        let mut nearest_error = 0i64;
        for y in 0..oh {
            for x in 0..ow {
                for channel in 0..4 {
                    let mut sum = 0u32;
                    for dy in 0..sy {
                        for dx in 0..sx {
                            sum += pattern[((y * sy + dy) * tw + x * sx + dx) * 4 + channel]
                                as u32;
                        }
                    }
                    let boxed = ((sum + 2) / 4) as i32;
                    let actual = presented[(y * ow + x) * 4 + channel] as i32;
                    max_error = max_error.max((actual - boxed).abs());
                    nearest_error +=
                        (actual - pattern[(y * sy * tw + x * sx) * 4 + channel] as i32).abs()
                            as i64;
                }
            }
        }
        assert!(
            max_error <= 1,
            "the resolve must be the box average (max error {max_error})"
        );
        let nearest_mean = nearest_error as f64 / (ow * oh * 4) as f64;
        eprintln!(
            "[SUPERSAMPLE] 2560x1440 -> 1280x720: max box error {max_error}, \
             nearest mean {nearest_mean:.2}"
        );
        assert!(
            nearest_mean > 25.0,
            "the pattern must discriminate box from nearest (nearest mean {nearest_mean})"
        );
    }
}

/// The shadow-pass vertex source for one object, or `None` when it draws its
/// own vertices unchanged.
///
/// The shadow vertex program has no bone inputs, so a skinned object is posed
/// on the CPU here with [`crate::deferred::skinned_position`] - the same linear
/// blend skinning (and hostile-input rule) the software shadow rasteriser
/// applies - before any shadow map is drawn. The palette is capped exactly
/// like the G-buffer uploads: [`MAX_GPU_BONES`] for the uniform array, or
/// [`MAX_TEXTURE_BONES`] once the object goes through the bone texture. Only
/// the position changes: shadow rasterisation ignores every other attribute.
fn shadow_posed_vertices(object: &GpuObject) -> Option<Vec<Vertex>> {
    let bones = object.bones?;
    if object.bone_count == 0 {
        return None;
    }
    let bone_count = (object.bone_count as usize).min(bones.len());
    if bone_count == 0 {
        return None;
    }
    let limit = if bone_count > MAX_GPU_BONES {
        MAX_TEXTURE_BONES
    } else {
        MAX_GPU_BONES
    };
    let palette = &bones[..bone_count.min(limit)];
    Some(
        object
            .vertices
            .iter()
            .map(|vertex| {
                let mut posed = *vertex;
                posed.position = crate::deferred::skinned_position(vertex, palette);
                posed
            })
            .collect(),
    )
}

/// The shadow-pass vertex copies and the bounds the single-map light volume
/// must be fitted to.
///
/// `posed` runs parallel to `objects` and holds the CPU-posed vertices of a
/// skinned object ([`shadow_posed_vertices`]). `bounds` is `scene_bounds`
/// unioned with the world AABB of every posed copy, because the shadow passes
/// draw the pose: the same union the software fit performs over queued skinned
/// submits (`DeferredFrame::render_shadows`). With nothing posed, `bounds` is
/// `scene_bounds` unchanged, bit for bit.
///
/// Each object is posed and bounded once; the per-object AABB goes through the
/// object matrix exactly like the shadow draw's `u_mvp * u_model`, so the fit
/// covers what is actually rasterised.
fn shadow_posed_objects<F: ObjectFrame + ?Sized>(
    objects: &F,
    scene_bounds: (Vec3, Vec3),
) -> (Vec<Option<Vec<Vertex>>>, (Vec3, Vec3)) {
    let mut posed_objects = Vec::with_capacity(objects.object_count());
    let (mut min, mut max) = scene_bounds;
    for index in 0..objects.object_count() {
        let object = objects.object(index);
        let posed = shadow_posed_vertices(object);
        if let Some(vertices) = &posed {
            if let Some((posed_min, posed_max)) = posed_world_bounds(object.model, vertices) {
                min = Vec3::new(
                    min.x.min(posed_min.x),
                    min.y.min(posed_min.y),
                    min.z.min(posed_min.z),
                );
                max = Vec3::new(
                    max.x.max(posed_max.x),
                    max.y.max(posed_max.y),
                    max.z.max(posed_max.z),
                );
            }
        }
        posed_objects.push(posed);
    }
    (posed_objects, (min, max))
}

/// World-space axis-aligned bounds of one posed shadow copy, or `None` when it
/// has no vertices or a non-finite entry.
///
/// The same rule as the software fit's `caster_world_bounds` in `deferred`:
/// the positions the shadow rasteriser writes (already skinned) are transformed
/// by the object matrix before they are bounded.
fn posed_world_bounds(model: Mat4, vertices: &[Vertex]) -> Option<(Vec3, Vec3)> {
    let mut vertices = vertices.iter();
    let first = model.transform_point(vertices.next()?.position);
    let mut min = first;
    let mut max = first;
    for vertex in vertices {
        let world = model.transform_point(vertex.position);
        min = Vec3::new(min.x.min(world.x), min.y.min(world.y), min.z.min(world.z));
        max = Vec3::new(max.x.max(world.x), max.y.max(world.y), max.z.max(world.z));
    }
    (min.x.is_finite()
        && min.y.is_finite()
        && min.z.is_finite()
        && max.x.is_finite()
        && max.y.is_finite()
        && max.z.is_finite())
    .then_some((min, max))
}

/// World bounds of the submitted objects, deduplicating shared vertex arrays.
fn object_bounds(objects: &[GpuObject]) -> (Vec3, Vec3) {
    object_bounds_of(objects)
}

/// [`object_bounds`] over any object list, including one carrying previous
/// transforms (which do not affect the current-frame bounds).
fn object_bounds_of<F: ObjectFrame + ?Sized>(objects: &F) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut seen: Vec<(*const Vertex, usize, Mat4)> = Vec::new();
    for index in 0..objects.object_count() {
        let object = objects.object(index);
        let key = (object.vertices.as_ptr(), object.vertices.len(), object.model);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        for vertex in object.vertices {
            let p = if object.model == Mat4::IDENTITY {
                vertex.position
            } else {
                object.model.transform_point(vertex.position)
            };
            min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
            max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
        }
    }
    if min.x.is_finite() {
        (min, max)
    } else {
        (Vec3::splat(-1.0), Vec3::splat(1.0))
    }
}

/// Orthographic light volume fitted to explicit world bounds.
///
/// Returns the view-projection and the world size of one shadow texel, so the
/// receiver offset can track the fitted map exactly like the software path
/// does with [`ShadowMap::texel_world`](crate::deferred::ShadowMap::texel_world).
fn light_view_projection((min, max): (Vec3, Vec3), direction: Vec3, size: u32) -> (Mat4, f32) {
    let center = (min + max) * 0.5;
    let radius = ((max - min).length() * 0.5).max(1.0);
    let direction = direction.normalize();
    let eye = center - direction * radius * 2.5;
    let up = if direction.dot(&Vec3::UP).abs() > 0.99 {
        Vec3::FORWARD
    } else {
        Vec3::UP
    };
    let view = Mat4::look_at(eye, center, up);
    let projection = Mat4::orthographic(-radius, radius, -radius, radius, 0.05, radius * 6.0);
    (projection * view, 2.0 * radius / size.max(1) as f32)
}

impl Drop for GpuDeferred {
    fn drop(&mut self) {
        // Context contract (see the type docs): without a current context
        // every glDelete* is undefined and may crash the driver, so the objects
        // are left to die with the context instead.
        if !gl::context_is_current() {
            return;
        }
        unsafe {
            // Framebuffers first: a texture must not be deleted while a live
            // FBO still references it (CSM-18).
            for framebuffer in [
                self.framebuffer,
                self.lighting_framebuffer,
                self.overlay_framebuffer,
                self.shadow_framebuffer,
                self.spot_shadow_framebuffer,
                self.point_shadow_framebuffer,
                self.bloom_half_framebuffer,
                self.bloom_quarter_framebuffer,
                self.ldr_framebuffer,
            ] {
                gl::glDeleteFramebuffers(1, &framebuffer);
            }
            for texture in [
                self.albedo,
                self.normal,
                self.position,
                self.velocity,
                self.depth,
                self.lighting,
                self.shadow_color,
                self.shadow_depth,
                self.spot_shadow_color,
                self.spot_shadow_depth,
                self.point_shadow_color,
                self.point_shadow_cube,
                self.bloom_half,
                self.bloom_quarter,
                self.ldr,
                self.bone_texture,
            ] {
                gl::glDeleteTextures(1, &texture);
            }
            // The cascade array is allocated lazily, so it may be absent.
            let cascades = self.cascade_targets.replace(CascadeTargets::default());
            delete_cascade_targets(&cascades);
            // The TAA history is allocated lazily, so it may be absent. The
            // display copy and its framebuffer are part of the same allocation
            // and must be released with the history, not leaked.
            let taa = self.taa_targets.get();
            for framebuffer in taa.owned_framebuffers() {
                if framebuffer != 0 {
                    gl::glDeleteFramebuffers(1, &framebuffer);
                }
            }
            for texture in taa.owned_textures() {
                if texture != 0 {
                    gl::glDeleteTextures(1, &texture);
                }
            }
            if self.identity_instance != 0 {
                gl::glDeleteBuffers(1, &self.identity_instance);
            }
        }
    }
}

/// Creates one TAA history target: a two-layer RGBA16F array (resolved HDR
/// colour on layer 0, exact-cycle running mean and count on layer 1) plus the
/// world-position attachment used by the next frame's disocclusion test.
///
/// Both history layers stay RGBA16F by decision (wave-25 W25-13). The replay
/// attribution measured half storage as not the limiter (`qa-taa` TAA-08),
/// and the EMA stall it can cause is bounded: one store loses at most half an
/// ulp to rounding while the EMA shrinks the gap by `1 - TAA_HISTORY_WEIGHT`,
/// so the history never drifts more than `ulp / (2 * TAA_HISTORY_WEIGHT)` = 5
/// ulp - at most 0.49 % relative - from the f32 history, however slow the
/// lighting changes (`taa_half_history_stall_is_bounded`). A 32F resolved
/// layer cannot share this array's format with the half cycle layer, so it
/// would need a second texture and a second sampler in the resolve (the
/// `TaaFragment` interface pinned in `crates/shader`), manual bilinear because
/// FP32 filtering is not core GL 3.x, and 16 more bytes per pixel; 5 ulp does
/// not justify that. The cycle layer's count is an integer up to
/// [`TAA_JITTER_FRAMES`], exact in half precision.
unsafe fn create_taa_target(
    width: i32,
    height: i32,
    resources: &mut GlResources,
) -> Result<(u32, u32, u32), String> {
    let width = width.max(1);
    let height = height.max(1);
    let (Some(tex_image_3d), Some(framebuffer_texture_layer)) =
        (tex_image_3d(), framebuffer_texture_layer())
    else {
        return Err("the layered TAA history needs glTexImage3D and glFramebufferTextureLayer"
            .to_string());
    };
    let mut framebuffer = 0u32;
    gl::glGenFramebuffers(1, &mut framebuffer);
    resources.framebuffer(framebuffer)?;
    gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    // Layer 0 is the resolved image and layer 1 the cycle mean, so both fit
    // in one allocation of a fixed two layers.
    let mut color = 0u32;
    gl::glGenTextures(1, &mut color);
    resources.texture(color)?;
    gl::glBindTexture(GL_TEXTURE_2D_ARRAY, color);
    for (parameter, value) in [
        (gl::GL_TEXTURE_MIN_FILTER, gl::GL_LINEAR as i32),
        (gl::GL_TEXTURE_MAG_FILTER, gl::GL_LINEAR as i32),
        (gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32),
        (gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32),
    ] {
        gl::glTexParameteri(GL_TEXTURE_2D_ARRAY, parameter, value);
    }
    tex_image_3d(
        GL_TEXTURE_2D_ARRAY,
        0,
        GL_RGBA16F,
        width,
        height,
        2,
        0,
        gl::GL_RGBA,
        GL_FLOAT,
        std::ptr::null(),
    );
    let position = create_color_texture(width, height, GL_RGBA32F, gl::GL_RGBA, GL_FLOAT);
    resources.texture(position)?;
    framebuffer_texture_layer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, color, 0, 0);
    gl::glFramebufferTexture2D(
        GL_FRAMEBUFFER,
        GL_COLOR_ATTACHMENT0 + 1,
        gl::GL_TEXTURE_2D,
        position,
        0,
    );
    framebuffer_texture_layer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0 + 2, color, 0, 1);
    gl::glDrawBuffers(
        3,
        [GL_COLOR_ATTACHMENT0, GL_COLOR_ATTACHMENT0 + 1, GL_COLOR_ATTACHMENT0 + 2].as_ptr(),
    );
    let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
    if status != GL_FRAMEBUFFER_COMPLETE {
        return Err(format!("TAA framebuffer incomplete ({status:#x})"));
    }
    Ok((framebuffer, color, position))
}

/// Creates a color-only framebuffer with one texture.
unsafe fn create_target(
    width: i32,
    height: i32,
    hdr: bool,
    resources: &mut GlResources,
) -> Result<(u32, u32), String> {
    let width = width.max(1);
    let height = height.max(1);
    let mut framebuffer = 0u32;
    gl::glGenFramebuffers(1, &mut framebuffer);
    resources.framebuffer(framebuffer)?;
    gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    let texture = if hdr {
        create_color_texture(width, height, GL_RGBA16F, gl::GL_RGBA, GL_FLOAT)
    } else {
        create_color_texture(width, height, gl::GL_RGBA as i32, gl::GL_RGBA, gl::GL_UNSIGNED_BYTE)
    };
    resources.texture(texture)?;
    gl::glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, gl::GL_TEXTURE_2D, texture, 0);
    gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
    let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
    if status != GL_FRAMEBUFFER_COMPLETE {
        return Err(format!("framebuffer incomplete ({status:#x})"));
    }
    Ok((framebuffer, texture))
}

fn create_color_texture(
    width: i32,
    height: i32,
    internal_format: i32,
    format: u32,
    type_: u32,
) -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            internal_format,
            width,
            height,
            0,
            format,
            type_,
            std::ptr::null(),
        );
        texture
    }
}

fn create_depth_texture(width: i32, height: i32) -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            GL_DEPTH_COMPONENT24,
            width,
            height,
            0,
            GL_DEPTH_COMPONENT,
            gl::GL_UNSIGNED_INT,
            std::ptr::null(),
        );
        texture
    }
}

/// Creates the RGBA32F bone palette texture: four texels per bone (one per
/// `mat4` column) and one texel row per bone, twice over - the lower half is
/// the current palette and the upper half the previous one
/// ([`PREVIOUS_BONE_PALETTE_ROW`]). The contents are uploaded per skinned draw
/// with [`gl::glTexSubImage2D`].
fn create_bone_texture() -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            GL_RGBA32F,
            4,
            2 * MAX_TEXTURE_BONES as i32,
            0,
            gl::GL_RGBA,
            GL_FLOAT,
            std::ptr::null(),
        );
        texture
    }
}

/// Packs a bone palette into `out` in the bone texture layout read by the
/// vertex shader with `texelFetch(u_bone_texture, ivec2(column, bone), 0)`.
///
/// [`Mat4`] stores its columns contiguously, so each bone's 16 floats are
/// exactly its four column texels and the flattened palette is already the
/// texel stream in (column, bone) order. Reuses the caller's buffer so the
/// large-palette path allocates nothing per draw.
pub fn pack_bone_palette_into(bones: &[Mat4], out: &mut Vec<f32>) {
    out.clear();
    out.reserve(bones.len() * 16);
    for bone in bones {
        out.extend_from_slice(&bone.m);
    }
}

/// Allocating wrapper around [`pack_bone_palette_into`].
pub fn bone_palette_texels(bones: &[Mat4]) -> Vec<f32> {
    let mut texels = Vec::new();
    pack_bone_palette_into(bones, &mut texels);
    texels
}

/// Packs the previous-frame palette for the upper half of the bone texture.
///
/// `bone_count` is the effective size of the current palette (the shader
/// clamps every bone index to it), so the previous palette is written for the
/// same rows: missing entries are the identity and a longer palette is
/// truncated. The result has exactly the layout
/// [`pack_bone_palette_into`] produces.
pub fn pack_previous_bone_palette(previous: &[Mat4], bone_count: usize, out: &mut Vec<f32>) {
    out.clear();
    out.reserve(bone_count * 16);
    for index in 0..bone_count {
        let bone = previous.get(index).copied().unwrap_or(Mat4::IDENTITY);
        out.extend_from_slice(&bone.m);
    }
}

/// Number of bone matrices the geometry pass actually reads for `object`.
///
/// `bone_count` is clamped to the supplied palette (the shader must never
/// read past it) and then to the upload limit: [`MAX_GPU_BONES`] through the
/// uniform array, or [`MAX_TEXTURE_BONES`] through the palette texture when
/// the palette is larger. The previous palette is packed to this same count
/// ([`pack_previous_bone_palette`]), so this is also the range a pose
/// comparison may cover.
fn effective_bone_count(object: &GpuObject<'_>) -> usize {
    let bone_count = match object.bones {
        Some(bones) if object.bone_count > 0 => (object.bone_count as usize).min(bones.len()),
        _ => 0,
    };
    bone_count.min(if bone_count > MAX_GPU_BONES {
        MAX_TEXTURE_BONES
    } else {
        MAX_GPU_BONES
    })
}

/// Whether two matrices differ by any bit, the shared policy of the model,
/// bone and instance motion comparisons.
///
/// - identical bits mean the same matrix: no motion;
/// - any different bit means motion. This is conservative: a transform
///   recomputed to a slightly different value takes the motion path, never
///   the static one;
/// - a NaN entry is *always* motion, even against the identical NaN bit
///   pattern - `NaN != NaN`, and a poisoned transform must never re-enable the
///   cycle accumulation, which assumes a static image;
/// - `+0.0` and `-0.0` have different bits and count as motion although they
///   compare numerically equal: the cycle is only kept on an exact match.
fn matrix_changed(current: &Mat4, previous: &Mat4) -> bool {
    current
        .m
        .iter()
        .zip(previous.m.iter())
        .any(|(a, b)| a.is_nan() || b.is_nan() || a.to_bits() != b.to_bits())
}

/// Whether an instanced batch's transforms differ from its previous ones, the
/// instance arm of [`frame_has_tracked_motion`].
///
/// Each compared pair goes through [`matrix_changed`], so an equal batch is
/// stationary (the exact-cycle accumulation may continue), while any different
/// bit - including a NaN against itself and `+0.0` against `-0.0` - is motion.
/// A length mismatch is motion too: the previous slice is only admitted when
/// it covers the batch exactly
/// ([`GpuInstancedObjectHistory::usable_previous_instances`]), and a pair that
/// does not line up must never read as "unchanged".
fn instance_transforms_changed(current: &[Mat4], previous: &[Mat4]) -> bool {
    current.len() != previous.len()
        || current
            .iter()
            .zip(previous)
            .any(|(current, previous)| matrix_changed(current, previous))
}

/// Whether a skinned object's pose differs from its previous one.
///
/// Only the entries the draw reads are compared (`0..bone_count`, the range
/// [`effective_bone_count`] returns). The current palette is `current[index]`
/// and the previous one is padded with the identity exactly like
/// [`pack_previous_bone_palette`] uploads it, so a shorter previous palette
/// can never read an uninitialised bone and a longer one cannot report motion
/// the shader never sees.
///
/// # Comparison policy
///
/// Each compared pair goes through [`matrix_changed`]: bitwise equality is an
/// unchanged pose (the exact-cycle TAA accumulation may continue), any
/// different bit - including a NaN against itself and `+0.0` against `-0.0` -
/// is motion.
fn bone_palette_changed(current: &[Mat4], previous: &[Mat4], bone_count: usize) -> bool {
    (0..bone_count).any(|index| {
        let current = current.get(index).copied().unwrap_or(Mat4::IDENTITY);
        let previous = previous.get(index).copied().unwrap_or(Mat4::IDENTITY);
        matrix_changed(&current, &previous)
    })
}

/// GL entry points the platform binding does not expose, loaded on first use
/// for the cascade depth array. The context must be current when they run.
type GlTexImage3D = unsafe extern "system" fn(
    target: u32,
    level: i32,
    internal_format: i32,
    width: i32,
    height: i32,
    depth: i32,
    border: i32,
    format: u32,
    type_: u32,
    pixels: *const std::ffi::c_void,
);
type GlFramebufferTextureLayer =
    unsafe extern "system" fn(target: u32, attachment: u32, texture: u32, level: i32, layer: i32);

/// Loads one GL entry point; `None` on platforms or drivers without it.
///
/// Only successful lookups are latched: a query made before a context is
/// current must not disable the entry point for the rest of the process
/// (CSM-17).
fn gl_proc<T: Copy>(
    name: &str,
    cache: &std::sync::atomic::AtomicPtr<std::ffi::c_void>,
) -> Option<T> {
    let mut pointer = cache.load(std::sync::atomic::Ordering::Relaxed);
    if pointer.is_null() {
        pointer = gl::get_proc_address(name) as *mut std::ffi::c_void;
        if pointer.is_null() {
            return None;
        }
        cache.store(pointer, std::sync::atomic::Ordering::Relaxed);
    }
    let pointer = pointer as *const std::ffi::c_void;
    // Every supported target uses the platform's C ABI for GL entry points.
    Some(unsafe { std::mem::transmute_copy::<*const std::ffi::c_void, T>(&pointer) })
}

fn tex_image_3d() -> Option<GlTexImage3D> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glTexImage3D", &PROC)
}

fn framebuffer_texture_layer() -> Option<GlFramebufferTextureLayer> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glFramebufferTextureLayer", &PROC)
}

/// Deletes a cascade array and its per-layer framebuffers.
unsafe fn delete_cascade_targets(targets: &CascadeTargets) {
    // Detach first: deleting a texture still bound to live framebuffers is
    // the fragile order (CSM-18).
    for framebuffer in &targets.framebuffers {
        gl::glDeleteFramebuffers(1, framebuffer);
    }
    if targets.texture != 0 {
        gl::glDeleteTextures(1, &targets.texture);
    }
}

/// Sets the minification and magnification filter of the 2D texture currently
/// bound to the active unit.
unsafe fn set_bound_texture_filter(filter: u32) {
    gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, filter as i32);
    gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, filter as i32);
}

unsafe fn bind_unit(unit: u32, texture: u32) {
    gl::glActiveTexture(GL_TEXTURE0 + unit);
    gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
}

/// Runs `read` with `framebuffer` bound as the read target and restores the
/// caller's read framebuffer and read buffer afterwards (qa-render-parity 2.3).
unsafe fn with_read_framebuffer<R>(framebuffer: u32, read: impl FnOnce() -> R) -> R {
    let mut previous_framebuffer = 0;
    let mut previous_buffer = 0;
    gl::glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &mut previous_framebuffer);
    gl::glGetIntegerv(GL_READ_BUFFER, &mut previous_buffer);
    gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer);
    let _restore = RestoreGuard::new(move || {
        gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, previous_framebuffer as u32);
        gl::glReadBuffer(previous_buffer as u32);
    });
    read()
}

/// Runs `read` against a scratch depth-only framebuffer holding `attachment`
/// of `texture`, then deletes it and restores the caller's bindings on every
/// exit path - normal return, an incomplete framebuffer or a panic inside
/// `read` (L8). Returns `None` when the scratch framebuffer cannot be made
/// complete.
unsafe fn with_depth_readback<R>(
    texture: u32,
    attachment: u32,
    read: impl FnOnce() -> R,
) -> Option<R> {
    let mut framebuffer = 0u32;
    gl::glGenFramebuffers(1, &mut framebuffer);
    if framebuffer == 0 {
        return None;
    }
    let previous_read = get_integer(GL_READ_FRAMEBUFFER_BINDING) as u32;
    let previous_draw = get_integer(GL_DRAW_FRAMEBUFFER_BINDING) as u32;
    let previous_buffer = get_integer(GL_READ_BUFFER) as u32;
    // The read buffer belongs to the read framebuffer, so it is restored after
    // that binding is back.
    let _restore = RestoreGuard::new(move || {
        gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, previous_read);
        gl::glBindFramebuffer(GL_DRAW_FRAMEBUFFER, previous_draw);
        gl::glReadBuffer(previous_buffer);
        gl::glDeleteFramebuffers(1, &framebuffer);
    });
    gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    // Depth-only: the default draw buffer names a colour attachment that does
    // not exist, which would leave the framebuffer incomplete.
    gl::glDrawBuffers(1, [GL_NONE].as_ptr());
    gl::glFramebufferTexture2D(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, attachment, texture, 0);
    if gl::glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE {
        Some(read())
    } else {
        None
    }
}

/// Binds a 2D texture array to `unit`; `sampler2DArray` reads this target.
unsafe fn bind_array_unit(unit: u32, texture: u32) {
    gl::glActiveTexture(GL_TEXTURE0 + unit);
    gl::glBindTexture(GL_TEXTURE_2D_ARRAY, texture);
}

/// Binds a cube map to `unit`; cube samplers read `GL_TEXTURE_CUBE_MAP`, not
/// the 2D target [`bind_unit`] sets.
unsafe fn bind_cube_unit(unit: u32, texture: u32) {
    gl::glActiveTexture(GL_TEXTURE0 + unit);
    gl::glBindTexture(GL_TEXTURE_CUBE_MAP, texture);
}

/// Generic vertex attributes the deferred frame writes into the bound VAO:
/// [`bind_vertex_layout`] sets 0-5, 7 and 8 (plus the instance columns 9-12
/// when an instance source is bound), [`draw_quad`] sets 0, and
/// [`disable_vertex_layout`] clears the enable bit of all of 0-12.
///
/// The instance columns are included because the frame changes their
/// pointers, divisors and enable bits; [`VertexArrayState`] must put the
/// caller's versions back.
const DRAW_ATTRIBS: [u32; 13] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];

/// One generic vertex attribute array exactly as GL stores it in a VAO.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct AttribArrayState {
    enabled: bool,
    size: i32,
    kind: u32,
    normalized: bool,
    stride: i32,
    /// Buffer the attribute reads from; 0 means a client-side pointer.
    buffer: u32,
    /// Offset into `buffer`, or the address of a client array.
    pointer: *const std::ffi::c_void,
    /// Set when the array was defined with `glVertexAttribIPointer`.
    integer: bool,
    /// Instances between advances of the array (`glVertexAttribDivisor`).
    divisor: i32,
}

/// The caller's vertex-array state, captured before the frame overwrites it.
///
/// Attribute state is stored per VAO, so this is a snapshot of the VAO bound
/// at entry. The frame's client-array draws run through that same
/// default/compatibility VAO; only an [`InstancedMeshBatch`] draw binds its own
/// VAO, for the duration of that draw. [`Self::restore`] puts the saved one
/// back on every exit path.
struct VertexArrayState {
    vertex_array: u32,
    array_buffer: u32,
    /// The VAO's element array binding: a non-zero buffer makes client-index
    /// draws reinterpret the indices pointer as an offset (wave-14 F1).
    element_buffer: u32,
    attribs: [(u32, AttribArrayState); DRAW_ATTRIBS.len()],
}

impl VertexArrayState {
    /// Captures the bound VAO, the array buffer and every attribute in
    /// [`DRAW_ATTRIBS`].
    ///
    /// `divisor_state` says whether the driver has `glVertexAttribDivisor`:
    /// asking an older one for the divisor would raise `GL_INVALID_ENUM` (and
    /// the unit tests have no GL context to resolve the entry point in).
    ///
    /// Returns `None` when the driver does not expose the attribute queries,
    /// in which case the caller keeps the old behaviour (arrays disabled after
    /// the frame) instead of restoring garbage.
    fn capture(api: &impl VertexArrayApi, divisor_state: bool) -> Option<Self> {
        let mut attribs = [(0, AttribArrayState::default()); DRAW_ATTRIBS.len()];
        for (slot, index) in attribs.iter_mut().zip(DRAW_ATTRIBS) {
            *slot = (
                index,
                AttribArrayState {
                    enabled: api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_ENABLED)? != 0,
                    size: api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_SIZE)?,
                    kind: api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_TYPE)? as u32,
                    normalized: api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_NORMALIZED)?
                        != 0,
                    stride: api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_STRIDE)?,
                    buffer: api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_BUFFER_BINDING)?
                        as u32,
                    pointer: api.get_attrib_pointer(index)?,
                    integer: api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_INTEGER)? != 0,
                    divisor: if divisor_state {
                        api.get_attrib_integer(index, GL_VERTEX_ATTRIB_ARRAY_DIVISOR)?
                    } else {
                        0
                    },
                },
            );
        }
        Some(Self {
            vertex_array: api.get_integer(GL_VERTEX_ARRAY_BINDING) as u32,
            array_buffer: api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32,
            element_buffer: api.get_integer(GL_ELEMENT_ARRAY_BUFFER_BINDING) as u32,
            attribs,
        })
    }

    /// Puts every saved field back.
    ///
    /// The VAO is rebound first because attribute state (including the element
    /// array binding) lives inside it. Each attribute's buffer is rebound
    /// before the pointer is reissued: `glVertexAttribPointer` records the
    /// current array-buffer binding alongside the pointer, so this restores a
    /// VBO offset and a client address alike. The caller's array-buffer binding
    /// comes back last, and the element buffer once the caller's VAO is bound.
    fn restore(&self, api: &impl VertexArrayApi) {
        api.bind_vertex_array(self.vertex_array);
        for (index, state) in &self.attribs {
            api.bind_array_buffer(state.buffer);
            api.attrib_pointer(*index, state);
            api.set_attrib_enabled(*index, state.enabled);
            api.set_attrib_divisor(*index, state.divisor);
        }
        api.bind_array_buffer(self.array_buffer);
        api.bind_element_buffer(self.element_buffer);
    }
}

/// The vertex-array queries and setters [`VertexArrayState`] needs.
///
/// Behind a trait so the save/restore bookkeeping is unit-tested against a
/// mock instead of a live GL context.
trait VertexArrayApi {
    fn get_integer(&self, pname: u32) -> i32;
    fn get_attrib_integer(&self, index: u32, pname: u32) -> Option<i32>;
    fn get_attrib_pointer(&self, index: u32) -> Option<*const std::ffi::c_void>;
    fn bind_array_buffer(&self, buffer: u32);
    fn bind_element_buffer(&self, buffer: u32);
    fn bind_vertex_array(&self, array: u32);
    fn attrib_pointer(&self, index: u32, state: &AttribArrayState);
    fn set_attrib_enabled(&self, index: u32, enabled: bool);
    fn set_attrib_divisor(&self, index: u32, divisor: i32);
}

/// Live OpenGL implementation of [`VertexArrayApi`].
struct GlVertexArrayApi;

type GlGetVertexAttribiv = unsafe extern "system" fn(index: u32, pname: u32, params: *mut i32);
type GlGetVertexAttribPointerv =
    unsafe extern "system" fn(index: u32, pname: u32, pointer: *mut *mut std::ffi::c_void);
type GlVertexAttribIPointer = unsafe extern "system" fn(
    index: u32,
    size: i32,
    type_: u32,
    stride: i32,
    pointer: *const std::ffi::c_void,
);

fn get_vertex_attrib_iv() -> Option<GlGetVertexAttribiv> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glGetVertexAttribiv", &PROC)
}

fn get_vertex_attrib_pointerv() -> Option<GlGetVertexAttribPointerv> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glGetVertexAttribPointerv", &PROC)
}

fn vertex_attrib_i_pointer() -> Option<GlVertexAttribIPointer> {
    use std::sync::atomic::AtomicPtr;
    static PROC: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
    gl_proc("glVertexAttribIPointer", &PROC)
}

impl VertexArrayApi for GlVertexArrayApi {
    fn get_integer(&self, pname: u32) -> i32 {
        let mut value = 0;
        unsafe { gl::glGetIntegerv(pname, &mut value) };
        value
    }

    fn get_attrib_integer(&self, index: u32, pname: u32) -> Option<i32> {
        let query = get_vertex_attrib_iv()?;
        let mut value = 0;
        unsafe { query(index, pname, &mut value) };
        Some(value)
    }

    fn get_attrib_pointer(&self, index: u32) -> Option<*const std::ffi::c_void> {
        let query = get_vertex_attrib_pointerv()?;
        let mut pointer = std::ptr::null_mut();
        unsafe { query(index, GL_VERTEX_ATTRIB_ARRAY_POINTER, &mut pointer) };
        Some(pointer)
    }

    fn bind_array_buffer(&self, buffer: u32) {
        unsafe { gl::glBindBuffer(gl::GL_ARRAY_BUFFER, buffer) };
    }

    fn bind_element_buffer(&self, buffer: u32) {
        unsafe { gl::glBindBuffer(gl::GL_ELEMENT_ARRAY_BUFFER, buffer) };
    }

    fn bind_vertex_array(&self, array: u32) {
        unsafe { gl::glBindVertexArray(array) };
    }

    fn attrib_pointer(&self, index: u32, state: &AttribArrayState) {
        unsafe {
            if state.integer {
                if let Some(set) = vertex_attrib_i_pointer() {
                    set(index, state.size, state.kind, state.stride, state.pointer);
                    return;
                }
            }
            gl::glVertexAttribPointer(
                index,
                state.size,
                state.kind,
                state.normalized,
                state.stride,
                state.pointer,
            );
        }
    }

    fn set_attrib_enabled(&self, index: u32, enabled: bool) {
        unsafe {
            if enabled {
                gl::glEnableVertexAttribArray(index);
            } else {
                gl::glDisableVertexAttribArray(index);
            }
        }
    }

    fn set_attrib_divisor(&self, index: u32, divisor: i32) {
        if let Some(set) = vertex_attrib_divisor_fn() {
            unsafe { set(index, divisor.max(0) as u32) };
        }
    }
}

/// Matches the engine's interleaved `Vertex`: position 0, normal 12,
/// tangent 24, bitangent 36, colour 48, uv 64, bone weights 80,
/// bone indices 96.
///
/// `instance_buffer` is the VBO holding one model matrix per instance (the
/// identity buffer for ordinary objects, or [`InstancedMeshBatch`]'s buffer
/// through its own VAO). When it is `Some`, the four matrix columns are bound
/// at locations 9-12 with divisor one; when it is `None` those attributes are
/// left untouched, exactly like before instancing existed.
///
/// Writes into the currently bound VAO through `api`. The frame's
/// [`RestoreGuard`] in `render_with_bounds` snapshots that VAO beforehand, so
/// a caller's own vertex setup survives the frame.
fn write_vertex_layout(
    api: &impl VertexArrayApi,
    vertices: &[Vertex],
    instance_buffer: Option<u32>,
) {
    let stride = std::mem::size_of::<Vertex>() as i32;
    let base = vertices.as_ptr() as *const u8;
    for (index, components, offset) in [
        (0u32, 3i32, 0usize),
        (1, 3, 12),
        (2, 4, 48),
        (3, 2, 64),
        (4, 3, 24),
        (5, 3, 36),
        (7, 4, 80),
    ] {
        api.set_attrib_enabled(index, true);
        api.attrib_pointer(
            index,
            &AttribArrayState {
                size: components,
                kind: gl::GL_FLOAT,
                stride,
                pointer: base.wrapping_add(offset) as *const _,
                ..Default::default()
            },
        );
    }
    // Bone indices are stored as u32; GL converts them to floats for the
    // shader (bone counts are far below the exact-integer float range).
    api.set_attrib_enabled(8, true);
    api.attrib_pointer(
        8,
        &AttribArrayState {
            size: 4,
            kind: gl::GL_UNSIGNED_INT,
            stride,
            pointer: base.wrapping_add(96) as *const _,
            ..Default::default()
        },
    );
    if let Some(instance_buffer) = instance_buffer {
        write_instance_columns(api, instance_buffer);
    }
}

/// Points locations 9-12 at `instance_buffer`, one `vec4` column each with
/// divisor one, and puts the previous array-buffer binding back.
fn write_instance_columns(api: &impl VertexArrayApi, instance_buffer: u32) {
    let previous = api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32;
    api.bind_array_buffer(instance_buffer);
    let stride = std::mem::size_of::<Mat4>() as i32;
    for (location, components, offset) in INSTANCE_ATTRIB_COLUMNS {
        api.set_attrib_enabled(location, true);
        api.attrib_pointer(
            location,
            &AttribArrayState {
                size: components,
                kind: gl::GL_FLOAT,
                stride,
                pointer: offset as *const _,
                ..Default::default()
            },
        );
        api.set_attrib_divisor(location, 1);
    }
    api.bind_array_buffer(previous);
}

/// Identity of the vertex layout last written into a VAO.
///
/// Every field is something `glVertexAttribPointer` records: the VAO the
/// state lives in, the array-buffer binding the pointers were interpreted
/// against, the client-array base they were derived from, and the buffer
/// behind the instance columns. A matching key means a rebind would rewrite
/// exactly the same state.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct VertexLayoutKey {
    vertex_array: u32,
    array_buffer: u32,
    vertices: usize,
    instance_buffer: Option<u32>,
}

/// Whether the layout in `cached` differs from `next` and must be written.
fn vertex_layout_needs_rebind(cached: Option<VertexLayoutKey>, next: VertexLayoutKey) -> bool {
    cached != Some(next)
}

/// The vertex layout last written into the bound VAO, so repeated draws of
/// the same layout issue no attribute-pointer calls.
///
/// Attribute state lives inside the VAO, so the cache is only valid while
/// nothing else changes the attribute pointers: [`disable_vertex_layout`] and
/// [`draw_quad`] both do, which is why it is scoped to one object loop (or one
/// overlay draw) rather than to the whole frame. The key carries the VAO and
/// array-buffer bindings read at bind time, so a binding changed behind the
/// cache's back turns into a miss, never a wrong draw.
#[derive(Default)]
struct VertexLayoutCache {
    last: Cell<Option<VertexLayoutKey>>,
}

impl VertexLayoutCache {
    /// Binds `vertices` (and the instance columns when `instance_buffer` is
    /// `Some`) into the current VAO, writing nothing when that exact layout is
    /// already bound. Returns whether the pointers were written.
    fn bind(
        &self,
        api: &impl VertexArrayApi,
        vertices: &[Vertex],
        instance_buffer: Option<u32>,
    ) -> bool {
        let next = VertexLayoutKey {
            vertex_array: api.get_integer(GL_VERTEX_ARRAY_BINDING) as u32,
            array_buffer: api.get_integer(GL_ARRAY_BUFFER_BINDING) as u32,
            vertices: vertices.as_ptr() as usize,
            instance_buffer,
        };
        if !vertex_layout_needs_rebind(self.last.get(), next) {
            return false;
        }
        write_vertex_layout(api, vertices, instance_buffer);
        self.last.set(Some(next));
        true
    }
}

/// Binds one object's vertex layout through `api`, then runs `draw` with the
/// same `(instancing, indices)` arguments the GL calls take.
///
/// This is the whole of [`GpuDeferred::draw_object_arrays`] except the live GL
/// draw: the production method passes [`GlVertexArrayApi`] and issues the real
/// draw call, while the pin below drives it with [`MockVertexArray`] and a
/// counting sink. `layout` is the pass's cache, owned by the caller's object
/// loop, so consecutive objects that share a vertex slice (and instance
/// source) write the attribute pointers once instead of once per object.
fn draw_object_arrays(
    api: &impl VertexArrayApi,
    identity_instance: u32,
    vertices: &[Vertex],
    indices: &[u32],
    instancing: bool,
    layout: &VertexLayoutCache,
    mut draw: impl FnMut(bool, &[u32]),
) {
    if instancing {
        layout.bind(api, vertices, Some(identity_instance));
    } else {
        layout.bind(api, vertices, None);
    }
    draw(instancing, indices);
}

/// Binds the client-array layout for `vertices` and, when `instance_buffer`
/// is `Some`, the instance matrix columns, into the bound VAO, skipping the
/// writes when `cache` already holds exactly this layout.
///
/// # Safety
/// Requires a current OpenGL context and, for the instance columns, a buffer
/// holding at least one matrix.
///
/// The production object loops bind through [`draw_object_arrays`]; this
/// GL-only wrapper remains for the parity test that binds one overlay draw.
#[cfg(test)]
unsafe fn bind_vertex_layout(
    cache: &VertexLayoutCache,
    vertices: &[Vertex],
    instance_buffer: Option<u32>,
) {
    cache.bind(&GlVertexArrayApi, vertices, instance_buffer);
}

unsafe fn disable_vertex_layout() {
    for index in (0..=12).rev() {
        gl::glDisableVertexAttribArray(index);
    }
}

/// Creates the one-element buffer holding the identity instance matrix.
///
/// It is the default instance source of every ordinary object drawn through
/// the instanced variants: with no per-instance buffer, the shader sees the
/// identity exactly once per object instead of GL's default attribute values
/// (which would build a nonsense matrix).
///
/// # Safety
/// Requires a current OpenGL context.
unsafe fn create_identity_instance_buffer() -> u32 {
    let mut buffer = 0u32;
    gl::glGenBuffers(1, &mut buffer);
    if buffer == 0 {
        return 0;
    }
    let previous = get_integer(GL_ARRAY_BUFFER_BINDING) as u32;
    gl::glBindBuffer(gl::GL_ARRAY_BUFFER, buffer);
    let identity = Mat4::IDENTITY;
    gl::glBufferData(
        gl::GL_ARRAY_BUFFER,
        std::mem::size_of::<Mat4>() as isize,
        identity.m.as_ptr() as *const _,
        gl::GL_STATIC_DRAW,
    );
    gl::glBindBuffer(gl::GL_ARRAY_BUFFER, previous);
    buffer
}

unsafe fn draw_quad(quad: &[f32; 8]) {
    gl::glEnableVertexAttribArray(0);
    gl::glVertexAttribPointer(
        0,
        2,
        gl::GL_FLOAT,
        false,
        0,
        quad.as_ptr() as *const _,
    );
    gl::glDrawArrays(gl::GL_TRIANGLE_STRIP, 0, 4);
    gl::glDisableVertexAttribArray(0);
}
