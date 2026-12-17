// TaaFragment.hlsl - HLSL port of TAA_FRAGMENT (crates/render/src/gpu_deferred.rs),
// the temporal resolve: reprojects last frame's colour through the previous
// view-projection, rejects history whose previous world position no longer
// matches (moving objects, disocclusions), and clamps the rest to the current
// 3x3 neighbourhood so it cannot ghost. Non-finite colours are sanitised so one
// NaN can never enter the history.
//
// Port notes, and why this shader was chosen as the seventh port:
//   * It is the first port with MORE THAN ONE fragment output: the original
//     writes gl_FragData[0] (resolved HDR colour) and gl_FragData[1] (world
//     position saved for next frame's rejection test). HLSL spells that as two
//     SV_Target members of the return struct; spirv-cross lowers them to two
//     `layout(location = N) out` variables, so attachment order becomes an
//     explicit location instead of an implicit gl_FragData index.
//   * It is the first port that samples several textures (four: current,
//     history, position, previous position), so the combined-sampler rename
//     (shaders/README.md trap 5) is exercised four times in one golden and the
//     register pairing tN/sN is what the interface pin reconstructs.
//   * It is the first port with loops (the 3x3 neighbourhood) nested inside
//     branches, and the first fragment port with a matrix uniform.
//   * bool3 helpers are kept in their GLSL shape: `all(equal(c, c))` becomes
//     `all(c == c)` and `all(lessThan(abs(c), vec3(1.0e30)))` becomes
//     `all(abs(c) < float3(...))`; both are component-wise comparisons in HLSL
//     and lower to the same SPIR-V.
//   * The struct field order for SV_Target0/SV_Target1 is the attachment order.
//     Do not reorder the members: location 0 is the resolved colour and
//     location 1 is the position buffer the next frame reads.

cbuffer TaaParams : register(b0)
{
    column_major float4x4 u_prev_view_proj;
    float2 u_inv_resolution;
    float  u_history_weight;
    // No explicit pad: the payload is 64 + 8 + 4 = 76 bytes and std140 rounds
    // the block up to 80, which is exactly what D3D packing does too.
};

Texture2D<float4> u_current          : register(t0);
SamplerState      u_current_sampler  : register(s0);
Texture2D<float4> u_history          : register(t1);
SamplerState      u_history_sampler  : register(s1);
Texture2D<float4> u_position         : register(t2);
SamplerState      u_position_sampler : register(s2);
Texture2D<float4> u_prev_position    : register(t3);
SamplerState      u_prev_position_sampler : register(s3);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

struct PSOutput
{
    float4 color         : SV_Target0;
    float4 next_position : SV_Target1;
};

// GLSL 1.30 has no isnan; a value is finite when it equals itself and stays
// far below the half-float ceiling. Same test, same ceiling as the original.
bool finite3(float3 c)
{
    return all(c == c) && all(abs(c) < float3(1.0e30, 1.0e30, 1.0e30));
}

// Rejects NaN/Inf and clamps into the finite half-float range so the
// RGBA16F history can neither poison nor saturate.
float3 sanitize3(float3 c, float3 fallback)
{
    return finite3(c)
        ? clamp(c, float3(0.0, 0.0, 0.0), float3(60000.0, 60000.0, 60000.0))
        : fallback;
}

// The world-position attachment is RGBA32F, so it only needs the non-finite
// guard: clamping it to the HDR colour range would fold every negative world
// coordinate to zero, and the next frame's rejection test would then discard
// valid history for every pixel with a negative x/y/z.
float3 sanitize_position3(float3 p)
{
    return finite3(p)
        ? clamp(p, float3(-60000.0, -60000.0, -60000.0), float3(60000.0, 60000.0, 60000.0))
        : float3(0.0, 0.0, 0.0);
}

PSOutput PSMain(PSInput input)
{
    PSOutput output;

    float4 position4 = u_position.Sample(u_position_sampler, input.v_uv);
    float4 current4 = u_current.Sample(u_current_sampler, input.v_uv);
    float3 current = sanitize3(current4.rgb, float3(0.0, 0.0, 0.0));

    // Axis-aligned neighbourhood box of the current frame. Non-finite
    // neighbours are replaced by the centre so min/max stay defined.
    float3 lo = current;
    float3 hi = current;
    for (int y = -1; y <= 1; y++)
    {
        for (int x = -1; x <= 1; x++)
        {
            float3 neighbor = sanitize3(
                u_current.Sample(
                    u_current_sampler,
                    input.v_uv + float2(x, y) * u_inv_resolution).rgb,
                current);
            lo = min(lo, neighbor);
            hi = max(hi, neighbor);
        }
    }

    float3 resolved = current;
    if (position4.a >= 0.5 && u_history_weight > 0.0 && finite3(position4.xyz))
    {
        float4 clip = mul(u_prev_view_proj, float4(position4.xyz, 1.0));
        if (clip.w > 0.0)
        {
            float2 prev_uv = clip.xy / clip.w * 0.5 + 0.5;
            if (prev_uv.x >= 0.0 && prev_uv.x <= 1.0 && prev_uv.y >= 0.0 && prev_uv.y <= 1.0)
            {
                // Depth-relative rejection: the previous frame's surface at the
                // reprojected pixel must be the same world point. The tolerance
                // covers one or two texel footprints (nearest-neighbour history
                // lookup plus sub-pixel jitter), while moving objects and
                // disocclusions are metres away.
                float4 previous = u_prev_position.Sample(u_prev_position_sampler, prev_uv);
                float tolerance = max(0.05, 0.02 * clip.w);
                if (previous.a >= 0.5
                    && finite3(previous.xyz)
                    && length(previous.xyz - position4.xyz) <= tolerance)
                {
                    float3 history = sanitize3(
                        u_history.Sample(u_history_sampler, prev_uv).rgb, current);
                    resolved = lerp(current, clamp(history, lo, hi), u_history_weight);
                }
            }
        }
    }

    // gl_FragData[0] and [1], in attachment order.
    output.color = float4(sanitize3(resolved, current), current4.a);
    output.next_position = float4(sanitize_position3(position4.xyz), position4.a);
    return output;
}
