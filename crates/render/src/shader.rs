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
    
    // 2. Normal, View Direction, and Vectors
    vec3 N = normalize(v_world_normal);
    if (u_has_normal_map == 1) {
        vec3 sampled = texture(u_normal_map, v_uv).rgb * 2.0 - 1.0;
        vec3 T = normalize(v_tangent);
        vec3 B = normalize(v_bitangent);
        N = normalize(mat3(T, B, N) * sampled);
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
}

