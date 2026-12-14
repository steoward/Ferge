#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShaderStage {
    Vertex,
    Fragment,
    Geometry,
    Compute,
    TessellationControl,
    TessellationEvaluation,
}

#[derive(Debug, Clone)]
pub struct Shader {
    pub name: String,
    pub stage: ShaderStage,
    pub source: String,
    pub compiled: bool,
    pub handle: u32,
}

impl Shader {
    pub fn new(name: impl Into<String>, stage: ShaderStage, source: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            stage,
            source: source.into(),
            compiled: false,
            handle: 0,
        }
    }

    pub fn vertex(source: impl Into<String>) -> Self {
        Self::new("vertex", ShaderStage::Vertex, source)
    }

    pub fn fragment(source: impl Into<String>) -> Self {
        Self::new("fragment", ShaderStage::Fragment, source)
    }

    pub fn compute(source: impl Into<String>) -> Self {
        Self::new("compute", ShaderStage::Compute, source)
    }
}

#[derive(Debug, Clone)]
pub struct ShaderProgram {
    pub name: String,
    pub vertex_shader: Option<Shader>,
    pub fragment_shader: Option<Shader>,
    pub geometry_shader: Option<Shader>,
    pub compute_shader: Option<Shader>,
    pub linked: bool,
    pub handle: u32,
    pub uniforms: std::collections::HashMap<String, Uniform>,
}

#[derive(Debug, Clone)]
pub struct Uniform {
    pub name: String,
    pub uniform_type: UniformType,
    pub location: i32,
    pub size: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UniformType {
    Float,
    Vec2,
    Vec3,
    Vec4,
    Int,
    Bool,
    Mat3,
    Mat4,
    Sampler2D,
    SamplerCube,
}

impl ShaderProgram {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            vertex_shader: None,
            fragment_shader: None,
            geometry_shader: None,
            compute_shader: None,
            linked: false,
            handle: 0,
            uniforms: std::collections::HashMap::new(),
        }
    }

    pub fn with_vertex_shader(mut self, shader: Shader) -> Self {
        self.vertex_shader = Some(shader);
        self
    }

    pub fn with_fragment_shader(mut self, shader: Shader) -> Self {
        self.fragment_shader = Some(shader);
        self
    }

    pub fn with_geometry_shader(mut self, shader: Shader) -> Self {
        self.geometry_shader = Some(shader);
        self
    }

    pub fn with_compute_shader(mut self, shader: Shader) -> Self {
        self.compute_shader = Some(shader);
        self
    }

    pub fn add_uniform(&mut self, name: impl Into<String>, uniform_type: UniformType) {
        let name = name.into();
        self.uniforms.insert(name.clone(), Uniform {
            name,
            uniform_type,
            location: -1,
            size: 0,
        });
    }

    /// Creates a complete PBR metallic-roughness Cook-Torrance shader program definition.
    pub fn pbr() -> Self {
        Self::new("PBR_CookTorrance")
            .with_vertex_shader(Shader::vertex(PBR_VERTEX_SHADER))
            .with_fragment_shader(Shader::fragment(PBR_FRAGMENT_SHADER))
    }

    /// Creates an atmospheric Rayleigh scattering sky dome shader program definition.
    pub fn sky_dome() -> Self {
        Self::new("SkyDome_RayleighScattering")
            .with_vertex_shader(Shader::vertex(SKY_DOME_VERTEX_SHADER))
            .with_fragment_shader(Shader::fragment(SKY_DOME_FRAGMENT_SHADER))
    }

    /// Creates a vehicle contact ambient occlusion soft ground shadow shader program definition.
    pub fn ground_shadow() -> Self {
        Self::new("Vehicle_GroundShadow")
            .with_vertex_shader(Shader::vertex(GROUND_SHADOW_VERTEX_SHADER))
            .with_fragment_shader(Shader::fragment(GROUND_SHADOW_FRAGMENT_SHADER))
    }
}

// =============================================================================
// Photorealistic Modern GLSL Shaders (OpenGL 4.6 / GLSL 450 Compatible)
// =============================================================================

/// Photorealistic Physically-Based Vertex Shader.
/// Transforms vertex positions, normals, tangents, UVs, and calculates world-space viewing vectors.
pub const PBR_VERTEX_SHADER: &str = r#"#version 130
#extension GL_ARB_explicit_attrib_location : enable

#ifdef GL_ARB_explicit_attrib_location
layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec4 in_color;
layout(location = 3) in vec2 in_uv0;
layout(location = 4) in vec4 in_tangent;
layout(location = 5) in vec3 in_bitangent;
#else
in vec3 in_position;
in vec3 in_normal;
in vec4 in_color;
in vec2 in_uv0;
in vec4 in_tangent;
in vec3 in_bitangent;
#endif

uniform mat4 u_model;
uniform mat4 u_view;
uniform mat4 u_proj;
uniform vec3 u_cam_pos;

out vec3 v_world_pos;
out vec3 v_world_normal;
out vec2 v_uv;
out vec4 v_color;
out vec3 v_view_dir;
out vec3 v_tangent;
out vec3 v_bitangent;

void main() {
    vec4 world_pos = u_model * vec4(in_position, 1.0);
    v_world_pos = world_pos.xyz;
    
    mat3 normal_matrix = mat3(u_model);
    v_world_normal = normalize(normal_matrix * in_normal);
    v_tangent = normalize(normal_matrix * in_tangent.xyz);
    v_bitangent = normalize(normal_matrix * in_bitangent);
    
    v_uv = in_uv0;
    v_color = in_color;
    v_view_dir = normalize(u_cam_pos - world_pos.xyz);
    
    gl_Position = u_proj * u_view * world_pos;
}
"#;

/// Photorealistic Physically-Based Fragment Shader.
///
/// Features:
/// - Full Cook-Torrance GGX microfacet specular BRDF (NDF, Smith Geometric Attenuation, Fresnel-Schlick).
/// - Metallic-Roughness workflow (high-gloss clearcoat car paint, rough diffuse asphalt, reflective tinted glass).
/// - Analytical Golden Hour Environmental Sky & Los Santos Downtown Skyline reflection map.
/// - Low-elevation directional sun light (1.0, 0.85, 0.65) with twilight atmospheric ambient fill (0.22, 0.20, 0.30).
/// - Emissive lighting for xenon headlights, LED taillights, police vector strobes, and skyscraper office windows.
/// - ACES Filmic Tone Mapping and sRGB Gamma Correction (2.2).
pub const PBR_FRAGMENT_SHADER: &str = r#"#version 130

in vec3 v_world_pos;
in vec3 v_world_normal;
in vec2 v_uv;
in vec4 v_color;
in vec3 v_view_dir;
in vec3 v_tangent;
in vec3 v_bitangent;

out vec4 FragColor;

// Metallic-Roughness PBR Material
uniform vec4 u_base_color;
uniform float u_metallic;
uniform float u_roughness;
uniform vec3 u_emissive;
uniform float u_alpha;
uniform int u_has_texture;
uniform sampler2D u_albedo_map;
uniform sampler2D u_normal_map;
uniform sampler2D u_specular_map;
uniform int u_has_normal_map;
uniform int u_has_specular_map;
// Detail/wrinkle maps (same units and math as the deferred G-buffer path).
uniform sampler2D u_detail_map;
uniform sampler2D u_wrinkle_map;
uniform int u_has_detail;
uniform int u_has_wrinkle;
uniform vec2 u_detail_scale;
uniform float u_wrinkle_strength;

// Directional Golden Hour Sun Lighting
uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform float u_sun_intensity;
uniform vec3 u_ambient_sky;
uniform vec3 u_ambient_ground;

// Environment Mode (0 = Los Santos Sunset, 1 = North Yankton Blizzard, 2 = Bank Vault Interior)
uniform int u_env_mode;

// Dynamic Point Lights (Bank Sirens, Thermal Detonation Flash, Headlight Spotlights)
uniform int u_num_point_lights;
uniform vec3 u_point_light_pos[4];
uniform vec3 u_point_light_color[4];
uniform float u_point_light_intensity[4];
uniform float u_point_light_radius[4];

// Atmospheric Fog & Camera
uniform float u_fog_density;
uniform vec3 u_fog_color;
uniform vec3 u_cam_pos;

const float PI = 3.141592653589793;

// Zero-length vectors (degenerate triangles, opposite tangent frames) would
// make GLSL normalize undefined; keep the wrinkle frame finite instead.
vec3 safe_normalize(vec3 v) {
    float len = length(v);
    return len > 1.0e-5 ? v / len : vec3(0.0);
}

