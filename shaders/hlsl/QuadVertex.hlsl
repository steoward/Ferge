// QuadVertex.hlsl — HLSL port of QUAD_VERTEX (crates/render/src/gpu_deferred.rs),
// the fullscreen-quad vertex stage shared by the deferred lighting, bloom and
// post passes.
//
// Port notes:
//   * No uniforms at all; in_position is the only input and it is already in
//     clip space, so this shader is the cheapest possible check that the
//     attribute-location annotation works (see shaders/README.md trap 1).
//   * v_uv = position * 0.5 + 0.5 maps [-1,1] clip space to [0,1] texture
//     space. Keep the constant order exactly as written: 0.5 * position + 0.5
//     is the same value but folds differently, and this port exists to be
//     diffable against the GLSL.

struct VSInput
{
    [[vk::location(0)]] float2 in_position : POSITION;
};

struct VSOutput
{
    float2 v_uv     : TEXCOORD0;
    float4 position : SV_Position;
};

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    output.v_uv = input.in_position * 0.5 + 0.5;
    output.position = float4(input.in_position, 0.0, 1.0);
    return output;
}
