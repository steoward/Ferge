// LightingFragment.hlsl - HLSL port of LIGHTING_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the deferred shading pass: GGX direct
// sun + point + spot lights, edge-aware SSAO, the environment term and fog.
//
// Port notes, and why this shader was chosen as the eighth port:
//   * It is the SSAO shader. `ambient_occlusion` is the sampled-position,
//     eight-tap, looped-and-branched occlusion term; the brief asked for it and
//     this is where it actually lives (there is no separate SSAO pass).
//   * It is the first port with a CUBE sampler: `texture(u_point_shadow_cube,
//     dir)` becomes `TextureCube<float4>` + `SamplerState`, i.e. a second
//     combined-sampler shape beside the 2D ones (shaders/README.md trap 5).
//   * It is the first port with uniform ARRAYS in the block (`float3[4]`,
//     `float[4]`, `float4x4[6]` for the cube faces) and the first that indexes
//     one DYNAMICALLY (`u_point_shadow_faces[cube_face_index(direction)]`).
//   * It is the first port whose loops are bounded by an `int` uniform with
//     `break` and `continue`, plus nested `if`s and helper calls - the
//     control-flow shape the seven earlier ports did not have in one shader.
//   * It samples six textures, so the combined-sampler rename applies six
//     times; the mapping is keyed by variable name, never by declaration order.
//
// Faithfulness notes:
//   * `mix` is written as HLSL `lerp` (same operation for floats) and every
//     arithmetic expression keeps the original operand order: float addition
//     is not associative, and this port exists to be diffable against the GLSL.
//   * The matrices are `column_major` with `mul(M, v)`, exactly like the TAA
//     port: that is the correct lowering of GLSL `M * v` for the engine's
//     column-major upload (shaders/README.md trap 2).
//   * `distance` is kept as a local variable name even though HLSL also has a
//     `distance` intrinsic: intrinsics are not keywords, and renaming it would
//     make the diff against the GLSL noisier.

cbuffer LightingParams : register(b0)
{
    column_major float4x4 u_light_view_proj;
    float  u_shadow_bias;
    float2 u_inv_resolution;
    float2 u_shadow_inv_size;
    // World size of one directional shadow texel, so the receiver offset scales
    // with the fitted cascade/map instead of a fixed 0.02 (qa-render-final F5).
    float  u_shadow_texel_world;
    float3 u_light_dir;
    float3 u_light_color;
    float3 u_eye;
    float3 u_background;
    float3 u_fog_color;
    float  u_fog_density;
    int    u_num_point_lights;
    float3 u_point_light_pos[4];
    float3 u_point_light_color[4];
    float  u_point_light_intensity[4];
    float  u_point_light_radius[4];
    int    u_num_spot_lights;
    float3 u_spot_light_pos[4];
    float3 u_spot_light_dir[4];
    float3 u_spot_light_color[4];
    float  u_spot_light_intensity[4];
    float  u_spot_light_radius[4];
    float  u_spot_light_inner[4];
    float  u_spot_light_outer[4];
    column_major float4x4 u_spot_light_vp;
    float  u_spot_shadow_bias;
    float2 u_spot_shadow_inv_size;
    // World size of one spot-map texel per unit of receiver distance
    // (2 tan(fov/2) / size), so the receiver offset tracks the cone's texel size.
    float  u_spot_shadow_texel_per_unit;
    // Index of the spot light whose single shadow map was rendered (-1 = none).
    int    u_spot_shadow_index;
    float3 u_point_shadow_pos;
    column_major float4x4 u_point_shadow_faces[6];
    float  u_point_shadow_bias;
    // World size of one cube-face texel per unit of receiver distance (2 / size).
    float  u_point_shadow_texel_per_unit;
    // Index of the point light whose single cube shadow map was rendered (-1 = none).
    int    u_point_shadow_index;
};