// Normal Distribution Function: Trowbridge-Reitz GGX
float DistributionGGX(vec3 N, vec3 H, float roughness) {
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
float GeometrySchlickGGX(float NdotV, float roughness) {
    float r = (roughness + 1.0);
    float k = (r * r) / 8.0;
    
    float num = NdotV;
    float denom = NdotV * (1.0 - k) + k;
    
    return num / max(denom, 0.0000001);
}

// Smith Geometry Term
float GeometrySmith(vec3 N, vec3 V, vec3 L, float roughness) {
    float NdotV = max(dot(N, V), 0.0);
    float NdotL = max(dot(N, L), 0.0);
    float ggx2 = GeometrySchlickGGX(NdotV, roughness);
    float ggx1 = GeometrySchlickGGX(NdotL, roughness);
    
    return ggx1 * ggx2;
}

// Fresnel-Schlick
vec3 fresnelSchlick(float cosTheta, vec3 F0) {
    return F0 + (1.0 - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

// Roughness-dependent Fresnel for Image-Based Environmental Reflections
vec3 fresnelSchlickRoughness(float cosTheta, vec3 F0, float roughness) {
    return F0 + (max(vec3(1.0 - roughness), F0) - F0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}

// Los Santos Golden Hour & North Yankton Environmental Sky & Skyline Reflection
vec3 get_environmental_reflection(vec3 R, float roughness) {
    if (u_env_mode == 1) {
        // North Yankton Winter Blizzard: cold overcast sky, icy snow reflections
        vec3 blizzard_sky = mix(vec3(0.82, 0.85, 0.90), vec3(0.58, 0.65, 0.74), clamp(R.y, 0.0, 1.0));
        vec3 snow_ground  = vec3(0.75, 0.78, 0.82);
        return mix(snow_ground, blizzard_sky, smoothstep(-0.1, 0.1, R.y));
    } else if (u_env_mode == 2) {
        // Bank Vault Interior: dark reinforced concrete & vault steel reflections
        vec3 vault_ceiling = vec3(0.12, 0.11, 0.10);
        vec3 vault_floor   = vec3(0.05, 0.05, 0.06);
        return mix(vault_floor, vault_ceiling, clamp(R.y * 0.5 + 0.5, 0.0, 1.0));
    }

    float elevation = clamp(R.y, 0.0, 1.0);
    vec3 sky_zenith  = vec3(0.08, 0.14, 0.32);   // Deep celestial twilight
    vec3 sky_mid     = vec3(0.48, 0.28, 0.42);   // Lavender dusk
    vec3 sky_horizon = vec3(0.98, 0.58, 0.26);   // Warm sunset amber
    
    vec3 sky_color = mix(sky_horizon, sky_mid, smoothstep(0.0, 0.3, elevation));
    sky_color = mix(sky_color, sky_zenith, smoothstep(0.3, 1.0, elevation));
    
    // Sun reflection highlight
    vec3 sun_dir_norm = normalize(u_sun_dir);
    float sun_align = max(dot(R, sun_dir_norm), 0.0);
    float sun_spec_power = mix(256.0, 8.0, roughness);
    float sun_halo = pow(sun_align, sun_spec_power) * mix(3.5, 0.5, roughness);
    sky_color += u_sun_color * sun_halo;
    
    // Procedural skyscraper skyline silhouette reflections along the horizon
    float azimuth = atan(R.z, R.x);
    float building_height = 0.04 + 0.08 * abs(sin(azimuth * 6.0)) + 0.12 * abs(cos(azimuth * 14.0));
    if (R.y > 0.0 && R.y < building_height) {
        float window_grid = step(0.65, fract(azimuth * 32.0)) * step(0.6, fract(R.y * 50.0));
        vec3 window_glow = vec3(1.8, 1.4, 0.8) * window_grid;
        vec3 tower_body = vec3(0.05, 0.06, 0.09);
        sky_color = mix(tower_body + window_glow, sky_color, roughness * 0.7);
    }
    
    // Ground reflection below horizon (dark tarmac road)
    vec3 ground_color = vec3(0.08, 0.07, 0.09);
    vec3 env = mix(ground_color, sky_color, smoothstep(-0.15, 0.05, R.y));
    return env;
}

// ACES Filmic Tone Mapping Curve
vec3 ACESFilm(vec3 x) {
    float a = 2.51;
    float b = 0.03;
    float c = 2.43;
    float d = 0.59;
    float e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);
}

void main() {
    // 1. Resolve Albedo & Alpha
    vec4 tex_color = vec4(1.0);
    if (u_has_texture == 1) {
        tex_color = texture(u_albedo_map, v_uv);
    }
    vec3 albedo = u_base_color.rgb * v_color.rgb * tex_color.rgb;
    float alpha = u_base_color.a * v_color.a * tex_color.a * u_alpha;
    
    if (alpha <= 0.01) {
        discard;
    }

    // Detail albedo: a clamped multiplier sampled at the scaled UV, matching
    // the deferred software/G-buffer paths.
    if (u_has_detail == 1) {
        vec4 detail = texture(u_detail_map, v_uv * u_detail_scale);
        albedo *= clamp(detail.rgb, 0.0, 1.0);
    }
    
    // 2. Normal, View Direction, and Vectors
    vec3 N = normalize(v_world_normal);
    if (u_has_normal_map == 1) {
        vec3 sampled = texture(u_normal_map, v_uv).rgb * 2.0 - 1.0;
        vec3 T = normalize(v_tangent);
        vec3 B = normalize(v_bitangent);
        N = normalize(mat3(T, B, N) * sampled);
    }
    // Wrinkle normal: decoded like a normal map and applied through the raw
    // TBN (tangent/bitangent normalized but never orthogonalized), then blended
    // by strength. Mirrors the deferred software and G-buffer paths.
    if (u_has_wrinkle == 1) {
        vec3 wrinkle = clamp(texture(u_wrinkle_map, v_uv).rgb * 2.0 - 1.0, -1.0, 1.0);
        vec3 T = safe_normalize(v_tangent);
        vec3 B = safe_normalize(v_bitangent);
        vec3 perturbed = safe_normalize(T * wrinkle.x + B * wrinkle.y + N * wrinkle.z);
        float strength = clamp(u_wrinkle_strength, 0.0, 1.0);
        if (strength > 0.0 && dot(perturbed, perturbed) > 1.0e-8) {
            vec3 blended = N * (1.0 - strength) + perturbed * strength;
            N = safe_normalize(blended);
            // A fully cancelling blend keeps the unperturbed normal.
            if (dot(N, N) < 1.0e-8) {
                N = normalize(v_world_normal);
            }
        }
    }
    vec3 V = normalize(v_view_dir);
    vec3 L = normalize(u_sun_dir);
    vec3 H = normalize(V + L);
    
    float NdotV = max(dot(N, V), 0.0001);
    float NdotL = max(dot(N, L), 0.0);
    
    // 3. PBR Base Reflectance (F0)
    vec3 F0 = mix(vec3(0.04), albedo, u_metallic);
    
    // 4. Direct Sun Light Cook-Torrance Microfacet Specular BRDF
    float NDF = DistributionGGX(N, H, u_roughness);
    float G   = GeometrySmith(N, V, L, u_roughness);
    vec3 F    = fresnelSchlick(max(dot(H, V), 0.0), F0);
    
    vec3 numerator    = NDF * G * F;
    float denominator = 4.0 * NdotV * NdotL + 0.0001;
    vec3 specular     = numerator / denominator;
    if (u_has_specular_map == 1) {
        specular *= texture(u_specular_map, v_uv).r;
    }
    
    vec3 kS = F;
    vec3 kD = (vec3(1.0) - kS) * (1.0 - u_metallic);
    
    vec3 sun_radiance = u_sun_color * u_sun_intensity;
    vec3 Lo = (kD * albedo / PI + specular) * sun_radiance * NdotL;

    // 4b. Dynamic Point Lights (Bank Sirens, Thermal Detonations, Headlight Cones)
    for (int i = 0; i < 4; i++) {
        if (i >= u_num_point_lights) break;
        vec3 light_vec = u_point_light_pos[i] - v_world_pos;
        float d = length(light_vec);
        float radius = u_point_light_radius[i];
        if (d < radius && d > 0.0001) {
            vec3 Lp = normalize(light_vec);
            vec3 Hp = normalize(V + Lp);
            float NdotLp = max(dot(N, Lp), 0.0);
            if (NdotLp > 0.0) {
                float atten = clamp(1.0 - pow(d / radius, 4.0), 0.0, 1.0);
                atten = (atten * atten) / (d * d + 1.0);

                float NDF_p = DistributionGGX(N, Hp, u_roughness);
                float G_p   = GeometrySmith(N, V, Lp, u_roughness);
                vec3 F_p    = fresnelSchlick(max(dot(Hp, V), 0.0), F0);

                vec3 spec_p = (NDF_p * G_p * F_p) / (4.0 * NdotV * NdotLp + 0.0001);
                vec3 kD_p = (vec3(1.0) - F_p) * (1.0 - u_metallic);

                vec3 point_radiance = u_point_light_color[i] * u_point_light_intensity[i] * atten;
                Lo += (kD_p * albedo / PI + spec_p) * point_radiance * NdotLp;
            }
        }
    }
    
    // 5. Environmental Image-Based Lighting & Skyline Reflection
    vec3 R = reflect(-V, N);
    vec3 env_specular = get_environmental_reflection(R, u_roughness);
    
    float hemi = clamp(N.y * 0.5 + 0.5, 0.0, 1.0);
    vec3 env_diffuse = mix(u_ambient_ground, u_ambient_sky, hemi);
    
    vec3 F_env = fresnelSchlickRoughness(NdotV, F0, u_roughness);
    vec3 kD_env = (vec3(1.0) - F_env) * (1.0 - u_metallic);
    
    vec3 ambient = kD_env * env_diffuse * albedo + F_env * env_specular;
    
    // 6. Direct Emissive Lighting
    vec3 emissive = u_emissive;
    
    // Total HDR Radiance
    vec3 color = Lo + ambient + emissive;
    
    // 7. Atmospheric Distance Fog
    float dist = length(u_cam_pos - v_world_pos);
    float fog_factor = 1.0 - exp(-dist * u_fog_density);
    color = mix(color, u_fog_color, clamp(fog_factor, 0.0, 1.0));
    
    // 8. ACES Tone Mapping & sRGB Gamma Correction
    color = ACESFilm(color);
    color = pow(color, vec3(1.0 / 2.2));
    
    FragColor = vec4(color, alpha);
}
"#;

/// Continuous celestial Rayleigh scattering atmospheric sky dome vertex shader.
pub const SKY_DOME_VERTEX_SHADER: &str = r#"#version 130
#extension GL_ARB_explicit_attrib_location : enable

#ifdef GL_ARB_explicit_attrib_location
layout(location = 0) in vec3 in_position;
#else
in vec3 in_position;
#endif

uniform mat4 u_view_no_trans;
uniform mat4 u_proj;

out vec3 v_ray_dir;

void main() {
    v_ray_dir = normalize(in_position);
    vec4 pos = u_proj * u_view_no_trans * vec4(in_position, 1.0);
    gl_Position = pos.xyww;
}
"#;

/// Continuous celestial Rayleigh scattering atmospheric sky dome fragment shader.
pub const SKY_DOME_FRAGMENT_SHADER: &str = r#"#version 130
in vec3 v_ray_dir;
out vec4 FragColor;

uniform vec3 u_sun_dir;
uniform vec3 u_sun_color;
uniform int u_env_mode; // 0 = Los Santos Sunset Golden Hour, 1 = North Yankton Blizzard, 2 = Bank Vault Interior

vec3 ACESFilm(vec3 x) {
    float a = 2.51;
    float b = 0.03;
    float c = 2.43;
    float d = 0.59;
    float e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);
}

void main() {
    vec3 dir = normalize(v_ray_dir);
    float y = dir.y;
    
    if (u_env_mode == 1) {
        // North Yankton Winter Blizzard: cold, overcast, dense pale grey atmospheric haze
        vec3 zenith_blizzard = vec3(0.58, 0.64, 0.72);
        vec3 horizon_blizzard = vec3(0.85, 0.88, 0.92);
        vec3 ground_blizzard = vec3(0.78, 0.80, 0.84);
        
        vec3 sky = (y > 0.0) ? mix(horizon_blizzard, zenith_blizzard, pow(clamp(y, 0.0, 1.0), 0.6))
                             : mix(horizon_blizzard, ground_blizzard, clamp(-y * 2.0, 0.0, 1.0));
                             
        // Diffused weak sun through blizzard clouds
        float cos_sun = dot(dir, normalize(u_sun_dir));
        if (cos_sun > 0.0) {
            float halo = pow(cos_sun, 4.0) * 0.35 + pow(cos_sun, 16.0) * 0.50;
            sky += u_sun_color * halo * 0.4;
        }
        
        sky = ACESFilm(sky);
        sky = pow(sky, vec3(1.0 / 2.2));
        FragColor = vec4(sky, 1.0);
        return;
    } else if (u_env_mode == 2) {
        // Bank Vault Interior: Dark enclosed concrete / steel ceiling
        vec3 vault_dark = vec3(0.04, 0.04, 0.05);
        FragColor = vec4(vault_dark, 1.0);
        return;
    }
    
    // Atmospheric Rayleigh scattering gradient (Los Santos Sunset Golden Hour)
    vec3 zenith_color = vec3(0.04, 0.08, 0.22);   // Deep celestial midnight indigo
    vec3 upper_sky    = vec3(0.12, 0.18, 0.36);   // Dusk blue
    vec3 mid_sky      = vec3(0.48, 0.26, 0.40);   // Sunset lavender / violet
    vec3 sunset_glow  = vec3(0.96, 0.52, 0.22);   // Warm amber / golden peach
    vec3 horizon_rim  = vec3(0.85, 0.30, 0.16);   // Crimson twilight horizon rim
    
    vec3 sky;
    if (y > 0.0) {
        float t1 = smoothstep(0.0, 0.12, y);
        float t2 = smoothstep(0.12, 0.40, y);
        float t3 = smoothstep(0.40, 1.0, y);
        
        sky = mix(horizon_rim, sunset_glow, t1);
        sky = mix(sky, mid_sky, t2);
        sky = mix(sky, upper_sky, t3);
        sky = mix(sky, zenith_color, smoothstep(0.6, 1.0, y));
    } else {
        sky = mix(horizon_rim, vec3(0.06, 0.05, 0.07), smoothstep(0.0, -0.3, y));
    }
    
    // Glowing Sun Disc & Mie Scattering Aureole
    float cos_sun = dot(dir, normalize(u_sun_dir));
    if (cos_sun > 0.0) {
        float halo = pow(cos_sun, 16.0) * 0.85 + pow(cos_sun, 64.0) * 1.6;
        float sun_disc = smoothstep(0.9982, 0.9996, cos_sun) * 12.0;
        vec3 sun_radiance = u_sun_color * (halo + sun_disc);
        sky += sun_radiance;
    }
    
    sky = ACESFilm(sky);
    sky = pow(sky, vec3(1.0 / 2.2));
    
    FragColor = vec4(sky, 1.0);
}
"#;

/// Vehicle contact ambient occlusion ground shadow vertex shader.
pub const GROUND_SHADOW_VERTEX_SHADER: &str = r#"#version 130
#extension GL_ARB_explicit_attrib_location : enable

#ifdef GL_ARB_explicit_attrib_location
layout(location = 0) in vec3 in_position;
layout(location = 3) in vec2 in_uv0;
#else
in vec3 in_position;
in vec2 in_uv0;
#endif

uniform mat4 u_model;
uniform mat4 u_view;
uniform mat4 u_proj;

out vec2 v_local_uv;

void main() {
    v_local_uv = in_uv0 * 2.0 - 1.0;
    gl_Position = u_proj * u_view * u_model * vec4(in_position, 1.0);
}
"#;

/// Contact ambient occlusion ground shadow fragment shader (supports vehicles & characters on-foot).
pub const GROUND_SHADOW_FRAGMENT_SHADER: &str = r#"#version 130
in vec2 v_local_uv;
out vec4 FragColor;

uniform float u_shadow_intensity;
uniform int u_shadow_type; // 0 = vehicle (chassis + 4 tires), 1 = character on foot (foot contact AO)

void main() {
    vec2 uv = v_local_uv;
    float total_shadow = 0.0;
    
    if (u_shadow_type == 1) {
        // Character on-foot: dual soft foot contact ellipses + torso core AO
        vec2 left_foot = vec2(-0.25, 0.0);
        vec2 right_foot = vec2(0.25, 0.0);
        float foot_radius = 0.38;
        float d_left = length((uv - left_foot) * vec2(1.2, 0.9));
        float d_right = length((uv - right_foot) * vec2(1.2, 0.9));
        float foot_ao = smoothstep(foot_radius, 0.04, d_left) + smoothstep(foot_radius, 0.04, d_right);
        
        float center_dist = length(uv * vec2(1.0, 1.2));
        float center_ao = smoothstep(0.65, 0.1, center_dist) * 0.55;
        
        total_shadow = clamp(foot_ao * 0.75 + center_ao, 0.0, 0.92) * u_shadow_intensity;
    } else {
        // 1. Central chassis ambient occlusion (rounded box)
        vec2 box_size = vec2(0.68, 0.72);
        vec2 d = max(abs(uv) - box_size, 0.0);
        float dist_box = length(d);
        float chassis_ao = smoothstep(0.32, 0.0, dist_box) * 0.78;
        
        // 2. Tire contact ambient occlusion patches (4 corners)
        vec2 fl_tire = vec2(-0.62,  0.58);
        vec2 fr_tire = vec2( 0.62,  0.58);
        vec2 rl_tire = vec2(-0.62, -0.58);
        vec2 rr_tire = vec2( 0.62, -0.58);
        
        float tire_radius = 0.28;
        float tire_ao = 0.0;
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - fl_tire));
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - fr_tire));
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - rl_tire));
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - rr_tire));
        tire_ao = clamp(tire_ao * 0.88, 0.0, 0.95);
        
        total_shadow = clamp(chassis_ao + tire_ao, 0.0, 1.0) * u_shadow_intensity;
    }
    
    if (total_shadow <= 0.005) {
        discard;
    }
    
    FragColor = vec4(0.015, 0.015, 0.02, total_shadow);
}
"#;

