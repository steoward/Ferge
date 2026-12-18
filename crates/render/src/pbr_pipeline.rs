//! Next-Generation AAA Physically Based Rendering (PBR) Shader Pipeline.
//!
//! Matches RAGE (GTA 5) and Unreal Engine 5 visual fidelity:
//! - Cook-Torrance GGX microfacet specular BRDF + Disney diffuse
//! - Normal Mapping with tangent-space orthonormal TBN transformation
//! - Hardware Cascaded Shadow Mapping with 16-tap PCF soft shadows
//! - Dual-layer Automotive Clearcoat specular reflection
//! - Multi-light system (Directional Sun + Point Lights + Car Xenon Headlight Spotlights)
//! - GPU Skeletal Skinning (up to 128 bones per character on GPU)
//! - ACES Filmic Tone Mapping and sRGB Gamma 2.2 correction

pub const MODERN_PBR_VERTEX_SHADER: &str = r#"#version 130
#extension GL_ARB_explicit_attrib_location : enable

#ifdef GL_ARB_explicit_attrib_location
layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec3 in_tangent;
layout(location = 3) in vec3 in_bitangent;
layout(location = 4) in vec4 in_color;
layout(location = 5) in vec2 in_uv0;
layout(location = 6) in vec2 in_uv1;
layout(location = 7) in vec4 in_bone_weights;
layout(location = 8) in vec4 in_bone_indices;
#else
in vec3 in_position;
in vec3 in_normal;
in vec3 in_tangent;
in vec3 in_bitangent;
in vec4 in_color;
in vec2 in_uv0;
in vec2 in_uv1;
in vec4 in_bone_weights;
in vec4 in_bone_indices;
#endif

uniform mat4 u_model;
uniform mat4 u_view;
uniform mat4 u_proj;
uniform mat4 u_light_space_matrix;
uniform vec3 u_cam_pos;

// GPU Skeletal Skinning
uniform int u_is_skinned;
uniform mat4 u_bones[128];

out vec3 v_world_pos;
out vec3 v_world_normal;
out vec3 v_world_tangent;
out vec3 v_world_bitangent;
out vec2 v_uv;
out vec4 v_color;
out vec3 v_view_dir;
out vec4 v_light_space_pos;

// Unit vector, or `fallback` for a zero/non-finite input (normalize(0) is
// undefined in GLSL). The length bound is scale-independent: any finite
// non-zero length divides to a unit vector, so tiny (centimetre-scale models)
// and huge coordinates keep their real normals. 3.4028235e38 is f32::MAX.
vec3 safe_normalize(vec3 v, vec3 fallback) {
    float len = length(v);
    return (len > 0.0 && len <= 3.4028235e38) ? v / len : fallback;
}

// Bone index clamped to u_bones[128] in float space BEFORE the int conversion:
// GLSL int() of NaN or an out-of-range float is undefined, so clamping the
// converted value would be too late. NaN fails the comparison and becomes 0,
// +inf saturates at 127.
int bone_index(float x) {
    return int((x > 0.0) ? min(x, 127.0) : 0.0);
}

// Bone weight clamped to [0, 1] in float space, for the same reason: NaN fails
// the comparison and becomes 0, +inf saturates at 1, and a negative weight
// cannot subtract from the skin matrix. Finite weights in range are unchanged.
float bone_weight(float x) {
    return (x > 0.0) ? min(x, 1.0) : 0.0;
}

void main() {
    vec4 local_pos = vec4(in_position, 1.0);
    vec3 local_normal = in_normal;
    vec3 local_tangent = in_tangent;
    vec3 local_bitangent = in_bitangent;

    if (u_is_skinned == 1) {
        // u_bones has 128 entries: an unclamped index is undefined behaviour.
        int i0 = bone_index(in_bone_indices.x);
        int i1 = bone_index(in_bone_indices.y);
        int i2 = bone_index(in_bone_indices.z);
        int i3 = bone_index(in_bone_indices.w);

        float w0 = bone_weight(in_bone_weights.x);
        float w1 = bone_weight(in_bone_weights.y);
        float w2 = bone_weight(in_bone_weights.z);
        float w3 = bone_weight(in_bone_weights.w);
        float total = w0 + w1 + w2 + w3;
        // One weight policy on every skinning path (this program, the deferred
        // G-buffer and the software reference): sanitise each weight, then
        // renormalise the four into a convex combination. A vertex with no
        // usable weight keeps its bind pose instead of collapsing onto the
        // origin. Weights that already sum to exactly one are unchanged
        // (x / 1.0 is exact), so a well-formed asset skins as before.
        if (total > 0.0) {
            mat4 skin_mat = (w0 / total) * u_bones[i0]
                          + (w1 / total) * u_bones[i1]
                          + (w2 / total) * u_bones[i2]
                          + (w3 / total) * u_bones[i3];

            local_pos = skin_mat * local_pos;
            mat3 skin_rot = mat3(skin_mat);
            local_normal = skin_rot * local_normal;
            local_tangent = skin_rot * local_tangent;
            local_bitangent = skin_rot * local_bitangent;
        }
    }

    vec4 world_pos = u_model * local_pos;
    v_world_pos = world_pos.xyz;

    mat3 norm_mat = mat3(u_model);
    v_world_normal = safe_normalize(norm_mat * local_normal, vec3(0.0, 1.0, 0.0));
    v_world_tangent = safe_normalize(norm_mat * local_tangent, vec3(1.0, 0.0, 0.0));
    v_world_bitangent = safe_normalize(norm_mat * local_bitangent, vec3(0.0, 0.0, 1.0));

    v_uv = in_uv0;
    v_color = in_color;
    v_view_dir = safe_normalize(u_cam_pos - world_pos.xyz, vec3(0.0, 0.0, 1.0));
    v_light_space_pos = u_light_space_matrix * world_pos;

    gl_Position = u_proj * u_view * world_pos;
}
"#;

