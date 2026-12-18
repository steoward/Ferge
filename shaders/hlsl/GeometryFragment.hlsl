// GeometryFragment.hlsl - HLSL port of GEOMETRY_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the G-buffer geometry fragment stage:
// albedo (+ detail), normal (+ normal map, + wrinkle), roughness/metallic from
// the surface map, and the four render targets the deferred lighting and TAA
// passes consume (albedo-roughness, normal-metallic, world position, motion
// vector).
//
// Faithfulness notes:
//   * This port mirrors the ASSEMBLED program, `geometry_fragment()`: the
//     constant GEOMETRY_FRAGMENT plus the detail/wrinkle declarations
//     `gpu_deferred.rs` injects after `u_surface_map`. The six injected names
//     are what `crates/shader/tests/pipeline.rs` declares as injected when it
//     pins this port against the base literal, because ow-shader cannot call
//     the render-side assembly.
//   * Four render targets: the GLSL writes `gl_FragData[0..3]`; the HLSL
//     returns a struct with SV_Target0..3 (shaders/README.md trap 7). The
//     attachment index now lives only in the semantic, so reordering the
//     members swaps the targets silently.
//   * `gl_FragCoord` is the `SV_Position` input; only .xy is read.
//   * `mat3(T, B, N) * sampled` in GLSL has T, B, N as COLUMNS; HLSL
//     `float3x3(T, B, N)` has them as ROWS, so the vector goes on the LEFT of
//     `mul` to keep `T*x + B*y + N*z` (shaders/README.md trap 10).
//   * `mix` is `lerp`, `fract` is `frac`, `mod` is `fmod`; `texture(x, uv)`
//     becomes `x.Sample(x_sampler, uv)`, and the combined-sampler rename then
//     applies five times (trap 5).
//   * `safe_normalize` keeps the GLSL's exact 1.0e-5 length threshold (not the
//     software path's squared 1e-10), because this port must be diffable
//     against the GLSL text it mirrors.
//   * Every `max`/`min`/`clamp` comes back NaN-aware from dxc (trap 4). This
//     port is interface-equivalent, not NaN-equivalent.
//
// This is INTERFACE equivalence, not pixel equivalence: the seven varyings keep
// their declaration order (TEXCOORD0..6), every original uniform name is a
// cbuffer member, and the five samplers keep registers t0..t4. No GPU parity
// comparison is claimed for this shader.

cbuffer GeometryFragmentParams : register(b0)
{
    // Injected by geometry_fragment(), in the assembled GLSL's order.
    int   u_has_detail;
    int   u_has_wrinkle;
    float2 u_detail_scale;
    float u_wrinkle_strength;
    float2 u_resolution;
    int   u_has_albedo;
    int   u_has_normal;
    int   u_has_surface;
    float u_roughness;
    float u_metallic;
};

Texture2D<float4> u_albedo_map  : register(t0);
SamplerState      u_albedo_map_sampler  : register(s0);
Texture2D<float4> u_normal_map  : register(t1);
SamplerState      u_normal_map_sampler  : register(s1);
Texture2D<float4> u_surface_map : register(t2);
SamplerState      u_surface_map_sampler : register(s2);
Texture2D<float4> u_detail_map  : register(t3);
SamplerState      u_detail_map_sampler  : register(s3);
Texture2D<float4> u_wrinkle_map : register(t4);
SamplerState      u_wrinkle_map_sampler : register(s4);

struct PSInput
{
    float3 v_world     : TEXCOORD0;
    float3 v_normal    : TEXCOORD1;
    float4 v_color     : TEXCOORD2;
    float2 v_uv        : TEXCOORD3;
    float3 v_tangent   : TEXCOORD4;
    float3 v_bitangent : TEXCOORD5;
    // Previous-frame clip position of this fragment's surface point.
    float4 v_prev_clip : TEXCOORD6;
    // gl_FragCoord.
    float4 position    : SV_Position;
};

struct PSOutput
{
    float4 target0 : SV_Target0;
    float4 target1 : SV_Target1;
    float4 target2 : SV_Target2;
    float4 target3 : SV_Target3;
};

// Zero-length vectors (degenerate triangles, opposite tangent frames) would
// make normalize undefined; keep the G-buffer finite instead.
float3 safe_normalize(float3 v)
{
    float len = length(v);
    return len > 1.0e-5 ? v / len : float3(0.0, 0.0, 0.0);
}