// =============================================================================
// GLSL interface validation
//
// The shaders in this crate are compiled by drivers at runtime, where a typo in
// a uniform name or a legacy/interface mix-up silently turns into a no-op
// uniform or a linker failure on one driver only. The validator below parses
// the declared interface out of a GLSL source (without a GL context) and checks
// the assumptions the renderer's VBO/attribute/uniform layout relies on.
// =============================================================================

/// Lowest GLSL version the renderer targets (`in`/`out` interface syntax).
pub const MIN_SUPPORTED_GLSL_VERSION: u32 = 130;
/// Highest GLSL version the validator understands.
pub const MAX_SUPPORTED_GLSL_VERSION: u32 = 460;
/// Vertex attribute slots assumed available by the VBO layout.
pub const MAX_VERTEX_ATTRIBUTES: usize = 16;

/// Profile named on the `#version` directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlslProfile {
    /// No profile token (the default below version 150).
    Unspecified,
    Core,
    Compatibility,
    Es,
}

/// One vertex attribute discovered in a shader source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexAttribute {
    pub name: String,
    pub location: Option<u32>,
}

/// Interface declarations extracted from one GLSL source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlslInterface {
    pub version: u32,
    pub profile: GlslProfile,
    /// Uniform base names (array elements collapse to the array name).
    pub uniforms: Vec<String>,
    pub vertex_attributes: Vec<VertexAttribute>,
    /// Inputs received from the previous stage.
    pub varyings_in: Vec<String>,
    /// Outputs handed to the next stage.
    pub varyings_out: Vec<String>,
    /// User-defined fragment outputs (`out` declarations).
    pub fragment_outputs: Vec<String>,
    pub uses_gl_frag_data: bool,
    pub uses_gl_frag_color: bool,
}

/// Difference between the uniforms a shader declares and the uniforms host code
/// actually uploads. Array elements are collapsed to their base name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UniformAudit {
    /// Declared in GLSL but never set by the Rust side (dead uniform or a
    /// missing setter).
    pub declared_not_set: Vec<String>,
    /// Set by the Rust side but absent from GLSL (a typo or a removed
    /// declaration would otherwise silently no-op).
    pub set_not_declared: Vec<String>,
}

impl UniformAudit {
    pub fn is_clean(&self) -> bool {
        self.declared_not_set.is_empty() && self.set_not_declared.is_empty()
    }
}

/// Result of validating every stage of one linked program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramReport {
    pub interfaces: Vec<GlslInterface>,
    pub audit: UniformAudit,
}

/// Typed reason a GLSL source is incompatible with the renderer's assumptions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaderValidationError {
    MissingVersionDirective,
    VersionNotFirst,
    MalformedVersionDirective { line: String },
    UnsupportedGlslVersion { version: u32, min: u32, max: u32 },
    UnsupportedProfile { profile: String },
    AttributeOutsideVertexStage,
    LegacyKeywordRemoved { keyword: String, version: u32 },
    MixedInterfaceKeywords { stage: ShaderStage, modern: String, legacy: String },
    DuplicateDeclaration { kind: &'static str, name: String },
    ConflictingAttributeLocation { name: String, first: u32, second: u32 },
    FragmentOutputConflict { out_name: String },
    LegacyFragmentOutputRemoved { version: u32 },
    TooManyVertexAttributes { declared: usize, max: usize },
    DuplicateAttributeLocation { location: u32, first: String, second: String },
    IncompleteAttributeLocations { located: Vec<String>, unlocated: Vec<String> },
    ExplicitLocationWithoutExtension { name: String, version: u32 },
    AttributeLocationOutOfRange { name: String, location: u32, max: usize },
    VersionMismatch { expected: u32, found: u32 },
    UnmatchedVarying { name: String },
}

impl std::fmt::Display for ShaderValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingVersionDirective => write!(f, "shader has no #version directive"),
            Self::VersionNotFirst => {
                write!(f, "#version must be the first directive in the source")
            }
            Self::MalformedVersionDirective { line } => {
                write!(f, "malformed #version directive: {line:?}")
            }
            Self::UnsupportedGlslVersion { version, min, max } => write!(
                f,
                "GLSL version {version} is outside the supported range {min}..={max}"
            ),
            Self::UnsupportedProfile { profile } => write!(
                f,
                "GLSL profile {profile:?} is not supported by the desktop renderer"
            ),
            Self::AttributeOutsideVertexStage => {
                write!(f, "`attribute` is only valid in a vertex shader")
            }
            Self::LegacyKeywordRemoved { keyword, version } => {
                write!(f, "`{keyword}` is not available in GLSL {version}")
            }
            Self::MixedInterfaceKeywords { stage, modern, legacy } => write!(
                f,
                "{stage:?} stage mixes modern (`{modern}`) and legacy (`{legacy}`) interface keywords"
            ),
            Self::DuplicateDeclaration { kind, name } => {
                write!(f, "conflicting duplicate {kind} declaration `{name}`")
            }
            Self::ConflictingAttributeLocation { name, first, second } => write!(
                f,
                "attribute `{name}` is declared at both location {first} and {second}"
            ),
            Self::FragmentOutputConflict { out_name } => write!(
                f,
                "fragment shader declares `out {out_name}` and also writes gl_FragData/gl_FragColor"
            ),
            Self::LegacyFragmentOutputRemoved { version } => write!(
                f,
                "gl_FragData/gl_FragColor are not part of GLSL {version} core"
            ),
            Self::TooManyVertexAttributes { declared, max } => write!(
                f,
                "vertex shader declares {declared} attributes, more than the {max} VBO slots"
            ),
            Self::DuplicateAttributeLocation { location, first, second } => write!(
                f,
                "attributes `{first}` and `{second}` share location {location}"
            ),
            Self::IncompleteAttributeLocations { located, unlocated } => write!(
                f,
                "attributes mix explicit and implicit locations: located {located:?}, unlocated {unlocated:?}"
            ),
            Self::ExplicitLocationWithoutExtension { name, version } => write!(
                f,
                "attribute `{name}` uses layout(location) in GLSL {version} without GL_ARB_explicit_attrib_location"
            ),
            Self::AttributeLocationOutOfRange { name, location, max } => write!(
                f,
                "attribute `{name}` uses location {location}, outside 0..{max}"
            ),
            Self::VersionMismatch { expected, found } => write!(
                f,
                "program stages mix GLSL versions {expected} and {found}"
            ),
            Self::UnmatchedVarying { name } => {
                write!(f, "stage input `{name}` has no matching output in an earlier stage")
            }
        }
    }
}

impl std::error::Error for ShaderValidationError {}

