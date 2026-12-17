// PbrFragment.hlsl - HLSL port of PBR_FRAGMENT_SHADER
// (crates/render/src/shader.rs), the forward metallic-roughness PBR fragment
// stage: procedural environment reflection, GGX direct sun + four point
// lights, hemispheric ambient, emissive, fog, ACES tone mapping.
//
// Port notes:
//   * `mix` is written as HLSL `lerp`, `fract` as `frac`, and the two-argument
//     GLSL `atan(y, x)` as `atan2(y, x)` (HLSL's `atan` is one-argument only).
//     The argument order is kept, so the generated GLSL reads `atan(R.z, R.x)`.
//   * `mat3(T, B, N) * sampled` is a GLSL matrix whose COLUMNS are T, B, N. An
//     HLSL `float3x3(T, B, N)` is the transpose: its ROWS are T, B, N. The
//     equivalent product is therefore `mul(sampled, float3x3(T, B, N))` - the
//     vector on the left - and writing `mul(float3x3(T, B, N), sampled)` would
//     silently build the transposed (inverse) frame. See shaders/README.md.
//   * The texture uniforms are interleaved with the scalar flags in the GLSL.
//     HLSL needs the samplers outside the cbuffer, so the cbuffer keeps the
//     original relative order of the remaining members and the five
//     texture/sampler pairs are declared below it in register order t0..t4.
//   * `texture(u_x, uv)` becomes `u_x.Sample(u_x_sampler, uv)`; the combined
//     sampler rename then applies five times (shaders/README.md trap 5).
//   * Every `max`/`min` on a value comes back NaN-aware from dxc (trap 4). This
//     port is interface-equivalent, not NaN-equivalent.
//   * The branch structure (uniform flags, the four-light loop with break and
//     nested ifs, the wrinkle blend with an inner fallback) is copied verbatim;
//     `discard` stays `discard`, as in the ground-shadow port.
//
// This is INTERFACE equivalence, not pixel equivalence: the seven varyings keep
// their declaration order (TEXCOORD0..6, matching PBR_VERTEX_SHADER's outputs by
// location after the lowering renames them), every original uniform name is a
// cbuffer member, and the five samplers keep registers t0..t4. No GPU parity
// comparison is claimed for this shader.

cbuffer PbrFragmentParams : register(b0)
{
    float4 u_base_color;
    float  u_metallic;
    float  u_roughness;
    float3 u_emissive;
    float  u_alpha;
    int    u_has_texture;
    int    u_has_normal_map;
    int    u_has_specular_map;
    int    u_has_detail;
    int    u_has_wrinkle;
    float2 u_detail_scale;
    float  u_wrinkle_strength;

    // Directional Golden Hour Sun Lighting
    float3 u_sun_dir;
    float3 u_sun_color;
    float  u_sun_intensity;
    float3 u_ambient_sky;
    float3 u_ambient_ground;

    // Environment Mode (0 = Los Santos Sunset, 1 = North Yankton Blizzard, 2 = Bank Vault Interior)
    int    u_env_mode;

    // Dynamic Point Lights (Bank Sirens, Thermal Detonation Flash, Headlight Spotlights)
    int    u_num_point_lights;
    float3 u_point_light_pos[4];
    float3 u_point_light_color[4];
    float  u_point_light_intensity[4];
    float  u_point_light_radius[4];

    // Atmospheric Fog & Camera
    float  u_fog_density;
    float3 u_fog_color;
    float3 u_cam_pos;
};

Texture2D<float4> u_albedo_map   : register(t0);
SamplerState      u_albedo_map_sampler   : register(s0);
Texture2D<float4> u_normal_map   : register(t1);
SamplerState      u_normal_map_sampler   : register(s1);
Texture2D<float4> u_specular_map : register(t2);
SamplerState      u_specular_map_sampler : register(s2);
Texture2D<float4> u_detail_map   : register(t3);
SamplerState      u_detail_map_sampler   : register(s3);
Texture2D<float4> u_wrinkle_map  : register(t4);
SamplerState      u_wrinkle_map_sampler  : register(s4);

