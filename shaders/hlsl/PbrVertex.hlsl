// PbrVertex.hlsl - HLSL port of MODERN_PBR_VERTEX_SHADER
// (crates/render/src/pbr_pipeline.rs), the skinned PBR vertex stage: model /
// view / projection / light-space transforms, the bone-matrix palette, and the
// world-space normal / tangent / bitangent / view vectors it hands to the PBR
// fragment stage.
//
// Why this shader: it is the first port that SKINS. Four bone indices index a
// 128-entry matrix array inside the cbuffer, the four weighted matrices are
// summed, and the upper-left 3x3 rotates the normal basis. That is three new
// shapes in one golden: dynamic indexing of a matrix array, scalar * matrix
// accumulation, and the mat4 -> mat3 cast.
//
// Faithfulness notes:
//   * The bone indices stay a FLOAT attribute and are clamped in float space
//     before the int conversion, exactly like the GLSL (`bone_index`). Declaring
//     them `uint4`/`int4` would move the conversion to the input load, where a
//     negative, NaN or huge index takes a different path than the original's
//     "(x > 0.0) ? min(x, 127.0) : 0.0". The conversion is part of the shader.
//   * `column_major` + `mul(M, v)` is the correct lowering of the GLSL
//     column-major `M * v` (shaders/README.md trap 2). The multiplication order
//     mirrors the original expression left to right.
//   * `(w0 / total) * u_bones[i0]` keeps the sanitise-then-renormalise policy
//     in the original operand order: HLSL `*` on a scalar and a matrix is
//     component-wise, and the sum is order-sensitive in floating point. The weight is clamped in float space exactly like the
//     index, because a NaN or infinite weight poisons the whole skin matrix;
//     the four are then divided by their surviving total (a convex
//     combination) under a `total > 0.0` guard, which keeps the bind pose when
//     no weight survives. Weights that already sum to one are unchanged
//     (x / 1.0 is exact).
//   * `mat3(skin_mat)` is the upper-left 3x3, which HLSL spells as a cast,
//     `(float3x3)skin_mat`. Same for `mat3(u_model)`.
//   * `safe_normalize` is copied verbatim in behaviour (length bound
//     scale-independent, 3.4028235e38 = f32::MAX), because normalize(0) is
//     undefined in both languages.
//   * Every attribute slot is stated with [[vk::location(n)]] (trap 1); the
//     slot numbers are the GLSL `layout(location = ...)` values, not the
//     declaration order. `in_uv1` is declared but unused in the original, so
//     dxc drops it from the output - keep it in the source to keep the port
//     diffable against the GLSL.
//   * The varyings are TEXCOORD0..7 in the original declaration order. The
//     lowering renames them (`out_var_TEXCOORDn`), so they can only be linked
//     against a fragment stage that is ported with matching semantics - the
//     name-based GLSL 1.30 linkage does not survive the round trip (trap 7).

cbuffer PbrVertexParams : register(b0)
{
    column_major float4x4 u_model;
    column_major float4x4 u_view;
    column_major float4x4 u_proj;
    column_major float4x4 u_light_space_matrix;
    float3 u_cam_pos;
    int    u_is_skinned;
    // GPU skeletal palette: 128 bones, indexed by a clamped bone index. An
    // unclamped index is out-of-bounds in GLSL and undefined in SPIR-V.
    column_major float4x4 u_bones[128];
};

struct VSInput
{
    [[vk::location(0)]] float3 in_position     : POSITION;
    [[vk::location(1)]] float3 in_normal       : NORMAL;
    [[vk::location(2)]] float3 in_tangent      : TANGENT;
    [[vk::location(3)]] float3 in_bitangent    : BITANGENT;
    [[vk::location(4)]] float4 in_color        : COLOR;
    [[vk::location(5)]] float2 in_uv0          : TEXCOORD0;
    [[vk::location(6)]] float2 in_uv1          : TEXCOORD1;
    [[vk::location(7)]] float4 in_bone_weights : BLENDWEIGHT;
    [[vk::location(8)]] float4 in_bone_indices : BLENDINDICES;
};