/// Validates one GLSL source and extracts its declared interface.
pub fn validate_glsl(
    source: &str,
    stage: ShaderStage,
) -> Result<GlslInterface, ShaderValidationError> {
    let cleaned = strip_comments(source);
    let (version, profile) = parse_version(&cleaned)?;
    if profile == GlslProfile::Es {
        return Err(ShaderValidationError::UnsupportedProfile {
            profile: "es".to_string(),
        });
    }
    if !(MIN_SUPPORTED_GLSL_VERSION..=MAX_SUPPORTED_GLSL_VERSION).contains(&version) {
        return Err(ShaderValidationError::UnsupportedGlslVersion {
            version,
            min: MIN_SUPPORTED_GLSL_VERSION,
            max: MAX_SUPPORTED_GLSL_VERSION,
        });
    }
    let has_explicit_location_extension = cleaned.contains("GL_ARB_explicit_attrib_location");
    let code = strip_preprocessor_lines(&cleaned);

    let mut declarations = Vec::new();
    for statement in split_statements(&code) {
        if let Some(parsed) = parse_declaration(&statement) {
            declarations.extend(parsed);
        }
    }

    let mut uniforms: std::collections::BTreeMap<String, Option<usize>> =
        std::collections::BTreeMap::new();
    let mut vertex_attributes: std::collections::BTreeMap<String, VertexAttribute> =
        std::collections::BTreeMap::new();
    let mut varyings_in = std::collections::BTreeSet::new();
    let mut varyings_out = std::collections::BTreeSet::new();
    let mut fragment_outputs = std::collections::BTreeSet::new();
    let mut vertex_input_keywords: std::collections::BTreeMap<&'static str, String> =
        std::collections::BTreeMap::new();
    let mut fragment_input_keywords: std::collections::BTreeMap<&'static str, String> =
        std::collections::BTreeMap::new();
    let mut vertex_output_keywords: std::collections::BTreeMap<&'static str, String> =
        std::collections::BTreeMap::new();

    for declaration in &declarations {
        match declaration.kind {
            InterfaceKind::Uniform => {
                if let (Some(existing), Some(new)) = (
                    uniforms.get(&declaration.name).copied().flatten(),
                    declaration.array_len,
                ) {
                    if existing != new {
                        return Err(ShaderValidationError::DuplicateDeclaration {
                            kind: "uniform array size",
                            name: declaration.name.clone(),
                        });
                    }
                }
                let entry = uniforms.entry(declaration.name.clone()).or_insert(None);
                if entry.is_none() {
                    *entry = declaration.array_len;
                }
            }
            InterfaceKind::Attribute => {
                if stage != ShaderStage::Vertex {
                    return Err(ShaderValidationError::AttributeOutsideVertexStage);
                }
                merge_vertex_attribute(&mut vertex_attributes, declaration)?;
                record_keyword(&mut vertex_input_keywords, "attribute", &declaration.name);
            }
            InterfaceKind::In => match stage {
                ShaderStage::Vertex => {
                    merge_vertex_attribute(&mut vertex_attributes, declaration)?;
                    record_keyword(&mut vertex_input_keywords, "in", &declaration.name);
                }
                ShaderStage::Fragment => {
                    varyings_in.insert(declaration.name.clone());
                    record_keyword(&mut fragment_input_keywords, "in", &declaration.name);
                }
                _ => {
                    varyings_in.insert(declaration.name.clone());
                }
            },
            InterfaceKind::Out => {
                if stage == ShaderStage::Fragment {
                    fragment_outputs.insert(declaration.name.clone());
                } else {
                    varyings_out.insert(declaration.name.clone());
                    record_keyword(&mut vertex_output_keywords, "out", &declaration.name);
                }
            }
            InterfaceKind::Varying => match stage {
                ShaderStage::Vertex => {
                    varyings_out.insert(declaration.name.clone());
                    record_keyword(&mut vertex_output_keywords, "varying", &declaration.name);
                }
                ShaderStage::Fragment => {
                    varyings_in.insert(declaration.name.clone());
                    record_keyword(&mut fragment_input_keywords, "varying", &declaration.name);
                }
                _ => {
                    varyings_in.insert(declaration.name.clone());
                }
            },
        }
    }

    if version >= 140 && profile != GlslProfile::Compatibility {
        if let Some(declaration) = declarations.iter().find(|declaration| {
            matches!(
                declaration.kind,
                InterfaceKind::Attribute | InterfaceKind::Varying
            )
        }) {
            return Err(ShaderValidationError::LegacyKeywordRemoved {
                keyword: declaration.kind.keyword().to_string(),
                version,
            });
        }
    }

    check_keyword_mix(stage, &vertex_input_keywords)?;
    check_keyword_mix(stage, &fragment_input_keywords)?;
    check_keyword_mix(stage, &vertex_output_keywords)?;

    let uses_gl_frag_data = code.contains("gl_FragData");
    let uses_gl_frag_color = code.contains("gl_FragColor");
    if stage == ShaderStage::Fragment {
        if let Some(out_name) = fragment_outputs.iter().next() {
            if uses_gl_frag_data || uses_gl_frag_color {
                return Err(ShaderValidationError::FragmentOutputConflict {
                    out_name: out_name.clone(),
                });
            }
        }
        if version >= 150
            && profile != GlslProfile::Compatibility
            && (uses_gl_frag_data || uses_gl_frag_color)
        {
            return Err(ShaderValidationError::LegacyFragmentOutputRemoved { version });
        }
    }

    if stage == ShaderStage::Vertex {
        validate_vertex_attributes(&vertex_attributes, version, has_explicit_location_extension)?;
    }

    Ok(GlslInterface {
        version,
        profile,
        uniforms: uniforms.into_keys().collect(),
        vertex_attributes: vertex_attributes.into_values().collect(),
        varyings_in: varyings_in.into_iter().collect(),
        varyings_out: varyings_out.into_iter().collect(),
        fragment_outputs: fragment_outputs.into_iter().collect(),
        uses_gl_frag_data,
        uses_gl_frag_color,
    })
}

/// Validates every stage of one program and cross-checks declared uniforms
/// against the names the host code uploads.
pub fn validate_program(
    sources: &[(&str, ShaderStage)],
    set_uniforms: &[&str],
) -> Result<ProgramReport, ShaderValidationError> {
    let mut interfaces = Vec::with_capacity(sources.len());
    let mut version = None;
    for (source, stage) in sources {
        let interface = validate_glsl(source, *stage)?;
        if let Some(expected) = version {
            if expected != interface.version {
                return Err(ShaderValidationError::VersionMismatch {
                    expected,
                    found: interface.version,
                });
            }
        } else {
            version = Some(interface.version);
        }
        interfaces.push(interface);
    }

    let outputs: std::collections::BTreeSet<&str> = interfaces
        .iter()
        .flat_map(|interface| interface.varyings_out.iter().map(String::as_str))
        .collect();
    for interface in &interfaces {
        for input in &interface.varyings_in {
            if !outputs.contains(input.as_str()) {
                return Err(ShaderValidationError::UnmatchedVarying {
                    name: input.clone(),
                });
            }
        }
    }

    let audit = audit_uniforms(
        interfaces
            .iter()
            .flat_map(|interface| interface.uniforms.iter().map(String::as_str)),
        set_uniforms,
    );
    Ok(ProgramReport { interfaces, audit })
}

/// Compares declared uniform base names with the names the Rust side sets.
pub fn audit_uniforms<I, S>(declared: I, set: &[&str]) -> UniformAudit
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let declared: std::collections::BTreeSet<String> = declared
        .into_iter()
        .map(|name| uniform_base_name(name.as_ref()).to_string())
        .collect();
    let set: std::collections::BTreeSet<String> =
        set.iter().map(|name| uniform_base_name(name).to_string()).collect();
    UniformAudit {
        declared_not_set: declared.difference(&set).cloned().collect(),
        set_not_declared: set.difference(&declared).cloned().collect(),
    }
}

