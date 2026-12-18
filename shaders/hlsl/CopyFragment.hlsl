// CopyFragment.hlsl - HLSL port of COPY_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the pass-through of the LDR target used
// when TAA already anti-aliased the image and FXAA would only blur it again.
//
// Port notes:
//   * The smallest shipped program: one Texture2D/SamplerState pair, the v_uv
//     varying and no cbuffer. The GLSL `texture(u_source, v_uv)` is a plain
//     sample, so the HLSL is a bare `Sample` on the varying with no arithmetic
//     to preserve.
//   * The pair still becomes a renamed combined sampler in the golden
//     (shaders/README.md trap 5), which is why the port keeps both variables.

Texture2D<float4>   u_source         : register(t0);
SamplerState        u_source_sampler : register(s0);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

float4 PSMain(PSInput input) : SV_Target
{
    return u_source.Sample(u_source_sampler, input.v_uv);
}
