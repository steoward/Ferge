// ModernPbrFragment.hlsl - HLSL port of MODERN_PBR_FRAGMENT_SHADER
// (crates/render/src/pbr_pipeline.rs), the fragment half of the modern PBR
// pair whose vertex half is PbrVertex.hlsl (MODERN_PBR_VERTEX_SHADER): albedo
// (+ detail), tangent-space normal (+ wrinkle), metallic/roughness (+ specular
// map), the directional sun with a PCF shadow lookup, hemispherical ambient,
// eight point lights, two headlight spotlights, emissive, fog and ACES tone
// mapping.
//
// Port notes:
//   * The cbuffer is register(b1), not b0: HLSL registers are per stage but a
//     GL uniform block's binding point is program-global, and PbrVertex.hlsl
//     already claims b0. This fragment is meant to LINK with that vertex stage
//     (its eight TEXCOORD inputs are exactly PbrVertex's eight outputs), so the
//     two blocks must not share a point (shaders/README.md trap 3).
//   * The GLSL interleaves the `u_has_*` flags with the texture declarations.
//     HLSL needs the samplers outside the cbuffer, so the cbuffer keeps the
//     original relative order of the remaining members and the six
//     texture/sampler pairs are declared below it in register order t0..t5.
//     `texture(u_x, uv)` becomes `u_x.Sample(u_x_sampler, uv)`; the combined
//     sampler rename then applies six times (shaders/README.md trap 5).
//   * `textureSize(u_shadow_map, 0)` has no HLSL spelling: `GetDimensions`
//     returns the bound map's size and takes no mip argument. spirv-cross
//     re-materialises the GLSL `textureSize(..., 0)` in the golden.
//   * `mat3(T, B, N) * sampled` is a GLSL matrix whose COLUMNS are T, B, N. An
//     HLSL `float3x3(T, B, N)` is the transpose: its ROWS are T, B, N. The
//     equivalent product is `mul(sampled, float3x3(T, B, N))` - the vector on
//     the left - and `mul(float3x3(T, B, N), sampled)` would silently build the
//     transposed (inverse) frame (shaders/README.md trap 10).
//   * `mix` is written as HLSL `lerp`; the two-argument GLSL `atan` is absent
//     here. `vec3(1.0)` is spelled `float3(1.0, 1.0, 1.0)`: HLSL vector
//     constructors do not broadcast a single scalar.
//   * Every `max`/`min`/`clamp` on a value comes back NaN-aware from dxc
//     (trap 4). This port is interface-equivalent, not NaN-equivalent.
//   * `discard` stays `discard`; the loop bounds and early `return`s are copied
//     verbatim.
//
// This is INTERFACE equivalence, not pixel equivalence: the eight varyings keep
// their declaration order (TEXCOORD0..7, matching PbrVertex's outputs by
// location after the lowering renames them), every original uniform name is a
// cbuffer member, and the six samplers keep registers t0..t5. No GPU parity
// comparison is claimed for this shader.