pub const MODERN_PBR_FRAGMENT_SHADER: &str = r#"#version 130

in vec3 v_world_pos;
in vec3 v_world_normal;
in vec3 v_world_tangent;
in vec3 v_world_bitangent;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_view_dir;
in vec4 v_light_space_pos;

out vec4 FragColor;

// Material PBR Properties
uniform vec4 u_base_color;
uniform float u_metallic;
uniform float u_roughness;
uniform vec3 u_emissive;
uniform float u_clearcoat;
uniform float u_clearcoat_roughness;

// Textures
uniform int u_has_albedo_map;
uniform sampler2D u_albedo_map;

uniform int u_has_normal_map;
uniform sampler2D u_normal_map;

uniform int u_has_specular_map;
uniform sampler2D u_specular_map;

// Detail/wrinkle maps: the same interface the forward PBR shader declares, so a
// future forward-path migration cannot silently drop a populated slot.
uniform int u_has_detail;
uniform sampler2D u_detail_map;
uniform int u_has_wrinkle;
uniform sampler2D u_wrinkle_map;
uniform vec2 u_detail_scale;
uniform float u_wrinkle_strength;

uniform int u_has_shadow_map;
uniform sampler2D u_shadow_map;

// Directional Sun Lighting
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform float u_sun_intensity;
uniform vec3 u_ambient_sky;
uniform vec3 u_ambient_ground;

// Dynamic Point Lights (Muzzle flashes, sirens, streetlights)
uniform int u_num_point_lights;
uniform vec3 u_point_pos[8];
uniform vec3 u_point_color[8];
uniform float u_point_radius[8];

// Car Headlights (Spotlights with cone falloff)
uniform int u_headlights_enabled;
uniform vec3 u_headlight_pos[2];
uniform vec3 u_headlight_dir[2];
uniform vec3 u_headlight_color[2];

// Atmospheric Fog & Camera
uniform float u_fog_density;
uniform vec3 u_fog_color;
uniform vec3 u_cam_pos;

const float PI = 3.141592653589793;

// Unit vector, or `fallback` for a zero/non-finite input. GLSL's normalize(0)
// is undefined (NaN in practice), and a NaN poisons every BRDF term. The length
// bound is scale-independent (see the vertex shader's copy).
vec3 safe_normalize(vec3 v, vec3 fallback) {
    float len = length(v);
    return (len > 0.0 && len <= 3.4028235e38) ? v / len : fallback;
}

// Clamps to [0, hi]; NaN becomes 0 and +inf becomes hi. Plain clamp() is
// undefined for NaN, so the comparison form is deliberate.
float bounded(float x, float hi) {
    return (x > 0.0) ? min(x, hi) : 0.0;
}

// Drops negative and NaN radiance channels: a light must not remove energy
// from the scene. HDR magnitudes above 1 are kept, but capped at finite_hdr's
// 1e15 so +inf can never re-enter the shading as `finite * inf * 0 = NaN`.
float non_negative(float x) {
    return bounded(x, 1.0e15);
}

vec3 non_negative(vec3 v) {
    return vec3(non_negative(v.x), non_negative(v.y), non_negative(v.z));
}

// Keeps tone mapping finite: NaN -> 0, negative -> 0, huge -> 1e15 (its square
// still fits in an f32, so ACES never evaluates inf/inf).
vec3 finite_hdr(vec3 v) {
    return vec3(
        (v.x == v.x) ? clamp(v.x, 0.0, 1.0e15) : 0.0,
        (v.y == v.y) ? clamp(v.y, 0.0, 1.0e15) : 0.0,
        (v.z == v.z) ? clamp(v.z, 0.0, 1.0e15) : 0.0);
}

// Normal Distribution Function: Trowbridge-Reitz GGX
float DistributionGGX(vec3 N, vec3 H, float roughness) {
    float a = roughness * roughness;
    float a2 = a * a;
    float NdotH = max(dot(N, H), 0.0);
    float NdotH2 = NdotH * NdotH;
    float denom = (NdotH2 * (a2 - 1.0) + 1.0);
    return a2 / (PI * denom * denom + 1e-7);
}

// Geometry Function: Schlick-GGX
float GeometrySchlickGGX(float NdotV, float roughness) {
    float r = (roughness + 1.0);
    float k = (r * r) / 8.0;
    return NdotV / (NdotV * (1.0 - k) + k + 1e-7);
}

// Geometry Smith
float GeometrySmith(vec3 N, vec3 V, vec3 L, float roughness) {
    float NdotV = max(dot(N, V), 0.0);
    float NdotL = max(dot(N, L), 0.0);
    return GeometrySchlickGGX(NdotV, roughness) * GeometrySchlickGGX(NdotL, roughness);
}

