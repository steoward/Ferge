// FxaaFragment.hlsl - HLSL port of FXAA_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the spatial anti-aliasing pass that runs
// over the tone-mapped LDR image when TAA is off.
//
// Port notes, and why this shader was chosen as the tenth port:
//   * It is the first post-processing port with NO vertex attributes at all:
//     the only input is the fullscreen-quad UV varying, so the interface is one
//     `layout(location = 0) in vec2` (QuadVertex's TEXCOORD0) and nothing else.
//   * It is the first port whose fragment stage BRANCHES on the sampled result
//     and selects between two complete output colours: the neighbour-only edge
//     test `hi - lo > 0.12` either blends the 3x3 cross or passes the centre
//     through unchanged. Keep the threshold literal and the branch shape as
//     written; the golden pins the lowered form.
//   * Five taps of the SAME texture (centre plus the four neighbours) still
//     produce exactly one combined sampler, so the t0/s0 pairing is one line
//     for `hlsl_texture_sampler_pairs`, not five.
//   * `luma` stays a helper function like the original; dxc inlines it.
//   * min/max are lowered NaN-aware (shaders/README.md trap 4): the chain over
//     sampled luma is exactly the case where GLSL's implementation-defined
//     max(NaN, y) and HLSL's fmax can disagree. This port is
//     interface-equivalent, not NaN-equivalent.

cbuffer FxaaParams : register(b0)
{
    float2 u_inv_resolution;
    // No explicit pad: std140 rounds the block up to the largest member
    // alignment, which is 8 for a single vec2, so the block is 8 bytes. (A D3D
    // constant buffer would round to 16, but this source is compiled to
    // SPIR-V/GLSL std140, not to a D3D cbuffer.)
};

Texture2D<float4>    u_source         : register(t0);
SamplerState         u_source_sampler : register(s0);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

float luma(float3 color)
{
    return dot(color, float3(0.2126, 0.7152, 0.0722));
}

float4 PSMain(PSInput input) : SV_Target
{
    float4 center = u_source.Sample(u_source_sampler, input.v_uv);
    float3 left  = u_source.Sample(u_source_sampler, input.v_uv - float2(u_inv_resolution.x, 0.0)).rgb;
    float3 right = u_source.Sample(u_source_sampler, input.v_uv + float2(u_inv_resolution.x, 0.0)).rgb;
    float3 up    = u_source.Sample(u_source_sampler, input.v_uv - float2(0.0, u_inv_resolution.y)).rgb;
    float3 down  = u_source.Sample(u_source_sampler, input.v_uv + float2(0.0, u_inv_resolution.y)).rgb;
    float lo = min(min(luma(left), luma(right)), min(luma(up), luma(down)));
    float hi = max(max(luma(left), luma(right)), max(luma(up), luma(down)));
    // Assigned in both arms, not returned early: the original GLSL does the
    // same, and an early return lowers to a do/while(false) with
    // "unreachable workaround" breaks instead of the plain if/else below.
    float4 color;
    if (hi - lo > 0.12)
    {
        color = float4((left + right + up + down + center.rgb) * 0.2, center.a);
    }
    else
    {
        color = center;
    }
    return color;
}