cbuffer ModernPbrFragmentParams : register(b1)
{
    // Material PBR Properties
    float4 u_base_color;
    float  u_metallic;
    float  u_roughness;
    float3 u_emissive;
    float  u_clearcoat;
    float  u_clearcoat_roughness;

    // Texture enable flags (the samplers are declared outside the cbuffer)
    int    u_has_albedo_map;
    int    u_has_normal_map;
    int    u_has_specular_map;

    // Detail/wrinkle maps: the same interface the forward PBR shader declares.
    int    u_has_detail;
    int    u_has_wrinkle;
    float2 u_detail_scale;
    float  u_wrinkle_strength;

    int    u_has_shadow_map;

    // Directional Sun Lighting
    float3 u_sun_dir;
    float3 u_sun_color;
    float  u_sun_intensity;
    float3 u_ambient_sky;
    float3 u_ambient_ground;

    // Dynamic Point Lights (Muzzle flashes, sirens, streetlights)
    int    u_num_point_lights;
    float3 u_point_pos[8];
    float3 u_point_color[8];
    float  u_point_radius[8];

    // Car Headlights (Spotlights with cone falloff)
    int    u_headlights_enabled;
    float3 u_headlight_pos[2];
    float3 u_headlight_dir[2];
    float3 u_headlight_color[2];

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
Texture2D<float4> u_shadow_map   : register(t5);
SamplerState      u_shadow_map_sampler   : register(s5);

// The eight varyings, in the Rust constant's declaration order. They are
// exactly PbrVertex's outputs: the pair is linked by location, not by name
// (shaders/README.md trap 7), because the lowering renames both sides.
struct PSInput
{
    float3 v_world_pos       : TEXCOORD0;
    float3 v_world_normal    : TEXCOORD1;
    float3 v_world_tangent   : TEXCOORD2;
    float3 v_world_bitangent : TEXCOORD3;
    float2 v_uv              : TEXCOORD4;
    float4 v_color           : TEXCOORD5;
    float3 v_view_dir        : TEXCOORD6;
    float4 v_light_space_pos : TEXCOORD7;
};

static const float PI = 3.141592653589793;

// Unit vector, or `fallback` for a zero/non-finite input. GLSL's normalize(0)
// is undefined (NaN in practice), and a NaN poisons every BRDF term. The length
// bound is scale-independent (see the vertex shader's copy).
float3 safe_normalize(float3 v, float3 fallback)
{
    float len = length(v);
    return (len > 0.0 && len <= 3.4028235e38) ? v / len : fallback;
}

// Clamps to [0, hi]; NaN becomes 0 and +inf becomes hi. Plain clamp() is
// undefined for NaN, so the comparison form is deliberate.
float bounded(float x, float hi)
{
    return (x > 0.0) ? min(x, hi) : 0.0;
}

// Drops negative and NaN radiance channels: a light must not remove energy
// from the scene. HDR magnitudes above 1 are kept, but capped at finite_hdr's
// 1e15 so +inf can never re-enter the shading as `finite * inf * 0 = NaN`.
float non_negative(float x)
{
    return bounded(x, 1.0e15);
}

float3 non_negative(float3 v)
{
    return float3(non_negative(v.x), non_negative(v.y), non_negative(v.z));
}

// Keeps tone mapping finite: NaN -> 0, negative -> 0, huge -> 1e15 (its square
// still fits in an f32, so ACES never evaluates inf/inf).
float3 finite_hdr(float3 v)
{
    return float3(
        (v.x == v.x) ? clamp(v.x, 0.0, 1.0e15) : 0.0,
        (v.y == v.y) ? clamp(v.y, 0.0, 1.0e15) : 0.0,
        (v.z == v.z) ? clamp(v.z, 0.0, 1.0e15) : 0.0);
}

// Normal Distribution Function: Trowbridge-Reitz GGX
float DistributionGGX(float3 N, float3 H, float roughness)
{
    float a = roughness * roughness;
    float a2 = a * a;
    float NdotH = max(dot(N, H), 0.0);
    float NdotH2 = NdotH * NdotH;
    float denom = (NdotH2 * (a2 - 1.0) + 1.0);
    return a2 / (PI * denom * denom + 1e-7);
}

// Geometry Function: Schlick-GGX
float GeometrySchlickGGX(float NdotV, float roughness)
{
    float r = (roughness + 1.0);
    float k = (r * r) / 8.0;
    return NdotV / (NdotV * (1.0 - k) + k + 1e-7);
}

// Geometry Smith
float GeometrySmith(float3 N, float3 V, float3 L, float roughness)
{
    float NdotV = max(dot(N, V), 0.0);
    float NdotL = max(dot(N, L), 0.0);
    return GeometrySchlickGGX(NdotV, roughness) * GeometrySchlickGGX(NdotL, roughness);
}

// Fresnel Schlick
float3 FresnelSchlick(float cosTheta, float3 F0)
{
    return F0 + (1.0 - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

// Percentage-Closer Filtering (PCF) Soft Shadow Calculation
float CalculateShadow(float4 light_space_pos, float3 normal, float3 sun_dir)
{
    if (u_has_shadow_map == 0) return 0.0;
    // A point on the light plane has w = 0: the perspective divide is undefined.
    if (abs(light_space_pos.w) < 1.0e-6) return 0.0;

    float3 proj_coords = light_space_pos.xyz / light_space_pos.w;
    proj_coords = proj_coords * 0.5 + 0.5;

    // Positive range test: a NaN coordinate fails every comparison, so the
    // inverted form rejects it instead of letting it through.
    if (!(proj_coords.x >= 0.0 && proj_coords.x <= 1.0
          && proj_coords.y >= 0.0 && proj_coords.y <= 1.0
          && proj_coords.z >= 0.0 && proj_coords.z <= 1.0)) {
        return 0.0;
    }

    float current_depth = proj_coords.z;
    float bias = max(0.0035 * (1.0 - dot(normal, sun_dir)), 0.0008);

    float shadow = 0.0;
    // Follow the shadow map actually bound instead of assuming one resolution.
    // GLSL `textureSize(u_shadow_map, 0)` is HLSL `GetDimensions`; the mip
    // level has no HLSL argument and re-appears as `0` in the golden.
    uint shadow_width, shadow_height;
    u_shadow_map.GetDimensions(shadow_width, shadow_height);
    float2 texel_size = 1.0 / float2(shadow_width, shadow_height);

    // 16-tap Poisson-disc / 4x4 PCF kernel for cinematic soft shadow penumbra
    for (int x = -1; x <= 2; ++x) {
        for (int y = -1; y <= 2; ++y) {
            float pcf_depth = u_shadow_map.Sample(u_shadow_map_sampler, proj_coords.xy + float2(x, y) * texel_size).r;
            shadow += (current_depth - bias > pcf_depth) ? 1.0 : 0.0;
        }
    }
    return shadow / 16.0;
}

// ACES Filmic Tone Mapping (GTA 5 / Unreal Engine 5 standard)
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
    // 1. Albedo & Alpha (convert sRGB texture to radiometric linear color)
    float4 albedo_tex = (u_has_albedo_map == 1) ? u_albedo_map.Sample(u_albedo_map_sampler, input.v_uv) : float4(1.0, 1.0, 1.0, 1.0);
    float3 linear_rgb = (u_has_albedo_map == 1) ? pow(albedo_tex.rgb, float3(2.2, 2.2, 2.2)) : albedo_tex.rgb;
    float4 albedo = float4(linear_rgb * u_base_color.rgb * input.v_color.rgb, albedo_tex.a * u_base_color.a * input.v_color.a);
    // Detail albedo: a clamped multiplier at the scaled UV, matching the
    // forward and deferred paths.
    if (u_has_detail == 1) {
        float4 detail = u_detail_map.Sample(u_detail_map_sampler, input.v_uv * u_detail_scale);
        albedo.rgb *= clamp(detail.rgb, 0.0, 1.0);
    }
    // Diffuse reflectance is an energy fraction: keep it inside [0, 1] and
    // reject NaN, which clamp() would propagate.
    albedo.rgb = float3(bounded(albedo.r, 1.0), bounded(albedo.g, 1.0), bounded(albedo.b, 1.0));
    albedo.a = bounded(albedo.a, 1.0);
    if (albedo.a < 0.05) discard;

    // 2. Normal Mapping (TBN frame)
    float3 N = safe_normalize(input.v_world_normal, float3(0.0, 1.0, 0.0));
    if (u_has_normal_map == 1) {
        float3 normal_sample = u_normal_map.Sample(u_normal_map_sampler, input.v_uv).rgb * 2.0 - 1.0;
        float3 T = input.v_world_tangent - dot(input.v_world_tangent, N) * N;
        // A tangent parallel to the normal collapses to zero: pick any
        // perpendicular axis instead of building a NaN frame.
        float3 axis = (abs(N.y) < 0.99) ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
        T = safe_normalize(T, safe_normalize(cross(N, axis), float3(1.0, 0.0, 0.0)));
        float3 B = safe_normalize(cross(N, T), float3(0.0, 0.0, 1.0));
        // GLSL mat3(T, B, N) takes the vectors as COLUMNS; the HLSL constructor
        // takes them as ROWS, so the vector goes on the left of mul (trap 10).
        float3x3 TBN = float3x3(T, B, N);
        N = safe_normalize(mul(normal_sample, TBN), N);
    }

    // Wrinkle normal: the same raw-TBN blend as the forward shader, sampled at
    // the detail-scaled UV the software deferred path uses.
    if (u_has_wrinkle == 1) {
        float3 wrinkle =
            clamp(u_wrinkle_map.Sample(u_wrinkle_map_sampler, input.v_uv * u_detail_scale).rgb * 2.0 - 1.0, -1.0, 1.0);
        float3 WT = safe_normalize(input.v_world_tangent, float3(1.0, 0.0, 0.0));
        float3 WB = safe_normalize(input.v_world_bitangent, float3(0.0, 0.0, 1.0));
        float3 perturbed = safe_normalize(WT * wrinkle.x + WB * wrinkle.y + N * wrinkle.z, N);
        float strength = bounded(u_wrinkle_strength, 1.0);
        if (strength > 0.0) {
            float3 blended = N * (1.0 - strength) + perturbed * strength;
            // A fully cancelling blend keeps the unperturbed normal.
            N = safe_normalize(blended, N);
        }
    }

    // 3. Metallic / Roughness
    float metallic = bounded(u_metallic, 1.0);
    float roughness = (u_roughness > 0.04) ? min(u_roughness, 1.0) : 0.04;
    if (u_has_specular_map == 1) {
        float4 spec_tex = u_specular_map.Sample(u_specular_map_sampler, input.v_uv);
        // GTA 5 convention: R=specular intensity, G=roughness/gloss, B=metallic
        float gloss = 1.0 - spec_tex.g;
        roughness = (gloss > 0.04) ? min(gloss, 1.0) : 0.04;
        metallic = bounded(spec_tex.b, 1.0) * metallic;
    }

    float3 V = safe_normalize(input.v_view_dir, N);
    float NdotV = max(dot(N, V), 0.0);

    // Dielectric F0 = 0.04, Metals use albedo
    float3 F0 = lerp(float3(0.04, 0.04, 0.04), albedo.rgb, metallic);

    // 4. Directional Sun Light
    float3 L = safe_normalize(u_sun_dir, float3(0.0, 1.0, 0.0));
    float3 H_sum = V + L;
    float H_len = length(H_sum);
    // V = -L is a degenerate half-vector (normalize(0) is undefined): fall
    // back to N and drop the specular lobe below.
    float3 H = (H_len > 1.0e-6) ? H_sum / H_len : N;
    float NdotL = max(dot(N, L), 0.0);

    // Cook-Torrance Specular
    float NDF = DistributionGGX(N, H, roughness);
    float G = GeometrySmith(N, V, L, roughness);
    float3 F = FresnelSchlick(max(dot(H, V), 0.0), F0);

    float3 numerator = NDF * G * F;
    float denominator = 4.0 * NdotV * NdotL + 0.0001;
    float3 specular = clamp(numerator / denominator, float3(0.0, 0.0, 0.0), float3(8.0, 8.0, 8.0));
    if (H_len <= 1.0e-6) specular = float3(0.0, 0.0, 0.0);

    // Automotive Clearcoat specular lobe (extra gloss for vehicles)
    float clearcoat = bounded(u_clearcoat, 1.0);
    if (clearcoat > 0.01) {
        float clearcoat_roughness =
            (u_clearcoat_roughness > 0.08) ? min(u_clearcoat_roughness, 1.0) : 0.08;
        float Dr = DistributionGGX(N, H, clearcoat_roughness);
        float Fr = 0.04 + 0.96 * pow(1.0 - max(dot(H, V), 0.0), 5.0);
        float Gr = GeometrySmith(N, V, L, 0.35);
        // GLSL broadcasts the scalar into vec3(...); HLSL constructors do not
        // broadcast, so the scalar is named once and splatted.
        float clearcoat_term = (Dr * Fr * Gr) / (4.0 * NdotV * NdotL + 0.0001);
        float3 clearcoat_spec = clamp(float3(clearcoat_term, clearcoat_term, clearcoat_term), float3(0.0, 0.0, 0.0), float3(6.0, 6.0, 6.0));
        specular += clearcoat_spec * clearcoat;
    }

    float3 kS = F;
    float3 kD = (float3(1.0, 1.0, 1.0) - kS) * (1.0 - metallic);
    float3 direct_sun =
        (kD * albedo.rgb / PI + specular) * non_negative(u_sun_color) * non_negative(u_sun_intensity) * NdotL;

    // 5. Shadow factor
    float shadow = CalculateShadow(input.v_light_space_pos, N, L);
    direct_sun *= (1.0 - shadow * 0.88);

    // 6. Hemispherical Ambient Sky / Ground Illumination
    float3 ambient_sky = non_negative(u_ambient_sky);
    float3 ambient_ground = non_negative(u_ambient_ground);
    float up_factor = clamp(N.y * 0.5 + 0.5, 0.0, 1.0);
    float3 ambient = lerp(ambient_ground, ambient_sky, up_factor) * albedo.rgb;

    // Subtle pseudo-IBL sky reflection for glossy surfaces
    if (roughness < 0.4) {
        float3 R = reflect(-V, N);
        float env_factor = pow(1.0 - roughness, 2.0);
        float3 sky_refl = lerp(ambient_ground, ambient_sky * 1.5, clamp(R.y * 0.5 + 0.5, 0.0, 1.0));
        ambient += sky_refl * F * env_factor;
    }

    // 7. Dynamic Point Lights
    float3 point_lights_contrib = float3(0.0, 0.0, 0.0);
    // The uniform arrays hold 8 entries; a larger count would index past them.
    int point_count = min(u_num_point_lights, 8);
    for (int i = 0; i < point_count; ++i) {
        float3 light_vec = u_point_pos[i] - input.v_world_pos;
        float dist = length(light_vec);
        float radius = u_point_radius[i];
        if (radius > 0.0 && dist < radius) {
            float3 PL = safe_normalize(light_vec, N);
            float3 PH_sum = V + PL;
            float PH_len = length(PH_sum);
            float3 PH = (PH_len > 1.0e-6) ? PH_sum / PH_len : N;
            float PNdotL = max(dot(N, PL), 0.0);

            float atten = clamp(1.0 - (dist / radius), 0.0, 1.0);
            atten = atten * atten;

            float P_NDF = DistributionGGX(N, PH, roughness);
            float P_G = GeometrySmith(N, V, PL, roughness);
            float3 P_F = FresnelSchlick(max(dot(PH, V), 0.0), F0);
            float3 P_spec = clamp(
                (P_NDF * P_G * P_F) / (4.0 * NdotV * PNdotL + 0.0001),
                float3(0.0, 0.0, 0.0),
                float3(8.0, 8.0, 8.0));
            if (PH_len <= 1.0e-6) P_spec = float3(0.0, 0.0, 0.0);

            float3 P_kD = (float3(1.0, 1.0, 1.0) - P_F) * (1.0 - metallic);
            point_lights_contrib +=
                (P_kD * albedo.rgb / PI + P_spec) * non_negative(u_point_color[i]) * PNdotL * atten;
        }
    }

    // 8. Vehicle Xenon Headlights
    float3 headlight_contrib = float3(0.0, 0.0, 0.0);
    if (u_headlights_enabled == 1) {
        for (int h = 0; h < 2; ++h) {
            float3 h_vec = input.v_world_pos - u_headlight_pos[h];
            float h_dist = length(h_vec);
            if (h_dist < 45.0 && h_dist > 0.1) {
                float3 HL = -h_vec / h_dist;
                float3 headlight_dir = safe_normalize(u_headlight_dir[h], float3(0.0, 0.0, -1.0));
                float spot_dot = dot(-HL, headlight_dir);
                if (spot_dot > 0.85) { // ~30 degree cone
                    float spot_intensity = smoothstep(0.85, 0.95, spot_dot);
                    float h_atten = (1.0 - (h_dist / 45.0)) * spot_intensity;
                    float HNdotL = max(dot(N, HL), 0.0);
                    headlight_contrib +=
                        albedo.rgb * non_negative(u_headlight_color[h]) * HNdotL * h_atten * 2.5;
                }
            }
        }
    }

    // 9. Emissive (Headlight lenses, taillights, police strobe beacons)
    float3 total_color =
        ambient + direct_sun + point_lights_contrib + headlight_contrib + non_negative(u_emissive);

    // 10. Atmospheric Distance Fog
    float cam_dist = length(u_cam_pos - input.v_world_pos);
    cam_dist = (cam_dist >= 0.0) ? cam_dist : 0.0;
    float fog_factor = 1.0 - exp(-cam_dist * non_negative(u_fog_density));
    total_color = lerp(total_color, non_negative(u_fog_color), clamp(fog_factor, 0.0, 0.95));

    // 11. ACES Filmic Tone Mapping + Gamma 2.2
    float3 mapped = ACESFilm(finite_hdr(total_color) * 1.15);
    mapped = pow(mapped, float3(1.0 / 2.2, 1.0 / 2.2, 1.0 / 2.2));

    return float4(mapped, albedo.a);
}
