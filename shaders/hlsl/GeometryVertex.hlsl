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
//   * The bone weights keep the GLSL's `max(w, 0.0)`, NOT the forward PBR
//     path's clamp to 1: this shader deliberately lets weights above one
//     through, and changing it would change every skinned vertex.
//   * `mat3(m)` keeps the upper-left 3x3, HLSL `(float3x3)m`.
//   * Every attribute slot is stated with [[vk::location(n)]] (trap 1); the
//     slot numbers are the GL program's attribute bindings, not the
//     declaration order. Location 6 is not used by this program.

cbuffer GeometryVertexParams : register(b0)
{
    column_major float4x4 u_mvp;
    column_major float4x4 u_model;
    // Previous frame's view-projection, used only to emit the motion vector
    // (the camera reprojection of this vertex). Unrelated to the TAA resolve's
    // uniform of the same name: this is the geometry program's copy.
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

// The GLSL 1.30 varyings, in declaration order. They are linked by name in the
// Rust pair; after the lowering they carry TEXCOORD0..6, so any pairing with a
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

// Bone index clamped in float space BEFORE the int conversion: GLSL int() of
// NaN or an out-of-range float is undefined. NaN fails the comparison and
// becomes 0, +inf saturates at the limit.
int bone_index(float x, int limit)
{
    return (int)((x > 0.0) ? min(x, (float)limit) : 0.0);
}

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    float4 local_pos = float4(input.in_position, 1.0);
    float3 local_normal = input.in_normal;
    float3 local_tangent = input.in_tangent.xyz;
    float3 local_bitangent = input.in_bitangent;
    if (u_is_skinned == 1)
    {
        // 63/255 are MAX_GPU_BONES/MAX_TEXTURE_BONES - 1; keep in sync.
        int limit = u_use_bone_texture == 1 ? 255 : 63;
        int i0 = bone_index(input.in_bone_indices.x, limit);
        int i1 = bone_index(input.in_bone_indices.y, limit);
        int i2 = bone_index(input.in_bone_indices.z, limit);
        int i3 = bone_index(input.in_bone_indices.w, limit);
        float w0 = max(input.in_bone_weights.x, 0.0);
        float w1 = max(input.in_bone_weights.y, 0.0);
        float w2 = max(input.in_bone_weights.z, 0.0);
        float w3 = max(input.in_bone_weights.w, 0.0);
        float total = w0 + w1 + w2 + w3;
        if (total > 0.0)
        {
            float4x4 skin = w0 * bone_matrix(i0) + w1 * bone_matrix(i1)
                          + w2 * bone_matrix(i2) + w3 * bone_matrix(i3);
            local_pos = mul(skin, float4(input.in_position, 1.0));
            float3x3 rotation = (float3x3)skin;
            local_normal = mul(rotation, input.in_normal);
            local_tangent = mul(rotation, input.in_tangent.xyz);
            local_bitangent = mul(rotation, input.in_bitangent);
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
    // Camera reprojection for the motion vector. The frame carries no previous
    // object transform, so object motion is camera-only for now: this is exact
    // for static geometry under any camera move.
    output.v_prev_clip = mul(mul(u_prev_view_proj, u_model), local_pos);
    return output;
}