// The GLSL 1.30 varyings, in declaration order. There are no explicit
// locations in the original (they are linked by name), so TEXCOORD0..6 is the
// declaration order and any fragment/vertex pairing must match by location
// after the lowering renames them (shaders/README.md trap 7).
struct PSInput
{
    float3 v_world_pos    : TEXCOORD0;
    float3 v_world_normal : TEXCOORD1;
    float2 v_uv           : TEXCOORD2;
    float4 v_color        : TEXCOORD3;
    float3 v_view_dir     : TEXCOORD4;
    float3 v_tangent      : TEXCOORD5;
    float3 v_bitangent    : TEXCOORD6;
};

static const float PI = 3.141592653589793;

// Zero-length or non-finite vectors (degenerate triangles, opposite tangent
// frames, poisoned vertex data) would make normalize undefined; keep the
// shading frame finite instead. The upper bound rejects NaN and +inf lengths:
// dividing by an infinite length yields inf/inf = NaN, not a unit vector.
float3 safe_normalize(float3 v)
{
    float len = length(v);
    return (len > 1.0e-5 && len <= 3.4028235e38) ? v / len : float3(0.0, 0.0, 0.0);
}

// Normal Distribution Function: Trowbridge-Reitz GGX
float DistributionGGX(float3 N, float3 H, float roughness)
{
    float a = roughness * roughness;
    float a2 = a * a;
    float NdotH = max(dot(N, H), 0.0);
    float NdotH2 = NdotH * NdotH;

    float num = a2;
    float denom = (NdotH2 * (a2 - 1.0) + 1.0);
    denom = PI * denom * denom;

    return num / max(denom, 0.0000001);
}

// Geometry Function: Schlick-GGX
float GeometrySchlickGGX(float NdotV, float roughness)
{
    float r = (roughness + 1.0);
    float k = (r * r) / 8.0;

    float num = NdotV;
    float denom = NdotV * (1.0 - k) + k;

    return num / max(denom, 0.0000001);
}

// Smith Geometry Term
float GeometrySmith(float3 N, float3 V, float3 L, float roughness)
{
    float NdotV = max(dot(N, V), 0.0);
    float NdotL = max(dot(N, L), 0.0);
    float ggx2 = GeometrySchlickGGX(NdotV, roughness);
    float ggx1 = GeometrySchlickGGX(NdotL, roughness);

    return ggx1 * ggx2;
}

