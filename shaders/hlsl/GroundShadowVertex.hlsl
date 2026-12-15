// GroundShadowVertex.hlsl — HLSL port of GROUND_SHADOW_VERTEX_SHADER
// (crates/render/src/shader.rs). Kept deliberately identical in structure to the
// GLSL original so the two can be diffed by eye.
//
// Conventions that make this a *port* and not a rewrite:
//   * `column_major` matrices: the GLSL original multiplies u_proj * u_view *
//     u_model * v, i.e. column-major column-vector maths. HLSL defaults to
//     row-major, so the qualifier is load-bearing and must not be removed.
//   * `mul(M, v)` with column-major M is exactly GLSL's `M * v`. The order
//     World -> View -> Clip mirrors the original expression left to right.
//   * Attribute slots: the engine's VBO binds in_position at location 0 and
//     in_uv0 at location 3 (see the `layout(location = ...)` lines in the GLSL).
//     The slot is stated here with [[vk::location(n)]]; without it spirv-cross
//     derives locations from the ORDER of the struct members and the UV lands at
//     location 1, which compiles, validates and renders wrong. The annotation,
//     not the member order, is the authoritative mapping here.

cbuffer GroundShadowFrame : register(b0)
{
    column_major float4x4 u_model;
    column_major float4x4 u_view;
    column_major float4x4 u_proj;
};

// HLSL has no attribute slots, so dxc would hand out locations 0,1,2... in
// declaration order — but this engine's VBO feeds uv0 at location 3 (see the
// GLSL's `layout(location = 3)`). The Vulkan-specific [[vk::location(n)]]
// annotation is the only way to state that explicitly; without it the port
// silently binds the wrong buffer to the wrong attribute.
struct VSInput
{
    [[vk::location(0)]] float3 in_position : POSITION;
    [[vk::location(3)]] float2 in_uv0      : TEXCOORD0;
};

struct VSOutput
{
    float2 v_local_uv : TEXCOORD0;
    float4 position   : SV_Position;
};

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    // GLSL: v_local_uv = in_uv0 * 2.0 - 1.0;
    output.v_local_uv = input.in_uv0 * 2.0 - 1.0;
    // GLSL: gl_Position = u_proj * u_view * u_model * vec4(in_position, 1.0);
    float4 world_pos = mul(u_model, float4(input.in_position, 1.0));
    float4 view_pos  = mul(u_view, world_pos);
    output.position  = mul(u_proj, view_pos);
    return output;
}