// Wrinkle normal, the GLSL twin of crate::deferred::perturb_normal:
//   * the raw normalized tangent/bitangent frame is used when both exist
//     (mirrored/skewed UV frames keep their authored orientation),
//   * a degenerate frame synthesizes an orthonormal basis around the normal
//     with the software path's axis choice,
//   * a fully cancelling blend keeps the pre-wrinkle normal.
// safe_normalize is the twin of the software usable_normalize (same 1e-10
// length-squared threshold); it returns zero instead of an Option, and a zero
// sum stays finite instead of normalizing to NaN.
float3 perturb_wrinkle(float3 base_normal, float3 tangent_in, float3 bitangent_in,
                      float3 wrinkle, float strength)
{
    float3 normal = safe_normalize(base_normal);
    if (dot(normal, normal) < 1.0e-8)
    {
        normal = float3(0.0, 1.0, 0.0);
    }
    wrinkle = clamp(wrinkle, -1.0, 1.0);
    strength = clamp(strength, 0.0, 1.0);
    if (strength <= 0.0 || dot(wrinkle, wrinkle) < 1.0e-8)
    {
        return normal;
    }
    float3 tangent = safe_normalize(tangent_in);
    float3 bitangent = safe_normalize(bitangent_in);
    if (dot(tangent, tangent) < 1.0e-8 || dot(bitangent, bitangent) < 1.0e-8)
    {
        // Degenerate frame: orthogonalize a world axis against the normal
        // rather than trusting a skewed tangent.
        float3 axis = abs(normal.x) < 0.99 ? float3(1.0, 0.0, 0.0) : float3(0.0, 0.0, 1.0);
        tangent = safe_normalize(axis - normal * dot(axis, normal));
        bitangent = safe_normalize(cross(normal, tangent));
    }
    float3 perturbed =
        safe_normalize(tangent * wrinkle.x + bitangent * wrinkle.y + normal * wrinkle.z);
    float3 blended = normal * (1.0 - strength) + perturbed * strength;
    if (dot(blended, blended) < 1.0e-8)
    {
        return normal;
    }
    return safe_normalize(blended);
}

PSOutput PSMain(PSInput input)
{
    PSOutput output;
    float4 albedo = input.v_color;
    if (u_has_albedo == 1)
    {
        float4 sampled = u_albedo_map.Sample(u_albedo_map_sampler, input.v_uv);
        // Texture data is authored in sRGB; the lighting target is linear.
        sampled.rgb = pow(sampled.rgb, float3(2.2, 2.2, 2.2));
        albedo *= sampled;
    }
    if (u_has_detail == 1)
    {
        // Software parity: the detail texel is a clamped multiplier, sampled
        // at the scaled UV, and it only modulates the albedo colour.
        float4 detail = u_detail_map.Sample(u_detail_map_sampler, input.v_uv * u_detail_scale);
        albedo.rgb *= clamp(detail.rgb, 0.0, 1.0);
    }
    float3 normal = safe_normalize(input.v_normal);
    if (u_has_normal == 1)
    {
        float3 sampled = u_normal_map.Sample(u_normal_map_sampler, input.v_uv).rgb * 2.0 - 1.0;
        // GLSL mat3(...) has the vectors as COLUMNS; the HLSL constructor is
        // row-major, so the vector goes on the left of mul (trap 10).
        float3x3 tbn = float3x3(safe_normalize(input.v_tangent), safe_normalize(input.v_bitangent), normal);
        normal = safe_normalize(mul(sampled, tbn));
    }
    if (u_has_wrinkle == 1)
    {
        // Same scaled UV as the detail fetch above: the software
        // DetailBinding::sample resolves one coordinate for both maps.
        //
        // Byte-texture decode: the wrinkle map is a tangent-space normal map,
        // so its texels are encoded 0..1 and decode with *2-1 exactly like
        // u_normal_map above. A constant Vec3/Vec4 property is already authored
        // in that range and passes through undecoded - the same split the Rust
        // path documents.
        float3 wrinkle = u_wrinkle_map.Sample(u_wrinkle_map_sampler, input.v_uv * u_detail_scale).rgb * 2.0 - 1.0;
        normal = perturb_wrinkle(
            normal, input.v_tangent, input.v_bitangent, wrinkle, u_wrinkle_strength);
    }
    float roughness = u_roughness;
    float metallic = u_metallic;
    if (u_has_surface == 1)
    {
        float4 surface = u_surface_map.Sample(u_surface_map_sampler, input.v_uv);
        roughness = clamp(surface.r, 0.05, 1.0);
        metallic = clamp(surface.g, 0.0, 1.0);
    }
    output.target0 = float4(albedo.rgb, roughness);
    output.target1 = float4(normal, metallic);
    output.target2 = float4(input.v_world, 1.0);
    // Motion vector: previous UV minus current UV in pixels, plus the
    // previous-frame clip w (view depth) and a validity flag. The TAA resolve
    // reprojects history with it and rejects on disagreement with the world
    // position. A vertex behind the previous camera has no valid previous
    // pixel; its fragment stores an invalid vector instead of a mirrored one.
    // `w` is also bounded above so an infinite clip position cannot leak into
    // the attachment (NaN fails both comparisons and stays invalid too).
    if (input.v_prev_clip.w > 1.0e-5 && input.v_prev_clip.w < 1.0e30)
    {
        float2 previous_ndc = input.v_prev_clip.xy / input.v_prev_clip.w;
        float2 current_ndc = input.position.xy / u_resolution * 2.0 - 1.0;
        output.target3 = float4(
            (previous_ndc - current_ndc) * 0.5 * u_resolution, input.v_prev_clip.w, 1.0);
    }
    else
    {
        output.target3 = float4(0.0, 0.0, 0.0, 0.0);
    }
    return output;
}
