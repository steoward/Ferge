// DownsampleFragment.hlsl — HLSL port of DOWNSAMPLE_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the 2x2 box downsample used by the bloom
// chain.
//
// Port notes, and the reason this shader was chosen as the fifth port:
//   * It is the first port that samples a texture, so it exercises the
//     Texture2D + SamplerState split. GLSL has a single `sampler2D` that binds
//     both; SPIR-V keeps them separate and spirv-cross has to recombine them,
//     which produces a *renamed* combined sampler in the generated GLSL
//     (`SPIRV_Cross_Combined<texture><sampler>`). The engine binds samplers by
//     name, so that rename is a live wiring hazard — see shaders/README.md
//     trap 5.
//   * u_texel is a vec2 uniform in the same cbuffer as nothing else, which
//     keeps std140 packing trivial here.
//   * The four taps are written in the same order and with the same 0.25 factor
//     as the GLSL: floating-point addition is not associative, so summing in a
//     different order changes the last bits and would break a strict
//     comparison even though it "looks" identical.

cbuffer DownsampleParams : register(b0)
{
    float2 u_texel;
    float2 _downsample_pad0; // 16-byte multiples for D3D packing
};

Texture2D<float4>    u_source         : register(t0);
SamplerState         u_source_sampler : register(s0);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

float4 PSMain(PSInput input) : SV_Target
{
    float3 color = 0.25 * (
        u_source.Sample(u_source_sampler, input.v_uv + u_texel * float2(-0.5, -0.5)).rgb +
        u_source.Sample(u_source_sampler, input.v_uv + u_texel * float2( 0.5, -0.5)).rgb +
        u_source.Sample(u_source_sampler, input.v_uv + u_texel * float2(-0.5,  0.5)).rgb +
        u_source.Sample(u_source_sampler, input.v_uv + u_texel * float2( 0.5,  0.5)).rgb);
    return float4(color, 1.0);
}