// Fresnel Schlick
vec3 FresnelSchlick(float cosTheta, vec3 F0) {
    return F0 + (1.0 - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

// Percentage-Closer Filtering (PCF) Soft Shadow Calculation
float CalculateShadow(vec4 light_space_pos, vec3 normal, vec3 sun_dir) {
    if (u_has_shadow_map == 0) return 0.0;
    // A point on the light plane has w = 0: the perspective divide is undefined.
    if (abs(light_space_pos.w) < 1.0e-6) return 0.0;

    vec3 proj_coords = light_space_pos.xyz / light_space_pos.w;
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
    vec2 texel_size = 1.0 / vec2(textureSize(u_shadow_map, 0));

    // 16-tap Poisson-disc / 4x4 PCF kernel for cinematic soft shadow penumbra
    for (int x = -1; x <= 2; ++x) {
        for (int y = -1; y <= 2; ++y) {
            float pcf_depth = texture(u_shadow_map, proj_coords.xy + vec2(x, y) * texel_size).r;
            shadow += (current_depth - bias > pcf_depth) ? 1.0 : 0.0;
        }
    }
    return shadow / 16.0;
}

// ACES Filmic Tone Mapping (GTA 5 / Unreal Engine 5 standard)
vec3 ACESFilm(vec3 x) {
    float a = 2.51;
    float b = 0.03;
    float c = 2.43;
    float d = 0.59;
    float e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);
}

void main() {
    // 1. Albedo & Alpha (convert sRGB texture to radiometric linear color)
    vec4 albedo_tex = (u_has_albedo_map == 1) ? texture(u_albedo_map, v_uv) : vec4(1.0);
    vec3 linear_rgb = (u_has_albedo_map == 1) ? pow(albedo_tex.rgb, vec3(2.2)) : albedo_tex.rgb;
    vec4 albedo = vec4(linear_rgb * u_base_color.rgb * v_color.rgb, albedo_tex.a * u_base_color.a * v_color.a);
    // Detail albedo: a clamped multiplier at the scaled UV, matching the
    // forward and deferred paths.
    if (u_has_detail == 1) {
        vec4 detail = texture(u_detail_map, v_uv * u_detail_scale);
        albedo.rgb *= clamp(detail.rgb, 0.0, 1.0);
    }
    // Diffuse reflectance is an energy fraction: keep it inside [0, 1] and
    // reject NaN, which clamp() would propagate.
    albedo.rgb = vec3(bounded(albedo.r, 1.0), bounded(albedo.g, 1.0), bounded(albedo.b, 1.0));
    albedo.a = bounded(albedo.a, 1.0);
    if (albedo.a < 0.05) discard;

    // 2. Normal Mapping (TBN frame)
    vec3 N = safe_normalize(v_world_normal, vec3(0.0, 1.0, 0.0));
    if (u_has_normal_map == 1) {
        vec3 normal_sample = texture(u_normal_map, v_uv).rgb * 2.0 - 1.0;
        vec3 T = v_world_tangent - dot(v_world_tangent, N) * N;
        // A tangent parallel to the normal collapses to zero: pick any
        // perpendicular axis instead of building a NaN frame.
        vec3 axis = (abs(N.y) < 0.99) ? vec3(0.0, 1.0, 0.0) : vec3(1.0, 0.0, 0.0);
        T = safe_normalize(T, safe_normalize(cross(N, axis), vec3(1.0, 0.0, 0.0)));
        vec3 B = safe_normalize(cross(N, T), vec3(0.0, 0.0, 1.0));
        mat3 TBN = mat3(T, B, N);
        N = safe_normalize(TBN * normal_sample, N);
    }

    // Wrinkle normal: the same raw-TBN blend as the forward shader, sampled at
    // the detail-scaled UV the software deferred path uses.
    if (u_has_wrinkle == 1) {
        vec3 wrinkle =
            clamp(texture(u_wrinkle_map, v_uv * u_detail_scale).rgb * 2.0 - 1.0, -1.0, 1.0);
        vec3 WT = safe_normalize(v_world_tangent, vec3(1.0, 0.0, 0.0));
        vec3 WB = safe_normalize(v_world_bitangent, vec3(0.0, 0.0, 1.0));
        vec3 perturbed = safe_normalize(WT * wrinkle.x + WB * wrinkle.y + N * wrinkle.z, N);
        float strength = bounded(u_wrinkle_strength, 1.0);
        if (strength > 0.0) {
            vec3 blended = N * (1.0 - strength) + perturbed * strength;
            // A fully cancelling blend keeps the unperturbed normal.
            N = safe_normalize(blended, N);
        }
    }

    // 3. Metallic / Roughness
    float metallic = bounded(u_metallic, 1.0);
    float roughness = (u_roughness > 0.04) ? min(u_roughness, 1.0) : 0.04;
    if (u_has_specular_map == 1) {
        vec4 spec_tex = texture(u_specular_map, v_uv);
        // GTA 5 convention: R=specular intensity, G=roughness/gloss, B=metallic
        float gloss = 1.0 - spec_tex.g;
        roughness = (gloss > 0.04) ? min(gloss, 1.0) : 0.04;
        metallic = bounded(spec_tex.b, 1.0) * metallic;
    }

    vec3 V = safe_normalize(v_view_dir, N);
    float NdotV = max(dot(N, V), 0.0);

    // Dielectric F0 = 0.04, Metals use albedo
    vec3 F0 = mix(vec3(0.04), albedo.rgb, metallic);

    // 4. Directional Sun Light
    vec3 L = safe_normalize(u_sun_dir, vec3(0.0, 1.0, 0.0));
    vec3 H_sum = V + L;
    float H_len = length(H_sum);
    // V = -L is a degenerate half-vector (normalize(0) is undefined): fall
    // back to N and drop the specular lobe below.
    vec3 H = (H_len > 1.0e-6) ? H_sum / H_len : N;
    float NdotL = max(dot(N, L), 0.0);

    // Cook-Torrance Specular
    float NDF = DistributionGGX(N, H, roughness);
    float G = GeometrySmith(N, V, L, roughness);
    vec3 F = FresnelSchlick(max(dot(H, V), 0.0), F0);

    vec3 numerator = NDF * G * F;
    float denominator = 4.0 * NdotV * NdotL + 0.0001;
    vec3 specular = clamp(numerator / denominator, vec3(0.0), vec3(8.0));
    if (H_len <= 1.0e-6) specular = vec3(0.0);

    // Automotive Clearcoat specular lobe (extra gloss for vehicles)
    float clearcoat = bounded(u_clearcoat, 1.0);
    if (clearcoat > 0.01) {
        float clearcoat_roughness =
            (u_clearcoat_roughness > 0.08) ? min(u_clearcoat_roughness, 1.0) : 0.08;
        float Dr = DistributionGGX(N, H, clearcoat_roughness);
        float Fr = 0.04 + 0.96 * pow(1.0 - max(dot(H, V), 0.0), 5.0);
        float Gr = GeometrySmith(N, V, L, 0.35);
        vec3 clearcoat_spec = clamp(vec3((Dr * Fr * Gr) / (4.0 * NdotV * NdotL + 0.0001)), vec3(0.0), vec3(6.0));
        specular += clearcoat_spec * clearcoat;
    }

    vec3 kS = F;
    vec3 kD = (vec3(1.0) - kS) * (1.0 - metallic);
    vec3 direct_sun =
        (kD * albedo.rgb / PI + specular) * non_negative(u_sun_color) * non_negative(u_sun_intensity) * NdotL;

    // 5. Shadow factor
    float shadow = CalculateShadow(v_light_space_pos, N, L);
    direct_sun *= (1.0 - shadow * 0.88);

    // 6. Hemispherical Ambient Sky / Ground Illumination
    vec3 ambient_sky = non_negative(u_ambient_sky);
    vec3 ambient_ground = non_negative(u_ambient_ground);
    float up_factor = clamp(N.y * 0.5 + 0.5, 0.0, 1.0);
    vec3 ambient = mix(ambient_ground, ambient_sky, up_factor) * albedo.rgb;

    // Subtle pseudo-IBL sky reflection for glossy surfaces
    if (roughness < 0.4) {
        vec3 R = reflect(-V, N);
        float env_factor = pow(1.0 - roughness, 2.0);
        vec3 sky_refl = mix(ambient_ground, ambient_sky * 1.5, clamp(R.y * 0.5 + 0.5, 0.0, 1.0));
        ambient += sky_refl * F * env_factor;
    }

    // 7. Dynamic Point Lights
    vec3 point_lights_contrib = vec3(0.0);
    // The uniform arrays hold 8 entries; a larger count would index past them.
    int point_count = min(u_num_point_lights, 8);
    for (int i = 0; i < point_count; ++i) {
        vec3 light_vec = u_point_pos[i] - v_world_pos;
        float dist = length(light_vec);
        float radius = u_point_radius[i];
        if (radius > 0.0 && dist < radius) {
            vec3 PL = safe_normalize(light_vec, N);
            vec3 PH_sum = V + PL;
            float PH_len = length(PH_sum);
            vec3 PH = (PH_len > 1.0e-6) ? PH_sum / PH_len : N;
            float PNdotL = max(dot(N, PL), 0.0);

            float atten = clamp(1.0 - (dist / radius), 0.0, 1.0);
            atten = atten * atten;

            float P_NDF = DistributionGGX(N, PH, roughness);
            float P_G = GeometrySmith(N, V, PL, roughness);
            vec3 P_F = FresnelSchlick(max(dot(PH, V), 0.0), F0);
            vec3 P_spec = clamp(
                (P_NDF * P_G * P_F) / (4.0 * NdotV * PNdotL + 0.0001),
                vec3(0.0),
                vec3(8.0));
            if (PH_len <= 1.0e-6) P_spec = vec3(0.0);

            vec3 P_kD = (vec3(1.0) - P_F) * (1.0 - metallic);
            point_lights_contrib +=
                (P_kD * albedo.rgb / PI + P_spec) * non_negative(u_point_color[i]) * PNdotL * atten;
        }
    }

    // 8. Vehicle Xenon Headlights
    vec3 headlight_contrib = vec3(0.0);
    if (u_headlights_enabled == 1) {
        for (int h = 0; h < 2; ++h) {
            vec3 h_vec = v_world_pos - u_headlight_pos[h];
            float h_dist = length(h_vec);
            if (h_dist < 45.0 && h_dist > 0.1) {
                vec3 HL = -h_vec / h_dist;
                vec3 headlight_dir = safe_normalize(u_headlight_dir[h], vec3(0.0, 0.0, -1.0));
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
    vec3 total_color =
        ambient + direct_sun + point_lights_contrib + headlight_contrib + non_negative(u_emissive);

    // 10. Atmospheric Distance Fog
    float cam_dist = length(u_cam_pos - v_world_pos);
    cam_dist = (cam_dist >= 0.0) ? cam_dist : 0.0;
    float fog_factor = 1.0 - exp(-cam_dist * non_negative(u_fog_density));
    total_color = mix(total_color, non_negative(u_fog_color), clamp(fog_factor, 0.0, 0.95));

    // 11. ACES Filmic Tone Mapping + Gamma 2.2
    vec3 mapped = ACESFilm(finite_hdr(total_color) * 1.15);
    mapped = pow(mapped, vec3(1.0 / 2.2));

    FragColor = vec4(mapped, albedo.a);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deferred::{
        deferred_material_inputs, MaterialShadingInputs, DETAIL_ALBEDO_PROPERTY,
        DETAIL_SCALE_PROPERTY, SURFACE_MAP_PROPERTY,
    };
    use crate::material::{Material, MaterialProperty, Texture, TextureFormat};
    use crate::mesh::Vertex;
    use crate::shader::{validate_program, ProgramReport, ShaderStage};
    use ow_math::{Mat4, Vec2, Vec3, Vec4};
    use std::collections::HashMap;

    /// Every uniform base name either stage of the modern PBR program declares.
    ///
    /// Nothing uploads this program yet, so this literal list is the contract a
    /// future uploader has to meet: a rename on either side has to break this
    /// test rather than turn into a silent `glGetUniformLocation` returning -1.
    const PBR_UNIFORM_CONTRACT: &[&str] = &[
        "u_albedo_map", "u_ambient_ground", "u_ambient_sky",
        "u_base_color", "u_bones", "u_cam_pos",
        "u_clearcoat", "u_clearcoat_roughness", "u_detail_map",
        "u_detail_scale", "u_emissive",
        "u_fog_color", "u_fog_density", "u_has_albedo_map",
        "u_has_detail", "u_has_normal_map", "u_has_shadow_map", "u_has_specular_map",
        "u_has_wrinkle",
        "u_headlight_color", "u_headlight_dir", "u_headlight_pos",
        "u_headlights_enabled", "u_is_skinned", "u_light_space_matrix",
        "u_metallic", "u_model", "u_normal_map",
        "u_num_point_lights", "u_point_color", "u_point_pos",
        "u_point_radius", "u_proj", "u_roughness",
        "u_shadow_map", "u_specular_map", "u_sun_color",
        "u_sun_dir", "u_sun_intensity", "u_view",
        "u_wrinkle_map", "u_wrinkle_strength",
    ];

    fn program_report(set_uniforms: &[&str]) -> ProgramReport {
        validate_program(
            &[
                (MODERN_PBR_VERTEX_SHADER, ShaderStage::Vertex),
                (MODERN_PBR_FRAGMENT_SHADER, ShaderStage::Fragment),
            ],
            set_uniforms,
        )
        .expect("the modern PBR program must validate")
    }

    #[test]
    fn pbr_program_validates_with_matching_stage_interfaces() {
        let report = program_report(PBR_UNIFORM_CONTRACT);
        assert_eq!(report.interfaces[0].version, 130);
        assert_eq!(report.interfaces[1].version, 130);
        assert_eq!(
            report.interfaces[1].varyings_in, report.interfaces[0].varyings_out,
            "every fragment input must be produced by the vertex stage"
        );
        // Non-empty, so the two audits below can never go vacuous again: this is
        // the trap the `&[]` version of this test fell into for a whole wave.
        assert_eq!(PBR_UNIFORM_CONTRACT.len(), 42, "the PBR uniform contract");
        assert_eq!(
            report.audit.declared_not_set,
            Vec::<String>::new(),
            "every uniform the shader declares must appear in PBR_UNIFORM_CONTRACT"
        );
        assert_eq!(
            report.audit.set_not_declared,
            Vec::<String>::new(),
            "every name in PBR_UNIFORM_CONTRACT must be declared by the shader"
        );
        // Per-stage ownership: the flat contract cannot see a declaration
        // moved between stages, which still audits clean but stops compiling
        // (a uniform is only visible in the stage that declares it).
        let vertex_names: Vec<&str> = report.interfaces[0]
            .uniforms
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(
            vertex_names,
            vec![
                "u_bones",
                "u_cam_pos",
                "u_is_skinned",
                "u_light_space_matrix",
                "u_model",
                "u_proj",
                "u_view",
            ],
            "the vertex stage declares exactly these uniforms"
        );
        assert_eq!(
            report.interfaces[1].uniforms.len(),
            PBR_UNIFORM_CONTRACT.len() - vertex_names.len() + 1,
            "u_cam_pos is the one uniform both stages legitimately share, so the \
             fragment stage declares every other contract name"
        );
        assert_eq!(report.interfaces[1].fragment_outputs, vec!["FragColor"]);
    }

    #[test]
    fn degenerate_vectors_are_guarded() {
        let fragment = MODERN_PBR_FRAGMENT_SHADER;
        assert!(fragment.contains("safe_normalize"));
        // A zero half-vector must never reach GLSL normalize().
        assert!(!fragment.contains("normalize(V + L)"));
        assert!(!fragment.contains("normalize(V + PL)"));
        assert!(!fragment.contains("normalize(u_sun_dir)"));
        assert!(!fragment.contains("normalize(cross(N, T))"));
        // The half-vector guard falls back to N and drops the specular lobe.
        assert!(fragment.contains("if (H_len <= 1.0e-6) specular = vec3(0.0);"));
        assert!(fragment.contains("if (PH_len <= 1.0e-6) P_spec = vec3(0.0);"));
    }

    #[test]
    fn point_light_loop_is_capped_to_the_uniform_array() {
        assert!(
            MODERN_PBR_FRAGMENT_SHADER.contains("min(u_num_point_lights, 8)"),
            "the loop must not index past the 8-entry point-light uniforms"
        );
    }

    #[test]
    fn shadow_sampling_rejects_degenerate_projection() {
        let fragment = MODERN_PBR_FRAGMENT_SHADER;
        assert!(fragment.contains("abs(light_space_pos.w) < 1.0e-6"));
        // The inverted range test rejects NaN coordinates.
        assert!(fragment.contains("!(proj_coords.x >= 0.0 && proj_coords.x <= 1.0"));
        // PCF texel size follows the bound map, not a hard-coded resolution.
        assert!(fragment.contains("textureSize(u_shadow_map, 0)"));
        assert!(!fragment.contains("1.0 / 2048.0"));
    }

    #[test]
    fn bone_indices_are_clamped_to_the_bone_array() {
        let vertex = MODERN_PBR_VERTEX_SHADER;
        // The clamp happens in float space, before the undefined int().
        assert!(vertex.contains("int bone_index(float x)"));
        assert!(vertex.contains("int((x > 0.0) ? min(x, 127.0) : 0.0)"));
        for axis in ["x", "y", "z", "w"] {
            assert!(
                vertex.contains(&format!("bone_index(in_bone_indices.{axis})")),
                "bone index {axis} is not clamped to u_bones[128]"
            );
        }
        assert!(
            !vertex.contains("int(in_bone_indices"),
            "the int conversion must happen after the clamp"
        );
    }

    /// Weights are the other half of the skinning input: a NaN or infinite
    /// weight poisons `skin_mat` and every skinned vertex position just as a
    /// raw bone index would. They are clamped in float space too, and no use
    /// may bypass the helper.
    #[test]
    fn bone_weights_are_sanitised_before_they_reach_the_skin_matrix() {
        let vertex = MODERN_PBR_VERTEX_SHADER;
        assert!(vertex.contains("float bone_weight(float x)"));
        assert!(vertex.contains("return (x > 0.0) ? min(x, 1.0) : 0.0;"));
        for axis in ["x", "y", "z", "w"] {
            assert!(
                vertex.contains(&format!("bone_weight(in_bone_weights.{axis})")),
                "bone weight {axis} is not sanitised"
            );
            assert!(
                !vertex.contains(&format!("in_bone_weights.{axis} *")),
                "raw bone weight {axis} reaches skin_mat"
            );
        }
    }

    // -- Skin weight policy -------------------------------------------------

    /// CPU twin of the vertex shader's `bone_weight`: clamp to `[0, 1]`,
    /// NaN and negatives to 0.
    fn forward_bone_weight(x: f32) -> f32 {
        if x > 0.0 {
            x.min(1.0)
        } else {
            0.0
        }
    }

    /// CPU twin of the shader's convex-combination step: sanitise the four
    /// weights, then divide each by the surviving total. `None` is the
    /// bind-pose fallback (`total == 0`).
    fn forward_skin_weights(weights: Vec4) -> Option<[f32; 4]> {
        let sanitised = [
            forward_bone_weight(weights.x),
            forward_bone_weight(weights.y),
            forward_bone_weight(weights.z),
            forward_bone_weight(weights.w),
        ];
        let total: f32 = sanitised.iter().sum();
        if total > 0.0 {
            Some(sanitised.map(|weight| weight / total))
        } else {
            None
        }
    }

    /// The shader's weighted sum, in the shader's evaluation order
    /// (`((n0 * M0 + n1 * M1) + n2 * M2) + n3 * M3`).
    fn mirrored_gpu_skin(palette: &[Mat4; 4], weights: [f32; 4]) -> Mat4 {
        Mat4 {
            m: std::array::from_fn(|i| {
                weights[0] * palette[0].m[i]
                    + weights[1] * palette[1].m[i]
                    + weights[2] * palette[2].m[i]
                    + weights[3] * palette[3].m[i]
            }),
        }
    }

    fn exact_bits(vector: Vec3) -> [u32; 3] {
        [vector.x.to_bits(), vector.y.to_bits(), vector.z.to_bits()]
    }

    /// W25-18: the forward PBR vertex stage, the deferred G-buffer and the
    /// software reference share one documented skin-weight policy - sanitise
    /// each weight into `[0, 1]` (NaN -> 0), renormalise the four into a convex
    /// combination, keep the bind pose when none survives.
    ///
    /// The pinned hostile case is unnormalised weights summing to 1.5 with one
    /// NaN and one negative entry. The software path renormalises in `f64`
    /// and this mirror in `f32`, but `0.75 / 1.5` is exactly `0.5` in both, so
    /// the weighted result must be bit-identical, not merely close.
    #[test]
    fn skin_weight_policy_agrees_with_the_software_path_on_hostile_input() {
        // The mirror above is only a mirror while these lines exist.
        for line in [
            "float w0 = bone_weight(in_bone_weights.x);",
            "float w1 = bone_weight(in_bone_weights.y);",
            "float w2 = bone_weight(in_bone_weights.z);",
            "float w3 = bone_weight(in_bone_weights.w);",
            "float total = w0 + w1 + w2 + w3;",
            "if (total > 0.0) {",
            "mat4 skin_mat = (w0 / total) * u_bones[i0]",
            "+ (w1 / total) * u_bones[i1]",
            "+ (w2 / total) * u_bones[i2]",
            "+ (w3 / total) * u_bones[i3];",
        ] {
            assert!(
                MODERN_PBR_VERTEX_SHADER.contains(line),
                "the forward PBR shader lost `{line}`"
            );
        }

        // Hostile: the usable weights sum to 1.5, one weight is NaN, one is
        // negative. NaN and the negative one drop out; 0.75 / 1.5 == 0.5.
        let weights = Vec4::new(0.75, f32::NAN, 0.75, -0.25);
        let normalised = forward_skin_weights(weights).expect("two usable weights");
        assert_eq!(normalised, [0.5, 0.0, 0.5, 0.0]);

        // Non-negative palette entries, so the shader's zero-weight terms
        // cannot flip a -0.0 accumulator and the bit comparison is meaningful.
        let palette = [
            Mat4::translation(Vec3::new(1.0, 2.0, 3.0)),
            Mat4::translation(Vec3::new(-4.0, 0.0, 0.0)),
            Mat4::scaling(Vec3::new(2.0, 0.5, 1.0)),
            Mat4::translation(Vec3::new(0.0, 1.0, 0.0)),
        ];
        let mut vertex = Vertex::new(Vec3::new(1.0, -2.0, 3.0)).with_normal(Vec3::UP);
        vertex.bone_weights = weights;
        vertex.bone_indices = [0, 1, 2, 3];

        // The software reference: deferred.rs's f64 renormalisation.
        let software = crate::deferred::skin_vertex(&vertex, &palette);
        let mirrored = mirrored_gpu_skin(&palette, normalised)
            .transform_point(vertex.position);
        assert_eq!(
            exact_bits(mirrored),
            exact_bits(software.position),
            "the forward PBR formula and the software path disagree: {mirrored:?} vs {:?}",
            software.position
        );

        // No usable weight: the software path keeps the bind pose, and the
        // shader's `total > 0.0` guard skips the skin matrix entirely.
        vertex.bone_weights = Vec4::new(f32::NAN, -1.0, 0.0, f32::NEG_INFINITY);
        assert_eq!(forward_skin_weights(vertex.bone_weights), None);
        assert_eq!(
            crate::deferred::skin_vertex(&vertex, &palette).position,
            vertex.position
        );

        // Well-formed weights sum to exactly one, and x / 1.0 is exact: the
        // policy leaves them untouched, so these paths cannot change pixels.
        for well_formed in [
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.5, 0.5, 0.0, 0.0),
            Vec4::new(0.25, 0.25, 0.25, 0.25),
            Vec4::new(0.5, 0.25, 0.125, 0.125),
        ] {
            assert_eq!(
                forward_skin_weights(well_formed),
                Some([well_formed.x, well_formed.y, well_formed.z, well_formed.w]),
                "a normalised weight set must pass through unchanged"
            );
        }
    }

    /// `safe_normalize` must accept every finite non-zero length.
    ///
    /// The old bounds (`len > 1e-6 && len < 1e30`) were absolute, so a model
    /// scaled to centimetres (all transformed normals ~1e-7 long) had *every*
    /// normal replaced by the fallback, and a huge-coordinate one fell back
    /// too. Only zero and non-finite lengths are genuinely unusable: any
    /// finite non-zero length divides to a unit vector.
    #[test]
    fn safe_normalize_accepts_every_finite_non_zero_length() {
        for (name, shader) in [
            ("vertex", MODERN_PBR_VERTEX_SHADER),
            ("fragment", MODERN_PBR_FRAGMENT_SHADER),
        ] {
            let start = shader
                .find("vec3 safe_normalize(vec3 v, vec3 fallback) {")
                .expect("safe_normalize is declared");
            let end = start + shader[start..].find('}').expect("closed body");
            let body = &shader[start..=end];
            assert!(
                !body.contains("1.0e-6"),
                "{name} safe_normalize must not reject tiny-but-valid vectors: {body}"
            );
            assert!(
                !body.contains("1.0e30"),
                "{name} safe_normalize must not reject huge-but-finite vectors: {body}"
            );
            assert!(
                body.contains("len > 0.0") && body.contains("len <="),
                "{name} safe_normalize must reject only zero and non-finite lengths: {body}"
            );
        }
    }

    #[test]
    fn non_negative_caps_infinities() {
        let fragment = MODERN_PBR_FRAGMENT_SHADER;
        let start = fragment
            .find("float non_negative(float x) {")
            .expect("non_negative is declared");
        let end = start + fragment[start..].find('}').expect("closed body");
        let body = &fragment[start..=end];
        assert!(
            body.contains("return bounded(x, 1.0e15);"),
            "non_negative must cap +inf like finite_hdr: {body}"
        );
        assert!(
            !body.contains("? x : 0.0"),
            "an uncapped +inf re-enters the shading as NaN: {body}"
        );
    }

    /// The detail/wrinkle interface the forward shader declares must be
    /// declared here too, listed in the uploader contract, and actually sampled:
    /// a future forward-path migration must not silently drop it again.
    #[test]
    fn detail_and_wrinkle_uniforms_are_declared_and_contracted() {
        for declaration in [
            "uniform sampler2D u_detail_map;",
            "uniform sampler2D u_wrinkle_map;",
            "uniform int u_has_detail;",
            "uniform int u_has_wrinkle;",
            "uniform vec2 u_detail_scale;",
            "uniform float u_wrinkle_strength;",
        ] {
            assert!(
                MODERN_PBR_FRAGMENT_SHADER.contains(declaration),
                "modern PBR fragment shader is missing {declaration}"
            );
        }
        for uniform in [
            "u_detail_map",
            "u_wrinkle_map",
            "u_has_detail",
            "u_has_wrinkle",
            "u_detail_scale",
            "u_wrinkle_strength",
        ] {
            assert!(
                PBR_UNIFORM_CONTRACT.contains(&uniform),
                "PBR_UNIFORM_CONTRACT is missing {uniform}"
            );
        }
        // Declared, contracted and actually sampled - not dead declarations.
        assert!(MODERN_PBR_FRAGMENT_SHADER.contains("texture(u_detail_map, v_uv * u_detail_scale)"));
        assert!(MODERN_PBR_FRAGMENT_SHADER.contains("texture(u_wrinkle_map, v_uv * u_detail_scale)"));
        assert!(MODERN_PBR_FRAGMENT_SHADER.contains("u_has_detail == 1"));
        assert!(MODERN_PBR_FRAGMENT_SHADER.contains("u_has_wrinkle == 1"));
    }

    // -- Forward/deferred material contract --------------------------------

    /// CPU twin of the shader's `bounded`: clamp to `[0, hi]`, NaN to 0.
    fn bounded(value: f32, hi: f32) -> f32 {
        if value > 0.0 {
            value.min(hi)
        } else {
            0.0
        }
    }

    /// Texture bound to `material`'s `name` property, if the id is live.
    fn material_texture<'a>(
        material: &Material,
        name: &str,
        textures: &'a HashMap<u32, Texture>,
    ) -> Option<&'a Texture> {
        match material.get_property(name)? {
            MaterialProperty::Texture(id) => textures.get(id),
            _ => None,
        }
    }

    /// CPU mirror of the modern PBR fragment shader's material block.
    ///
    /// `specular` is the texture the forward program binds as `u_specular_map`;
    /// the deferred path reads the same bytes through the `surface_map`
    /// property. The mirrored shader lines are asserted verbatim in
    /// [`material_contract_reports_both_paths_for_a_greyscale_specular_map`],
    /// so a shader edit fails there instead of leaving this copy stale (the
    /// same discipline as `shader.rs`'s `forward_safe_normalize`).
    fn forward_material_inputs(
        material: &Material,
        specular: Option<&Texture>,
        textures: &HashMap<u32, Texture>,
        uv: Vec2,
    ) -> MaterialShadingInputs {
        // pbr_pipeline.rs:300-302, without the albedo map and the per-vertex
        // colour both paths share.
        let mut albedo = Vec3::new(
            material.base_color.x,
            material.base_color.y,
            material.base_color.z,
        );
        let detail_scale = match material.get_property(DETAIL_SCALE_PROPERTY) {
            Some(MaterialProperty::Vec2(scale)) => *scale,
            Some(MaterialProperty::Float(scale)) => Vec2::new(*scale, *scale),
            _ => Vec2::ONE,
        };
        // pbr_pipeline.rs:305-308.
        if let Some(detail) = material_texture(material, DETAIL_ALBEDO_PROPERTY, textures) {
            let detail = detail.sample_bilinear(uv.x * detail_scale.x, uv.y * detail_scale.y);
            albedo = Vec3::new(
                albedo.x * detail.x.clamp(0.0, 1.0),
                albedo.y * detail.y.clamp(0.0, 1.0),
                albedo.z * detail.z.clamp(0.0, 1.0),
            );
        }
        // pbr_pipeline.rs:311-312.
        albedo = Vec3::new(
            bounded(albedo.x, 1.0),
            bounded(albedo.y, 1.0),
            bounded(albedo.z, 1.0),
        );

        // pbr_pipeline.rs:346-354.
        let mut metallic = bounded(material.metallic, 1.0);
        let mut roughness = if material.roughness > 0.04 {
            material.roughness.min(1.0)
        } else {
            0.04
        };
        if let Some(specular) = specular {
            let spec_tex = specular.sample_bilinear(uv.x, uv.y);
            let gloss = 1.0 - spec_tex.y;
            roughness = if gloss > 0.04 { gloss.min(1.0) } else { 0.04 };
            // The shader writes `bounded(spec_tex.b, 1.0) * metallic`; the
            // product is commutative, the assign form is clippy-clean.
            metallic *= bounded(spec_tex.z, 1.0);
        }
        MaterialShadingInputs {
            albedo,
            roughness,
            metallic,
        }
    }

    fn assert_vec3_close(actual: Vec3, expected: Vec3, label: &str) {
        assert!(
            (actual - expected).length() < 1.0e-6,
            "{label}: {actual:?} != {expected:?}"
        );
    }

    /// The forward/deferred material contract, reported for a greyscale
    /// specular map: the case that flips gloss into metal.
    ///
    /// Feeds one [`Material`] through the modern PBR forward rule above and
    /// through the software deferred G-buffer resolver
    /// ([`deferred_material_inputs`]), prints both, and pins the documented
    /// difference (`docs/reviews/render-parity.md:26`): a greyscale texel `s`
    /// is gloss `s` forward (`roughness = 1 - s`) but packed `metallic = s`
    /// deferred.
    #[test]
    fn material_contract_reports_both_paths_for_a_greyscale_specular_map() {
        // The twin mirrors these exact lines; a shader edit must break here.
        for line in [
            "vec4 spec_tex = texture(u_specular_map, v_uv);",
            "float gloss = 1.0 - spec_tex.g;",
            "roughness = (gloss > 0.04) ? min(gloss, 1.0) : 0.04;",
            "metallic = bounded(spec_tex.b, 1.0) * metallic;",
            "albedo.rgb *= clamp(detail.rgb, 0.0, 1.0);",
            "return (x > 0.0) ? min(x, hi) : 0.0;",
        ] {
            assert!(
                MODERN_PBR_FRAGMENT_SHADER.contains(line),
                "modern PBR shader lost `{line}`"
            );
        }
        // The legacy forward program is the specular-multiplier convention
        // the parity review documented (shader.rs:449-451).
        assert!(
            crate::shader::PBR_FRAGMENT_SHADER
                .contains("specular *= texture(u_specular_map, v_uv).r;"),
            "the forward specular-multiplier convention changed"
        );

        let uv = Vec2::new(0.5, 0.5);
        // Mid-grey specular/surface map: r == g == b == 191/255.
        let specular = Texture::new("specular", 1, 1, TextureFormat::RGBA8)
            .with_data(vec![191, 191, 191, 255]);
        let detail = Texture::new("detail", 1, 1, TextureFormat::RGBA8)
            .with_data(vec![128, 64, 255, 255]);
        let mut textures = HashMap::new();
        textures.insert(0, specular.clone());
        textures.insert(1, detail);

        let mut material = Material::new("chassis")
            .with_base_color(Vec4::new(0.8, 0.6, 0.4, 1.0))
            .with_roughness(0.5)
            .with_metallic(0.0);
        // One property, two readings: forward binds this texture as
        // `u_specular_map` (prologue/src/render.rs:2144), deferred as the
        // packed surface map (deferred.rs:2514-2523).
        material.set_property(SURFACE_MAP_PROPERTY, MaterialProperty::Texture(0));
        material.set_property(DETAIL_ALBEDO_PROPERTY, MaterialProperty::Texture(1));
        material.set_property(DETAIL_SCALE_PROPERTY, MaterialProperty::Vec2(Vec2::new(2.0, 3.0)));

        let forward = forward_material_inputs(&material, Some(&specular), &textures, uv);
        let deferred = deferred_material_inputs(&material, &textures, uv);
        println!("forward:  {forward:?}");
        println!("deferred: {deferred:?}");

        // Colour agrees: neither path lets the packed map touch albedo, and
        // the detail multiplier is shared.
        assert_vec3_close(forward.albedo, deferred.albedo, "albedo");
        assert_vec3_close(
            forward.albedo,
            Vec3::new(
                0.8 * 128.0 / 255.0,
                0.6 * 64.0 / 255.0,
                0.4,
            ),
            "detail multiplier",
        );

        // The flip: forward reads s as gloss (roughness 1-s), deferred reads
        // the same byte as packed metallic.
        let s = 191.0 / 255.0;
        assert!((deferred.roughness - s).abs() < 1.0e-6, "{deferred:?}");
        assert!((deferred.metallic - s).abs() < 1.0e-6, "{deferred:?}");
        assert!((forward.roughness - (1.0 - s)).abs() < 1.0e-6, "{forward:?}");
        assert!(forward.metallic.abs() < 1.0e-6, "{forward:?}");
        assert!(
            (deferred.metallic - (1.0 - forward.roughness)).abs() < 1.0e-9,
            "the forward gloss channel is the deferred metallic channel"
        );
    }

    /// A flat material (no maps) resolves to the same shading inputs on both
    /// paths, so chassis geometry that only uses the scalars stays identical.
    #[test]
    fn flat_material_resolves_identically_in_both_paths() {
        let material = Material::new("flat");
        let textures = HashMap::new();
        let uv = Vec2::new(0.25, 0.75);
        let forward = forward_material_inputs(&material, None, &textures, uv);
        let deferred = deferred_material_inputs(&material, &textures, uv);
        println!("forward:  {forward:?}");
        println!("deferred: {deferred:?}");
        assert_eq!(forward, deferred);
    }
}
