// GeometryVertex.hlsl - HLSL port of GEOMETRY_VERTEX
// (crates/render/src/gpu_deferred.rs), the G-buffer geometry vertex stage the
// deferred district renderer draws every mesh through: model / mvp / previous
// view-projection transforms, the bone palette (uniform array or texture), and
// the seven varyings the G-buffer fragment stage consumes.
//
// Why this shader: it is the first port that skins from a TEXTURE palette -
// `texelFetch` of four bone-matrix columns - beside the uniform array, and the
// first that carries a previous-frame clip position for the motion vector.
//
// Faithfulness notes:
//   * `column_major` matrices with `mul(M, v)` are the correct lowering of the
//     GLSL column-major `M * v` for this engine's uploads (shaders/README.md
//     trap 2). The multiplication ORDER is the original's left-to-right
//     association: `u_mvp * u_model * local` is `mul(mul(u_mvp, u_model), local)`,
//     not `mul(u_mvp, mul(u_model, local))` - float matrix products do not
//     associate and the instanced variant depends on the exact same result.
//     The previous clip position is `u_prev_view_proj * prev_local` with no
//     `u_model`: the host folds the object transform into `u_prev_view_proj`
//     (previous model when the object supplied one, current model otherwise).
//   * `mat4(c0, c1, c2, c3)` in GLSL takes the four texels as COLUMNS; the HLSL
//     `float4x4(...)` constructor takes them as ROWS. `transpose(...)` is the
//     same matrix, and dropping it would skin every vertex with the inverse
//     rotation (shaders/README.md trap 10).
//   * `texelFetch` is `Load`, which takes integer coordinates and needs no
//     sampler. The texture is therefore declared without a SamplerState and
//     spirv-cross names the combined object after its dummy sampler
//     (shaders/README.md trap 11).
//   * The bone index stays a FLOAT attribute clamped in float space BEFORE the
//     int conversion (`bone_index`): the int conversion of NaN or an
//     out-of-range float is undefined, so clamping after the conversion would
//     be too late. Declaring the indices int4 would move the conversion to the
//     input load.
//   * The bone weights follow the one weight policy every skinning path
//     shares: `bone_weight` clamps each weight into [0, 1] in float space
//     (NaN and negatives -> 0), then the four are renormalised into a convex
//     combination. The `total > 0.0` guard keeps the bind pose for a vertex
//     with no usable weight; weights that already sum to one are unchanged
//     (x / 1.0 is exact).
//   * `u_is_skinned` is 0/1/2 (none / current palette / current + previous).
//     The previous palette always lives in the UPPER half of the bone texture
//     at row `PREVIOUS_BONE_PALETTE_ROW + index` (256 here), whatever path the
//     current palette uses, so one draw can read both poses. Keep the offset in
//     sync with the host's PREVIOUS_BONE_PALETTE_ROW.
//   * `mat3(m)` keeps the upper-left 3x3, HLSL `(float3x3)m`.
//   * Every attribute slot is stated with [[vk::location(n)]] (trap 1); the
//     slot numbers are the GL program's attribute bindings, not the
//     declaration order. Location 6 is not used by this program.

cbuffer GeometryVertexParams : register(b0)
{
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
    float4 world_pos = mul(u_model, local_pos);
    output.v_world = world_pos.xyz;
    float3x3 normal_matrix = (float3x3)u_normal_matrix;
    output.v_normal = mul(normal_matrix, local_normal);
    output.v_tangent = mul(normal_matrix, local_tangent);
    output.v_bitangent = mul(normal_matrix, local_bitangent);
    output.v_color = input.in_color;
    output.v_uv = input.in_uv0;
    // `u_mvp` is the view-projection and `u_model` the object transform: the
    // product is formed on the GPU so an instanced draw (which swaps the
    // per-instance matrix into the same place) computes the identical
    // floating-point result.
    output.position = mul(mul(u_mvp, u_model), local_pos);
    // Previous-frame clip position for the motion vector. `u_prev_view_proj`
    // already carries the object transform (host-side), and `prev_local` is
    // the current pose unless the object supplied a previous bone palette.
    output.v_prev_clip = mul(u_prev_view_proj, prev_local);
    return output;
}