struct VSOutput
{
    float3 v_world_pos        : TEXCOORD0;
    float3 v_world_normal     : TEXCOORD1;
    float3 v_world_tangent    : TEXCOORD2;
    float3 v_world_bitangent  : TEXCOORD3;
    float2 v_uv               : TEXCOORD4;
    float4 v_color            : TEXCOORD5;
    float3 v_view_dir         : TEXCOORD6;
    float4 v_light_space_pos  : TEXCOORD7;
    float4 position           : SV_Position;
};

// Unit vector, or `fallback` for a zero/non-finite input (normalize(0) is
// undefined). The length bound is scale-independent: any finite non-zero length
// divides to a unit vector. 3.4028235e38 is f32::MAX.
float3 safe_normalize(float3 v, float3 fallback)
{
    float len = length(v);
    return (len > 0.0 && len <= 3.4028235e38) ? v / len : fallback;
}

// Bone index clamped to u_bones[128] in float space BEFORE the int conversion:
// the int conversion of NaN or an out-of-range float is undefined, so clamping
// the converted value would be too late. NaN fails the comparison and becomes
// 0, +inf saturates at 127.
int bone_index(float x)
{
    return (int)((x > 0.0) ? min(x, 127.0) : 0.0);
}

// Bone weight clamped to [0, 1] in float space, for the same reason: NaN fails
// the comparison and becomes 0, +inf saturates at 1, and a negative weight
// cannot subtract from the skin matrix. Finite weights in range are unchanged.
float bone_weight(float x)
{
    return (x > 0.0) ? min(x, 1.0) : 0.0;
}

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    float4 local_pos = float4(input.in_position, 1.0);
    float3 local_normal = input.in_normal;
    float3 local_tangent = input.in_tangent;
    float3 local_bitangent = input.in_bitangent;

    if (u_is_skinned == 1)
    {
        // u_bones has 128 entries: an unclamped index is undefined behaviour.
        int i0 = bone_index(input.in_bone_indices.x);
        int i1 = bone_index(input.in_bone_indices.y);
        int i2 = bone_index(input.in_bone_indices.z);
        int i3 = bone_index(input.in_bone_indices.w);

        float w0 = bone_weight(input.in_bone_weights.x);
        float w1 = bone_weight(input.in_bone_weights.y);
        float w2 = bone_weight(input.in_bone_weights.z);
        float w3 = bone_weight(input.in_bone_weights.w);
        float total = w0 + w1 + w2 + w3;
        // One weight policy on every skinning path (this program, the deferred
        // G-buffer and the software reference): sanitise each weight, then
        // renormalise the four into a convex combination. A vertex with no
        // usable weight keeps its bind pose instead of collapsing onto the
        // origin. Weights that already sum to exactly one are unchanged
        // (x / 1.0 is exact), so a well-formed asset skins as before.
        if (total > 0.0)
        {
            float4x4 skin_mat = (w0 / total) * u_bones[i0]
                              + (w1 / total) * u_bones[i1]
                              + (w2 / total) * u_bones[i2]
                              + (w3 / total) * u_bones[i3];

            local_pos = mul(skin_mat, local_pos);
            float3x3 skin_rot = (float3x3)skin_mat;
            local_normal = mul(skin_rot, local_normal);
            local_tangent = mul(skin_rot, local_tangent);
            local_bitangent = mul(skin_rot, local_bitangent);
        }
    }

    float4 world_pos = mul(u_model, local_pos);
    output.v_world_pos = world_pos.xyz;

    float3x3 norm_mat = (float3x3)u_model;
    output.v_world_normal = safe_normalize(mul(norm_mat, local_normal), float3(0.0, 1.0, 0.0));
    output.v_world_tangent = safe_normalize(mul(norm_mat, local_tangent), float3(1.0, 0.0, 0.0));
    output.v_world_bitangent = safe_normalize(mul(norm_mat, local_bitangent), float3(0.0, 0.0, 1.0));

    output.v_uv = input.in_uv0;
    output.v_color = input.in_color;
    output.v_view_dir = safe_normalize(u_cam_pos - world_pos.xyz, float3(0.0, 0.0, 1.0));
    output.v_light_space_pos = mul(u_light_space_matrix, world_pos);

    output.position = mul(u_proj, mul(u_view, world_pos));
    return output;
}
