// GeometryVertexInstanced.hlsl - HLSL port of geometry_vertex_instanced()
// (crates/render/src/gpu_deferred.rs), the instanced G-buffer geometry vertex
// stage: GEOMETRY_VERTEX with the per-instance matrix (and its inverse
// transpose for normals) and the optional previous-instance matrix joined in.
//
// Why this shader: it is one of the three ASSEMBLED programs - the renderer
// derives it from GEOMETRY_VERTEX by string replacement, so no single Rust
// constant holds it. The port mirrors the assembled text; the interface pin
// re-evaluates the same replacements from `gpu_deferred.rs` and compares
// against that, not against the base literal alone.
//
// Faithfulness notes:
//   * `column_major` matrices with `mul(M, v)` are the correct lowering of the
//     GLSL column-major `M * v` (shaders/README.md trap 2). The multiplication
//     ORDER keeps the original association:
//     `u_mvp * u_model * instance_model * local` is
//     `mul(mul(mul(u_mvp, u_model), instance_model), local)` - the instance
//     matrix is applied after the object transform, so an instanced draw
//     computes the identical floating-point result as the per-object path with
//     the matrix folded in.
//   * `mat4(c0..c3)` in GLSL takes the attribute columns as COLUMNS; the HLSL
//     `float4x4(...)` constructor takes them as ROWS, so `transpose(...)` is
//     the same matrix (trap 10).
//   * `instance_normal_matrix` mirrors the GLSL operation for operation.
//     GLSL `m[i]` is a COLUMN and HLSL `m[i]` is a ROW, so the matrix is
//     transposed once on entry to keep the original column indexing; the
//     returned `mat3(c0, c1, c2)` is transposed back for the same reason.
//   * The bone palette keeps GEOMETRY_VERTEX's exact semantics: `texelFetch`
//     is `Load` (trap 11), the index is clamped in float space before the int
//     conversion, and the weights follow the shared policy - `bone_weight`
//     clamps each into [0, 1], then the four are renormalised into a convex
//     combination under a `total > 0.0` guard (bind pose otherwise).
//   * Attribute slots are explicit (trap 1): the base table is 0-5, 7, 8, the
//     current-instance columns are 9..12 and the previous-instance columns
//     are 6 and 13..15, exactly what crate::gpu_mesh::InstancedMeshBatch binds.
//
// This is INTERFACE equivalence, not pixel equivalence: no GPU parity
// comparison is claimed for this shader.

cbuffer GeometryVertexParams : register(b0)
{
    // The assembled source inserts PREVIOUS_INSTANCE_GLSL in the attribute
    // section, i.e. before the first base uniform: this member is first in
    // the std140 layout.
    int u_has_previous_instance;
    column_major float4x4 u_mvp;
    column_major float4x4 u_model;
    // Previous frame's view-projection, used only to emit the motion vector
    // (the camera reprojection of this vertex). The host folds the object's
    // transform into it. Unrelated to the TAA resolve's uniform of the same
    // name: this is the geometry program's copy.
    column_major float4x4 u_prev_view_proj;
    column_major float4x4 u_normal_matrix;
    int u_is_skinned;
    // 64 mat4 = 1024 floats: the guaranteed GL 3.0 vertex uniform minimum.
    column_major float4x4 u_bones[64];
    int u_use_bone_texture;
};

// Bone palette texture: 4 texels per bone (one per mat4 column), one row per
// bone, used when the palette exceeds the uniform array. Fetched with integer
// coordinates, so there is no sampler.
Texture2D<float4> u_bone_texture : register(t0);

struct VSInput
{
    [[vk::location(0)]] float3 in_position     : POSITION;
    [[vk::location(1)]] float3 in_normal       : NORMAL;
    [[vk::location(2)]] float4 in_color        : COLOR;
    [[vk::location(3)]] float2 in_uv0          : TEXCOORD0;
    [[vk::location(4)]] float4 in_tangent      : TANGENT;
    [[vk::location(5)]] float3 in_bitangent    : BITANGENT;
    [[vk::location(7)]] float4 in_bone_weights : BLENDWEIGHT;
    [[vk::location(8)]] float4 in_bone_indices : BLENDINDICES;
    // Instance matrix columns (divisor one), bound at
    // crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE..+4.
    [[vk::location(9)]]  float4 in_instance_col0 : INSTANCE0;
    [[vk::location(10)]] float4 in_instance_col1 : INSTANCE1;
    [[vk::location(11)]] float4 in_instance_col2 : INSTANCE2;
    [[vk::location(12)]] float4 in_instance_col3 : INSTANCE3;
    // Previous-frame instance columns at crate::gpu_mesh::
    // PREVIOUS_INSTANCE_ATTRIBUTE_COLUMNS (6, 13, 14, 15).
    [[vk::location(6)]]  float4 in_previous_instance_col0 : PREVINSTANCE0;
    [[vk::location(13)]] float4 in_previous_instance_col1 : PREVINSTANCE1;
    [[vk::location(14)]] float4 in_previous_instance_col2 : PREVINSTANCE2;
    [[vk::location(15)]] float4 in_previous_instance_col3 : PREVINSTANCE3;
};

