// BrightFragment.hlsl - HLSL port of BRIGHT_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the bloom bright-pass that keeps only
// the part of the HDR colour above unit luma.
//
// Port notes:
//   * One Texture2D/SamplerState pair and no cbuffer: the Rust source declares
//     exactly `u_source` and the v_uv varying, so there is nothing to pack and
//     the combined sampler is renamed by spirv-cross (shaders/README.md trap 5).
//   * The luma weights are the GLSL literals, in the same order: dot() is a
//     sum of products, so reordering the components changes the last bits.
//   * The branch is kept a ternary exactly as in the GLSL. HLSL evaluates only
//     the taken side, so the `(luma - 1.0) / luma` division is never reached
//     with luma <= 1.0 - the same guard the source relies on.

Texture2D<float4>   u_source         : register(t0);
SamplerState        u_source_sampler : register(s0);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

float4 PSMain(PSInput input) : SV_Target
{
    float3 color = u_source.Sample(u_source_sampler, input.v_uv).rgb;
    float luma = dot(color, float3(0.2126, 0.7152, 0.0722));
    float3 bright = (luma > 1.0) ? color * ((luma - 1.0) / luma) : float3(0.0, 0.0, 0.0);
    return float4(bright, 1.0);
}