// Fresnel-Schlick
float3 fresnelSchlick(float cosTheta, float3 F0)
{
    return F0 + (1.0 - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

// Roughness-dependent Fresnel for Image-Based Environmental Reflections
float3 fresnelSchlickRoughness(float cosTheta, float3 F0, float roughness)
{
    return F0 + (max(float3(1.0 - roughness, 1.0 - roughness, 1.0 - roughness), F0) - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

// Los Santos Golden Hour & North Yankton Environmental Sky & Skyline Reflection
float3 get_environmental_reflection(float3 R, float roughness)
{
    if (u_env_mode == 1)
    {
        // North Yankton Winter Blizzard: cold overcast sky, icy snow reflections
        float3 blizzard_sky = lerp(float3(0.82, 0.85, 0.90), float3(0.58, 0.65, 0.74), clamp(R.y, 0.0, 1.0));
        float3 snow_ground  = float3(0.75, 0.78, 0.82);
        return lerp(snow_ground, blizzard_sky, smoothstep(-0.1, 0.1, R.y));
    }
    else if (u_env_mode == 2)
    {
        // Bank Vault Interior: dark reinforced concrete & vault steel reflections
        float3 vault_ceiling = float3(0.12, 0.11, 0.10);
        float3 vault_floor   = float3(0.05, 0.05, 0.06);
        return lerp(vault_floor, vault_ceiling, clamp(R.y * 0.5 + 0.5, 0.0, 1.0));
    }

    float elevation = clamp(R.y, 0.0, 1.0);
    float3 sky_zenith  = float3(0.08, 0.14, 0.32);   // Deep celestial twilight
    float3 sky_mid     = float3(0.48, 0.28, 0.42);   // Lavender dusk
    float3 sky_horizon = float3(0.98, 0.58, 0.26);   // Warm sunset amber

    float3 sky_color = lerp(sky_horizon, sky_mid, smoothstep(0.0, 0.3, elevation));
    sky_color = lerp(sky_color, sky_zenith, smoothstep(0.3, 1.0, elevation));

    // Sun reflection highlight
    float3 sun_dir_norm = normalize(u_sun_dir);
    float sun_align = max(dot(R, sun_dir_norm), 0.0);
    float sun_spec_power = lerp(256.0, 8.0, roughness);
    float sun_halo = pow(sun_align, sun_spec_power) * lerp(3.5, 0.5, roughness);
    sky_color += u_sun_color * sun_halo;

    // Procedural skyscraper skyline silhouette reflections along the horizon
    float azimuth = atan2(R.z, R.x);
    float building_height = 0.04 + 0.08 * abs(sin(azimuth * 6.0)) + 0.12 * abs(cos(azimuth * 14.0));
    if (R.y > 0.0 && R.y < building_height)
    {
        float window_grid = step(0.65, frac(azimuth * 32.0)) * step(0.6, frac(R.y * 50.0));
        float3 window_glow = float3(1.8, 1.4, 0.8) * window_grid;
        float3 tower_body = float3(0.05, 0.06, 0.09);
        sky_color = lerp(tower_body + window_glow, sky_color, roughness * 0.7);
    }

    // Ground reflection below horizon (dark tarmac road)
    float3 ground_color = float3(0.08, 0.07, 0.09);
    float3 env = lerp(ground_color, sky_color, smoothstep(-0.15, 0.05, R.y));
    return env;
}

// ACES Filmic Tone Mapping Curve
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
    float3 v_world_pos    = input.v_world_pos;
    float3 v_world_normal = input.v_world_normal;
    float2 v_uv           = input.v_uv;
    float4 v_color        = input.v_color;
    float3 v_view_dir     = input.v_view_dir;
    float3 v_tangent      = input.v_tangent;
    float3 v_bitangent    = input.v_bitangent;

    // 1. Resolve Albedo & Alpha
    float4 tex_color = float4(1.0, 1.0, 1.0, 1.0);
    if (u_has_texture == 1)
    {
        tex_color = u_albedo_map.Sample(u_albedo_map_sampler, v_uv);
    }
    float3 albedo = u_base_color.rgb * v_color.rgb * tex_color.rgb;
    float alpha = u_base_color.a * v_color.a * tex_color.a * u_alpha;

    if (alpha <= 0.01)
    {
        discard;
    }

    // Detail albedo: a clamped multiplier sampled at the scaled UV, matching
    // the deferred software/G-buffer paths.
    if (u_has_detail == 1)
    {
        float4 detail = u_detail_map.Sample(u_detail_map_sampler, v_uv * u_detail_scale);
        albedo *= clamp(detail.rgb, 0.0, 1.0);
    }

    // 2. Normal, View Direction, and Vectors
    float3 N = safe_normalize(v_world_normal);
    if (u_has_normal_map == 1)
    {
        float3 sampled = u_normal_map.Sample(u_normal_map_sampler, v_uv).rgb * 2.0 - 1.0;
        float3 T = safe_normalize(v_tangent);
        float3 B = safe_normalize(v_bitangent);
        // GLSL mat3(T, B, N) has T, B, N as COLUMNS; the HLSL constructor is
        // row-major, so the vector goes on the left of mul to keep the same
        // T * x + B * y + N * z.
        N = safe_normalize(mul(sampled, float3x3(T, B, N)));
    }
    // The pre-wrinkle normal: a fully cancelling blend restores this instead of
    // re-deriving from the raw vertex normal (which would drop the normal map).
    float3 base_normal = N;
    // Wrinkle normal: decoded like a normal map and applied through the raw
    // TBN (tangent/bitangent normalized but never orthogonalized), then blended
    // by strength. The UV is scaled exactly like the software deferred path
    // (DetailBinding::sample), so detail and wrinkle resolve one coordinate.
    if (u_has_wrinkle == 1)
    {
        float3 wrinkle = clamp(u_wrinkle_map.Sample(u_wrinkle_map_sampler, v_uv * u_detail_scale).rgb * 2.0 - 1.0, -1.0, 1.0);
        float3 T = safe_normalize(v_tangent);
        float3 B = safe_normalize(v_bitangent);
        float3 perturbed = safe_normalize(T * wrinkle.x + B * wrinkle.y + N * wrinkle.z);
        float strength = clamp(u_wrinkle_strength, 0.0, 1.0);
        if (strength > 0.0 && dot(perturbed, perturbed) > 1.0e-8)
        {
            float3 blended = N * (1.0 - strength) + perturbed * strength;
            N = safe_normalize(blended);
            // A fully cancelling blend keeps the unperturbed normal.
            if (dot(N, N) < 1.0e-8)
            {
                N = base_normal;
            }
        }
    }
    float3 V = normalize(v_view_dir);
    float3 L = normalize(u_sun_dir);
    float3 H = normalize(V + L);

    float NdotV = max(dot(N, V), 0.0001);
    float NdotL = max(dot(N, L), 0.0);

    // 3. PBR Base Reflectance (F0)
    float3 F0 = lerp(float3(0.04, 0.04, 0.04), albedo, u_metallic);

    // 4. Direct Sun Light Cook-Torrance Microfacet Specular BRDF
    float NDF = DistributionGGX(N, H, u_roughness);
    float G   = GeometrySmith(N, V, L, u_roughness);
    float3 F  = fresnelSchlick(max(dot(H, V), 0.0), F0);

    float3 numerator    = NDF * G * F;
    float denominator = 4.0 * NdotV * NdotL + 0.0001;
    float3 specular     = numerator / denominator;
    if (u_has_specular_map == 1)
    {
        specular *= u_specular_map.Sample(u_specular_map_sampler, v_uv).r;
    }

    float3 kS = F;
    float3 kD = (float3(1.0, 1.0, 1.0) - kS) * (1.0 - u_metallic);

    float3 sun_radiance = u_sun_color * u_sun_intensity;
    float3 Lo = (kD * albedo / PI + specular) * sun_radiance * NdotL;

    // 4b. Dynamic Point Lights (Bank Sirens, Thermal Detonations, Headlight Cones)
    for (int i = 0; i < 4; i++)
    {
        if (i >= u_num_point_lights) break;
        float3 light_vec = u_point_light_pos[i] - v_world_pos;
        float d = length(light_vec);
        float radius = u_point_light_radius[i];
        if (d < radius && d > 0.0001)
        {
            float3 Lp = normalize(light_vec);
            float3 Hp = normalize(V + Lp);
            float NdotLp = max(dot(N, Lp), 0.0);
            if (NdotLp > 0.0)
            {
                float atten = clamp(1.0 - pow(d / radius, 4.0), 0.0, 1.0);
                atten = (atten * atten) / (d * d + 1.0);

                float NDF_p = DistributionGGX(N, Hp, u_roughness);
                float G_p   = GeometrySmith(N, V, Lp, u_roughness);
                float3 F_p  = fresnelSchlick(max(dot(Hp, V), 0.0), F0);

                float3 spec_p = (NDF_p * G_p * F_p) / (4.0 * NdotV * NdotLp + 0.0001);
                float3 kD_p = (float3(1.0, 1.0, 1.0) - F_p) * (1.0 - u_metallic);

                float3 point_radiance = u_point_light_color[i] * u_point_light_intensity[i] * atten;
                Lo += (kD_p * albedo / PI + spec_p) * point_radiance * NdotLp;
            }
        }
    }

    // 5. Environmental Image-Based Lighting & Skyline Reflection
    float3 R = reflect(-V, N);
    float3 env_specular = get_environmental_reflection(R, u_roughness);

    float hemi = clamp(N.y * 0.5 + 0.5, 0.0, 1.0);
    float3 env_diffuse = lerp(u_ambient_ground, u_ambient_sky, hemi);

    float3 F_env = fresnelSchlickRoughness(NdotV, F0, u_roughness);
    float3 kD_env = (float3(1.0, 1.0, 1.0) - F_env) * (1.0 - u_metallic);

    float3 ambient = kD_env * env_diffuse * albedo + F_env * env_specular;

    // 6. Direct Emissive Lighting
    float3 emissive = u_emissive;

    // Total HDR Radiance
    float3 color = Lo + ambient + emissive;

    // 7. Atmospheric Distance Fog
    float dist = length(u_cam_pos - v_world_pos);
    float fog_factor = 1.0 - exp(-dist * u_fog_density);
    color = lerp(color, u_fog_color, clamp(fog_factor, 0.0, 1.0));

    // 8. ACES Tone Mapping & sRGB Gamma Correction
    color = ACESFilm(color);
    color = pow(color, float3(1.0 / 2.2, 1.0 / 2.2, 1.0 / 2.2));

    return float4(color, alpha);
}
