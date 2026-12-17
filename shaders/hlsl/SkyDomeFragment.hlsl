// SkyDomeFragment.hlsl — HLSL port of SKY_DOME_FRAGMENT_SHADER
// (crates/render/src/shader.rs). Three environment modes: 0 = Los Santos golden
// hour (Rayleigh gradient + sun disc), 1 = North Yankton blizzard, 2 = bank
// vault interior.
//
// Port notes:
//   * Uniform lifetime: the GLSL declares u_sun_dir / u_sun_color / u_env_mode
//     as loose uniforms; HLSL puts them in a cbuffer, so the generated GLSL
//     addresses them as `SkyParams.u_sun_dir`. Uploads must use the
//     block-qualified name (see shaders/README.md trap 3).
//   * Every `pow` here takes a non-negative base (smoothstep output, clamp
//     output, or cos_sun guarded by `if (cos_sun > 0.0)`), so the HLSL and GLSL
//     results agree; do not "simplify" away those guards, because pow with a
//     negative base is NaN in both languages and the guard is the only thing
//     keeping the fragment finite.
//   * The early `return`s are kept as early returns. dxc will flatten them into
//     a single expression chain, which is fine for the maths but makes the
//     generated GLSL much harder to read than the HLSL — that is a review
//     signal, not a correctness problem.

// HLSL registers are per stage, but a GL uniform block's binding point is
// program-global: the sky-dome vertex and fragment stages are linked into ONE
// program, so this block must not claim the vertex block's point.
// register(b1) is what makes spirv-cross emit layout(binding = 1).
cbuffer SkyParams : register(b1)
{
    float3 u_sun_dir;
    float3 u_sun_color;
    int    u_env_mode; // 0 = golden hour, 1 = blizzard, 2 = vault interior
    float  _sky_pad0;  // keeps the cbuffer a multiple of 16 bytes for D3D packing
};

struct PSInput
{
    float3 v_ray_dir : TEXCOORD0;
};

float3 ACESFilm(float3 x)
{
    float a = 2.51;
    float b = 0.03;
    float c = 2.43;
    float d = 0.59;
    float e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);
}

float4 PSMain(PSInput input) : SV_Target
{
    float3 dir = normalize(input.v_ray_dir);
    float y = dir.y;

    if (u_env_mode == 1)
    {
        // North Yankton winter blizzard: cold, overcast, dense pale grey haze.
        float3 zenith_blizzard  = float3(0.58, 0.64, 0.72);
        float3 horizon_blizzard = float3(0.85, 0.88, 0.92);
        float3 ground_blizzard  = float3(0.78, 0.80, 0.84);

        float3 sky = (y > 0.0)
            ? lerp(horizon_blizzard, zenith_blizzard, pow(clamp(y, 0.0, 1.0), 0.6))
            : lerp(horizon_blizzard, ground_blizzard, clamp(-y * 2.0, 0.0, 1.0));

        // Diffuse weak sun through the blizzard cloud deck.
        float cos_sun = dot(dir, normalize(u_sun_dir));
        if (cos_sun > 0.0)
        {
            float halo = pow(cos_sun, 4.0) * 0.35 + pow(cos_sun, 16.0) * 0.50;
            sky += u_sun_color * halo * 0.4;
        }

        sky = ACESFilm(sky);
        sky = pow(sky, float3(1.0 / 2.2, 1.0 / 2.2, 1.0 / 2.2));
        return float4(sky, 1.0);
    }
    else if (u_env_mode == 2)
    {
        // Bank vault interior: dark enclosed concrete and steel ceiling.
        float3 vault_dark = float3(0.04, 0.04, 0.05);
        return float4(vault_dark, 1.0);
    }

    // Atmospheric Rayleigh scattering gradient (Los Santos golden hour).
    float3 zenith_color = float3(0.04, 0.08, 0.22);
    float3 upper_sky    = float3(0.12, 0.18, 0.36);
    float3 mid_sky      = float3(0.48, 0.26, 0.40);
    float3 sunset_glow  = float3(0.96, 0.52, 0.22);
    float3 horizon_rim  = float3(0.85, 0.30, 0.16);

    float3 sky;
    if (y > 0.0)
    {
        float t1 = smoothstep(0.0, 0.12, y);
        float t2 = smoothstep(0.12, 0.40, y);
        float t3 = smoothstep(0.40, 1.0, y);

        sky = lerp(horizon_rim, sunset_glow, t1);
        sky = lerp(sky, mid_sky, t2);
        sky = lerp(sky, upper_sky, t3);
        sky = lerp(sky, zenith_color, smoothstep(0.6, 1.0, y));
    }
    else
    {
        sky = lerp(horizon_rim, float3(0.06, 0.05, 0.07), smoothstep(0.0, -0.3, y));
    }

    // Glowing sun disc and Mie scattering aureole.
    float cos_sun = dot(dir, normalize(u_sun_dir));
    if (cos_sun > 0.0)
    {
        float halo = pow(cos_sun, 16.0) * 0.85 + pow(cos_sun, 64.0) * 1.6;
        float sun_disc = smoothstep(0.9982, 0.9996, cos_sun) * 12.0;
        float3 sun_radiance = u_sun_color * (halo + sun_disc);
        sky += sun_radiance;
    }

    sky = ACESFilm(sky);
    sky = pow(sky, float3(1.0 / 2.2, 1.0 / 2.2, 1.0 / 2.2));

    return float4(sky, 1.0);
}