// The GLSL 1.30 varyings, in declaration order. They are linked by name in
// the Rust pair; after the lowering they carry TEXCOORD0..6, so any pairing with a
// fragment port must match by location (shaders/README.md trap 7).
struct VSOutput
{
    float3 v_world     : TEXCOORD0;
    float3 v_normal    : TEXCOORD1;
    float4 v_color     : TEXCOORD2;
    float2 v_uv        : TEXCOORD3;
    float3 v_tangent   : TEXCOORD4;
    float3 v_bitangent : TEXCOORD5;
    // Clip-space position of this vertex in the previous frame, for the motion
    // vector written to G-buffer attachment 3.
    float4 v_prev_clip : TEXCOORD6;
    float4 position    : SV_Position;
};

// The previous pose sits above the current one in the bone texture. Keep in
// sync with the host's PREVIOUS_BONE_PALETTE_ROW.
static const int PREVIOUS_BONE_PALETTE_ROW = 256;

float4x4 bone_matrix(int index)
{
    if (u_use_bone_texture == 1)
    {
        // The four texels are the matrix COLUMNS in GLSL; the HLSL constructor
        // treats them as ROWS, so transpose to keep the same matrix.
        return transpose(float4x4(
            u_bone_texture.Load(int3(0, index, 0)),
            u_bone_texture.Load(int3(1, index, 0)),
            u_bone_texture.Load(int3(2, index, 0)),
            u_bone_texture.Load(int3(3, index, 0))));
    }
    return u_bones[clamp(index, 0, 63)];
}

// Previous-frame bone matrix. The previous palette always lives in the upper
// half of the bone texture, so this path never reads the uniform array.
float4x4 previous_bone_matrix(int index)
{
    int row = index + PREVIOUS_BONE_PALETTE_ROW;
    return transpose(float4x4(
        u_bone_texture.Load(int3(0, row, 0)),
        u_bone_texture.Load(int3(1, row, 0)),
        u_bone_texture.Load(int3(2, row, 0)),
        u_bone_texture.Load(int3(3, row, 0))));
}

// Bone index clamped in float space BEFORE the int conversion: GLSL int() of
// NaN or an out-of-range float is undefined. NaN fails the comparison and
// becomes 0, +inf saturates at the limit.
int bone_index(float x, int limit)
{
    return (int)((x > 0.0) ? min(x, (float)limit) : 0.0);
}

// Bone weight sanitised in float space: NaN fails the comparison and becomes
// 0, a negative weight cannot subtract from the skin matrix, and a weight
// above one cannot exceed the single-bone maximum. The four weights are then
// renormalised into a convex combination below - the same policy as the
// forward PBR vertex stage and the software deferred path.
float bone_weight(float x)
{
    return (x > 0.0) ? min(x, 1.0) : 0.0;
}

// GLSL mat4(c0, c1, c2, c3) builds the matrix from COLUMNS; the HLSL
// constructor takes ROWS, so the transpose is the same matrix.
float4x4 instance_matrix(float4 col0, float4 col1, float4 col2, float4 col3)
{
    return transpose(float4x4(col0, col1, col2, col3));
}

// Inverse transpose of the instance matrix's upper-left 3x3, mirroring the
// GLSL helper operation for operation (cofactor columns divided by the
// determinant, identity under the same 1.0e-8 threshold).
float3x3 instance_normal_matrix(float4x4 model)
{
    // GLSL m[i] is column i; HLSL m[i] is row i. Transposing once keeps the
    // original column indexing in the body below.
    float3x3 m = transpose((float3x3)model);
    float3 c0 = cross(m[1], m[2]);
    float3 c1 = cross(m[2], m[0]);
    float3 c2 = cross(m[0], m[1]);
    float determinant = dot(m[0], c0);
    if (abs(determinant) < 1.0e-8)
    {
        return float3x3(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0);
    }
    // GLSL mat3(c0, c1, c2) takes the vectors as columns.
    return transpose(float3x3(c0, c1, c2)) / determinant;
}

