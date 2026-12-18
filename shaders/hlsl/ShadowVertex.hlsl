// ShadowVertex.hlsl — HLSL port of SHADOW_VERTEX (crates/render/src/gpu_deferred.rs),
// the depth-only shadow-map vertex stage shared by the directional and point
// shadow programs. Kept deliberately identical in structure to the GLSL
// original so the two can be diffed by eye.
//
// Port notes:
//   * `column_major` matrices: the GLSL original multiplies
//     u_light_mvp * u_model * vec4(in_position, 1.0), i.e. column-major
//     column-vector maths. HLSL defaults to row-major, so the qualifier is
//     load-bearing and must not be removed.
//   * `mul(M, v)` with column-major M is exactly GLSL's `M * v`. The order
//     Light -> Model -> Clip mirrors the original expression left to right;
//     spirv-cross prints the product back with the vector on the left
//     (shaders/README.md trap 2), which is the same maths.
//   * Attribute slot 0 only, annotated explicitly: HLSL has no attribute slots
//     and dxc would otherwise assign by declaration order (trap 1).
//   * This pins the base constant only. `shadow_vertex_instanced()` derives the
//     instanced variant from it by string replacement, so the base literal is
//     the text this port mirrors.

cbuffer ShadowFrame : register(b0)
{
    column_major float4x4 u_light_mvp;
    column_major float4x4 u_model;
};

struct VSInput
{
    [[vk::location(0)]] float3 in_position : POSITION;
};

struct VSOutput
{
    float4 position : SV_Position;
};

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    // GLSL: gl_Position = u_light_mvp * u_model * vec4(in_position, 1.0);
    output.position = mul(u_light_mvp, mul(u_model, float4(input.in_position, 1.0)));
    return output;
}