Texture2D<float4>    u_albedo              : register(t0);
SamplerState         u_albedo_sampler      : register(s0);
Texture2D<float4>    u_normal              : register(t1);
SamplerState         u_normal_sampler      : register(s1);
Texture2D<float4>    u_position            : register(t2);
SamplerState         u_position_sampler    : register(s2);
Texture2D<float4>    u_shadow_map          : register(t3);
SamplerState         u_shadow_map_sampler  : register(s3);
Texture2D<float4>    u_spot_shadow_map     : register(t4);
SamplerState         u_spot_shadow_map_sampler : register(s4);
TextureCube<float4>  u_point_shadow_cube   : register(t5);
SamplerState         u_point_shadow_cube_sampler : register(s5);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

// Receiver normal offset for a shadow texel, mirroring
// crate::deferred::shadow_normal_offset: at least one texel, floored at the
// legacy offset so a very small texel still clears the depth bias.
float shadow_normal_offset(float texel_world)
{
    return max(0.02, max(texel_world, 0.0));
}

// Zero-length vectors would make normalize undefined (NaN on some drivers);
// return zero instead so downstream dots stay finite.
float3 safe_normalize(float3 v)
{
    float len = length(v);
    return len > 1.0e-5 ? v / len : float3(0.0, 0.0, 0.0);
}

float spot_shadow_factor(float3 world)
{
    float4 clip = mul(u_spot_light_vp, float4(world, 1.0));
    if (clip.w <= 0.0)
    {
        return 1.0;
    }
    float3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0)
    {
        return 1.0;
    }
    float lit = 0.0;
    for (int y = -1; y <= 1; y++)
    {
        for (int x = -1; x <= 1; x++)
        {
            float stored = u_spot_shadow_map.Sample(
                u_spot_shadow_map_sampler,
                proj.xy + float2(x, y) * u_spot_shadow_inv_size).r;
            lit += (proj.z - u_spot_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return (lit >= 5.0) ? 1.0 : 0.0;
}

float3 shade(float3 n, float3 v, float3 l, float3 radiance, float3 albedo, float roughness, float metallic)
{
    float n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0)
    {
        return float3(0.0, 0.0, 0.0);
    }
    float n_dot_v = max(dot(n, v), 1.0e-4);
    float3 h = safe_normalize(l + v);
    float n_dot_h = max(dot(n, h), 0.0);
    float v_dot_h = max(dot(v, h), 0.0);

    float a = max(roughness * roughness, 1.0e-4);
    float a2 = a * a;
    float denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    float distribution = a2 / (3.14159265 * denom * denom);
    float k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    float geometry = (n_dot_l / (n_dot_l * (1.0 - k) + k))
        * (n_dot_v / (n_dot_v * (1.0 - k) + k));
    float3 f0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);
    // The base can round slightly below zero (or above one) for near-aligned
    // vectors; pow(negative, 5) is undefined in GLSL, so clamp it.
    float3 fresnel = f0 + (float3(1.0, 1.0, 1.0) - f0) * pow(clamp(1.0 - v_dot_h, 0.0, 1.0), 5.0);
    float3 specular = fresnel * (distribution * geometry / max(4.0 * n_dot_l * n_dot_v, 1.0e-4));
    float3 diffuse = albedo * ((1.0 - metallic) / 3.14159265);
    return (diffuse + specular) * n_dot_l * radiance;
}

int cube_face_index(float3 direction)
{
    float3 magnitude = abs(direction);
    if (magnitude.x >= magnitude.y && magnitude.x >= magnitude.z)
    {
        return direction.x >= 0.0 ? 0 : 1;
    }
    if (magnitude.y >= magnitude.z)
    {
        return direction.y >= 0.0 ? 2 : 3;
    }
    return direction.z >= 0.0 ? 4 : 5;
}

