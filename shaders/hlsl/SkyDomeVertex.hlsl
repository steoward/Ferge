// SkyDomeVertex.hlsl — HLSL port of SKY_DOME_VERTEX_SHADER (crates/render/src/shader.rs).
//
// Port notes:
//   * `gl_Position = pos.xyww` is the sky-dome depth trick. Writing clip z into
//     clip w makes the perspective divide yield z_ndc = w/w = 1, so every dome
//     fragment lands exactly on the far plane and the dome can never occlude
//     scene geometry — the renderer also holds `glDepthMask(0)` across the whole
//     dome draw.
//     The transcription is therefore a plain component swizzle:
//     `float4(pos.xy, pos.w, pos.w)`. This is a *vertex* output, where
//     SV_Position is ordinary clip space (x, y, z, w) — do not "correct" it to
//     the reciprocal-W convention, which applies to SV_Position as a *pixel
//     shader input*. The generated GLSL contains `….xyww` verbatim
//     (`shaders/generated/SkyDomeVertex.glsl`), which is the check that the
//     round trip did not silently change it.
//   * Attribute slot 0 only, and it is annotated explicitly: HLSL has no
//     attribute slots and dxc would otherwise assign by declaration order.

cbuffer SkyFrame : register(b0)
{
    column_major float4x4 u_view_no_trans;
    column_major float4x4 u_proj;
};

struct VSInput
{
    [[vk::location(0)]] float3 in_position : POSITION;
};

struct VSOutput
{
    float3 v_ray_dir : TEXCOORD0;
    float4 position  : SV_Position;
};

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    // GLSL: v_ray_dir = normalize(in_position);
    output.v_ray_dir = normalize(input.in_position);
    // GLSL: vec4 pos = u_proj * u_view_no_trans * vec4(in_position, 1.0);
    float4 pos = mul(u_proj, mul(u_view_no_trans, float4(input.in_position, 1.0)));
    // GLSL: gl_Position = pos.xyww;
    output.position = float4(pos.xy, pos.w, pos.w);
    return output;
}
