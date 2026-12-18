// CascadeLightingFragment.hlsl - HLSL port of cascade_lighting_fragment()
// (crates/render/src/gpu_deferred.rs), the deferred lighting pass with the
// directional shadow read from the per-cascade depth ARRAY instead of the
// single map.
//
// Why this shader: it is one of the three ASSEMBLED programs - the renderer
// derives it from LIGHTING_FRAGMENT by three string replacements - and the
// first port whose sampler is a Texture2DArray (shaders/README.md trap 13).
// The port mirrors the assembled text; the interface pin re-evaluates the
// same replacements from `gpu_deferred.rs` and compares against that, not
// against the base literal alone.
//
// Faithfulness notes:
//   * Everything except the directional shadow lookup is LightingFragment's
//     port unchanged: PBR, point/spot lights, SSAO, environment and fog keep
//     their exact expressions and operand order.
//   * `cascade_layer` is the assembler's helper verbatim: the last cascade
//     whose split is at or below the view depth, clamped to the submitted
//     count.
//   * The view depth comes from `u_cascade_view`, the same matrix the splits
//     were fitted with, and `u_cascade_light_vp[layer]` selects the cascade's
//     light matrix at runtime - the same dynamic matrix-array indexing as
//     u_point_shadow_faces (shaders/README.md trap 2).
//   * `max(0.02, ...)` is the assembler's MIN_SHADOW_NORMAL_OFFSET substituted
//     into the source; the base's shadow_normal_offset is still used by the
//     spot and point paths.
//   * The seven cascade declarations are in the assembler's order, and the
//     six non-sampler ones lead the cbuffer because the injected declarations
//     sit before u_light_view_proj in the assembled source (the std140 order
//     is the Rust declaration order).
//   * `u_shadow_map` is still declared but no longer sampled: dxc eliminates
//     it, so the golden carries only the array sampler. The interface pin
//     models that elimination rather than pretending the pair survives.
//
// This is INTERFACE equivalence, not pixel equivalence: no GPU parity
// comparison is claimed for this shader.

cbuffer LightingParams : register(b0)
{
    // Injected by cascade_lighting_fragment(), in the assembled GLSL's order.
    column_major float4x4 u_cascade_light_vp[8];
    float u_cascade_splits[8];
    float u_cascade_bias[8];
    float u_cascade_texel[8];
    int   u_cascade_count;
    column_major float4x4 u_cascade_view;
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
// The cascade depth array: one layer per cascade, sampled with
// float3(uv, layer) (trap 13 - the type must stay Texture2DArray).
Texture2DArray<float4> u_cascade_shadow_map : register(t6);
SamplerState         u_cascade_shadow_map_sampler : register(s6);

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

// Layer of the cascade whose split range contains a camera-space view depth:
// the last cascade whose far boundary is below it (0 before the first).
int cascade_layer(float view_depth)
{
    int layer = 0;
    for (int i = 0; i < 8; i++)
    {
        if (i >= u_cascade_count)
        {
            break;
        }
        if (view_depth >= u_cascade_splits[i])
        {
            layer = i + 1;
        }
    }
    return min(layer, max(u_cascade_count - 1, 0));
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

// The cascade variant of the directional shadow: the layer is selected from
// the fragment's camera-space view depth, the receiver is offset by at least
// one cascade texel, and the PCF taps read the matching slice of the depth
// array with a per-cascade depth bias.
float shadow_factor(float3 world, float3 normal)
{
    int layer = cascade_layer(-mul(u_cascade_view, float4(world, 1.0)).z);
    float3 offset_world = world + normal * max(0.02, u_cascade_texel[layer]);
    float4 clip = mul(u_cascade_light_vp[layer], float4(offset_world, 1.0));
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
            float stored = u_cascade_shadow_map.Sample(
                u_cascade_shadow_map_sampler,
                float3(proj.xy + float2(x, y) * u_shadow_inv_size * 1.5, float(layer))).r;
            lit += (proj.z - u_cascade_bias[layer] <= stored) ? 1.0 : 0.0;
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

    // The cascade variant replaces the single-map call: the shadow lookup
    // selects its layer and offset from the normal and the view depth.
    float shadow = shadow_factor(world, normal);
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
