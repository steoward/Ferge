// PbrSimpleVertex.hlsl - HLSL port of PBR_VERTEX_SHADER
// (crates/render/src/shader.rs), the simple forward PBR vertex stage: the
// model / view / projection transforms, the model-matrix normal basis, and the
// world-space view vector handed to PbrFragment.
//
// This is the vertex half of the PBR_VERTEX_SHADER + PBR_FRAGMENT_SHADER pair;
// PbrFragment is the already-ported fragment half. The seven varyings are
// declared in the original order so the pair links by location and type
// (TEXCOORD0..6), which is all that survives the lowering (shaders/README.md
// trap 7).
//
// Faithfulness notes:
//   * Every attribute slot is stated with [[vk::location(n)]] (trap 1); the
//     slots are the GLSL `layout(location = ...)` values. `in_tangent` is a
//     vec4 in the original and only its `.xyz` is read, so the HLSL input stays
//     float4 too.
//   * `column_major` + `mul(M, v)` is the correct lowering of the GLSL
//     column-major `M * v` (trap 2). The position product keeps the nesting of
//     the modern PBR vertex port, `mul(u_proj, mul(u_view, world_pos))`.
//   * `mat3(u_model)` is the upper-left 3x3, spelled `(float3x3)u_model`; the
//     normal, tangent and bitangent all go through that one basis.
//   * The cbuffer sits on register(b1), not b0: PbrFragmentParams already owns
//     binding point 0 in the linked program, and a GL uniform block's binding
//     point is program-global, so two blocks on one point alias or fail the
//     link (see shipped.rs's binding-separation pins).
//   * `normalize` is kept as-is; the original has no zero-length guard here.

cbuffer PbrSimpleVertexParams : register(b1)
{
    column_major float4x4 u_model;
    column_major float4x4 u_view;
    column_major float4x4 u_proj;
    float3 u_cam_pos;
};

struct VSInput
{
    [[vk::location(0)]] float3 in_position  : POSITION;
    [[vk::location(1)]] float3 in_normal    : NORMAL;
    [[vk::location(2)]] float4 in_color     : COLOR;
    [[vk::location(3)]] float2 in_uv0       : TEXCOORD0;
    [[vk::location(4)]] float4 in_tangent   : TANGENT;
    [[vk::location(5)]] float3 in_bitangent : BITANGENT;
};

// TEXCOORD0..6 in the original declaration order: the fragment half's inputs.
struct VSOutput
{
    float3 v_world_pos    : TEXCOORD0;
    float3 v_world_normal : TEXCOORD1;
    float2 v_uv           : TEXCOORD2;
    float4 v_color        : TEXCOORD3;
    float3 v_view_dir     : TEXCOORD4;
    float3 v_tangent      : TEXCOORD5;
    float3 v_bitangent    : TEXCOORD6;
    float4 position       : SV_Position;
};

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    float4 world_pos = mul(u_model, float4(input.in_position, 1.0));
    output.v_world_pos = world_pos.xyz;

    float3x3 normal_matrix = (float3x3)u_model;
    output.v_world_normal = normalize(mul(normal_matrix, input.in_normal));
    output.v_tangent = normalize(mul(normal_matrix, input.in_tangent.xyz));
    output.v_bitangent = normalize(mul(normal_matrix, input.in_bitangent));

    output.v_uv = input.in_uv0;
    output.v_color = input.in_color;
    output.v_view_dir = normalize(u_cam_pos - world_pos.xyz);

    output.position = mul(u_proj, mul(u_view, world_pos));
    return output;
}