/// Strips the `[index]` suffix so `u_bones[0]` and `u_bones[64]` compare equal.
fn uniform_base_name(name: &str) -> &str {
    let name = name.trim();
    match name.find('[') {
        Some(index) => &name[..index],
        None => name,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterfaceKind {
    Uniform,
    In,
    Out,
    Attribute,
    Varying,
}

impl InterfaceKind {
    fn keyword(self) -> &'static str {
        match self {
            Self::Uniform => "uniform",
            Self::In => "in",
            Self::Out => "out",
            Self::Attribute => "attribute",
            Self::Varying => "varying",
        }
    }
}

struct RawDeclaration {
    kind: InterfaceKind,
    name: String,
    array_len: Option<usize>,
    location: Option<u32>,
}

fn record_keyword(
    keywords: &mut std::collections::BTreeMap<&'static str, String>,
    keyword: &'static str,
    name: &str,
) {
    keywords.entry(keyword).or_insert_with(|| name.to_string());
}

fn check_keyword_mix(
    stage: ShaderStage,
    keywords: &std::collections::BTreeMap<&'static str, String>,
) -> Result<(), ShaderValidationError> {
    let modern = keywords.get("in").or_else(|| keywords.get("out"));
    let legacy = keywords.get("attribute").or_else(|| keywords.get("varying"));
    if let (Some(modern), Some(legacy)) = (modern, legacy) {
        return Err(ShaderValidationError::MixedInterfaceKeywords {
            stage,
            modern: modern.clone(),
            legacy: legacy.clone(),
        });
    }
    Ok(())
}

fn merge_vertex_attribute(
    attributes: &mut std::collections::BTreeMap<String, VertexAttribute>,
    declaration: &RawDeclaration,
) -> Result<(), ShaderValidationError> {
    let entry = attributes
        .entry(declaration.name.clone())
        .or_insert_with(|| VertexAttribute {
            name: declaration.name.clone(),
            location: None,
        });
    match (entry.location, declaration.location) {
        (Some(first), Some(second)) if first != second => {
            Err(ShaderValidationError::ConflictingAttributeLocation {
                name: declaration.name.clone(),
                first,
                second,
            })
        }
        (None, location) => {
            entry.location = location;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_vertex_attributes(
    attributes: &std::collections::BTreeMap<String, VertexAttribute>,
    version: u32,
    has_explicit_location_extension: bool,
) -> Result<(), ShaderValidationError> {
    if attributes.len() > MAX_VERTEX_ATTRIBUTES {
        return Err(ShaderValidationError::TooManyVertexAttributes {
            declared: attributes.len(),
            max: MAX_VERTEX_ATTRIBUTES,
        });
    }
    let mut locations: std::collections::BTreeMap<u32, &str> = std::collections::BTreeMap::new();
    let mut unlocated = Vec::new();
    for attribute in attributes.values() {
        match attribute.location {
            Some(location) => {
                if location as usize >= MAX_VERTEX_ATTRIBUTES {
                    return Err(ShaderValidationError::AttributeLocationOutOfRange {
                        name: attribute.name.clone(),
                        location,
                        max: MAX_VERTEX_ATTRIBUTES,
                    });
                }
                if let Some(previous) = locations.insert(location, attribute.name.as_str()) {
                    return Err(ShaderValidationError::DuplicateAttributeLocation {
                        location,
                        first: previous.to_string(),
                        second: attribute.name.clone(),
                    });
                }
            }
            None => unlocated.push(attribute.name.clone()),
        }
    }
    if !locations.is_empty() {
        if !unlocated.is_empty() {
            return Err(ShaderValidationError::IncompleteAttributeLocations {
                located: locations
                    .values()
                    .map(|name| (*name).to_string())
                    .collect(),
                unlocated,
            });
        }
        if version < 330 && !has_explicit_location_extension {
            let name = locations.values().next().copied().unwrap_or_default();
            return Err(ShaderValidationError::ExplicitLocationWithoutExtension {
                name: name.to_string(),
                version,
            });
        }
    }
    Ok(())
}

/// Removes `//` and `/* */` comments while preserving newlines.
fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '/' {
            match chars.peek() {
                Some('/') => {
                    chars.next();
                    for character in chars.by_ref() {
                        if character == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                }
                Some('*') => {
                    chars.next();
                    let mut previous = '\0';
                    for character in chars.by_ref() {
                        if previous == '*' && character == '/' {
                            break;
                        }
                        if character == '\n' {
                            out.push('\n');
                        }
                        previous = character;
                    }
                }
                _ => out.push(character),
            }
        } else {
            out.push(character);
        }
    }
    out
}

fn parse_version(cleaned: &str) -> Result<(u32, GlslProfile), ShaderValidationError> {
    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(directive) = line.strip_prefix('#') else {
            return Err(ShaderValidationError::VersionNotFirst);
        };
        let directive = directive.trim_start();
        let Some(rest) = directive.strip_prefix("version") else {
            return Err(ShaderValidationError::VersionNotFirst);
        };
        let mut parts = rest.split_whitespace();
        let number = parts.next().ok_or_else(|| {
            ShaderValidationError::MalformedVersionDirective {
                line: line.to_string(),
            }
        })?;
        let version: u32 =
            number
                .parse()
                .map_err(|_| ShaderValidationError::MalformedVersionDirective {
                    line: line.to_string(),
                })?;
        let profile = match parts.next() {
            None => GlslProfile::Unspecified,
            Some("core") => GlslProfile::Core,
            Some("compatibility") => GlslProfile::Compatibility,
            Some("es") => GlslProfile::Es,
            Some(other) => {
                return Err(ShaderValidationError::UnsupportedProfile {
                    profile: other.to_string(),
                })
            }
        };
        return Ok((version, profile));
    }
    Err(ShaderValidationError::MissingVersionDirective)
}

fn strip_preprocessor_lines(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Splits top-level statements on `;`, discarding function/block bodies.
fn split_statements(code: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut depth: i32 = 0;
    for character in code.chars() {
        match character {
            '{' => {
                depth += 1;
                current.push(character);
            }
            '}' => {
                depth = (depth - 1).max(0);
                current.clear();
            }
            ';' => {
                if depth == 0 {
                    let statement = current.trim();
                    if !statement.is_empty() {
                        statements.push(statement.to_string());
                    }
                }
                current.clear();
            }
            _ => {
                if depth == 0 {
                    current.push(character);
                }
            }
        }
    }
    statements
}

fn parse_declaration(statement: &str) -> Option<Vec<RawDeclaration>> {
    let mut rest = statement.trim();
    let mut location = None;
    let mut kind = None;
    loop {
        let (token, tail) = take_identifier(rest);
        match token {
            "" => break,
            "layout" => {
                let (group, after) = take_parenthesized(tail)?;
                if let Some(parsed) = parse_location(group) {
                    location = Some(parsed);
                }
                rest = after;
            }
            "uniform" => {
                kind = Some(InterfaceKind::Uniform);
                rest = tail;
            }
            "in" => {
                kind = Some(InterfaceKind::In);
                rest = tail;
            }
            "out" => {
                kind = Some(InterfaceKind::Out);
                rest = tail;
            }
            "attribute" => {
                kind = Some(InterfaceKind::Attribute);
                rest = tail;
            }
            "varying" => {
                kind = Some(InterfaceKind::Varying);
                rest = tail;
            }
            "flat" | "smooth" | "noperspective" | "centroid" | "sample" | "invariant"
            | "precise" | "highp" | "mediump" | "lowp" => {
                rest = tail;
            }
            _ => break,
        }
    }
    let kind = kind?;
    let (type_name, tail) = take_identifier(rest);
    if type_name.is_empty() {
        return None;
    }
    let mut declarations = Vec::new();
    for part in split_top_level(tail, ',') {
        let part = strip_initializer(part);
        let (name, after_name) = take_identifier(part);
        if name.is_empty() {
            continue;
        }
        let array_len = after_name
            .trim_start()
            .strip_prefix('[')
            .and_then(|inner| inner.split_once(']'))
            .and_then(|(length, _)| length.trim().parse::<usize>().ok());
        declarations.push(RawDeclaration {
            kind,
            name: name.to_string(),
            array_len,
            location,
        });
    }
    Some(declarations)
}

fn take_identifier(input: &str) -> (&str, &str) {
    let input = input.trim_start();
    let end = input
        .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .unwrap_or(input.len());
    (&input[..end], &input[end..])
}

fn take_parenthesized(input: &str) -> Option<(&str, &str)> {
    let input = input.trim_start();
    let rest = input.strip_prefix('(')?;
    let mut depth = 1i32;
    for (index, character) in rest.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&rest[..index], &rest[index + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_location(group: &str) -> Option<u32> {
    for part in group.split(',') {
        if let Some((key, value)) = part.split_once('=') {
            if key.trim() == "location" {
                return value.trim().parse().ok();
            }
        }
    }
    None
}

fn split_top_level(input: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, character) in input.char_indices() {
        match character {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            _ if character == separator && depth == 0 => {
                parts.push(&input[start..index]);
                start = index + separator.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn strip_initializer(input: &str) -> &str {
    let mut depth = 0i32;
    for (index, character) in input.char_indices() {
        match character {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            '=' if depth == 0 => return &input[..index],
            _ => {}
        }
    }
    input
}

// =============================================================================
// Declarative uniform setter lists
//
// These mirror the uniform names the Rust side resolves/uploads. They are kept
// here so `validate_program` can catch a typo or a removed GLSL declaration
// without a GL context: a mismatch fails a test instead of no-op'ing at runtime.
// =============================================================================

/// Uniforms uploaded by the prologue renderer (`prologue/src/render.rs`) for
/// [`PBR_VERTEX_SHADER`] + [`PBR_FRAGMENT_SHADER`].
pub const PBR_SET_UNIFORMS: &[&str] = &[
    "u_proj",
    "u_view",
    "u_cam_pos",
    "u_sun_dir",
    "u_sun_color",
    "u_sun_intensity",
    "u_ambient_sky",
    "u_ambient_ground",
    "u_fog_density",
    "u_fog_color",
    "u_env_mode",
    "u_model",
    "u_has_texture",
    "u_base_color",
    "u_alpha",
    "u_emissive",
    "u_metallic",
    "u_roughness",
    "u_albedo_map",
    "u_normal_map",
    "u_specular_map",
    "u_has_normal_map",
    "u_has_specular_map",
    "u_detail_map",
    "u_wrinkle_map",
    "u_has_detail",
    "u_has_wrinkle",
    "u_detail_scale",
    "u_wrinkle_strength",
];

/// Uniforms uploaded for [`SKY_DOME_VERTEX_SHADER`] + [`SKY_DOME_FRAGMENT_SHADER`].
pub const SKY_DOME_SET_UNIFORMS: &[&str] = &[
    "u_view_no_trans",
    "u_proj",
    "u_sun_dir",
    "u_sun_color",
    "u_env_mode",
];

/// Uniforms uploaded for [`GROUND_SHADOW_VERTEX_SHADER`] + [`GROUND_SHADOW_FRAGMENT_SHADER`].
pub const GROUND_SHADOW_SET_UNIFORMS: &[&str] = &[
    "u_proj",
    "u_view",
    "u_shadow_intensity",
    "u_shadow_type",
    "u_model",
];

/// Uniforms resolved by `GeometryUniforms` in `gpu_deferred.rs`.
pub const GPU_GEOMETRY_SET_UNIFORMS: &[&str] = &[
    "u_albedo_map",
    "u_normal_map",
    "u_surface_map",
    "u_bone_texture",
    "u_mvp",
    "u_model",
    "u_normal_matrix",
    "u_is_skinned",
    "u_use_bone_texture",
    "u_bones",
    "u_has_albedo",
    "u_has_normal",
    "u_has_surface",
    "u_roughness",
    "u_metallic",
];

/// Uniforms resolved by `ShadowUniforms` in `gpu_deferred.rs`.
pub const GPU_SHADOW_SET_UNIFORMS: &[&str] = &["u_light_mvp", "u_model"];

/// Uniforms resolved by `LightingUniforms` in `gpu_deferred.rs`.
pub const GPU_LIGHTING_SET_UNIFORMS: &[&str] = &[
    "u_albedo",
    "u_normal",
    "u_position",
    "u_shadow_map",
    "u_light_view_proj",
    "u_shadow_bias",
    "u_inv_resolution",
    "u_shadow_inv_size",
    "u_shadow_texel_world",
    "u_light_dir",
    "u_light_color",
    "u_eye",
    "u_background",
    "u_fog_color",
    "u_fog_density",
    "u_num_point_lights",
    "u_point_light_pos",
    "u_point_light_color",
    "u_point_light_intensity",
    "u_point_light_radius",
    "u_num_spot_lights",
    "u_spot_light_pos",
    "u_spot_light_dir",
    "u_spot_light_color",
    "u_spot_light_intensity",
    "u_spot_light_radius",
    "u_spot_light_inner",
    "u_spot_light_outer",
    "u_spot_shadow_map",
    "u_spot_light_vp",
    "u_spot_shadow_bias",
    "u_spot_shadow_inv_size",
    "u_spot_shadow_texel_per_unit",
    "u_spot_shadow_index",
    "u_point_shadow_cube",
    "u_point_shadow_pos",
    "u_point_shadow_faces",
    "u_point_shadow_bias",
    "u_point_shadow_texel_per_unit",
    "u_point_shadow_index",
];

/// Extra uniforms resolved for the cascade lighting variant of the lighting
/// program in `gpu_deferred.rs`, on top of [`GPU_LIGHTING_SET_UNIFORMS`].
///
/// The variant is generated from the lighting fragment at runtime, so it has
/// no embedded source literal to list in `gpu_deferred_programs`; the
/// validation tests audit its declarations straight from the generator source.
pub const GPU_CASCADE_LIGHTING_EXTRA_UNIFORMS: &[&str] = &[
    "u_cascade_bias",
    "u_cascade_count",
    "u_cascade_light_vp",
    "u_cascade_shadow_map",
    "u_cascade_splits",
    "u_cascade_texel",
    "u_cascade_view",
];

/// Uniforms resolved by `TaaUniforms` in `gpu_deferred.rs`.
pub const GPU_TAA_SET_UNIFORMS: &[&str] = &[
    "u_current",
    "u_history",
    "u_position",
    "u_prev_position",
    "u_prev_view_proj",
    "u_inv_resolution",
    "u_history_weight",
];

/// Uniforms resolved for the bloom bright-pass program in `gpu_deferred.rs`.
pub const GPU_BRIGHT_SET_UNIFORMS: &[&str] = &["u_source"];

/// Uniforms resolved for the bloom downsample program in `gpu_deferred.rs`.
pub const GPU_DOWNSAMPLE_SET_UNIFORMS: &[&str] = &["u_source", "u_texel"];

/// Uniforms resolved for the composite post program in `gpu_deferred.rs`.
pub const GPU_POST_SET_UNIFORMS: &[&str] = &["u_hdr", "u_bloom_half", "u_bloom_quarter"];

/// Uniforms resolved for the FXAA program in `gpu_deferred.rs`.
pub const GPU_FXAA_SET_UNIFORMS: &[&str] = &["u_source", "u_inv_resolution"];

/// Uniforms resolved for the copy/blit program in `gpu_deferred.rs`.
pub const GPU_COPY_SET_UNIFORMS: &[&str] = &["u_source"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shader_program_pipeline_creation() {
        let pbr = ShaderProgram::pbr();
        assert_eq!(pbr.name, "PBR_CookTorrance");
        assert!(pbr.vertex_shader.is_some());
        assert!(pbr.fragment_shader.is_some());

        let sky = ShaderProgram::sky_dome();
        assert_eq!(sky.name, "SkyDome_RayleighScattering");

        let shadow = ShaderProgram::ground_shadow();
        assert_eq!(shadow.name, "Vehicle_GroundShadow");
    }

    #[test]
    fn test_shader_sources_contain_key_glsl_constructs() {
        assert!(PBR_FRAGMENT_SHADER.contains("DistributionGGX"));
        assert!(PBR_FRAGMENT_SHADER.contains("GeometrySmith"));
        assert!(PBR_FRAGMENT_SHADER.contains("fresnelSchlick"));
        assert!(PBR_FRAGMENT_SHADER.contains("get_environmental_reflection"));
        assert!(PBR_FRAGMENT_SHADER.contains("ACESFilm"));

        assert!(SKY_DOME_FRAGMENT_SHADER.contains("zenith_color"));
        assert!(SKY_DOME_FRAGMENT_SHADER.contains("sunset_glow"));
        assert!(SKY_DOME_FRAGMENT_SHADER.contains("u_env_mode"));

        assert!(GROUND_SHADOW_FRAGMENT_SHADER.contains("chassis_ao"));
        assert!(GROUND_SHADOW_FRAGMENT_SHADER.contains("tire_ao"));
        assert!(GROUND_SHADOW_FRAGMENT_SHADER.contains("u_shadow_type"));
    }

    /// The forward PBR shader carries the same detail/wrinkle interface and math
    /// as the deferred G-buffer path, so the forward fallback cannot silently
    /// drop a populated material slot.
    #[test]
    fn pbr_shader_matches_the_deferred_detail_and_wrinkle_math() {
        for declaration in [
            "uniform sampler2D u_detail_map;",
            "uniform sampler2D u_wrinkle_map;",
            "uniform int u_has_detail;",
            "uniform int u_has_wrinkle;",
            "uniform vec2 u_detail_scale;",
            "uniform float u_wrinkle_strength;",
        ] {
            assert!(
                PBR_FRAGMENT_SHADER.contains(declaration),
                "PBR fragment shader is missing {declaration}"
            );
        }
        // Detail is a clamped albedo multiplier sampled at the scaled UV.
        assert!(PBR_FRAGMENT_SHADER.contains("texture(u_detail_map, v_uv * u_detail_scale)"));
        assert!(PBR_FRAGMENT_SHADER.contains("albedo *= clamp(detail.rgb, 0.0, 1.0);"));
        // Wrinkle is applied through the raw TBN and blended by strength.
        assert!(PBR_FRAGMENT_SHADER.contains("T * wrinkle.x + B * wrinkle.y + N * wrinkle.z"));
        assert!(PBR_FRAGMENT_SHADER.contains("clamp(u_wrinkle_strength, 0.0, 1.0)"));
        assert!(PBR_FRAGMENT_SHADER.contains("N * (1.0 - strength) + perturbed * strength"));
        // The prologue host setters cover every new uniform.
        for uniform in [
            "u_detail_map",
            "u_wrinkle_map",
            "u_has_detail",
            "u_has_wrinkle",
            "u_detail_scale",
            "u_wrinkle_strength",
        ] {
            assert!(
                PBR_SET_UNIFORMS.contains(&uniform),
                "PBR_SET_UNIFORMS is missing {uniform}"
            );
        }
    }
}

#[cfg(test)]
mod validation_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn manifest_path(relative: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
    }

    fn render_source_files() -> Vec<PathBuf> {
        fn collect(directory: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(directory).expect("read source directory") {
                let path = entry.expect("read source entry").path();
                if path.is_dir() {
                    collect(&path, files);
                } else if path
                    .extension()
                    .is_some_and(|extension| extension == std::ffi::OsStr::new("rs"))
                {
                    files.push(path);
                }
            }
        }
        let mut files = Vec::new();
        collect(&manifest_path("src"), &mut files);
        files.sort();
        files
    }

    /// Extracts every embedded `r#"..."#` GLSL literal together with the name
    /// of the constant it is assigned to.
    fn extract_glsl_literals(text: &str) -> Vec<(String, String)> {
        let mut literals = Vec::new();
        let mut cursor = 0;
        while let Some(offset) = text[cursor..].find("r#\"") {
            let start = cursor + offset;
            let body_start = start + 3;
            let Some(end_offset) = text[body_start..].find("\"#") else {
                break;
            };
            let body_end = body_start + end_offset;
            let body = &text[body_start..body_end];
            if body.trim_start().starts_with("#version") {
                let prefix = &text[..start];
                let name = prefix
                    .rfind("const ")
                    .map(|index| {
                        prefix[index + "const ".len()..]
                            .split(|character: char| {
                                !(character.is_ascii_alphanumeric() || character == '_')
                            })
                            .next()
                            .unwrap_or("")
                            .to_string()
                    })
                    .unwrap_or_default();
                literals.push((name, body.to_string()));
            }
            cursor = body_end + 2;
        }
        literals
    }

    fn stage_for_name(name: &str) -> ShaderStage {
        if name.contains("VERTEX") {
            ShaderStage::Vertex
        } else if name.contains("FRAGMENT") {
            ShaderStage::Fragment
        } else if name.contains("GEOMETRY") {
            ShaderStage::Geometry
        } else if name.contains("COMPUTE") {
            ShaderStage::Compute
        } else {
            ShaderStage::Fragment
        }
    }

    /// Returns the braced block that starts at `opener` (inclusive), e.g.
    /// `impl LightingUniforms { ... }`.
    fn braced_block<'a>(text: &'a str, opener: &str) -> &'a str {
        let start = text
            .find(opener)
            .unwrap_or_else(|| panic!("missing `{opener}` in gpu_deferred.rs"));
        let mut depth = 0i32;
        for (offset, character) in text[start..].char_indices() {
            match character {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &text[start..start + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced block for `{opener}` in gpu_deferred.rs");
    }

    /// Uniform base names looked up through `UniformLocation::resolve` in a
    /// host block, with array indices collapsed (`u_bones[0]` -> `u_bones`).
    fn resolved_uniform_names(block: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = block;
        while let Some(offset) = rest.find("\"u_") {
            let literal = &rest[offset + 1..];
            let end = literal.find('"').expect("unterminated uniform literal");
            let name = literal[..end].split('[').next().unwrap_or_default();
            names.push(name.to_string());
            rest = &literal[end + 1..];
        }
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Program pairs embedded in `gpu_deferred.rs` and the uniform names its
    /// `UniformLocation::resolve` calls look up for them.
    fn gpu_deferred_programs() -> Vec<(&'static str, Vec<&'static str>, &'static [&'static str])>
    {
        vec![
            (
                "geometry",
                vec!["GEOMETRY_VERTEX", "GEOMETRY_FRAGMENT"],
                GPU_GEOMETRY_SET_UNIFORMS,
            ),
            (
                "shadow",
                vec!["SHADOW_VERTEX", "SHADOW_FRAGMENT"],
                GPU_SHADOW_SET_UNIFORMS,
            ),
            (
                "point shadow",
                vec!["SHADOW_VERTEX", "POINT_SHADOW_FRAGMENT"],
                GPU_SHADOW_SET_UNIFORMS,
            ),
            (
                "lighting",
                vec!["QUAD_VERTEX", "LIGHTING_FRAGMENT"],
                GPU_LIGHTING_SET_UNIFORMS,
            ),
            ("taa", vec!["QUAD_VERTEX", "TAA_FRAGMENT"], GPU_TAA_SET_UNIFORMS),
            (
                "bright",
                vec!["QUAD_VERTEX", "BRIGHT_FRAGMENT"],
                GPU_BRIGHT_SET_UNIFORMS,
            ),
            (
                "downsample",
                vec!["QUAD_VERTEX", "DOWNSAMPLE_FRAGMENT"],
                GPU_DOWNSAMPLE_SET_UNIFORMS,
            ),
            ("post", vec!["QUAD_VERTEX", "POST_FRAGMENT"], GPU_POST_SET_UNIFORMS),
            (
                "fxaa",
                vec!["QUAD_VERTEX", "FXAA_FRAGMENT"],
                GPU_FXAA_SET_UNIFORMS,
            ),
            (
                "copy",
                vec!["QUAD_VERTEX", "COPY_FRAGMENT"],
                GPU_COPY_SET_UNIFORMS,
            ),
        ]
    }

    /// The raw `r#"..."#` literal that follows `needle` in `text`.
    fn raw_literal_after<'a>(text: &'a str, needle: &str) -> &'a str {
        let start = text
            .find(needle)
            .unwrap_or_else(|| panic!("missing `{needle}`"))
            + needle.len();
        let rest = &text[start..];
        let open = rest
            .find("r#\"")
            .unwrap_or_else(|| panic!("missing raw literal after `{needle}`"))
            + 3;
        let body = &rest[open..];
        let end = body.find("\"#").expect("unterminated raw literal");
        &body[..end]
    }

    /// Expands the `format!` placeholders (and `{{`/`}}` escapes) of a cascade
    /// generator literal with the given bindings.
    fn expand_cascade_format(literal: &str, bindings: &[(&str, &str)]) -> String {
        let mut expanded = String::with_capacity(literal.len());
        let mut characters = literal.chars().peekable();
        while let Some(character) = characters.next() {
            match character {
                '{' if characters.peek() == Some(&'{') => {
                    characters.next();
                    expanded.push('{');
                }
                '{' => {
                    let mut name = String::new();
                    for character in characters.by_ref() {
                        if character == '}' {
                            break;
                        }
                        name.push(character);
                    }
                    let value = bindings
                        .iter()
                        .find(|(binding, _)| *binding == name)
                        .unwrap_or_else(|| panic!("unbound cascade placeholder {{{name}}}"))
                        .1;
                    expanded.push_str(value);
                }
                '}' if characters.peek() == Some(&'}') => {
                    characters.next();
                    expanded.push('}');
                }
                other => expanded.push(other),
            }
        }
        expanded
    }

    /// Contents of a `name(...)` call: `call` starts right after the opening
    /// parenthesis and the returned slice excludes the matching closing one.
    fn call_arguments(call: &str) -> &str {
        let mut depth = 1i32;
        let mut in_string = false;
        let mut escaped = false;
        for (index, character) in call.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == '"' {
                    in_string = false;
                }
                continue;
            }
            match character {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &call[..index];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced call in gpu_deferred.rs");
    }

    /// Splits at the first top-level comma.
    fn split_argument(arguments: &str) -> (&str, &str) {
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        for (index, character) in arguments.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if character == '\\' {
                    escaped = true;
                } else if character == '"' {
                    in_string = false;
                }
                continue;
            }
            match character {
                '"' => in_string = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => return (&arguments[..index], &arguments[index + 1..]),
                _ => {}
            }
        }
        (arguments, "")
    }

    /// Decodes a normal Rust string literal body (the text after the opening
    /// quote) up to its closing quote.
    fn parse_string_literal(literal: &str) -> String {
        let mut value = String::new();
        let mut characters = literal.chars();
        while let Some(character) = characters.next() {
            match character {
                '"' => return value,
                '\\' => match characters.next().expect("trailing escape") {
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    'r' => value.push('\r'),
                    '0' => value.push('\0'),
                    '\\' => value.push('\\'),
                    '"' => value.push('"'),
                    other => panic!("unsupported escape \\{other}"),
                },
                other => value.push(other),
            }
        }
        panic!("unterminated string literal");
    }

    /// Resolves one argument of the cascade `.replace` chain: a string
    /// literal, a `format!` call over such a literal, or one of the named
    /// fragments in `bindings`.
    fn resolve_cascade_argument(expression: &str, bindings: &[(&str, &str)]) -> String {
        let expression = expression.trim();
        let expression = expression.strip_prefix('&').unwrap_or(expression).trim();
        if let Some(literal) = expression.strip_prefix('"') {
            return parse_string_literal(literal);
        }
        if let Some(format_call) = expression.strip_prefix("format!(") {
            let arguments = call_arguments(format_call);
            let (literal, _) = split_argument(arguments);
            let literal = resolve_cascade_argument(literal, bindings);
            return expand_cascade_format(&literal, bindings);
        }
        bindings
            .iter()
            .find(|(binding, _)| *binding == expression)
            .unwrap_or_else(|| panic!("unexpected cascade generator argument `{expression}`"))
            .1
            .to_string()
    }

    /// The `.replace(from, to)` list of `cascade_lighting_fragment`, resolved
    /// from the `gpu_deferred.rs` source so this audit applies exactly what the
    /// generator applies and cannot drift from it.
    fn cascade_generator_replacements(text: &str) -> Vec<(String, String)> {
        let generator = braced_block(text, "fn cascade_lighting_fragment()");
        let max = crate::gpu_deferred::MAX_GPU_CASCADES.to_string();
        let normal_offset = text
            .split("const MIN_SHADOW_NORMAL_OFFSET: f32 = ")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("MIN_SHADOW_NORMAL_OFFSET in gpu_deferred.rs")
            .trim()
            .to_string();
        let declarations = expand_cascade_format(
            raw_literal_after(generator, "let declarations = format!("),
            &[("max", &max)],
        );
        let shadow_factor = expand_cascade_format(
            raw_literal_after(generator, "let shadow_factor = format!("),
            &[("max", &max), ("normal_offset", &normal_offset)],
        );
        let single_shadow = raw_literal_after(text, "const SINGLE_SHADOW_FACTOR: &str = ");
        let bindings = [
            ("max", max.as_str()),
            ("normal_offset", normal_offset.as_str()),
            ("declarations", declarations.as_str()),
            ("shadow_factor", shadow_factor.as_str()),
            ("SINGLE_SHADOW_FACTOR", single_shadow),
        ];

        let mut replacements = Vec::new();
        let mut rest = generator;
        while let Some(offset) = rest.find(".replace(") {
            let call = &rest[offset + ".replace(".len()..];
            let arguments = call_arguments(call);
            let (from, to) = split_argument(arguments);
            replacements.push((
                resolve_cascade_argument(from, &bindings),
                resolve_cascade_argument(to, &bindings),
            ));
            rest = &call[arguments.len() + 1..];
        }
        replacements
    }

    /// Every `u_...` identifier mentioned in `source` (array index dropped),
    /// used to catch a typo inside a generated shader body.
    fn referenced_uniforms(source: &str) -> std::collections::BTreeSet<String> {
        let source = strip_comments(source);
        let mut names = std::collections::BTreeSet::new();
        let mut rest = source.as_str();
        while let Some(offset) = rest.find("u_") {
            let tail = &rest[offset..];
            let end = tail
                .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
                .unwrap_or(tail.len());
            names.insert(tail[..end].to_string());
            rest = &tail[end..];
        }
        names
    }

    /// Applies the generator's replacements in order and returns one message
    /// per failure: a replacement that no longer matches exactly once, invalid
    /// generated GLSL, or a uniform referenced by the generated body but not
    /// declared (a typo such as `u_cascade_bais`).
    fn audit_cascade_generation(lighting: &str, replacements: &[(String, String)]) -> Vec<String> {
        let mut failures = Vec::new();
        let mut source = lighting.to_string();
        for (index, (from, to)) in replacements.iter().enumerate() {
            let matches = source.matches(from.as_str()).count();
            if matches != 1 {
                // Later checks are meaningless once the generator no longer
                // mirrors the shader, so stop at the drifted replacement.
                failures.push(format!(
                    "replacement {index} matched {matches} time(s) instead of once: {from:?}"
                ));
                return failures;
            }
            source = source.replace(from, to);
        }
        match validate_glsl(&source, ShaderStage::Fragment) {
            Ok(interface) => {
                let declared: std::collections::BTreeSet<&str> =
                    interface.uniforms.iter().map(String::as_str).collect();
                for referenced in referenced_uniforms(&source) {
                    if !declared.contains(referenced.as_str()) {
                        failures.push(format!(
                            "generated cascade source references undeclared uniform `{referenced}`"
                        ));
                    }
                }
            }
            Err(error) => {
                failures.push(format!("generated cascade source is invalid GLSL: {error}"))
            }
        }
        failures
    }

    #[test]
    fn extracts_uniforms_and_attributes() {
        let source = "\
#version 130
#extension GL_ARB_explicit_attrib_location : enable
layout(location = 0) in vec3 in_position;
layout(location = 3) in vec2 in_uv0;
uniform mat4 u_model;
uniform vec3 u_lights[4];
out vec3 v_world;
void main() {
    v_world = (u_model * vec4(in_position, 1.0)).xyz + u_lights[0] + vec3(in_uv0, 0.0);
}
";
        let interface = validate_glsl(source, ShaderStage::Vertex).unwrap();
        assert_eq!(interface.version, 130);
        assert_eq!(interface.uniforms, vec!["u_lights", "u_model"]);
        assert_eq!(
            interface.vertex_attributes,
            vec![
                VertexAttribute {
                    name: "in_position".to_string(),
                    location: Some(0),
                },
                VertexAttribute {
                    name: "in_uv0".to_string(),
                    location: Some(3),
                },
            ]
        );
        assert_eq!(interface.varyings_out, vec!["v_world"]);
        assert!(interface.varyings_in.is_empty());
    }

    #[test]
    fn fragment_interface_extracts_outputs_and_legacy_writes() {
        let modern = "#version 130\nin vec2 v_uv;\nout vec4 FragColor;\n\
void main() { FragColor = vec4(v_uv, 0.0, 1.0); }\n";
        let interface = validate_glsl(modern, ShaderStage::Fragment).unwrap();
        assert_eq!(interface.varyings_in, vec!["v_uv"]);
        assert_eq!(interface.fragment_outputs, vec!["FragColor"]);
        assert!(!interface.uses_gl_frag_data);
        assert!(!interface.uses_gl_frag_color);

        let legacy = "#version 130\nvoid main() { gl_FragData[0] = vec4(1.0); }\n";
        let interface = validate_glsl(legacy, ShaderStage::Fragment).unwrap();
        assert!(interface.uses_gl_frag_data);
        assert!(interface.fragment_outputs.is_empty());
    }

    #[test]
    fn every_embedded_shader_source_validates() {
        let mut checked = 0;
        let mut failures = Vec::new();
        for path in render_source_files() {
            let text = std::fs::read_to_string(&path).expect("read shader source file");
            for (name, source) in extract_glsl_literals(&text) {
                checked += 1;
                if let Err(error) = validate_glsl(&source, stage_for_name(&name)) {
                    failures.push(format!("{}::{name}: {error}", path.display()));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "invalid shader sources:\n{}",
            failures.join("\n")
        );
        assert!(
            checked >= 20,
            "expected at least 20 embedded GLSL sources, scanned {checked}"
        );
    }

    #[test]
    fn shipped_program_uniforms_match_host_setters() {
        let pbr = validate_program(
            &[
                (PBR_VERTEX_SHADER, ShaderStage::Vertex),
                (PBR_FRAGMENT_SHADER, ShaderStage::Fragment),
            ],
            PBR_SET_UNIFORMS,
        )
        .unwrap();
        assert!(
            pbr.audit.set_not_declared.is_empty(),
            "PBR host sets uniforms missing from GLSL: {:?}",
            pbr.audit.set_not_declared
        );
        // The prologue renderer never uploads the PBR point-light uniforms, so
        // they stay at their GL defaults. Pinned here so adding a setter or
        // removing the declarations forces this test to be updated.
        assert_eq!(
            pbr.audit.declared_not_set,
            vec![
                "u_num_point_lights",
                "u_point_light_color",
                "u_point_light_intensity",
                "u_point_light_pos",
                "u_point_light_radius",
            ]
        );

        let sky = validate_program(
            &[
                (SKY_DOME_VERTEX_SHADER, ShaderStage::Vertex),
                (SKY_DOME_FRAGMENT_SHADER, ShaderStage::Fragment),
            ],
            SKY_DOME_SET_UNIFORMS,
        )
        .unwrap();
        assert_eq!(sky.audit, UniformAudit::default());

        let shadow = validate_program(
            &[
                (GROUND_SHADOW_VERTEX_SHADER, ShaderStage::Vertex),
                (GROUND_SHADOW_FRAGMENT_SHADER, ShaderStage::Fragment),
            ],
            GROUND_SHADOW_SET_UNIFORMS,
        )
        .unwrap();
        assert_eq!(shadow.audit, UniformAudit::default());
    }

    #[test]
    fn gpu_deferred_program_uniforms_match_resolved_locations() {
        let text = std::fs::read_to_string(manifest_path("src/gpu_deferred.rs"))
            .expect("read gpu_deferred.rs");
        let sources: BTreeMap<String, String> = extract_glsl_literals(&text).into_iter().collect();
        let mut failures = Vec::new();
        for (program, stages, set_uniforms) in gpu_deferred_programs() {
            let mut stage_sources = Vec::new();
            for name in stages {
                match sources.get(name) {
                    Some(source) => stage_sources.push((source.as_str(), stage_for_name(name))),
                    None => failures.push(format!("{program}: missing GLSL source {name}")),
                }
            }
            match validate_program(&stage_sources, set_uniforms) {
                Ok(report) if !report.audit.is_clean() => {
                    failures.push(format!("{program}: {:?}", report.audit));
                }
                Ok(_) => {}
                Err(error) => failures.push(format!("{program}: {error}")),
            }
        }
        assert!(
            failures.is_empty(),
            "gpu_deferred uniform mismatches:\n{}",
            failures.join("\n")
        );
    }

    /// Pins the audited program list: dropping an entry (as happened for the
    /// copy and cascade programs) loses coverage silently, so it must fail a
    /// test. The cascade variant is generated at runtime and is audited by
    /// `generated_cascade_lighting_program_uniforms_match_resolved_locations`.
    #[test]
    fn gpu_deferred_audit_lists_every_shipped_program() {
        let text = std::fs::read_to_string(manifest_path("src/gpu_deferred.rs"))
            .expect("read gpu_deferred.rs");

        // Hard-coded, independent of `gpu_deferred_programs()`, so adding a
        // program to the source forces both this list and the audit to grow.
        let shipped_programs = [
            "geometry",
            "shadow",
            "point shadow",
            "lighting",
            "taa",
            "bright",
            "downsample",
            "post",
            "fxaa",
            "copy",
        ];
        let audited: Vec<&str> = gpu_deferred_programs()
            .iter()
            .map(|program| program.0)
            .collect();
        assert_eq!(audited, shipped_programs);

        // The same for the GLSL stages: every embedded literal must be
        // referenced by an audited program. A new shipped program literal
        // fails here even if nobody adds it to `gpu_deferred_programs`.
        let literals = extract_glsl_literals(&text);
        let mut shipped_stages: Vec<&str> =
            literals.iter().map(|(name, _)| name.as_str()).collect();
        shipped_stages.sort_unstable();
        assert_eq!(
            shipped_stages,
            [
                "BRIGHT_FRAGMENT",
                "COPY_FRAGMENT",
                "DOWNSAMPLE_FRAGMENT",
                "FXAA_FRAGMENT",
                "GEOMETRY_FRAGMENT",
                "GEOMETRY_VERTEX",
                "LIGHTING_FRAGMENT",
                "POINT_SHADOW_FRAGMENT",
                "POST_FRAGMENT",
                "QUAD_VERTEX",
                "SHADOW_FRAGMENT",
                "SHADOW_VERTEX",
                "TAA_FRAGMENT",
            ]
        );
        let mut audited_stages: Vec<&str> = gpu_deferred_programs()
            .iter()
            .flat_map(|(_, stages, _)| stages.iter().copied())
            .collect();
        audited_stages.sort_unstable();
        audited_stages.dedup();
        assert_eq!(audited_stages, shipped_stages);
    }

    /// The cascade lighting program is generated from `LIGHTING_FRAGMENT` at
    /// runtime, so it has no embedded literal to list in
    /// `gpu_deferred_programs`. Its interface is still audited here against the
    /// names `gpu_deferred.rs` actually resolves: both the injected GLSL
    /// declarations and the host-side `UniformLocation::resolve` names are read
    /// from the generating source, so a typo on either side fails this test
    /// instead of only the ignored GPU test (CSM-6).
    #[test]
    fn generated_cascade_lighting_program_uniforms_match_resolved_locations() {
        let text = std::fs::read_to_string(manifest_path("src/gpu_deferred.rs"))
            .expect("read gpu_deferred.rs");
        let sources: BTreeMap<String, String> = extract_glsl_literals(&text).into_iter().collect();
        let lighting = sources.get("LIGHTING_FRAGMENT").expect("LIGHTING_FRAGMENT");
        let quad = sources.get("QUAD_VERTEX").expect("QUAD_VERTEX");

        // Mirror every replacement the generator performs, read from its own
        // source, so the audit cannot drift from `cascade_lighting_fragment`.
        let replacements = cascade_generator_replacements(&text);
        assert_eq!(
            replacements.len(),
            3,
            "cascade generator replacement count changed: {replacements:?}"
        );
        let mut cascade_source = lighting.to_string();
        for (from, to) in &replacements {
            assert_eq!(
                cascade_source.matches(from.as_str()).count(),
                1,
                "cascade generator replacement no longer matches exactly once: {from:?}"
            );
            cascade_source = cascade_source.replace(from, to);
        }
        let added =
            cascade_source.matches("uniform ").count() - lighting.matches("uniform ").count();
        assert_eq!(
            added,
            GPU_CASCADE_LIGHTING_EXTRA_UNIFORMS.len(),
            "cascade declarations: {cascade_source}"
        );

        // Names the host resolves for the variant: the shared lighting setters
        // plus the cascade-specific ones.
        let mut resolved = resolved_uniform_names(braced_block(&text, "impl LightingUniforms {"));
        resolved.extend(resolved_uniform_names(braced_block(
            &text,
            "impl CascadeLightingUniforms {",
        )));
        resolved.sort_unstable();
        resolved.dedup();
        let mut expected: Vec<String> = GPU_LIGHTING_SET_UNIFORMS
            .iter()
            .chain(GPU_CASCADE_LIGHTING_EXTRA_UNIFORMS)
            .map(|name| name.to_string())
            .collect();
        expected.sort_unstable();
        expected.dedup();
        assert_eq!(
            resolved, expected,
            "host resolve names drifted from the audit lists"
        );
        let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();

        let report = validate_program(
            &[
                (quad, ShaderStage::Vertex),
                (cascade_source.as_str(), ShaderStage::Fragment),
            ],
            &expected_refs,
        )
        .expect("the generated cascade lighting program validates");
        assert!(report.audit.is_clean(), "{:?}", report.audit);
        let declared_extra: Vec<&str> = report.interfaces[1]
            .uniforms
            .iter()
            .map(String::as_str)
            .filter(|name| !GPU_LIGHTING_SET_UNIFORMS.contains(name))
            .collect();
        assert_eq!(
            declared_extra,
            GPU_CASCADE_LIGHTING_EXTRA_UNIFORMS.to_vec()
        );

        // A typo inside a generated body (`u_cascade_bais`) changes no
        // declaration, so also check that every uniform the generated source
        // references is actually declared.
        let declared: std::collections::BTreeSet<&str> = report.interfaces[1]
            .uniforms
            .iter()
            .map(String::as_str)
            .collect();
        let undeclared: Vec<String> = referenced_uniforms(&cascade_source)
            .into_iter()
            .filter(|name| !declared.contains(name.as_str()))
            .collect();
        assert!(
            undeclared.is_empty(),
            "generated cascade source references undeclared uniforms: {undeclared:?}"
        );

        // Regression for the CSM-6 failure class: the audit must flag a typo on
        // either side rather than passing silently.
        let mut typo = expected_refs.clone();
        *typo
            .iter_mut()
            .find(|name| **name == "u_cascade_splits")
            .expect("u_cascade_splits audited") = "u_cascade_split";
        let audit = audit_uniforms(report.interfaces[1].uniforms.clone(), &typo);
        assert_eq!(audit.set_not_declared, vec!["u_cascade_split"]);
        assert_eq!(audit.declared_not_set, vec!["u_cascade_splits"]);
    }

    /// Wave7 F3 regression: each of the generator's three replacements is
    /// individually guarded. A typo in any target stops it matching the
    /// lighting source and the audit reports it; a typo inside the generated
    /// `shadow_factor` body is caught as an undeclared uniform reference.
    #[test]
    fn cascade_generator_audit_flags_a_typo_in_each_replacement() {
        let text = std::fs::read_to_string(manifest_path("src/gpu_deferred.rs"))
            .expect("read gpu_deferred.rs");
        let sources: BTreeMap<String, String> = extract_glsl_literals(&text).into_iter().collect();
        let lighting = sources.get("LIGHTING_FRAGMENT").expect("LIGHTING_FRAGMENT");
        let replacements = cascade_generator_replacements(&text);
        assert_eq!(replacements.len(), 3);
        assert_eq!(
            audit_cascade_generation(lighting, &replacements),
            Vec::<String>::new()
        );

        for index in 0..replacements.len() {
            let mut typo = replacements.clone();
            typo[index].0.push_str("__typo");
            let failures = audit_cascade_generation(lighting, &typo);
            assert_eq!(
                failures.len(),
                1,
                "typo in replacement {index} was not flagged: {failures:?}"
            );
        }

        // Corrupt one uniform name inside the generated shadow body.
        let mut body_typo = replacements.clone();
        let body = &mut body_typo[1].1;
        let offset = body.find("u_cascade_").expect("cascade uniform in the body");
        body.insert(offset + "u_cascade_".len(), 'x');
        let failures = audit_cascade_generation(lighting, &body_typo);
        assert!(
            failures
                .iter()
                .any(|failure| failure.contains("u_cascade_x")),
            "body typo not flagged: {failures:?}"
        );
    }

    #[test]
    fn uniform_audit_normalizes_arrays_and_flags_typos() {
        let audit = audit_uniforms(["u_bones", "u_roughness"], &["u_bones[0]", "u_roguhness"]);
        assert_eq!(audit.declared_not_set, vec!["u_roughness"]);
        assert_eq!(audit.set_not_declared, vec!["u_roguhness"]);
        assert!(!audit.is_clean());
        assert!(audit_uniforms(["u_model"], &["u_model"]).is_clean());
    }

    #[test]
    fn rejects_mixed_modern_and_legacy_interface_keywords() {
        let vertex = "#version 130\nin vec3 modern;\nattribute vec3 legacy;\nvoid main() {}\n";
        assert!(matches!(
            validate_glsl(vertex, ShaderStage::Vertex),
            Err(ShaderValidationError::MixedInterfaceKeywords { .. })
        ));
        let fragment = "#version 130\nin vec2 modern;\nvarying vec2 legacy;\nvoid main() {}\n";
        assert!(matches!(
            validate_glsl(fragment, ShaderStage::Fragment),
            Err(ShaderValidationError::MixedInterfaceKeywords { .. })
        ));
    }

    #[test]
    fn rejects_legacy_keywords_in_glsl_140() {
        let source = "#version 140\nattribute vec3 position;\nvoid main() {}\n";
        assert!(matches!(
            validate_glsl(source, ShaderStage::Vertex),
            Err(ShaderValidationError::LegacyKeywordRemoved { .. })
        ));
    }

    #[test]
    fn rejects_gl_frag_data_alongside_out_declaration() {
        let source =
            "#version 130\nout vec4 FragColor;\nvoid main() { gl_FragData[0] = vec4(1.0); }\n";
        assert!(matches!(
            validate_glsl(source, ShaderStage::Fragment),
            Err(ShaderValidationError::FragmentOutputConflict { .. })
        ));
    }

    #[test]
    fn rejects_missing_or_late_version_directive() {
        assert!(matches!(
            validate_glsl("", ShaderStage::Vertex),
            Err(ShaderValidationError::MissingVersionDirective)
        ));
        let late = "uniform mat4 u_model;\n#version 130\nvoid main() {}\n";
        assert!(matches!(
            validate_glsl(late, ShaderStage::Vertex),
            Err(ShaderValidationError::VersionNotFirst)
        ));
    }

    #[test]
    fn rejects_es_profile_and_unsupported_versions() {
        assert!(matches!(
            validate_glsl("#version 300 es\nvoid main() {}\n", ShaderStage::Vertex),
            Err(ShaderValidationError::UnsupportedProfile { .. })
        ));
        assert!(matches!(
            validate_glsl("#version 120\nvoid main() {}\n", ShaderStage::Vertex),
            Err(ShaderValidationError::UnsupportedGlslVersion { .. })
        ));
    }

    #[test]
    fn rejects_duplicate_and_incomplete_attribute_locations() {
        let duplicate = "\
#version 130
#extension GL_ARB_explicit_attrib_location : enable
layout(location = 0) in vec3 a;
layout(location = 0) in vec3 b;
void main() {}
";
        assert!(matches!(
            validate_glsl(duplicate, ShaderStage::Vertex),
            Err(ShaderValidationError::DuplicateAttributeLocation { location: 0, .. })
        ));

        let incomplete = "\
#version 130
#extension GL_ARB_explicit_attrib_location : enable
layout(location = 0) in vec3 a;
in vec3 b;
void main() {}
";
        assert!(matches!(
            validate_glsl(incomplete, ShaderStage::Vertex),
            Err(ShaderValidationError::IncompleteAttributeLocations { .. })
        ));
    }

    #[test]
    fn rejects_too_many_vertex_attributes() {
        let mut source = String::from("#version 130\n");
        for index in 0..(MAX_VERTEX_ATTRIBUTES + 1) {
            source.push_str(&format!("in vec3 attribute_{index};\n"));
        }
        source.push_str("void main() {}\n");
        assert!(matches!(
            validate_glsl(&source, ShaderStage::Vertex),
            Err(ShaderValidationError::TooManyVertexAttributes { declared, max })
                if declared == MAX_VERTEX_ATTRIBUTES + 1 && max == MAX_VERTEX_ATTRIBUTES
        ));
    }

    #[test]
    fn rejects_explicit_locations_without_extension() {
        let source = "#version 130\nlayout(location = 0) in vec3 a;\nvoid main() {}\n";
        assert!(matches!(
            validate_glsl(source, ShaderStage::Vertex),
            Err(ShaderValidationError::ExplicitLocationWithoutExtension { .. })
        ));
    }

    #[test]
    fn rejects_attribute_outside_vertex_stage() {
        let source = "#version 130\nattribute vec3 a;\nvoid main() {}\n";
        assert!(matches!(
            validate_glsl(source, ShaderStage::Fragment),
            Err(ShaderValidationError::AttributeOutsideVertexStage)
        ));
    }

    #[test]
    fn program_validation_rejects_unmatched_varyings_and_version_mix() {
        let vertex =
            "#version 130\nout vec3 v_from_vertex;\nvoid main() { v_from_vertex = vec3(1.0); }\n";
        let fragment = "#version 130\nin vec3 v_typo;\nout vec4 color;\n\
void main() { color = vec4(v_typo, 1.0); }\n";
        assert!(matches!(
            validate_program(
                &[(vertex, ShaderStage::Vertex), (fragment, ShaderStage::Fragment)],
                &[]
            ),
            Err(ShaderValidationError::UnmatchedVarying { name }) if name == "v_typo"
        ));

        let modern = "#version 130\nvoid main() {}\n";
        let old = "#version 140\nvoid main() {}\n";
        assert!(matches!(
            validate_program(
                &[(modern, ShaderStage::Vertex), (old, ShaderStage::Fragment)],
                &[]
            ),
            Err(ShaderValidationError::VersionMismatch {
                expected: 130,
                found: 140
            })
        ));
    }
}

