// PostFragment.hlsl - HLSL port of POST_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the composite that adds the two bloom
// mips to the HDR colour, tone-maps with Reinhard, applies gamma and carries
// the source alpha through.
//
// Port notes:
//   * No cbuffer: the Rust source has no uniforms besides its three samplers,
//     so the interface is exactly three Texture2D/SamplerState pairs and the
//     v_uv varying. Nothing to pack.
//   * u_hdr is sampled twice in the GLSL (once for .rgb, once for .a). The two
//     samples are written out separately here to keep the port line-for-line
//     diffable against the source; dxc may fold them.
//   * The Reinhard denominator is written as `color + float3(1.0, 1.0, 1.0)`
//     because GLSL's `color + vec3(1.0)` is a vector add, not a scalar one.
//   * pow() takes a vector exponent in the GLSL, so the HLSL spells all three
//     components. Keep it a vector: pow(float3, float) would splat the scalar
//     and lower differently.

Texture2D<float4>   u_hdr                : register(t0);
SamplerState        u_hdr_sampler        : register(s0);
Texture2D<float4>   u_bloom_half         : register(t1);
SamplerState        u_bloom_half_sampler : register(s1);
Texture2D<float4>   u_bloom_quarter      : register(t2);
SamplerState        u_bloom_quarter_sampler : register(s2);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

float4 PSMain(PSInput input) : SV_Target
{
    float3 color = u_hdr.Sample(u_hdr_sampler, input.v_uv).rgb
        + 0.6 * u_bloom_half.Sample(u_bloom_half_sampler, input.v_uv).rgb
        + 0.6 * u_bloom_quarter.Sample(u_bloom_quarter_sampler, input.v_uv).rgb;
    float alpha = u_hdr.Sample(u_hdr_sampler, input.v_uv).a;
    color = color / (color + float3(1.0, 1.0, 1.0));
    color = pow(color, float3(1.0 / 2.2, 1.0 / 2.2, 1.0 / 2.2));
    return float4(color, alpha);
}