// The optional previous-instance matrix: the upper half of the previous
// transform slice, read only when u_has_previous_instance is one (the host
// supplies it only for a batch whose slice covered it exactly).
float4x4 previous_instance_matrix(float4 col0, float4 col1, float4 col2, float4 col3)
{
    return transpose(float4x4(col0, col1, col2, col3));
}

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    float4 local_pos = float4(input.in_position, 1.0);
    // Previous-frame local position of this vertex: the current one unless a
    // previous bone palette was supplied (u_is_skinned == 2).
    float4 prev_local = local_pos;
    float3 local_normal = input.in_normal;
    float3 local_tangent = input.in_tangent.xyz;
    float3 local_bitangent = input.in_bitangent;
    // u_is_skinned: 0 = no palette, 1 = current palette, 2 = current and
    // previous palette (the previous one in the upper half of the bone
    // texture).
    if (u_is_skinned != 0)
    {
        // 63/255 are MAX_GPU_BONES/MAX_TEXTURE_BONES - 1; keep in sync.
        int limit = u_use_bone_texture == 1 ? 255 : 63;
        int i0 = bone_index(input.in_bone_indices.x, limit);
        int i1 = bone_index(input.in_bone_indices.y, limit);
        int i2 = bone_index(input.in_bone_indices.z, limit);
        int i3 = bone_index(input.in_bone_indices.w, limit);
        float w0 = bone_weight(input.in_bone_weights.x);
        float w1 = bone_weight(input.in_bone_weights.y);
        float w2 = bone_weight(input.in_bone_weights.z);
        float w3 = bone_weight(input.in_bone_weights.w);
        float total = w0 + w1 + w2 + w3;
        if (total > 0.0)
        {
            // Convex combination: one weight policy with the forward PBR and
            // the software reference. Weights that already sum to exactly one
            // are unchanged (x / 1.0 is exact); a vertex with no usable weight
            // keeps its bind pose instead of collapsing.
            float n0 = w0 / total;
            float n1 = w1 / total;
            float n2 = w2 / total;
            float n3 = w3 / total;
            float4x4 skin = n0 * bone_matrix(i0) + n1 * bone_matrix(i1)
                          + n2 * bone_matrix(i2) + n3 * bone_matrix(i3);
            local_pos = mul(skin, float4(input.in_position, 1.0));
            float3x3 rotation = (float3x3)skin;
            local_normal = mul(rotation, input.in_normal);
            local_tangent = mul(rotation, input.in_tangent.xyz);
            local_bitangent = mul(rotation, input.in_bitangent);
            if (u_is_skinned == 2)
            {
                // The same indices, weights and clamp as the current pose,
                // only the palette is last frame's: this is the vertex in its
                // previous pose, so the motion vector follows bone motion.
                float4x4 previous_skin = n0 * previous_bone_matrix(i0)
                                       + n1 * previous_bone_matrix(i1)
                                       + n2 * previous_bone_matrix(i2)
                                       + n3 * previous_bone_matrix(i3);
                prev_local = mul(previous_skin, float4(input.in_position, 1.0));
            }
        }
    }
    float4x4 instance_model = instance_matrix(
        input.in_instance_col0, input.in_instance_col1,
        input.in_instance_col2, input.in_instance_col3);
    // GLSL: vec4 world = u_model * instance_model * local;
    float4 world_pos = mul(mul(u_model, instance_model), local_pos);
    output.v_world = world_pos.xyz;
    // GLSL: mat3 normal_matrix = mat3(u_normal_matrix) * instance_normal_matrix(instance_model);
    float3x3 normal_matrix = mul(
        (float3x3)u_normal_matrix, instance_normal_matrix(instance_model));
    output.v_normal = mul(normal_matrix, local_normal);
    output.v_tangent = mul(normal_matrix, local_tangent);
    output.v_bitangent = mul(normal_matrix, local_bitangent);
    output.v_color = input.in_color;
    output.v_uv = input.in_uv0;
    // GLSL: gl_Position = u_mvp * u_model * instance_model * local;
    output.position = mul(mul(mul(u_mvp, u_model), instance_model), local_pos);
    // The unchecked default is the current matrix, so a batch without a
    // previous slice keeps the exact camera-only vector.
    float4x4 previous_instance_model = instance_model;
    if (u_has_previous_instance == 1)
    {
        previous_instance_model = previous_instance_matrix(
            input.in_previous_instance_col0, input.in_previous_instance_col1,
            input.in_previous_instance_col2, input.in_previous_instance_col3);
    }
    // GLSL: v_prev_clip = u_prev_view_proj * previous_instance_model * prev_local;
    output.v_prev_clip = mul(mul(u_prev_view_proj, previous_instance_model), prev_local);
    return output;
}