// Samples the single cube shadow map. The map belongs to the light selected
// by u_point_shadow_index, so direction and face matrices use its position.
float point_shadow_factor(float3 world)
{
    float3 offset = world - u_point_shadow_pos;
    float3 direction = safe_normalize(offset);
    float4 clip = mul(u_point_shadow_faces[cube_face_index(direction)], float4(world, 1.0));
    if (clip.w <= 0.0)
    {
        return 1.0;
    }
    float fragment_depth = (clip.z / clip.w) * 0.5 + 0.5;
    float3 helper = abs(direction.y) > 0.99 ? float3(0.0, 0.0, 1.0) : float3(0.0, 1.0, 0.0);
    float3 tangent = safe_normalize(cross(helper, direction));
    float3 bitangent = cross(direction, tangent);
    float lit = 0.0;
    for (int y = -1; y <= 1; y++)
    {
        for (int x = -1; x <= 1; x++)
        {
            float3 sample_dir = safe_normalize(
                direction + (tangent * float(x) + bitangent * float(y)) * 0.004);
            float stored = u_point_shadow_cube.Sample(u_point_shadow_cube_sampler, sample_dir).r;
            lit += (fragment_depth - u_point_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return (lit >= 5.0) ? 1.0 : 0.0;
}

float shadow_factor(float3 world)
{
    float4 clip = mul(u_light_view_proj, float4(world, 1.0));
    if (clip.w <= 0.0)
    {
        return 1.0;
    }
    float3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0)
    {
        return 1.0;
    }
    float lit = 0.0;
    for (int y = -1; y <= 1; y++)
    {
        for (int x = -1; x <= 1; x++)
        {
            float stored = u_shadow_map.Sample(
                u_shadow_map_sampler,
                proj.xy + float2(x, y) * u_shadow_inv_size * 1.5).r;
            lit += (proj.z - u_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return lit / 9.0;
}

// `uv` is the fragment's texture coordinate: GLSL reads the `v_uv` varying
// directly, HLSL has no global varyings, so it is threaded through.
float ambient_occlusion(float3 origin, float3 normal, float2 uv)
{
    float occlusion = 0.0;
    float3 to_eye = u_eye - origin;
    float centre_depth = length(to_eye);
    float3 view = -to_eye / max(centre_depth, 1.0e-5);
    // Edge-aware: a tap may only gather from the surface the centre pixel
    // belongs to. Background texels (alpha 0) and neighbours far in front of
    // or behind the centre along the view ray are silhouettes; their position
    // is not a real neighbour and must not contribute fake occlusion.
    float depth_tolerance = max(0.1, centre_depth * 0.05);
    for (int i = 0; i < 8; i++)
    {
        float angle = float(i) / 8.0 * 6.2831853;
        float2 offset = float2(cos(angle), sin(angle)) * u_inv_resolution * 3.0;
        float4 sampled = u_position.Sample(u_position_sampler, uv + offset);
        if (sampled.a < 0.5)
        {
            continue;
        }
        float3 sample_pos = sampled.xyz;
        float sample_depth = dot(sample_pos - u_eye, view);
        if (abs(sample_depth - centre_depth) > depth_tolerance)
        {
            continue;
        }
        float3 diff = sample_pos - origin;
        float distance = length(diff);
        if (distance > 0.001 && distance < 0.6)
        {
            occlusion += max(0.0, dot(normalize(diff), normal) - 0.1);
        }
    }
    return clamp(1.0 - 0.12 * occlusion, 0.4, 1.0);
}

float4 PSMain(PSInput input) : SV_Target
{
    float2 v_uv = input.v_uv;
    float4 position = u_position.Sample(u_position_sampler, v_uv);
    if (position.a < 0.5)
    {
        return float4(u_background, 0.0);
    }
    float4 albedo4 = u_albedo.Sample(u_albedo_sampler, v_uv);
    float3 albedo = albedo4.rgb;
    float roughness = clamp(albedo4.a, 0.05, 1.0);
    float4 normal4 = u_normal.Sample(u_normal_sampler, v_uv);
    float3 normal = length(normal4.xyz) > 1.0e-5 ? normalize(normal4.xyz) : float3(0.0, 1.0, 0.0);
    float metallic = clamp(normal4.a, 0.0, 1.0);
    float3 world = position.xyz;
    float3 l = safe_normalize(-u_light_dir);
    float3 view = safe_normalize(u_eye - world);

    float shadow = shadow_factor(world + normal * shadow_normal_offset(u_shadow_texel_world));
    float ao = ambient_occlusion(world, normal, v_uv);
    float3 color = shade(normal, view, l, u_light_color, albedo, roughness, metallic) * shadow * ao;
    for (int i = 0; i < 4; i++)
    {
        if (i >= u_num_point_lights)
        {
            break;
        }
        float3 delta = u_point_light_pos[i] - world;
        float distance = length(delta);
        if (distance >= u_point_light_radius[i] || distance < 1.0e-5)
        {
            continue;
        }
        float falloff = 1.0 - distance / u_point_light_radius[i];
        // Only the light that owns the single cube map samples it; every
        // other light keeps its own distance falloff.
        float point_shadow = 1.0;
        if (i == u_point_shadow_index)
        {
            // One cube texel at this receiver's distance (the cube face spans
            // 90 degrees, so the texel grows linearly with distance).
            float texel = u_point_shadow_texel_per_unit * distance;
            point_shadow = point_shadow_factor(world + normal * shadow_normal_offset(texel));
        }
        float3 radiance = u_point_light_color[i] * u_point_light_intensity[i] * falloff * falloff * point_shadow;
        color += shade(normal, view, delta / distance, radiance, albedo, roughness, metallic) * ao;
    }
    for (int i = 0; i < 4; i++)
    {
        if (i >= u_num_spot_lights)
        {
            break;
        }
        float3 delta = u_spot_light_pos[i] - world;
        float distance = length(delta);
        if (distance >= u_spot_light_radius[i] || distance < 1.0e-5)
        {
            continue;
        }
        float3 to_light = delta / distance;
        float cos_angle = dot(-to_light, safe_normalize(u_spot_light_dir[i]));
        if (cos_angle <= u_spot_light_outer[i])
        {
            continue;
        }
        float cone = clamp(
            (cos_angle - u_spot_light_outer[i])
                / max(u_spot_light_inner[i] - u_spot_light_outer[i], 1.0e-4),
            0.0,
            1.0);
        float falloff = 1.0 - distance / u_spot_light_radius[i];
        float spot_shadow = 1.0;
        if (i == u_spot_shadow_index)
        {
            // One texel of the perspective spot map at this receiver's distance.
            float texel = u_spot_shadow_texel_per_unit * distance;
            spot_shadow = spot_shadow_factor(world + normal * shadow_normal_offset(texel));
        }
        float3 radiance = u_spot_light_color[i] * u_spot_light_intensity[i] * falloff * falloff * cone * spot_shadow;
        color += shade(normal, view, to_light, radiance, albedo, roughness, metallic) * ao;
    }

    float3 reflected = reflect(-view, normal);
    float3 environment = lerp(
        float3(0.05, 0.05, 0.06),
        float3(0.35, 0.42, 0.55),
        clamp(reflected.y * 0.5 + 0.5, 0.0, 1.0));
    float3 f0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);
    float n_dot_v = max(dot(normal, view), 1.0e-4);
    float3 f_environment = f0 + (max(float3(1.0 - roughness, 1.0 - roughness, 1.0 - roughness), f0) - f0) * pow(clamp(1.0 - n_dot_v, 0.0, 1.0), 5.0);
    color += environment * f_environment * ao;

    color += albedo * float3(0.04, 0.045, 0.055) * ao;
    float fog = 1.0 - exp(-u_fog_density * length(world - u_eye));
    color = lerp(color, u_fog_color, clamp(fog, 0.0, 1.0));
    return float4(color, 1.0);
}
