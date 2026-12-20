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
    ///
    /// The source pair comes from [`sky_dome_sources`], which defaults to the
    /// hand-written `#version 130` constants and only switches to the
    /// HLSL-derived `#version 450` goldens when [`select_sky_dome_program`]
    /// accepted the driver's reported GL version.
    pub fn sky_dome() -> Self {
        let (vertex, fragment) = sky_dome_sources();
        Self::new("SkyDome_RayleighScattering")
            .with_vertex_shader(Shader::vertex(vertex))
            .with_fragment_shader(Shader::fragment(fragment))
    }

    /// Creates a vehicle contact ambient occlusion soft ground shadow shader program definition.
    ///
    /// The source pair comes from [`ground_shadow_sources`], which defaults to
    /// the hand-written `#version 130` constants and only switches to the
    /// HLSL-derived `#version 450` goldens when [`select_ground_shadow_program`]
    /// accepted the driver's reported GL version. The Rust path stays compiled
    /// in either way, so a build on a machine with no shader toolchain behaves
    /// exactly as it did before the HLSL path existed.
    pub fn ground_shadow() -> Self {
        let (vertex, fragment) = ground_shadow_sources();
        Self::new("Vehicle_GroundShadow")
            .with_vertex_shader(Shader::vertex(vertex))
            .with_fragment_shader(Shader::fragment(fragment))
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

// Zero-length or non-finite vectors (degenerate triangles, opposite tangent
// frames, poisoned vertex data) would make GLSL normalize undefined; keep the
// shading frame finite instead. The upper bound rejects NaN and +inf lengths:
// dividing by an infinite length yields inf/inf = NaN, not a unit vector.
vec3 safe_normalize(vec3 v) {
    float len = length(v);
    return (len > 1.0e-5 && len <= 3.4028235e38) ? v / len : vec3(0.0);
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
    vec3 N = safe_normalize(v_world_normal);
    if (u_has_normal_map == 1) {
        vec3 sampled = texture(u_normal_map, v_uv).rgb * 2.0 - 1.0;
        vec3 T = safe_normalize(v_tangent);
        vec3 B = safe_normalize(v_bitangent);
        N = safe_normalize(mat3(T, B, N) * sampled);
    }
    // The pre-wrinkle normal: a fully cancelling blend restores this instead of
    // re-deriving from the raw vertex normal (which would drop the normal map).
    vec3 base_normal = N;
    // Wrinkle normal: decoded like a normal map and applied through the raw
    // TBN (tangent/bitangent normalized but never orthogonalized), then blended
    // by strength. The UV is scaled exactly like the software deferred path
    // (DetailBinding::sample), so detail and wrinkle resolve one coordinate.
    if (u_has_wrinkle == 1) {
        vec3 wrinkle = clamp(texture(u_wrinkle_map, v_uv * u_detail_scale).rgb * 2.0 - 1.0, -1.0, 1.0);
        vec3 T = safe_normalize(v_tangent);
        vec3 B = safe_normalize(v_bitangent);
        vec3 perturbed = safe_normalize(T * wrinkle.x + B * wrinkle.y + N * wrinkle.z);
        float strength = clamp(u_wrinkle_strength, 0.0, 1.0);
        if (strength > 0.0 && dot(perturbed, perturbed) > 1.0e-8) {
            vec3 blended = N * (1.0 - strength) + perturbed * strength;
            N = safe_normalize(blended);
            // A fully cancelling blend keeps the unperturbed normal.
            if (dot(N, N) < 1.0e-8) {
                N = base_normal;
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
// HLSL-derived source path (wave 19)
//
// `shaders/hlsl/*.hlsl` is cross-compiled to SPIR-V and lowered to
// `#version 450` GLSL under `shaders/generated/` (see `shaders/README.md` and
// `docs/design/hlsl-shader-path.md`). The Rust constants above stay the default
// and stay compiled in; the HLSL-derived text is embedded at compile time, so
// selecting it needs no toolchain at run time.
//
// The two paths are not interchangeable on every driver: a `#version 450`
// source with `layout(binding = ...)` uniform blocks fails to compile on a
// compatibility context that only reports 3.3, and this engine creates its
// context through the legacy `opengl32.dll` + `PIXELFORMATDESCRIPTOR` path
// (`crates/platform/src/window.rs`), so it never *asks* for a version. The
// selection therefore keys off the driver's reported `GL_VERSION`, and the
// decision is a pure function of that string so it is testable without a GPU.
// =============================================================================

/// Lowest GL version on which the HLSL-derived `#version 450` sources may be
/// handed to the driver.
pub const HLSL_DERIVED_MIN_GL: (u32, u32) = (4, 5);

/// Which GLSL text a ported pass hands to the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ShaderSourceKind {
    /// The hand-written shader constants in this crate (the default).
    #[default]
    RustConstant,
    /// The `#version 450` GLSL generated from `shaders/hlsl/<Name>.hlsl`.
    HlslDerived,
}

/// Parses the `<major>.<minor>` prefix of a `GL_VERSION` string.
///
/// Returns `None` for anything that does not start with two numeric components,
/// so a garbage string can never be read as "new enough".
pub fn parse_gl_version(version: &str) -> Option<(u32, u32)> {
    let trimmed = version.trim_start();
    let prefix: String = trimmed
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    let mut parts = prefix.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    Some((major, minor))
}

/// Whether the driver-gated HLSL-derived arm may be selected at runtime.
///
/// `true` since wave 23. Both prerequisites that kept it `false` now exist and
/// are measured on a desktop GL context:
///
/// 1. **No uniform-block binding collision.** The ground-shadow stages are
///    linked into one program and `layout(binding = N)` is program-global, so
///    the two `cbuffer`s must not claim the same point: `GroundShadowFrame` is
///    binding 0 and `GroundShadowParams` binding 1, and `ow_shader::shipped`
///    pins that the two goldens declare distinct bindings.
/// 2. **A real uniform-block upload path.** `gpu_deferred`'s
///    `GroundShadowBlocks` / `UniformBlock` (std140 packing,
///    `glUniformBlockBinding`, `glBindBufferBase`) is what the ground-shadow
///    pass in `prologue/src/render.rs` uploads through on this arm. The
///    ignored desktop oracles
///    `gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant`
///    and
///    `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass`
///    compare frames rendered with it against the Rust constant arm: MAE 0,
///    equal coverage, zero missing/extra pixels, for both shadow modes
///    (measured on the Radeon RX 580 dev machine).
///
/// Enabling is still a decision, not a side effect: the pin
/// `shipped_selection_follows_the_gate_once_the_arm_is_enabled` holds the
/// shipped selector to the gate, and the gate keeps the Rust constant below GL
/// 4.5, where a `#version 450` source with `layout(binding)` blocks does not
/// compile.
pub const HLSL_GROUND_SHADOW_ARM_ENABLED: bool = true;

/// The gate itself: which source the driver version *would* justify.
///
/// `driver_version` is the string `glGetString(GL_VERSION)` returns; the
/// HLSL-derived path is justified only when that version is at least
/// [`HLSL_DERIVED_MIN_GL`]. Everything else — an older driver, an empty string
/// or a string that does not start with a version — keeps the Rust constant.
///
/// This is the pure predicate and it is tested as such. Whether the verdict is
/// actually used is [`HLSL_GROUND_SHADOW_ARM_ENABLED`]'s decision, applied by
/// [`select_ground_shadow_program`].
pub fn ground_shadow_gate(driver_version: &str) -> ShaderSourceKind {
    match parse_gl_version(driver_version) {
        Some(version) if version >= HLSL_DERIVED_MIN_GL => ShaderSourceKind::HlslDerived,
        _ => ShaderSourceKind::RustConstant,
    }
}

/// The source the shipped binary selects for this driver version.
///
/// Applies [`HLSL_GROUND_SHADOW_ARM_ENABLED`] to [`ground_shadow_gate`]: with
/// the arm enabled a 4.5+ driver reaches the derived program, and every other
/// driver keeps the Rust constant, because the `#version 450` goldens with
/// `layout(binding)` blocks do not compile on an older context.
pub fn select_ground_shadow_program(driver_version: &str) -> ShaderSourceKind {
    if !HLSL_GROUND_SHADOW_ARM_ENABLED {
        return ShaderSourceKind::RustConstant;
    }
    ground_shadow_gate(driver_version)
}

/// Uniform names the ground-shadow pass resolves with `glGetUniformLocation`.
///
/// The HLSL path differs structurally here and this is the single most likely
/// way the port renders black with no error: `cbuffer` becomes a UBO, so the
/// plain name returns `-1` and the upload silently writes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundShadowUniforms {
    pub model: &'static str,
    pub view: &'static str,
    pub proj: &'static str,
    pub intensity: &'static str,
    pub kind: &'static str,
}

/// Uniform names for [`GROUND_SHADOW_VERTEX_SHADER`] + [`GROUND_SHADOW_FRAGMENT_SHADER`].
pub const GROUND_SHADOW_UNIFORMS_RUST: GroundShadowUniforms = GroundShadowUniforms {
    model: "u_model",
    view: "u_view",
    proj: "u_proj",
    intensity: "u_shadow_intensity",
    kind: "u_shadow_type",
};

/// Uniform names for the HLSL-derived goldens: block-instance qualified, with
/// the block instance equal to the HLSL `cbuffer` name. Renaming a `cbuffer` is
/// a breaking change for the upload path; two tests say so —
/// `hlsl_derived_ground_shadow_declares_the_same_interface` reads the names back
/// out of the embedded GLSL, and `shadow_upload_names_match_the_declared_glsl_for_each_source`
/// in `ferge-prologue` parses the declarations out of both source pairs.
pub const GROUND_SHADOW_UNIFORMS_HLSL: GroundShadowUniforms = GroundShadowUniforms {
    model: "GroundShadowFrame.u_model",
    view: "GroundShadowFrame.u_view",
    proj: "GroundShadowFrame.u_proj",
    intensity: "GroundShadowParams.u_shadow_intensity",
    kind: "GroundShadowParams.u_shadow_type",
};

/// Both ground-shadow source kinds with their GLSL pair and uniform names.
///
/// The table is the reference copy for review and tests: [`ground_shadow_row`]
/// indexes it, and a pin asserts every row's literal names match what
/// [`ground_shadow_uniforms_for`] returns. The Rust arm's names are what the
/// pass uploads through `ground_shadow_uniforms()`; the derived arm's names are
/// the block-member interface its std140 blocks are packed against (the pass
/// uploads bytes through [`crate::gpu_deferred::GroundShadowBlocks`] instead,
/// because a block member has no `glUniform*` location). The names stay in the
/// table either way so the declaration side and the upload side are pinned to
/// each other rather than to a comment.
pub const GROUND_SHADOW_SOURCES: &[(ShaderSourceKind, &str, &str, &GroundShadowUniforms)] = &[
    (
        ShaderSourceKind::RustConstant,
        GROUND_SHADOW_VERTEX_SHADER,
        GROUND_SHADOW_FRAGMENT_SHADER,
        &GROUND_SHADOW_UNIFORMS_RUST,
    ),
    (
        ShaderSourceKind::HlslDerived,
        ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
        ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
        &GROUND_SHADOW_UNIFORMS_HLSL,
    ),
];

/// The row of [`GROUND_SHADOW_SOURCES`] for one kind.
pub fn ground_shadow_row(kind: ShaderSourceKind) -> &'static (ShaderSourceKind, &'static str, &'static str, &'static GroundShadowUniforms) {
    match kind {
        ShaderSourceKind::RustConstant => &GROUND_SHADOW_SOURCES[0],
        ShaderSourceKind::HlslDerived => &GROUND_SHADOW_SOURCES[1],
    }
}
/// The GLSL source pair for the ground-shadow pass.
pub fn ground_shadow_sources_for(kind: ShaderSourceKind) -> (&'static str, &'static str) {
    match kind {
        ShaderSourceKind::RustConstant => {
            (GROUND_SHADOW_VERTEX_SHADER, GROUND_SHADOW_FRAGMENT_SHADER)
        }
        ShaderSourceKind::HlslDerived => (
            ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
            ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
        ),
    }
}

/// The uniform-name set matching [`ground_shadow_sources_for`].
pub fn ground_shadow_uniforms_for(kind: ShaderSourceKind) -> &'static GroundShadowUniforms {
    match kind {
        ShaderSourceKind::RustConstant => &GROUND_SHADOW_UNIFORMS_RUST,
        ShaderSourceKind::HlslDerived => &GROUND_SHADOW_UNIFORMS_HLSL,
    }
}

/// std140 size of [`GROUND_SHADOW_FRAME_BLOCK`]: three `mat4`.
pub const GROUND_SHADOW_FRAME_SIZE: usize = 192;
/// std140 size of [`GROUND_SHADOW_PARAMS_BLOCK`]: a `float` and an `int`, whose
/// base alignment is 4, so the block is 8 bytes (the driver agrees).
pub const GROUND_SHADOW_PARAMS_SIZE: usize = 8;

/// One std140 uniform block a ported program declares.
///
/// The HLSL `cbuffer` name becomes both the GLSL block type (`type_<name>`) and
/// the instance members are qualified with, and `register(bN)` becomes
/// `layout(binding = N)`. A block's binding point is program-global, so the two
/// stages linked into one program must claim different points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniformBlockLayout {
    /// Block type name as `glGetUniformBlockIndex` sees it.
    pub block_name: &'static str,
    /// Instance name the members are qualified with.
    pub instance: &'static str,
    /// Binding point from the golden's `layout(binding = N)` (HLSL `register(bN)`).
    pub binding: u32,
    /// std140 block size in bytes.
    pub size: usize,
    /// Member names in declaration order.
    pub members: &'static [&'static str],
}

/// The ground-shadow arm's name for [`UniformBlockLayout`], kept because the
/// wave-23 table and its pins were written against it.
pub type GroundShadowBlock = UniformBlockLayout;

/// `cbuffer GroundShadowFrame : register(b0)` in `GroundShadowVertex.hlsl`.
///
/// The three matrices sit at std140 offsets 0, 64 and 128 and are uploaded as
/// column-major floats, exactly the bytes `glUniformMatrix4fv(..., GL_FALSE, ...)`
/// reads on the Rust arm: the golden fetches them through `layout(row_major)`,
/// which is what turns that same upload into the original matrix product.
pub const GROUND_SHADOW_FRAME_BLOCK: GroundShadowBlock = UniformBlockLayout {
    block_name: "type_GroundShadowFrame",
    instance: "GroundShadowFrame",
    binding: 0,
    size: GROUND_SHADOW_FRAME_SIZE,
    members: &["u_model", "u_view", "u_proj"],
};

/// `cbuffer GroundShadowParams : register(b1)` in `GroundShadowFragment.hlsl`.
///
/// `u_shadow_intensity` is a `float` at offset 0 and `u_shadow_type` an `int` at
/// offset 4; std140's base alignment here is 4, so the block is 8 bytes.
pub const GROUND_SHADOW_PARAMS_BLOCK: GroundShadowBlock = UniformBlockLayout {
    block_name: "type_GroundShadowParams",
    instance: "GroundShadowParams",
    binding: 1,
    size: GROUND_SHADOW_PARAMS_SIZE,
    members: &["u_shadow_intensity", "u_shadow_type"],
};

/// Both ground-shadow blocks, in binding order.
pub const GROUND_SHADOW_BLOCKS: [GroundShadowBlock; 2] =
    [GROUND_SHADOW_FRAME_BLOCK, GROUND_SHADOW_PARAMS_BLOCK];

// One process-wide switch, defaulting to the Rust constant so behaviour is
// unchanged unless a caller that has actually read `GL_VERSION` flips it.
static GROUND_SHADOW_SOURCE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Chooses the ground-shadow source from a `GL_VERSION` string **and** records
/// it, so the GLSL pair and the uniform-name set can never come from different
/// kinds. This is the only entry point a renderer needs.
pub fn select_and_set_ground_shadow_source(driver_version: &str) -> ShaderSourceKind {
    let kind = select_ground_shadow_program(driver_version);
    set_ground_shadow_source(kind);
    kind
}

/// Records the selected ground-shadow source.
///
/// Crate-private on purpose: it is the hook the tests use to drive the derived
/// arm, and a shipped caller could otherwise bypass
/// [`HLSL_GROUND_SHADOW_ARM_ENABLED`]. Shipped code goes through
/// [`select_and_set_ground_shadow_source`], which applies the enable constant.
pub(crate) fn set_ground_shadow_source(kind: ShaderSourceKind) {
    GROUND_SHADOW_SOURCE.store(
        kind == ShaderSourceKind::HlslDerived,
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// The currently selected ground-shadow source.
pub fn ground_shadow_source() -> ShaderSourceKind {
    if GROUND_SHADOW_SOURCE.load(std::sync::atomic::Ordering::Relaxed) {
        ShaderSourceKind::HlslDerived
    } else {
        ShaderSourceKind::RustConstant
    }
}

/// The GLSL pair for the selected ground-shadow source.
pub fn ground_shadow_sources() -> (&'static str, &'static str) {
    ground_shadow_sources_for(ground_shadow_source())
}

/// The uniform-name set for the selected ground-shadow source.
pub fn ground_shadow_uniforms() -> &'static GroundShadowUniforms {
    ground_shadow_uniforms_for(ground_shadow_source())
}

// =============================================================================
// Bloom-downsample port: the second shipped pass on the HLSL arm
//
// The downsample is the smallest complete pass a real Prologue draw path uses:
// `QUAD_VERTEX` + `DOWNSAMPLE_FRAGMENT`, one `vec2` uniform and one sampler,
// drawn unconditionally into the bloom-quarter target of every deferred frame.
// Its HLSL pair is `QuadVertex.hlsl` + `DownsampleFragment.hlsl`, both already
// ported and pinned, and its draw is a branch-free four-tap average, so a
// derived-vs-Rust comparison has one expected answer: identical pixels.
// =============================================================================

/// Whether the HLSL-derived bloom-downsample arm may be selected at runtime.
///
/// `true` since 2026-12-18, when the GPU oracle in `gpu_deferred::tests`
/// (`hlsl_downsample_arm_matches_the_rust_constant`) measured the derived pair
/// against the Rust constant through the pass's own draw path on a Radeon
/// RX 580 (GL 4.6.0 Compatibility Profile Context 26.1.1.251211, driver
/// 31.0.21924.61): with a 64x64 deterministic source drawn into a 32x32 target
/// the derived pair, uploaded through its std140 block, reproduced the Rust
/// image exactly - MAE 0.000000, worst channel delta 0, 0/1024 differing
/// pixels - and the negative control with the block unbound moved the image by
/// MAE 43.830078 over 1024/1024 pixels. The pin
/// `shipped_downsample_selection_follows_the_gate_once_the_arm_is_enabled`
/// holds the shipped selector to this constant, so flipping it back without
/// rewriting that pin fails the suite.
pub const HLSL_DOWNSAMPLE_ARM_ENABLED: bool = true;

/// The gate: which downsample source the driver version would justify.
///
/// Same predicate and floor as [`ground_shadow_gate`]: the derived pair is
/// `#version 450` with a std140 block, so it needs [`HLSL_DERIVED_MIN_GL`].
/// Garbage version strings fall back, never panic.
pub fn downsample_gate(driver_version: &str) -> ShaderSourceKind {
    match parse_gl_version(driver_version) {
        Some(version) if version >= HLSL_DERIVED_MIN_GL => ShaderSourceKind::HlslDerived,
        _ => ShaderSourceKind::RustConstant,
    }
}

/// The downsample source the shipped binary selects for this driver version.
///
/// Applies [`HLSL_DOWNSAMPLE_ARM_ENABLED`] to [`downsample_gate`], so a driver
/// below the floor keeps the Rust constant whatever the enable constant says.
pub fn select_downsample_program(driver_version: &str) -> ShaderSourceKind {
    if !HLSL_DOWNSAMPLE_ARM_ENABLED {
        return ShaderSourceKind::RustConstant;
    }
    downsample_gate(driver_version)
}

/// std140 size of [`DOWNSAMPLE_PARAMS_BLOCK`]: two `vec2` (the used texel size
/// and the D3D-packing pad), 8-byte aligned, so 16 bytes.
pub const DOWNSAMPLE_PARAMS_SIZE: usize = 16;
/// std140 byte offset of `u_texel` in [`DOWNSAMPLE_PARAMS_BLOCK`].
pub const DOWNSAMPLE_TEXEL_OFFSET: usize = 0;

/// `cbuffer DownsampleParams : register(b0)` in `DownsampleFragment.hlsl`.
///
/// `u_texel` is a `vec2` at offset 0; `_downsample_pad0` is a second `vec2` at
/// offset 8 that keeps the block a 16-byte multiple for D3D packing. The block
/// is the only block of its program, so binding 0 is free.
pub const DOWNSAMPLE_PARAMS_BLOCK: UniformBlockLayout = UniformBlockLayout {
    block_name: "type_DownsampleParams",
    instance: "DownsampleParams",
    binding: 0,
    size: DOWNSAMPLE_PARAMS_SIZE,
    members: &["u_texel", "_downsample_pad0"],
};

// =============================================================================
// Sky-dome port: the third shipped pass on the HLSL arm
//
// The sky dome is the last wave-19 pair still on its Rust constant: it is drawn
// unconditionally before the opaque scene (`Renderer::draw_sky`), its uniforms
// are five values the pass already has in hand, and both stages were ported and
// pinned in wave 19 (`SkyDomeVertex.hlsl` + `SkyDomeFragment.hlsl`). Its HLSL
// `cbuffer`s are `SkyFrame` (two matrices, binding 0) and `SkyParams` (sun
// direction/colour and the environment mode, binding 1), so the same std140
// upload path the ground shadow uses applies unchanged.
// =============================================================================

/// Whether the HLSL-derived sky-dome arm may be selected at runtime.
///
/// `true` since 2026-12-20, when the GPU oracle in `ferge-prologue`
/// (`render::tests::hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass`)
/// measured the derived pair against the Rust constant through the pass's own
/// draw path on a Radeon RX 580 (GL 4.6.0 Compatibility Profile Context
/// 26.1.1.251211, driver 31.0.21924.61): all three environment modes drawn at
/// 256x256 reproduced the Rust image exactly - MAE 0.000000, worst channel
/// delta 0, 0/65536 differing pixels each - with every pixel covered by both
/// arms. The controls moved the image (a changed environment by MAE 102.357691
/// from the dusk view and 18.252843 from the day view; a narrowed projection by
/// 19.509374 and 15.291122), so the uploaded blocks are what the shader reads.
/// The pin `shipped_sky_dome_selection_follows_the_gate_once_the_arm_is_enabled`
/// holds the shipped selector to this constant.
pub const HLSL_SKY_DOME_ARM_ENABLED: bool = true;

/// The gate: which sky-dome source the driver version would justify.
///
/// Same predicate and floor as [`ground_shadow_gate`]: the derived pair is
/// `#version 450` with std140 blocks, so it needs [`HLSL_DERIVED_MIN_GL`].
/// Garbage version strings fall back, never panic.
pub fn sky_dome_gate(driver_version: &str) -> ShaderSourceKind {
    match parse_gl_version(driver_version) {
        Some(version) if version >= HLSL_DERIVED_MIN_GL => ShaderSourceKind::HlslDerived,
        _ => ShaderSourceKind::RustConstant,
    }
}

/// The sky-dome source the shipped binary selects for this driver version.
///
/// Applies [`HLSL_SKY_DOME_ARM_ENABLED`] to [`sky_dome_gate`], so a driver below
/// the floor keeps the Rust constant whatever the enable constant says.
pub fn select_sky_dome_program(driver_version: &str) -> ShaderSourceKind {
    if !HLSL_SKY_DOME_ARM_ENABLED {
        return ShaderSourceKind::RustConstant;
    }
    sky_dome_gate(driver_version)
}

/// Uniform names the sky-dome pass resolves with `glGetUniformLocation`.
///
/// The derived source addresses every one of them as a std140 block member, so
/// the bare name returns `-1` and the upload silently writes nothing - the same
/// failure mode the ground-shadow table exists for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkyDomeUniforms {
    pub view_no_trans: &'static str,
    pub proj: &'static str,
    pub sun_dir: &'static str,
    pub sun_color: &'static str,
    pub env_mode: &'static str,
}

/// Uniform names for [`SKY_DOME_VERTEX_SHADER`] + [`SKY_DOME_FRAGMENT_SHADER`].
pub const SKY_DOME_UNIFORMS_RUST: SkyDomeUniforms = SkyDomeUniforms {
    view_no_trans: "u_view_no_trans",
    proj: "u_proj",
    sun_dir: "u_sun_dir",
    sun_color: "u_sun_color",
    env_mode: "u_env_mode",
};

/// Uniform names for the HLSL-derived sky goldens: block-instance qualified,
/// with each block instance equal to its HLSL `cbuffer` name.
pub const SKY_DOME_UNIFORMS_HLSL: SkyDomeUniforms = SkyDomeUniforms {
    view_no_trans: "SkyFrame.u_view_no_trans",
    proj: "SkyFrame.u_proj",
    sun_dir: "SkyParams.u_sun_dir",
    sun_color: "SkyParams.u_sun_color",
    env_mode: "SkyParams.u_env_mode",
};

/// Both sky-dome source kinds with their GLSL pair and uniform names.
///
/// The same reference table as [`GROUND_SHADOW_SOURCES`]: the Rust row's names
/// are what the pass uploads by name, the derived row's are the block-member
/// interface its std140 blocks are packed against.
pub const SKY_DOME_SOURCES: &[(ShaderSourceKind, &str, &str, &SkyDomeUniforms)] = &[
    (
        ShaderSourceKind::RustConstant,
        SKY_DOME_VERTEX_SHADER,
        SKY_DOME_FRAGMENT_SHADER,
        &SKY_DOME_UNIFORMS_RUST,
    ),
    (
        ShaderSourceKind::HlslDerived,
        ow_shader::shipped::SKY_DOME_VERTEX_GLSL,
        ow_shader::shipped::SKY_DOME_FRAGMENT_GLSL,
        &SKY_DOME_UNIFORMS_HLSL,
    ),
];

/// The row of [`SKY_DOME_SOURCES`] for one kind.
pub fn sky_dome_row(
    kind: ShaderSourceKind,
) -> &'static (ShaderSourceKind, &'static str, &'static str, &'static SkyDomeUniforms) {
    match kind {
        ShaderSourceKind::RustConstant => &SKY_DOME_SOURCES[0],
        ShaderSourceKind::HlslDerived => &SKY_DOME_SOURCES[1],
    }
}

/// The GLSL source pair for the sky-dome pass.
pub fn sky_dome_sources_for(kind: ShaderSourceKind) -> (&'static str, &'static str) {
    let row = sky_dome_row(kind);
    (row.1, row.2)
}

/// The uniform-name set matching [`sky_dome_sources_for`].
pub fn sky_dome_uniforms_for(kind: ShaderSourceKind) -> &'static SkyDomeUniforms {
    sky_dome_row(kind).3
}

/// std140 size of [`SKY_FRAME_BLOCK`]: two `mat4`.
pub const SKY_FRAME_SIZE: usize = 128;
/// std140 size of [`SKY_PARAMS_BLOCK`]: `vec3` at 0, `vec3` at 16, `int` at 28
/// and the pad at 32, so 36 bytes.
///
/// A `vec3` has 16-byte *alignment* but a 12-byte *size*, so the `int` after the
/// second one starts at 28, not 32 - the byte the GPU oracle caught when the
/// environment mode silently stayed 0. The block closes at the pad's end, 36.
pub const SKY_PARAMS_SIZE: usize = 36;
/// std140 byte offsets of `u_view_no_trans` and `u_proj`.
pub const SKY_FRAME_MATRIX_OFFSETS: [usize; 2] = [0, 64];
/// std140 byte offset of `u_sun_dir`.
pub const SKY_SUN_DIR_OFFSET: usize = 0;
/// std140 byte offset of `u_sun_color`.
pub const SKY_SUN_COLOR_OFFSET: usize = 16;
/// std140 byte offset of `u_env_mode`.
pub const SKY_ENV_MODE_OFFSET: usize = 28;
/// std140 byte offset of the D3D-packing pad `_sky_pad0`.
pub const SKY_PARAMS_PAD_OFFSET: usize = 32;

/// `cbuffer SkyFrame : register(b0)` in `SkyDomeVertex.hlsl`.
///
/// The two matrices sit at std140 offsets 0 and 64 and are uploaded as
/// column-major floats, exactly the bytes `glUniformMatrix4fv(..., GL_FALSE, ...)`
/// reads on the Rust arm: the golden fetches them through `layout(row_major)`,
/// which is what turns that same upload into the original matrix product.
pub const SKY_FRAME_BLOCK: UniformBlockLayout = UniformBlockLayout {
    block_name: "type_SkyFrame",
    instance: "SkyFrame",
    binding: 0,
    size: SKY_FRAME_SIZE,
    members: &["u_view_no_trans", "u_proj"],
};

/// `cbuffer SkyParams : register(b1)` in `SkyDomeFragment.hlsl`.
///
/// `register(b1)` is what keeps the two stages that link into one program from
/// aliasing binding 0, which is program-global rather than per stage.
pub const SKY_PARAMS_BLOCK: UniformBlockLayout = UniformBlockLayout {
    block_name: "type_SkyParams",
    instance: "SkyParams",
    binding: 1,
    size: SKY_PARAMS_SIZE,
    members: &["u_sun_dir", "u_sun_color", "u_env_mode", "_sky_pad0"],
};

/// Both sky-dome blocks, in binding order.
pub const SKY_DOME_BLOCKS: [UniformBlockLayout; 2] = [SKY_FRAME_BLOCK, SKY_PARAMS_BLOCK];

/// Writes one `f32` at `offset` in native byte order (what GL reads).
fn write_f32(bytes: &mut [u8], offset: usize, value: f32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
}

/// Packs the `SkyFrame` std140 block.
///
/// The matrices are stored column-major, the same 16 floats
/// `glUniformMatrix4fv(..., GL_FALSE, ...)` reads on the Rust arm.
pub fn sky_frame_bytes(
    view_no_trans: &ow_math::Mat4,
    proj: &ow_math::Mat4,
) -> [u8; SKY_FRAME_SIZE] {
    let mut bytes = [0u8; SKY_FRAME_SIZE];
    for (offset, matrix) in SKY_FRAME_MATRIX_OFFSETS
        .into_iter()
        .zip([view_no_trans, proj])
    {
        for (index, value) in matrix.m.iter().enumerate() {
            write_f32(&mut bytes, offset + index * 4, *value);
        }
    }
    bytes
}

/// Packs the `SkyParams` std140 block (`vec3`, `vec3`, `int`, `float`).
///
/// The trailing pad member is left zero: it exists for D3D packing and the
/// golden never reads it.
pub fn sky_params_bytes(
    sun_dir: ow_math::Vec3,
    sun_color: ow_math::Vec3,
    env_mode: i32,
) -> [u8; SKY_PARAMS_SIZE] {
    let mut bytes = [0u8; SKY_PARAMS_SIZE];
    for (offset, value) in [
        (SKY_SUN_DIR_OFFSET, sun_dir.x),
        (SKY_SUN_DIR_OFFSET + 4, sun_dir.y),
        (SKY_SUN_DIR_OFFSET + 8, sun_dir.z),
        (SKY_SUN_COLOR_OFFSET, sun_color.x),
        (SKY_SUN_COLOR_OFFSET + 4, sun_color.y),
        (SKY_SUN_COLOR_OFFSET + 8, sun_color.z),
    ] {
        write_f32(&mut bytes, offset, value);
    }
    bytes[SKY_ENV_MODE_OFFSET..SKY_ENV_MODE_OFFSET + 4]
        .copy_from_slice(&env_mode.to_ne_bytes());
    bytes
}

// One process-wide switch, defaulting to the Rust constant so behaviour is
// unchanged unless a caller that has actually read `GL_VERSION` flips it.
static SKY_DOME_SOURCE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Chooses the sky-dome source from a `GL_VERSION` string **and** records it,
/// so the GLSL pair and the uniform-name set can never come from different
/// kinds.
pub fn select_and_set_sky_dome_source(driver_version: &str) -> ShaderSourceKind {
    let kind = select_sky_dome_program(driver_version);
    set_sky_dome_source(kind);
    kind
}

/// Records the selected sky-dome source.
///
/// Crate-private on purpose, like [`set_ground_shadow_source`]: shipped code
/// goes through [`select_and_set_sky_dome_source`], which applies
/// [`HLSL_SKY_DOME_ARM_ENABLED`].
pub(crate) fn set_sky_dome_source(kind: ShaderSourceKind) {
    SKY_DOME_SOURCE.store(
        kind == ShaderSourceKind::HlslDerived,
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// The currently selected sky-dome source.
pub fn sky_dome_source() -> ShaderSourceKind {
    if SKY_DOME_SOURCE.load(std::sync::atomic::Ordering::Relaxed) {
        ShaderSourceKind::HlslDerived
    } else {
        ShaderSourceKind::RustConstant
    }
}

/// The GLSL pair for the selected sky-dome source.
pub fn sky_dome_sources() -> (&'static str, &'static str) {
    sky_dome_sources_for(sky_dome_source())
}

/// The uniform-name set for the selected sky-dome source.
pub fn sky_dome_uniforms() -> &'static SkyDomeUniforms {
    sky_dome_uniforms_for(sky_dome_source())
}

// =============================================================================
// Forward-PBR port: the fourth shipped pass on the HLSL arm
//
// The instanced district draw is the remaining Prologue pass whose whole HLSL
// pair is checked in: `PbrInstancedVertex.hlsl` is the port of the assembled
// instanced vertex variant and `PbrFragment.hlsl` the port of the forward PBR
// fragment stage. Its `cbuffer`s are `PbrFragmentParams` (binding 0) and
// `PbrInstancedVertexParams` (binding 1), so the same std140 upload path the
// ground-shadow and sky-dome arms use applies unchanged.
// =============================================================================

/// Whether the HLSL-derived instanced district PBR arm may be selected at
/// runtime.
///
/// `true` since 2026-12-20, when the GPU oracle
/// `render::tests::hlsl_pbr_instanced_arm_matches_the_rust_constant_through_the_pass`
/// measured the derived pair against the Rust constant through
/// `Renderer::draw_district` on a Radeon RX 580 (GL 4.6.0 Compatibility
/// Profile Context 26.1.1.251211, driver 31.0.21924.61): a 256x256 probe with
/// four material batches and 16 instances measured MAE 0.274121 with worst
/// channel delta 2 (8-bit) and identical coverage - 16376/16376 px, 0 missing,
/// 0 extra. The port is interface-equivalent, not pixel-equivalent, so the few
/// LSBs are the two compilers' FMA/`pow` rounding, not a layout difference; the
/// blocks-unbound control drew 0 px at MAE 104.983777 over the Rust-covered
/// pixels.
/// The pin `shipped_pbr_instanced_selection_follows_the_gate_once_the_arm_is_enabled`
/// holds the shipped selector to this constant.
pub const HLSL_PBR_INSTANCED_ARM_ENABLED: bool = true;

/// The gate: which instanced-PBR source the driver version would justify.
///
/// Same predicate and floor as [`ground_shadow_gate`]: the derived pair is
/// `#version 450` with std140 blocks, so it needs [`HLSL_DERIVED_MIN_GL`].
/// Garbage version strings fall back, never panic.
pub fn pbr_instanced_gate(driver_version: &str) -> ShaderSourceKind {
    match parse_gl_version(driver_version) {
        Some(version) if version >= HLSL_DERIVED_MIN_GL => ShaderSourceKind::HlslDerived,
        _ => ShaderSourceKind::RustConstant,
    }
}

/// The instanced-PBR source the shipped binary selects for this driver version.
///
/// Applies [`HLSL_PBR_INSTANCED_ARM_ENABLED`] to [`pbr_instanced_gate`], so a
/// driver below the floor keeps the Rust constant whatever the enable constant
/// says.
pub fn select_pbr_instanced_program(driver_version: &str) -> ShaderSourceKind {
    if !HLSL_PBR_INSTANCED_ARM_ENABLED {
        return ShaderSourceKind::RustConstant;
    }
    pbr_instanced_gate(driver_version)
}

/// The GLSL stage sources for one instanced-PBR arm.
///
/// The Rust row is the base forward pair; the caller assembles the instanced
/// vertex variant from the vertex text by anchor (the assembled program has no
/// Rust constant holding it whole). The derived row is the checked-in golden
/// pair, which already contains the instance columns.
pub fn pbr_instanced_sources_for(kind: ShaderSourceKind) -> (&'static str, &'static str) {
    match kind {
        ShaderSourceKind::RustConstant => (PBR_VERTEX_SHADER, PBR_FRAGMENT_SHADER),
        ShaderSourceKind::HlslDerived => (
            ow_shader::shipped::PBR_INSTANCED_VERTEX_GLSL,
            ow_shader::shipped::PBR_FRAGMENT_GLSL,
        ),
    }
}

/// One texture sampler the forward PBR fragment stage declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PbrSampler {
    Albedo,
    Normal,
    Specular,
    Detail,
    Wrinkle,
}

/// The GLSL name of `sampler` for one source kind.
///
/// The Rust constant declares the plain names. spirv-cross splits each HLSL
/// `Texture2D`/`SamplerState` pair and recombines it as
/// `SPIRV_Cross_Combined<texture><sampler>`, so the derived program has to be
/// addressed by the renamed combined sampler (shaders/README.md trap 5).
pub fn pbr_sampler_name(kind: ShaderSourceKind, sampler: PbrSampler) -> &'static str {
    match (kind, sampler) {
        (ShaderSourceKind::RustConstant, PbrSampler::Albedo) => "u_albedo_map",
        (ShaderSourceKind::RustConstant, PbrSampler::Normal) => "u_normal_map",
        (ShaderSourceKind::RustConstant, PbrSampler::Specular) => "u_specular_map",
        (ShaderSourceKind::RustConstant, PbrSampler::Detail) => "u_detail_map",
        (ShaderSourceKind::RustConstant, PbrSampler::Wrinkle) => "u_wrinkle_map",
        (ShaderSourceKind::HlslDerived, PbrSampler::Albedo) => {
            "SPIRV_Cross_Combinedu_albedo_mapu_albedo_map_sampler"
        }
        (ShaderSourceKind::HlslDerived, PbrSampler::Normal) => {
            "SPIRV_Cross_Combinedu_normal_mapu_normal_map_sampler"
        }
        (ShaderSourceKind::HlslDerived, PbrSampler::Specular) => {
            "SPIRV_Cross_Combinedu_specular_mapu_specular_map_sampler"
        }
        (ShaderSourceKind::HlslDerived, PbrSampler::Detail) => {
            "SPIRV_Cross_Combinedu_detail_mapu_detail_map_sampler"
        }
        (ShaderSourceKind::HlslDerived, PbrSampler::Wrinkle) => {
            "SPIRV_Cross_Combinedu_wrinkle_mapu_wrinkle_map_sampler"
        }
    }
}

/// Every value of `PbrFragmentParams` in declaration order, as std140 bytes.
///
/// The field order is the golden's member order, so a state mirror can be
/// packed member by member; the block is uploaded whole because a uniform
/// buffer has no per-member upload.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PbrFragmentParams {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    pub alpha: f32,
    pub has_texture: i32,
    pub has_normal_map: i32,
    pub has_specular_map: i32,
    pub has_detail: i32,
    pub has_wrinkle: i32,
    pub detail_scale: [f32; 2],
    pub wrinkle_strength: f32,
    pub sun_dir: [f32; 3],
    pub sun_color: [f32; 3],
    pub sun_intensity: f32,
    pub ambient_sky: [f32; 3],
    pub ambient_ground: [f32; 3],
    pub env_mode: i32,
    pub num_point_lights: i32,
    pub point_light_pos: [[f32; 3]; 4],
    pub point_light_color: [[f32; 3]; 4],
    pub point_light_intensity: [f32; 4],
    pub point_light_radius: [f32; 4],
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub cam_pos: [f32; 3],
}

/// Every value of `PbrInstancedVertexParams` in declaration order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PbrInstancedVertexParams {
    pub model: ow_math::Mat4,
    pub view: ow_math::Mat4,
    pub proj: ow_math::Mat4,
    pub cam_pos: [f32; 3],
}

impl Default for PbrInstancedVertexParams {
    /// The GL default for a uniform that was never set: zero, not identity.
    fn default() -> Self {
        let zero = ow_math::Mat4 { m: [0.0; 16] };
        Self {
            model: zero,
            view: zero,
            proj: zero,
            cam_pos: [0.0; 3],
        }
    }
}

/// std140 size of [`PBR_FRAGMENT_BLOCK`]: the last member ends at 476. The
/// driver reports 476, so the table packs exactly the used bytes; a driver that
/// pads the block to 480 accepts the shorter upload (it only checks that its
/// allocation holds the packed prefix).
pub const PBR_FRAGMENT_SIZE: usize = 476;
/// std140 size of [`PBR_INSTANCED_VERTEX_BLOCK`]: three `mat4` and a `vec3`,
/// ending at 204.
pub const PBR_INSTANCED_VERTEX_SIZE: usize = 204;

/// std140 byte offsets of `PbrFragmentParams`' members.
pub const PBR_BASE_COLOR_OFFSET: usize = 0;
pub const PBR_METALLIC_OFFSET: usize = 16;
pub const PBR_ROUGHNESS_OFFSET: usize = 20;
pub const PBR_EMISSIVE_OFFSET: usize = 32;
pub const PBR_ALPHA_OFFSET: usize = 44;
pub const PBR_HAS_TEXTURE_OFFSET: usize = 48;
pub const PBR_HAS_NORMAL_MAP_OFFSET: usize = 52;
pub const PBR_HAS_SPECULAR_MAP_OFFSET: usize = 56;
pub const PBR_HAS_DETAIL_OFFSET: usize = 60;
pub const PBR_HAS_WRINKLE_OFFSET: usize = 64;
pub const PBR_DETAIL_SCALE_OFFSET: usize = 72;
pub const PBR_WRINKLE_STRENGTH_OFFSET: usize = 80;
pub const PBR_SUN_DIR_OFFSET: usize = 96;
pub const PBR_SUN_COLOR_OFFSET: usize = 112;
pub const PBR_SUN_INTENSITY_OFFSET: usize = 124;
pub const PBR_AMBIENT_SKY_OFFSET: usize = 128;
pub const PBR_AMBIENT_GROUND_OFFSET: usize = 144;
pub const PBR_ENV_MODE_OFFSET: usize = 156;
pub const PBR_NUM_POINT_LIGHTS_OFFSET: usize = 160;
pub const PBR_POINT_LIGHT_POS_OFFSET: usize = 176;
pub const PBR_POINT_LIGHT_COLOR_OFFSET: usize = 240;
pub const PBR_POINT_LIGHT_INTENSITY_OFFSET: usize = 304;
pub const PBR_POINT_LIGHT_RADIUS_OFFSET: usize = 368;
pub const PBR_FOG_DENSITY_OFFSET: usize = 432;
pub const PBR_FOG_COLOR_OFFSET: usize = 448;
pub const PBR_CAM_POS_OFFSET: usize = 464;

/// std140 byte offsets of `PbrInstancedVertexParams`' members.
pub const PBR_VERTEX_MODEL_OFFSET: usize = 0;
pub const PBR_VERTEX_VIEW_OFFSET: usize = 64;
pub const PBR_VERTEX_PROJ_OFFSET: usize = 128;
pub const PBR_VERTEX_CAM_POS_OFFSET: usize = 192;

/// `cbuffer PbrFragmentParams : register(b0)` in `PbrFragment.hlsl`.
///
/// The fragment block. `u_point_light_*` are arrays: std140 gives every
/// element a 16-byte stride even for a scalar array, so the four `float`
/// arrays are 64 bytes each.
pub const PBR_FRAGMENT_BLOCK: UniformBlockLayout = UniformBlockLayout {
    block_name: "type_PbrFragmentParams",
    instance: "PbrFragmentParams",
    binding: 0,
    size: PBR_FRAGMENT_SIZE,
    members: &[
        "u_base_color",
        "u_metallic",
        "u_roughness",
        "u_emissive",
        "u_alpha",
        "u_has_texture",
        "u_has_normal_map",
        "u_has_specular_map",
        "u_has_detail",
        "u_has_wrinkle",
        "u_detail_scale",
        "u_wrinkle_strength",
        "u_sun_dir",
        "u_sun_color",
        "u_sun_intensity",
        "u_ambient_sky",
        "u_ambient_ground",
        "u_env_mode",
        "u_num_point_lights",
        "u_point_light_pos",
        "u_point_light_color",
        "u_point_light_intensity",
        "u_point_light_radius",
        "u_fog_density",
        "u_fog_color",
        "u_cam_pos",
    ],
};

/// `cbuffer PbrInstancedVertexParams : register(b1)` in
/// `PbrInstancedVertex.hlsl`.
///
/// The vertex block. `register(b1)` keeps it off the fragment block's binding
/// 0: a GL uniform block's binding point is program-global, so the two stages
/// linked into one program must not alias.
pub const PBR_INSTANCED_VERTEX_BLOCK: UniformBlockLayout = UniformBlockLayout {
    block_name: "type_PbrInstancedVertexParams",
    instance: "PbrInstancedVertexParams",
    binding: 1,
    size: PBR_INSTANCED_VERTEX_SIZE,
    members: &["u_model", "u_view", "u_proj", "u_cam_pos"],
};

/// Writes one `i32` at `offset` in native byte order (what GL reads).
fn write_i32(bytes: &mut [u8], offset: usize, value: i32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
}

/// Writes a `vec3` at `offset`, component by component.
fn write_vec3(bytes: &mut [u8], offset: usize, value: [f32; 3]) {
    for (index, component) in value.into_iter().enumerate() {
        write_f32(bytes, offset + index * 4, component);
    }
}

/// Writes a `vec4` at `offset`, component by component.
fn write_vec4(bytes: &mut [u8], offset: usize, value: [f32; 4]) {
    for (index, component) in value.into_iter().enumerate() {
        write_f32(bytes, offset + index * 4, component);
    }
}

/// Writes a `mat4` at `offset` column-major, the bytes
/// `glUniformMatrix4fv(..., GL_FALSE, ...)` reads on the Rust arm.
fn write_mat4(bytes: &mut [u8], offset: usize, matrix: &ow_math::Mat4) {
    for (index, value) in matrix.m.iter().enumerate() {
        write_f32(bytes, offset + index * 4, *value);
    }
}

/// Packs the `PbrFragmentParams` std140 block.
pub fn pbr_fragment_bytes(params: &PbrFragmentParams) -> [u8; PBR_FRAGMENT_SIZE] {
    let mut bytes = [0u8; PBR_FRAGMENT_SIZE];
    write_vec4(&mut bytes, PBR_BASE_COLOR_OFFSET, params.base_color);
    write_f32(&mut bytes, PBR_METALLIC_OFFSET, params.metallic);
    write_f32(&mut bytes, PBR_ROUGHNESS_OFFSET, params.roughness);
    write_vec3(&mut bytes, PBR_EMISSIVE_OFFSET, params.emissive);
    write_f32(&mut bytes, PBR_ALPHA_OFFSET, params.alpha);
    write_i32(&mut bytes, PBR_HAS_TEXTURE_OFFSET, params.has_texture);
    write_i32(&mut bytes, PBR_HAS_NORMAL_MAP_OFFSET, params.has_normal_map);
    write_i32(&mut bytes, PBR_HAS_SPECULAR_MAP_OFFSET, params.has_specular_map);
    write_i32(&mut bytes, PBR_HAS_DETAIL_OFFSET, params.has_detail);
    write_i32(&mut bytes, PBR_HAS_WRINKLE_OFFSET, params.has_wrinkle);
    write_f32(&mut bytes, PBR_DETAIL_SCALE_OFFSET, params.detail_scale[0]);
    write_f32(&mut bytes, PBR_DETAIL_SCALE_OFFSET + 4, params.detail_scale[1]);
    write_f32(&mut bytes, PBR_WRINKLE_STRENGTH_OFFSET, params.wrinkle_strength);
    write_vec3(&mut bytes, PBR_SUN_DIR_OFFSET, params.sun_dir);
    write_vec3(&mut bytes, PBR_SUN_COLOR_OFFSET, params.sun_color);
    write_f32(&mut bytes, PBR_SUN_INTENSITY_OFFSET, params.sun_intensity);
    write_vec3(&mut bytes, PBR_AMBIENT_SKY_OFFSET, params.ambient_sky);
    write_vec3(&mut bytes, PBR_AMBIENT_GROUND_OFFSET, params.ambient_ground);
    write_i32(&mut bytes, PBR_ENV_MODE_OFFSET, params.env_mode);
    write_i32(&mut bytes, PBR_NUM_POINT_LIGHTS_OFFSET, params.num_point_lights);
    for (index, position) in params.point_light_pos.into_iter().enumerate() {
        write_vec3(&mut bytes, PBR_POINT_LIGHT_POS_OFFSET + index * 16, position);
    }
    for (index, color) in params.point_light_color.into_iter().enumerate() {
        write_vec3(&mut bytes, PBR_POINT_LIGHT_COLOR_OFFSET + index * 16, color);
    }
    for (index, intensity) in params.point_light_intensity.into_iter().enumerate() {
        write_f32(
            &mut bytes,
            PBR_POINT_LIGHT_INTENSITY_OFFSET + index * 16,
            intensity,
        );
    }
    for (index, radius) in params.point_light_radius.into_iter().enumerate() {
        write_f32(&mut bytes, PBR_POINT_LIGHT_RADIUS_OFFSET + index * 16, radius);
    }
    write_f32(&mut bytes, PBR_FOG_DENSITY_OFFSET, params.fog_density);
    write_vec3(&mut bytes, PBR_FOG_COLOR_OFFSET, params.fog_color);
    write_vec3(&mut bytes, PBR_CAM_POS_OFFSET, params.cam_pos);
    bytes
}

/// Packs the `PbrInstancedVertexParams` std140 block.
pub fn pbr_instanced_vertex_bytes(
    params: &PbrInstancedVertexParams,
) -> [u8; PBR_INSTANCED_VERTEX_SIZE] {
    let mut bytes = [0u8; PBR_INSTANCED_VERTEX_SIZE];
    write_mat4(&mut bytes, PBR_VERTEX_MODEL_OFFSET, &params.model);
    write_mat4(&mut bytes, PBR_VERTEX_VIEW_OFFSET, &params.view);
    write_mat4(&mut bytes, PBR_VERTEX_PROJ_OFFSET, &params.proj);
    write_vec3(&mut bytes, PBR_VERTEX_CAM_POS_OFFSET, params.cam_pos);
    bytes
}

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

/// One uniform block (`uniform type_X { ... } Instance;`).
///
/// HLSL `cbuffer` declarations lower to these, and their members are reachable
/// only through the block instance, so `glGetUniformLocation(program, "u_model")`
/// returns `-1` even though the name appears in the source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniformBlock {
    /// Block type name, e.g. `type_GroundShadowFrame`.
    pub block_name: String,
    /// Instance the members are qualified with, e.g. `GroundShadowFrame`.
    pub instance: String,
    /// Member names in declaration order.
    pub members: Vec<String>,
    /// `layout(binding = N)` of the block, when the source declares one.
    ///
    /// This is the program-global binding point a uniform-buffer upload must
    /// bind its buffer to. It comes from the HLSL `register(bN)`; two stages
    /// linked into one program must not share a point, which is why the value
    /// is parsed rather than assumed.
    pub binding: Option<u32>,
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
    /// `layout(location = N)` of each fragment/consumer input, in name order.
    ///
    /// Names are *not* comparable across the two source paths: spirv-cross
    /// derives varyings from HLSL semantics (`out_var_TEXCOORD0`), so the
    /// link verdict has to come from locations, not names.
    pub varyings_in_locations: Vec<(String, Option<u32>)>,
    /// `layout(location = N)` of each varying output, in name order.
    pub varyings_out_locations: Vec<(String, Option<u32>)>,
    /// Uniform blocks (`uniform type_X { ... } Instance;`) with their members.
    pub uniform_blocks: Vec<UniformBlock>,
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
    /// Uploads written as a bare name whose only declaration is a member of a
    /// uniform block, paired with the name that would actually resolve.
    ///
    /// `layout(std140) uniform type_GroundShadowParams { float u_gain; }
    /// GroundShadowParams;` contains the token `u_gain`, but
    /// `glGetUniformLocation(program, "u_gain")` returns `-1`; the member is
    /// addressable only as `GroundShadowParams.u_gain`. This row exists because
    /// neither neighbour can express it: in `set_not_declared` the name looks
    /// absent from the source (so the reader hunts a typo that is not there) and
    /// in the clean case the pass renders with the block's defaults and no GL
    /// error. See [`GlslInterface::uniform_location_names`].
    pub bare_block_member_uploads: Vec<(String, String)>,
}

impl UniformAudit {
    pub fn is_clean(&self) -> bool {
        self.declared_not_set.is_empty()
            && self.set_not_declared.is_empty()
            && self.bare_block_member_uploads.is_empty()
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
    let mut varyings_in: std::collections::BTreeMap<String, Option<u32>> =
        std::collections::BTreeMap::new();
    let mut varyings_out: std::collections::BTreeMap<String, Option<u32>> =
        std::collections::BTreeMap::new();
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
                    varyings_in.insert(declaration.name.clone(), declaration.location);
                    record_keyword(&mut fragment_input_keywords, "in", &declaration.name);
                }
                _ => {
                    varyings_in.insert(declaration.name.clone(), declaration.location);
                }
            },
            InterfaceKind::Out => {
                if stage == ShaderStage::Fragment {
                    fragment_outputs.insert(declaration.name.clone());
                } else {
                    varyings_out.insert(declaration.name.clone(), declaration.location);
                    record_keyword(&mut vertex_output_keywords, "out", &declaration.name);
                }
            }
            InterfaceKind::Varying => match stage {
                ShaderStage::Vertex => {
                    varyings_out.insert(declaration.name.clone(), declaration.location);
                    record_keyword(&mut vertex_output_keywords, "varying", &declaration.name);
                }
                ShaderStage::Fragment => {
                    varyings_in.insert(declaration.name.clone(), declaration.location);
                    record_keyword(&mut fragment_input_keywords, "varying", &declaration.name);
                }
                _ => {
                    varyings_in.insert(declaration.name.clone(), declaration.location);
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

    let varyings_in_locations: Vec<(String, Option<u32>)> = varyings_in.into_iter().collect();
    let varyings_out_locations: Vec<(String, Option<u32>)> = varyings_out.into_iter().collect();

    Ok(GlslInterface {
        version,
        profile,
        uniforms: uniforms.into_keys().collect(),
        vertex_attributes: vertex_attributes.into_values().collect(),
        varyings_in: varyings_in_locations
            .iter()
            .map(|(name, _)| name.clone())
            .collect(),
        varyings_out: varyings_out_locations
            .iter()
            .map(|(name, _)| name.clone())
            .collect(),
        fragment_outputs: fragment_outputs.into_iter().collect(),
        varyings_in_locations,
        varyings_out_locations,
        uniform_blocks: scan_uniform_blocks(&code),
        uses_gl_frag_data,
        uses_gl_frag_color,
    })
}

impl GlslInterface {
    /// Every name a host must pass to `glGetUniformLocation`.
    ///
    /// Loose uniforms keep their own name; block members are qualified
    /// `<Instance>.<member>`, which is the only form that resolves once an
    /// HLSL `cbuffer` has become a UBO.
    ///
    /// This is the *declared-anywhere* predicate: it answers "does this program
    /// have a location for what I am about to upload". It is deliberately not
    /// the same question as [`GlslInterface::uniforms`], which is
    /// *declared-loose* — the names a `#version 130` host sees when there are no
    /// blocks at all. For a block-free source the two coincide, which is why the
    /// distinction stayed invisible until a `cbuffer`-derived port arrived.
    pub fn uniform_location_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.uniforms.clone();
        for block in &self.uniform_blocks {
            for member in &block.members {
                // An instance-less block (`uniform Block { … };`) declares its
                // members in the global namespace: the bare name is what
                // `glGetUniformLocation` resolves, and `.member` never would.
                if block.instance.is_empty() {
                    names.push(member.clone());
                } else {
                    names.push(format!("{}.{}", block.instance, member));
                }
            }
        }
        names.sort();
        names
    }

    /// Block members as `(bare, qualified)` pairs.
    ///
    /// Used to explain a bare upload that the source *does* contain: the name is
    /// only reachable through its instance, so the upload silently writes
    /// nothing. A block declared without an instance name (GLSL allows
    /// `uniform Block { ... };`, members then live in the global namespace) has
    /// no qualified form and contributes nothing here — in that form the bare
    /// member name really is addressable.
    pub fn block_member_addresses(&self) -> Vec<(String, String)> {
        let mut addresses: Vec<(String, String)> = self
            .uniform_blocks
            .iter()
            .filter(|block| !block.instance.is_empty())
            .flat_map(|block| {
                block
                    .members
                    .iter()
                    .map(|member| (member.clone(), format!("{}.{}", block.instance, member)))
            })
            .collect();
        addresses.sort();
        addresses
    }
}

/// Extracts `uniform <Block> { ... } <Instance>;` declarations.
///
/// `split_statements` drops everything inside braces, so a uniform block is
/// invisible to `parse_declaration`: without this scan a cbuffer-derived shader
/// appears to declare no uniforms at all, and every uniform check on it would be
/// vacuous rather than wrong.
fn scan_uniform_blocks(code: &str) -> Vec<UniformBlock> {
    let characters: Vec<char> = code.chars().collect();
    let mut blocks = Vec::new();
    let mut index = 0;
    // `layout(binding = N, ...)` immediately before a block declaration applies
    // to it; any other token ends its reach.
    let mut pending_binding: Option<u32> = None;
    while index < characters.len() {
        if characters[index].is_whitespace() {
            index += 1;
            continue;
        }
        if starts_with_word(&characters, index, "layout") {
            let mut cursor = index + "layout".len();
            skip_whitespace(&characters, &mut cursor);
            if characters.get(cursor) == Some(&'(') {
                let open = cursor;
                let mut depth = 0usize;
                while cursor < characters.len() {
                    match characters[cursor] {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    cursor += 1;
                }
                let qualifier: String = characters[open + 1..cursor.min(characters.len())]
                    .iter()
                    .collect();
                // Layout qualifiers apply cumulatively: a second one without a
                // binding (`layout(std140)`) must not erase the first one's.
                if let Some(binding) = layout_binding(&qualifier) {
                    pending_binding = Some(binding);
                }
                index = cursor + 1;
                continue;
            }
        }
        if !starts_with_word(&characters, index, "uniform") {
            pending_binding = None;
            index += 1;
            continue;
        }
        let mut cursor = index + "uniform".len();
        skip_whitespace(&characters, &mut cursor);
        let name_start = cursor;
        while cursor < characters.len() && is_identifier_char(characters[cursor]) {
            cursor += 1;
        }
        let block_name: String = characters[name_start..cursor].iter().collect();
        skip_whitespace(&characters, &mut cursor);
        if block_name.is_empty() || characters.get(cursor) != Some(&'{') {
            pending_binding = None;
            index += 1;
            continue;
        }
        let body_start = cursor + 1;
        let mut depth = 0usize;
        let mut close = None;
        while cursor < characters.len() {
            match characters[cursor] {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        close = Some(cursor);
                        break;
                    }
                }
                _ => {}
            }
            cursor += 1;
        }
        let Some(close) = close else { break };
        let body: String = characters[body_start..close].iter().collect();
        let mut after = close + 1;
        skip_whitespace(&characters, &mut after);
        let instance_start = after;
        while after < characters.len() && is_identifier_char(characters[after]) {
            after += 1;
        }
        let instance: String = characters[instance_start..after].iter().collect();
        blocks.push(UniformBlock {
            block_name,
            instance,
            members: block_members(&body),
            binding: pending_binding.take(),
        });
        index = after;
    }
    blocks
}

/// The `N` of a `binding = N` layout qualifier, if present.
///
/// Parsed exactly like [`parse_location`]: the key must be the whole qualifier
/// name and the value must parse completely, so `binding = 1x`, `binding = 1.5`
/// or `bindingx = 3` read as "no binding" instead of as a wrong number.
fn layout_binding(qualifier: &str) -> Option<u32> {
    for part in qualifier.split(',') {
        if let Some((key, value)) = part.split_once('=') {
            if key.trim() == "binding" {
                return value.trim().parse().ok();
            }
        }
    }
    None
}

/// Member names of a uniform block body, in declaration order.
///
/// One statement may declare several members (`float u_gain, u_bias[4];`) and
/// the array suffix belongs to the type, not to the name. A statement with no
/// declarator (`float;`) contributes nothing: reporting the type keyword as a
/// member would make a nonexistent uniform look addressable.
fn block_members(body: &str) -> Vec<String> {
    let mut members = Vec::new();
    for statement in body.split(';') {
        let mut text = statement.trim();
        while text.starts_with("layout") {
            match text.find(')') {
                Some(close) => text = text[close + 1..].trim(),
                None => {
                    text = "";
                    break;
                }
            }
        }
        if text.is_empty() {
            continue;
        }
        for (index, declarator) in split_top_level(text, ',').iter().enumerate() {
            let declarator = strip_initializer(declarator);
            let declarator = match declarator.find('[') {
                Some(open) => &declarator[..open],
                None => declarator,
            };
            let Some(name) = last_identifier(declarator) else {
                continue;
            };
            if index == 0 {
                // The first declarator must carry a type before the name.
                let trimmed = declarator.trim_end();
                let prefix = trimmed[..trimmed.len() - name.len()].trim();
                if prefix.is_empty() {
                    break;
                }
            }
            members.push(name);
        }
    }
    members
}

fn last_identifier(text: &str) -> Option<String> {
    let characters: Vec<char> = text.chars().collect();
    let mut end = characters.len();
    while end > 0 && !is_identifier_char(characters[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_identifier_char(characters[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    Some(characters[start..end].iter().collect())
}

fn is_identifier_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

fn skip_whitespace(characters: &[char], cursor: &mut usize) {
    while matches!(characters.get(*cursor), Some(character) if character.is_whitespace()) {
        *cursor += 1;
    }
}

fn starts_with_word(characters: &[char], index: usize, word: &str) -> bool {
    if index > 0 {
        let previous = characters[index - 1];
        if is_identifier_char(previous) {
            return false;
        }
    }
    let mut cursor = index;
    for expected in word.chars() {
        match characters.get(cursor) {
            Some(actual) if *actual == expected => cursor += 1,
            _ => return false,
        }
    }
    !matches!(characters.get(cursor), Some(character) if is_identifier_char(*character))
}
/// Validates every stage of one program and cross-checks declared uniforms
/// against the names the host code uploads.
///
/// Two questions are asked and they are not the same one:
///
/// * *Declared-anywhere* — the audit compares uploads against
///   [`GlslInterface::uniform_location_names`] through
///   [`audit_program_uniforms`], so a `cbuffer`-derived program is audited
///   rather than silently passing with an empty declared set.
/// * *Declared-loose* — [`GlslInterface::uniforms`] is what a `#version 130`
///   host sees. For a block-free program the two agree, and
///   [`audit_uniforms`] keeps that comparison available for callers that only
///   ever handle loose uniforms.
///
/// Varyings are still matched **by name** across stages, exactly as before: a
/// varying is not a block member and is never matched against one. That is also
/// why the spirv-cross pair cannot be linked here — it renames
/// `out_var_TEXCOORD0` to `in_var_TEXCOORD0` — so a ported pair is validated per
/// stage with [`validate_glsl`] and audited with [`audit_program_uniforms`].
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

    let audit = audit_program_uniforms(&interfaces, set_uniforms);
    Ok(ProgramReport { interfaces, audit })
}

/// Audits uploads against every stage's declared-anywhere uniform set.
///
/// Separated from [`validate_program`] so a program whose stages cannot be linked
/// by varying name — every spirv-cross port — can still have its uniform
/// interface checked. The result flags a bare upload of a block member in
/// [`UniformAudit::bare_block_member_uploads`]; that upload resolves to location
/// `-1`, so it is neither a typo nor a harmless extra.
pub fn audit_program_uniforms(interfaces: &[GlslInterface], set: &[&str]) -> UniformAudit {
    let declared = interfaces
        .iter()
        .flat_map(GlslInterface::uniform_location_names);
    let mut audit = audit_uniforms(declared, set);

    let addresses: Vec<(String, String)> = interfaces
        .iter()
        .flat_map(GlslInterface::block_member_addresses)
        .collect();
    for name in set {
        let base = uniform_base_name(name);
        // Already qualified (`Instance.member`) or a genuine stranger: the first
        // is what a block member needs, the second is `set_not_declared`'s job.
        if base.contains('.') || !audit.set_not_declared.iter().any(|other| other == base) {
            continue;
        }
        if let Some((bare, qualified)) = addresses.iter().find(|(member, _)| member == base) {
            audit
                .bare_block_member_uploads
                .push((bare.clone(), qualified.clone()));
        }
    }
    audit.bare_block_member_uploads.sort();
    audit.bare_block_member_uploads.dedup();
    audit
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
        // Set by [`audit_program_uniforms`], which is the only caller that has the
        // block structure to fill it in. A caller that only knows names cannot
        // tell a missing uniform from an unaddressable one.
        bare_block_member_uploads: Vec::new(),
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

// =============================================================================
// Missing uniform-location reporting and audit
//
// `glGetUniformLocation` returns -1 for a name the linked program does not
// declare, and every `glUniform*` setter then no-ops. For an optional uniform
// that is intended (the setters keep their `>= 0` guard), but for a typo or a
// removed declaration it is indistinguishable from success: the draw silently
// uses the uniform's default. The reporter below records each missing name
// once, and `audit_resolved_locations` compares a program's resolved names with
// the interface its GLSL declares so the mistake fails a headless test.
// =============================================================================

/// One uniform name that resolved to no location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingUniformLocation {
    /// Name passed to `glGetUniformLocation`, array suffix dropped
    /// (`u_bones[0]` -> `u_bones`).
    pub name: String,
    /// How many times the name resolved to -1. Counts attempts, not reports.
    pub attempts: u64,
    /// Whether the one-time report for this name has been emitted.
    pub reported: bool,
}

/// The once-per-name counter behind [`report_missing_uniform_location`].
///
/// A plain struct so the rule is testable without the process-wide registry:
/// [`MissingUniformReporter::report`] returns `true` only the first time a name
/// is seen and keeps counting attempts afterwards.
#[derive(Debug, Default)]
pub struct MissingUniformReporter {
    entries: std::collections::BTreeMap<String, (u64, bool)>,
}

impl MissingUniformReporter {
    /// Records one resolve that returned -1; `true` means "first report".
    pub fn report(&mut self, name: &str) -> bool {
        let entry = self
            .entries
            .entry(uniform_base_name(name).to_string())
            .or_insert((0, false));
        entry.0 += 1;
        let first = !entry.1;
        entry.1 = true;
        first
    }

    /// The recorded names, sorted, with their attempt counts.
    pub fn reports(&self) -> Vec<MissingUniformLocation> {
        self.entries
            .iter()
            .map(|(name, (attempts, reported))| MissingUniformLocation {
                name: name.clone(),
                attempts: *attempts,
                reported: *reported,
            })
            .collect()
    }

    /// Drains the recorded names.
    pub fn take(&mut self) -> Vec<MissingUniformLocation> {
        let reports = self.reports();
        self.entries.clear();
        reports
    }

    /// Whether nothing has been reported.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn missing_uniform_reporter() -> &'static std::sync::Mutex<MissingUniformReporter> {
    static REPORTER: std::sync::OnceLock<std::sync::Mutex<MissingUniformReporter>> =
        std::sync::OnceLock::new();
    REPORTER.get_or_init(|| std::sync::Mutex::new(MissingUniformReporter::default()))
}

/// Records one uniform name that resolved to no location.
///
/// Returns `true` only for the first report of a name, so resolving the same
/// missing uniform every frame cannot flood the log: the debug-build message is
/// emitted on that first call and the registry keeps counting afterwards. The
/// setters keep their `>= 0` guards - this only makes the no-op observable.
pub fn report_missing_uniform_location(name: &str) -> bool {
    let first = missing_uniform_reporter()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .report(name);
    if first && cfg!(debug_assertions) {
        eprintln!(
            "uniform `{}` has no location in its program; its setters are no-ops",
            uniform_base_name(name)
        );
    }
    first
}

/// Snapshot of the process-wide missing-location reports.
pub fn missing_uniform_location_reports() -> Vec<MissingUniformLocation> {
    missing_uniform_reporter()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .reports()
}

/// Drains the process-wide missing-location reports (what tests read).
pub fn take_missing_uniform_location_reports() -> Vec<MissingUniformLocation> {
    missing_uniform_reporter()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}

/// One resolved uniform name that its program's declared interface cannot
/// satisfy, so `glGetUniformLocation` returns -1 and the setter no-ops.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UniformLocationMismatch {
    /// Program label the resolve belongs to, e.g. `"lighting"`.
    pub program: String,
    /// Name passed to `glGetUniformLocation`, array suffix dropped.
    pub name: String,
    /// Nearest declared name, when it is close enough to be the intended one.
    pub suggestion: Option<String>,
}

impl std::fmt::Display for UniformLocationMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: `{}` is not declared", self.program, self.name)?;
        match &self.suggestion {
            Some(suggestion) => write!(f, " (did you mean `{suggestion}`?)"),
            None => Ok(()),
        }
    }
}

/// Compares every resolved uniform name with the program's declared interface.
///
/// `interfaces` are the validated stages linked into the program and
/// `resolved` the names host code passes to `glGetUniformLocation` (array
/// suffixes are dropped). Each name no stage declares becomes a
/// [`UniformLocationMismatch`] carrying the program label and the name, so a
/// typo or a removed declaration fails a test instead of drawing with the
/// uniform's default.
pub fn audit_resolved_locations(
    program: &str,
    interfaces: &[GlslInterface],
    resolved: &[&str],
) -> Vec<UniformLocationMismatch> {
    let declared: std::collections::BTreeSet<String> = interfaces
        .iter()
        .flat_map(GlslInterface::uniform_location_names)
        .map(|name| uniform_base_name(&name).to_string())
        .collect();
    let mut mismatches: Vec<UniformLocationMismatch> = resolved
        .iter()
        .map(|name| uniform_base_name(name))
        .filter(|name| !declared.contains(*name))
        .map(|name| UniformLocationMismatch {
            program: program.to_string(),
            name: name.to_string(),
            suggestion: nearest_declared_name(name, &declared).map(str::to_string),
        })
        .collect();
    mismatches.sort();
    mismatches.dedup();
    mismatches
}

/// The declared name closest to `name`, if any is within a small edit
/// distance. A typo (`u_light_dri` for `u_light_dir`) gets a suggestion; an
/// unrelated optional uniform does not.
fn nearest_declared_name<'a>(
    name: &str,
    declared: &'a std::collections::BTreeSet<String>,
) -> Option<&'a str> {
    let max_distance = (name.len() / 3).clamp(1, 4);
    declared
        .iter()
        .map(|candidate| (edit_distance(name, candidate), candidate))
        .filter(|(distance, _)| *distance <= max_distance)
        .min_by(|(left_distance, left), (right_distance, right)| {
            left_distance.cmp(right_distance).then(left.cmp(right))
        })
        .map(|(_, candidate)| candidate.as_str())
}

/// Levenshtein distance in characters.
fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (row, left_char) in left.chars().enumerate() {
        let mut current = vec![row + 1];
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != *right_char);
            current.push(
                substitution
                    .min(previous[column + 1] + 1)
                    .min(current[column] + 1),
            );
        }
        previous = current;
    }
    previous[right.len()]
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
    // Reset to 0 by `reset_program_material`; the point-light arrays below are
    // the only PBR uniforms the prologue never uploads.
    "u_num_point_lights",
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
    "u_prev_view_proj",
    "u_resolution",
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
    "u_velocity",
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
    use ow_math::{Vec2, Vec3};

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

    /// The UV one texture fetch resolves, evaluated for a concrete input.
    ///
    /// Only the forms the detail/wrinkle fetches use are supported; anything
    /// else panics so a rewritten expression cannot slip past the pin.
    fn sampled_uv(shader: &str, sampler: &str, uv: Vec2, detail_scale: Vec2) -> Vec2 {
        let opener = format!("texture({sampler}, ");
        let start = shader
            .find(&opener)
            .unwrap_or_else(|| panic!("missing `{opener}`"))
            + opener.len();
        let rest = &shader[start..];
        let end = rest.find(')').expect("closed texture call");
        let expression: String = rest[..end].split_whitespace().collect();
        match expression.as_str() {
            "v_uv" => uv,
            "v_uv*u_detail_scale" => Vec2::new(uv.x * detail_scale.x, uv.y * detail_scale.y),
            other => panic!("unsupported UV expression `{other}`"),
        }
    }

    /// The software deferred path samples detail and wrinkle at one scaled UV
    /// (`DetailBinding::sample`); the forward path must resolve the same
    /// coordinate instead of sampling the wrinkle unscaled.
    #[test]
    fn pbr_wrinkle_uv_is_scaled_like_the_deferred_software_path() {
        let uv = Vec2::new(0.25, 0.5);
        let detail_scale = Vec2::new(2.0, 3.0);
        let wrinkle_uv = sampled_uv(PBR_FRAGMENT_SHADER, "u_wrinkle_map", uv, detail_scale);
        assert_eq!(
            wrinkle_uv,
            Vec2::new(0.5, 1.5),
            "the wrinkle fetch must sample at uv * detail_scale, as DetailBinding::sample does"
        );
        assert_eq!(
            wrinkle_uv,
            sampled_uv(PBR_FRAGMENT_SHADER, "u_detail_map", uv, detail_scale),
            "detail and wrinkle must resolve the same coordinate"
        );
    }

    /// The fragment shader's normal/wrinkle block (section 2, up to the view
    /// vector).
    fn normal_block(shader: &str) -> &str {
        let start = shader
            .find("// 2. Normal, View Direction, and Vectors")
            .expect("normal section");
        let end = start
            + shader[start..]
                .find("vec3 V = normalize(v_view_dir);")
                .expect("view vector after the normal section");
        &shader[start..end]
    }

    /// Every `normalize(` call in `block` that is not the `safe_normalize` helper.
    fn bare_normalize_calls(block: &str) -> Vec<String> {
        let mut calls = Vec::new();
        let mut rest = block;
        let mut consumed = 0;
        while let Some(offset) = rest.find("normalize(") {
            let absolute = consumed + offset;
            if !block[..absolute].ends_with("safe_") {
                calls.push(block[absolute..].lines().next().unwrap_or_default().trim().to_string());
            }
            let advance = offset + "normalize(".len();
            rest = &rest[advance..];
            consumed += advance;
        }
        calls
    }

    /// CPU twin of the forward shader's `safe_normalize`.
    ///
    /// The guard is read back from the GLSL before applying it, so a shader
    /// edit that changes the semantics fails here instead of passing a stale
    /// copy.
    fn forward_safe_normalize(v: Vec3) -> Vec3 {
        let source = PBR_FRAGMENT_SHADER;
        let opener = "vec3 safe_normalize(vec3 v) {";
        let start = source.find(opener).expect("safe_normalize is declared");
        let end = start + source[start..].find('}').expect("safe_normalize is closed");
        let body = &source[start..=end];
        assert!(
            body.contains("(len > 1.0e-5 && len <= 3.4028235e38) ? v / len : vec3(0.0)"),
            "the CPU twin mirrors this guard: {body}"
        );
        let len = v.length();
        if (1.0e-5..=f32::MAX).contains(&len) {
            v / len
        } else {
            Vec3::ZERO
        }
    }

    /// A non-finite or non-unit normal must not leak into the forward frame,
    /// and the cancelling wrinkle blend must restore the pre-wrinkle normal.
    #[test]
    fn pbr_normal_path_sanitises_non_finite_and_non_unit_inputs() {
        for (label, input) in [
            ("NaN", Vec3::new(f32::NAN, 1.0, 0.0)),
            ("+inf", Vec3::new(f32::INFINITY, 0.0, 0.0)),
        ] {
            let out = forward_safe_normalize(input);
            assert!(
                out.x.is_finite() && out.y.is_finite() && out.z.is_finite(),
                "{label} leaked into the frame: {out:?}"
            );
        }
        // A non-unit but valid direction is rescaled to unit length unchanged.
        let out = forward_safe_normalize(Vec3::new(3.0, 4.0, 0.0));
        assert!((out.x - 0.6).abs() < 1.0e-6, "{out:?}");
        assert!((out.y - 0.8).abs() < 1.0e-6, "{out:?}");
        assert_eq!(out.z, 0.0);
        assert!((out.length() - 1.0).abs() < 1.0e-6, "{out:?}");

        let block = normal_block(PBR_FRAGMENT_SHADER);
        let bare = bare_normalize_calls(block);
        assert!(bare.is_empty(), "raw normalize in the normal block: {bare:?}");
        assert!(block.contains("vec3 base_normal = N;"));
        assert!(block.contains("N = base_normal;"));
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
                    '\n' | '\r' => {
                        // Rust line continuation: the newline and the next
                        // line's leading whitespace are not part of the value.
                        // `\r` arrives first on a CRLF checkout; the loop below
                        // consumes the following `\n` as whitespace.
                        while matches!(characters.clone().next(), Some(character) if character.is_whitespace())
                        {
                            characters.next();
                        }
                    }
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
        // `u_num_point_lights` is reset to 0 by `reset_program_material`, but
        // the four point-light arrays are never uploaded, so they stay at
        // their GL defaults. Pinned here so adding a setter or removing the
        // declarations forces this test to be updated.
        assert_eq!(
            pbr.audit.declared_not_set,
            vec![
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

    /// A malformed `layout(binding = …)` must read as "no binding", never as
    /// the leading digits of a bad value.
    ///
    /// The old parser split on the `binding` substring and took every leading
    /// digit, so `binding = 1x` and `binding = 1.5` both became 1 and
    /// `bindingx = 3` matched the prefix. A golden with such a typo then
    /// silently pinned the wrong binding instead of failing.
    #[test]
    fn layout_binding_parses_only_a_well_formed_binding() {
        assert_eq!(layout_binding("binding = 1"), Some(1));
        assert_eq!(layout_binding("binding=0"), Some(0));
        assert_eq!(layout_binding("std140, binding = 3"), Some(3));
        assert_eq!(layout_binding("binding = 1x"), None);
        assert_eq!(layout_binding("binding = 1.5"), None);
        assert_eq!(layout_binding("bindingx = 3"), None);
        assert_eq!(layout_binding("binding"), None);
        assert_eq!(layout_binding("location = 0"), None);
    }

    /// Multiple layout qualifiers on one block are legal GLSL and apply
    /// cumulatively, so a later qualifier without a binding must not erase the
    /// earlier one.
    #[test]
    fn a_binding_survives_a_second_layout_qualifier() {
        let source = "\
#version 450
layout(binding = 2) layout(std140) uniform Params
{
    float u_gain;
} Block;
void main() {}
";
        let interface = validate_glsl(source, ShaderStage::Fragment).unwrap();
        assert_eq!(interface.uniform_blocks.len(), 1);
        assert_eq!(
            interface.uniform_blocks[0].binding,
            Some(2),
            "the binding from the first layout qualifier must survive the second"
        );
    }

    /// A block member statement may declare several names, and a statement
    /// with no declarator is not a member.
    #[test]
    fn block_members_parse_every_declarator() {
        assert_eq!(
            block_members("float u_gain, u_bias[4];\nmat4 u_model;"),
            vec!["u_gain", "u_bias", "u_model"]
        );
        assert_eq!(
            block_members("layout(row_major) mat4 u_model;"),
            vec!["u_model"]
        );
        // `float;` has no declarator: reporting the type keyword as a member
        // would make `glGetUniformLocation("Block.float")` look addressable.
        assert_eq!(block_members("float;"), Vec::<String>::new());
    }

    /// `uniform Block { … };` (no instance) puts its members in the global
    /// namespace: they are addressable bare, so the audit must not report
    /// them as `.member`, which no `glGetUniformLocation` call can resolve.
    #[test]
    fn instance_less_block_members_are_addressable_bare() {
        let source = "\
#version 450
uniform Params
{
    float u_gain;
};
void main() {}
";
        let interface = validate_glsl(source, ShaderStage::Fragment).unwrap();
        assert_eq!(interface.uniform_blocks.len(), 1);
        assert_eq!(interface.uniform_blocks[0].instance, "");
        assert_eq!(
            interface.uniform_location_names(),
            vec!["u_gain".to_string()],
            "an instance-less block's members live in the global namespace"
        );
        assert!(interface.block_member_addresses().is_empty());
        let audit = audit_program_uniforms(&[interface], &["u_gain"]);
        assert!(audit.is_clean(), "{audit:?}");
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

    // -- wave 19: HLSL-derived ground-shadow path ---------------------------

    /// Serialises the tests that read or write the process-wide switch:
    /// `GROUND_SHADOW_SOURCE` is global and the harness runs tests on parallel
    /// threads, so a bare `assert_eq!(ground_shadow_source(), …)` could observe
    /// another test mid-flip.
    fn switch_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    #[test]
    fn ground_shadow_selection_is_gated_on_the_reported_driver_version() {
        // Real `GL_VERSION` strings, not invented ones.
        assert_eq!(
            ground_shadow_gate("4.6.0 NVIDIA 566.36"),
            ShaderSourceKind::HlslDerived
        );
        assert_eq!(
            ground_shadow_gate("4.5.13447 Compatibility Profile Context"),
            ShaderSourceKind::HlslDerived
        );
        assert_eq!(
            ground_shadow_gate("3.3.0 - Build 10.18.10.5161"),
            ShaderSourceKind::RustConstant
        );
        assert_eq!(
            ground_shadow_gate("4.4.0 ATI"),
            ShaderSourceKind::RustConstant
        );
        // A string that is not a version must fall back, never panic.
        assert_eq!(ground_shadow_gate(""), ShaderSourceKind::RustConstant);
        assert_eq!(
            ground_shadow_gate("not a version"),
            ShaderSourceKind::RustConstant
        );
        assert_eq!(
            ground_shadow_gate("OpenGL ES 3.2 NVIDIA 566.36"),
            ShaderSourceKind::RustConstant
        );

        assert_eq!(
            parse_gl_version("4.5.13447 Compatibility Profile Context"),
            Some((4, 5))
        );
        assert_eq!(parse_gl_version("3.3.0 - Build 10.18.10.5161"), Some((3, 3)));
        assert_eq!(parse_gl_version("not a version"), None);
        assert_eq!(parse_gl_version("4"), None);
    }

    #[test]
    fn shipped_selection_follows_the_gate_once_the_arm_is_enabled() {
        let _switch = switch_lock();
        // Enabling the derived arm was a deliberate act, justified by a UBO
        // upload path in the pass and a GPU-compared frame (both recorded on
        // `HLSL_GROUND_SHADOW_ARM_ENABLED`). This pin now holds the shipped
        // selector to the gate: on a driver that can run the arm it must really
        // select it, and on one that cannot it must still fall back.
        // `black_box` because the flag is a compile-time constant: without it the
        // assertion folds to `assert!(true)` and clippy rightly complains.
        let arm_enabled = std::hint::black_box(HLSL_GROUND_SHADOW_ARM_ENABLED);
        assert!(
            arm_enabled,
            "the HLSL ground-shadow arm is disabled: the Rust constant is then the shipped \
             source, and this pin must be rewritten back to the disabled behaviour"
        );
        for version in ["4.6.0 NVIDIA 566.36", "4.5.13447 Compatibility Profile Context"] {
            assert_eq!(
                select_ground_shadow_program(version),
                ShaderSourceKind::HlslDerived,
                "{version:?} can compile the derived pair, so the shipped selector must use it"
            );
            assert_eq!(
                select_and_set_ground_shadow_source(version),
                ShaderSourceKind::HlslDerived,
                "{version:?} must record the derived arm"
            );
            assert_eq!(ground_shadow_source(), ShaderSourceKind::HlslDerived);
            assert_eq!(
                ground_shadow_sources(),
                (
                    ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
                    ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL
                ),
                "{version:?} must use the derived GLSL pair"
            );
            assert_eq!(
                ground_shadow_uniforms(),
                &GROUND_SHADOW_UNIFORMS_HLSL,
                "{version:?} must use the block-qualified names"
            );
        }
        // The non-arm path stays covered: the derived source is GLSL 450 and a
        // driver below that floor (or a garbage version string) must never see
        // it, whatever the enable constant says.
        for version in [
            "4.4.0 ATI",
            "3.3.0 - Build 10.18.10.5161",
            "",
            "not a version",
        ] {
            assert_eq!(
                select_ground_shadow_program(version),
                ShaderSourceKind::RustConstant,
                "{version:?} cannot compile the derived pair and must keep the Rust constant"
            );
            assert_eq!(
                select_and_set_ground_shadow_source(version),
                ShaderSourceKind::RustConstant,
                "{version:?} must record the Rust constant"
            );
            assert_eq!(ground_shadow_source(), ShaderSourceKind::RustConstant);
            assert_eq!(
                ground_shadow_sources(),
                (GROUND_SHADOW_VERTEX_SHADER, GROUND_SHADOW_FRAGMENT_SHADER),
                "{version:?} must keep the Rust GLSL pair"
            );
            assert_eq!(
                ground_shadow_uniforms(),
                &GROUND_SHADOW_UNIFORMS_RUST,
                "{version:?} must keep the bare names"
            );
        }
        set_ground_shadow_source(ShaderSourceKind::RustConstant);
    }

    #[test]
    fn ground_shadow_uniform_set_matches_the_struct_table() {
        // `GROUND_SHADOW_SET_UNIFORMS` is a hand-written copy of the Rust pair's
        // names that the program audit uses. Two hand-written copies drift, so
        // this pins them to each other.
        let mut from_table = vec![
            GROUND_SHADOW_UNIFORMS_RUST.model,
            GROUND_SHADOW_UNIFORMS_RUST.view,
            GROUND_SHADOW_UNIFORMS_RUST.proj,
            GROUND_SHADOW_UNIFORMS_RUST.intensity,
            GROUND_SHADOW_UNIFORMS_RUST.kind,
        ];
        let mut from_list = GROUND_SHADOW_SET_UNIFORMS.to_vec();
        from_table.sort_unstable();
        from_list.sort_unstable();
        assert_eq!(
            from_table, from_list,
            "GROUND_SHADOW_SET_UNIFORMS must list exactly the Rust arm's five names"
        );
    }

    #[test]
    fn ground_shadow_defaults_to_the_rust_constant_and_switches_back() {
        let _switch = switch_lock();
        // Default on a process that never read `GL_VERSION`.
        assert_eq!(ground_shadow_source(), ShaderSourceKind::RustConstant);
        assert_eq!(
            ground_shadow_sources(),
            (GROUND_SHADOW_VERTEX_SHADER, GROUND_SHADOW_FRAGMENT_SHADER)
        );
        assert_eq!(ground_shadow_uniforms().proj, "u_proj");
        assert_eq!(ground_shadow_uniforms().kind, "u_shadow_type");

        set_ground_shadow_source(ShaderSourceKind::HlslDerived);
        assert_eq!(
            ground_shadow_sources(),
            (
                ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
                ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL
            )
        );
        assert_eq!(
            ground_shadow_uniforms().model,
            "GroundShadowFrame.u_model"
        );

        // The pass itself reads the switch, so the wiring is not decorative.
        let program = ShaderProgram::ground_shadow();
        let vertex = program.vertex_shader.as_ref().expect("a vertex stage");
        assert_eq!(vertex.source, ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL);

        set_ground_shadow_source(ShaderSourceKind::RustConstant);
        assert_eq!(ground_shadow_source(), ShaderSourceKind::RustConstant);
        assert_eq!(
            ground_shadow_sources(),
            (GROUND_SHADOW_VERTEX_SHADER, GROUND_SHADOW_FRAGMENT_SHADER)
        );
    }

    #[test]
    fn hlsl_derived_ground_shadow_declares_the_same_interface() {
        let rust_vertex = validate_glsl(GROUND_SHADOW_VERTEX_SHADER, ShaderStage::Vertex)
            .expect("the Rust vertex source validates");
        let rust_fragment = validate_glsl(GROUND_SHADOW_FRAGMENT_SHADER, ShaderStage::Fragment)
            .expect("the Rust fragment source validates");
        let hlsl_vertex = validate_glsl(
            ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
            ShaderStage::Vertex,
        )
        .expect("the HLSL-derived vertex golden validates as GLSL");
        let hlsl_fragment = validate_glsl(
            ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
            ShaderStage::Fragment,
        )
        .expect("the HLSL-derived fragment golden validates as GLSL");

        // Attributes: the names differ on purpose (spirv-cross derives them from
        // semantics), the locations may not.
        let rust_locations: Vec<Option<u32>> = rust_vertex
            .vertex_attributes
            .iter()
            .map(|attribute| attribute.location)
            .collect();
        let hlsl_locations: Vec<Option<u32>> = hlsl_vertex
            .vertex_attributes
            .iter()
            .map(|attribute| attribute.location)
            .collect();
        assert_eq!(rust_locations, vec![Some(0), Some(3)]);
        assert_eq!(
            hlsl_locations, rust_locations,
            "position must stay at 0 and uv at 3, or the ground-shadow pass samples \
             the wrong attribute"
        );
        assert_eq!(
            hlsl_vertex
                .vertex_attributes
                .iter()
                .map(|attribute| attribute.name.as_str())
                .collect::<Vec<_>>(),
            vec!["in_var_POSITION", "in_var_TEXCOORD0"],
            "the derived attribute names are spirv-cross artefacts, not an API"
        );

        // Varyings: the Rust path links by name (GLSL 130), the derived path by
        // location (GLSL 450). Both are checked in the form their version uses.
        assert_eq!(
            rust_vertex.varyings_out, rust_fragment.varyings_in,
            "the GLSL 130 pair links by name"
        );
        assert_eq!(rust_vertex.varyings_out, vec!["v_local_uv".to_string()]);
        assert_ne!(
            hlsl_vertex.varyings_out, hlsl_fragment.varyings_in,
            "the derived pair deliberately renames the varying between stages"
        );
        let out_locations: Vec<Option<u32>> = hlsl_vertex
            .varyings_out_locations
            .iter()
            .map(|(_, location)| *location)
            .collect();
        let in_locations: Vec<Option<u32>> = hlsl_fragment
            .varyings_in_locations
            .iter()
            .map(|(_, location)| *location)
            .collect();
        assert_eq!(out_locations, vec![Some(0)]);
        assert_eq!(
            out_locations, in_locations,
            "the derived stages must agree on the varying location, since their names differ"
        );

        // One fragment output on both paths.
        assert_eq!(rust_fragment.fragment_outputs.len(), 1);
        assert_eq!(hlsl_fragment.fragment_outputs.len(), 1);

        // Uniforms: the derived source is a `#version 450` shader with cbuffers,
        // so its declared set is the block-qualified one, and a name-only lookup
        // of the Rust names finds nothing — the trap this switch could fall into.
        assert_eq!(
            hlsl_vertex.uniform_blocks.len(),
            1,
            "the vertex golden has exactly one cbuffer (GroundShadowFrame)"
        );
        assert_eq!(
            hlsl_vertex.uniform_blocks[0].instance, "GroundShadowFrame",
            "a renamed cbuffer breaks the qualified upload names"
        );
        assert_eq!(
            hlsl_fragment.uniform_blocks.len(),
            1,
            "the fragment golden has exactly one cbuffer (GroundShadowParams)"
        );
        assert_eq!(hlsl_fragment.uniform_blocks[0].instance, "GroundShadowParams");
        let declared: Vec<String> = hlsl_vertex
            .uniform_location_names()
            .into_iter()
            .chain(hlsl_fragment.uniform_location_names())
            .collect();
        for name in [
            GROUND_SHADOW_UNIFORMS_HLSL.model,
            GROUND_SHADOW_UNIFORMS_HLSL.view,
            GROUND_SHADOW_UNIFORMS_HLSL.proj,
            GROUND_SHADOW_UNIFORMS_HLSL.intensity,
            GROUND_SHADOW_UNIFORMS_HLSL.kind,
        ] {
            assert!(
                declared.iter().any(|candidate| candidate == name),
                "{name} must be declared as a block-qualified name, got {declared:?}"
            );
        }
        assert!(
            declared.iter().all(|name| !GROUND_SHADOW_SET_UNIFORMS.contains(&name.as_str())),
            "no bare Rust uniform name may survive in the derived source"
        );
        let naive = audit_uniforms(
            hlsl_vertex
                .uniform_location_names()
                .into_iter()
                .chain(hlsl_fragment.uniform_location_names()),
            GROUND_SHADOW_SET_UNIFORMS,
        );
        assert_eq!(
            naive.set_not_declared.len(),
            GROUND_SHADOW_SET_UNIFORMS.len(),
            "a name-only audit of the derived source must report every Rust uniform as \
             missing: that is why the upload path uses the qualified names"
        );

        // The Rust path stays clean under the same audit.
        let rust_declared = rust_vertex
            .uniforms
            .iter()
            .cloned()
            .chain(rust_fragment.uniforms.iter().cloned());
        let rust_audit = audit_uniforms(rust_declared, GROUND_SHADOW_SET_UNIFORMS);
        assert!(
            rust_audit.is_clean(),
            "the Rust ground-shadow pair must stay clean: {rust_audit:?}"
        );
    }

    /// The Rust-side table of the derived arm's uniform blocks is pinned to the
    /// shipped goldens: block type, instance, binding point and member order.
    ///
    /// The uniform-buffer upload binds by block name and packs by the member
    /// order, so a golden that renames a `cbuffer`, drops a member or moves a
    /// binding must fail here instead of leaving the upload writing into the
    /// wrong block (or nowhere).
    #[test]
    fn ground_shadow_block_table_matches_the_goldens() {
        for (block, source, stage) in [
            (
                GROUND_SHADOW_FRAME_BLOCK,
                ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
                ShaderStage::Vertex,
            ),
            (
                GROUND_SHADOW_PARAMS_BLOCK,
                ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
                ShaderStage::Fragment,
            ),
        ] {
            let interface = validate_glsl(source, stage).expect("the golden validates");
            let declared = interface
                .uniform_blocks
                .iter()
                .find(|declared| declared.instance == block.instance)
                .unwrap_or_else(|| panic!("{} is not declared in the golden", block.instance));
            assert_eq!(declared.block_name, block.block_name);
            assert_eq!(
                declared.binding,
                Some(block.binding),
                "{} must keep layout(binding = {}): the upload binds its buffer there",
                block.instance,
                block.binding
            );
            assert_eq!(
                declared
                    .members
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                block.members,
                "{}'s member order is the upload's std140 byte layout",
                block.instance
            );
        }

        // The two blocks are linked into one program, so they cannot share a
        // binding point.
        assert_ne!(
            GROUND_SHADOW_FRAME_BLOCK.binding, GROUND_SHADOW_PARAMS_BLOCK.binding,
            "the two stages would alias one binding point"
        );

        // Every qualified upload name is exactly `<instance>.<member>` of this
        // table; a renamed cbuffer breaks the upload silently otherwise.
        for name in [
            GROUND_SHADOW_UNIFORMS_HLSL.model,
            GROUND_SHADOW_UNIFORMS_HLSL.view,
            GROUND_SHADOW_UNIFORMS_HLSL.proj,
            GROUND_SHADOW_UNIFORMS_HLSL.intensity,
            GROUND_SHADOW_UNIFORMS_HLSL.kind,
        ] {
            assert!(
                GROUND_SHADOW_BLOCKS.iter().any(|block| block
                    .members
                    .iter()
                    .any(|member| name == format!("{}.{}", block.instance, member))),
                "{name} is not an <instance>.<member> of the block table"
            );
        }
    }

    /// Reads the block interface out of the *shipped* spirv-cross goldens, so the
    /// parser is pinned to the form the generator emits rather than to a hand
    /// written sample: `layout(binding = 1, std140) uniform type_X { … } X;`.
    #[test]
    fn block_members_are_addressable_only_through_their_instance() {
        let vertex = validate_glsl(
            ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
            ShaderStage::Vertex,
        )
        .expect("the derived vertex golden validates");
        let fragment = validate_glsl(
            ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
            ShaderStage::Fragment,
        )
        .expect("the derived fragment golden validates");

        // Declared-loose is *empty* on a cbuffer shader: this is the blind spot
        // that made every uniform check on the derived arm vacuous.
        assert!(
            vertex.uniforms.is_empty() && fragment.uniforms.is_empty(),
            "a cbuffer shader declares no loose uniforms: vertex {:?}, fragment {:?}",
            vertex.uniforms,
            fragment.uniforms
        );

        assert_eq!(
            fragment.block_member_addresses(),
            vec![
                (
                    "u_shadow_intensity".to_string(),
                    "GroundShadowParams.u_shadow_intensity".to_string()
                ),
                (
                    "u_shadow_type".to_string(),
                    "GroundShadowParams.u_shadow_type".to_string()
                ),
            ],
            "the fragment block's members and instance, as spirv-cross emitted them"
        );
        assert_eq!(
            vertex
                .block_member_addresses()
                .iter()
                .map(|(bare, _)| bare.as_str())
                .collect::<Vec<_>>(),
            vec!["u_model", "u_proj", "u_view"],
            "the vertex block carries the three matrices"
        );
        // The qualified name is the one that resolves; the bare one is what the
        // prologue used to upload.
        assert_eq!(
            vertex.uniform_location_names(),
            vec![
                "GroundShadowFrame.u_model".to_string(),
                "GroundShadowFrame.u_proj".to_string(),
                "GroundShadowFrame.u_view".to_string(),
            ]
        );
    }

    /// Failing-first pin 1: the bare uploads the prologue actually used.
    ///
    /// Removing the `bare_block_member_uploads` half of
    /// [`audit_program_uniforms`] makes this fail with `bare_block_member_uploads:
    /// []` against the five pairs below; removing the qualified-name half from
    /// [`GlslInterface::uniform_location_names`] makes the clean case below fail
    /// instead.
    #[test]
    fn a_bare_upload_of_a_block_member_names_the_address_that_would_resolve() {
        let vertex = validate_glsl(
            ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
            ShaderStage::Vertex,
        )
        .expect("the derived vertex golden validates");
        let fragment = validate_glsl(
            ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
            ShaderStage::Fragment,
        )
        .expect("the derived fragment golden validates");
        let stages = [vertex, fragment];

        // The Rust arm's names, uploaded against the derived arm's text.
        let bare = audit_program_uniforms(&stages, GROUND_SHADOW_SET_UNIFORMS);
        assert!(!bare.is_clean());
        assert_eq!(
            bare.bare_block_member_uploads,
            vec![
                (
                    "u_model".to_string(),
                    "GroundShadowFrame.u_model".to_string()
                ),
                ("u_proj".to_string(), "GroundShadowFrame.u_proj".to_string()),
                (
                    "u_shadow_intensity".to_string(),
                    "GroundShadowParams.u_shadow_intensity".to_string()
                ),
                (
                    "u_shadow_type".to_string(),
                    "GroundShadowParams.u_shadow_type".to_string()
                ),
                ("u_view".to_string(), "GroundShadowFrame.u_view".to_string()),
            ],
            "every bare upload must be paired with the name that resolves"
        );

        // The qualified names are what the prologue uses now: clean.
        let qualified: Vec<&str> = vec![
            GROUND_SHADOW_UNIFORMS_HLSL.proj,
            GROUND_SHADOW_UNIFORMS_HLSL.view,
            GROUND_SHADOW_UNIFORMS_HLSL.model,
            GROUND_SHADOW_UNIFORMS_HLSL.intensity,
            GROUND_SHADOW_UNIFORMS_HLSL.kind,
        ];
        let audit = audit_program_uniforms(&stages, &qualified);
        assert!(
            audit.is_clean(),
            "the qualified upload names must audit clean: {audit:?}"
        );

        // A member that is genuinely never uploaded is still a failure — the
        // audit did not become a rubber stamp.
        let missing: Vec<&str> = qualified
            .iter()
            .copied()
            .filter(|name| *name != GROUND_SHADOW_UNIFORMS_HLSL.intensity)
            .collect();
        let audit = audit_program_uniforms(&stages, &missing);
        assert_eq!(
            audit.declared_not_set,
            vec![GROUND_SHADOW_UNIFORMS_HLSL.intensity.to_string()],
            "dropping one upload must be reported, not tolerated"
        );
        assert!(!audit.is_clean());
    }

    /// Failing-first pin 2: `validate_program` now audits block members, and its
    /// varying check is exactly as strict as before.
    ///
    /// A block-bearing pair that *does* link by name: the bare audit reports the
    /// members as unaddressable, the qualified audit is clean. Then the fragment
    /// input is renamed to a name that only exists as a block member — that must
    /// still be `UnmatchedVarying`, because a varying is not a uniform.
    #[test]
    fn validate_program_sees_block_members_without_matching_them_as_varyings() {
        const VERTEX: &str = r#"#version 450
layout(std140) uniform VertexFrame
{
    mat4 u_model;
    mat4 u_view;
    mat4 u_proj;
} Frame;
in vec3 a_position;
in vec2 a_uv;
out vec2 v_uv;
void main() {
    v_uv = a_uv;
    gl_Position = Frame.u_proj * Frame.u_view * Frame.u_model * vec4(a_position, 1.0);
}
"#;
        const FRAGMENT: &str = r#"#version 450
layout(std140) uniform Params
{
    float u_gain;
} Block;
in vec2 v_uv;
out vec4 FragColor;
void main() {
    FragColor = vec4(v_uv, Block.u_gain, 1.0);
}
"#;

        let report = validate_program(
            &[(VERTEX, ShaderStage::Vertex), (FRAGMENT, ShaderStage::Fragment)],
            &["u_proj", "u_view", "u_model", "u_gain"],
        )
        .expect("the two stages link by varying name");
        assert_eq!(
            report.audit.bare_block_member_uploads,
            vec![
                ("u_gain".to_string(), "Block.u_gain".to_string()),
                ("u_model".to_string(), "Frame.u_model".to_string()),
                ("u_proj".to_string(), "Frame.u_proj".to_string()),
                ("u_view".to_string(), "Frame.u_view".to_string()),
            ],
            "validate_program must audit block members, not an empty declared set"
        );

        let clean = validate_program(
            &[(VERTEX, ShaderStage::Vertex), (FRAGMENT, ShaderStage::Fragment)],
            &["Frame.u_proj", "Frame.u_view", "Frame.u_model", "Block.u_gain"],
        )
        .expect("the two stages link by varying name");
        assert!(
            clean.audit.is_clean(),
            "qualified uploads must audit clean: {:?}",
            clean.audit
        );

        // Same pair, fragment input named after a block member: still unmatched.
        let renamed = FRAGMENT.replace("in vec2 v_uv;", "in vec2 u_gain;");
        let error = validate_program(
            &[(VERTEX, ShaderStage::Vertex), (renamed.as_str(), ShaderStage::Fragment)],
            &["Frame.u_proj", "Frame.u_view", "Frame.u_model", "Block.u_gain"],
        )
        .expect_err("a varying whose name only exists as a block member must not match");
        assert_eq!(
            error,
            ShaderValidationError::UnmatchedVarying {
                name: "u_gain".to_string()
            },
            "a uniform block member is not a varying output"
        );

        // The shipped derived pair keeps its own verdict: spirv-cross renames the
        // varying between stages, so this function still cannot link it — the
        // reason a ported pair is validated per stage.
        let error = validate_program(
            &[
                (
                    ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL,
                    ShaderStage::Vertex,
                ),
                (
                    ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL,
                    ShaderStage::Fragment,
                ),
            ],
            &["GroundShadowFrame.u_model"],
        )
        .expect_err("the derived pair is not name-linkable");
        assert_eq!(
            error,
            ShaderValidationError::UnmatchedVarying {
                name: "in_var_TEXCOORD0".to_string()
            }
        );
    }

    #[test]
    fn ground_shadow_source_table_agrees_with_the_accessors() {
        let _switch = switch_lock();
        assert_eq!(GROUND_SHADOW_SOURCES.len(), 2);

        // Row 0: the Rust arm. The names are written out as literals so that a
        // sign flip or a typo in the table fails here, and the GLSL is the
        // constant the prologue compiles.
        let (kind, vertex, fragment, uniforms) = GROUND_SHADOW_SOURCES[0];
        assert_eq!(kind, ShaderSourceKind::RustConstant);
        assert_eq!(vertex, GROUND_SHADOW_VERTEX_SHADER);
        assert_eq!(fragment, GROUND_SHADOW_FRAGMENT_SHADER);
        assert!(vertex.starts_with("#version 130"), "the Rust pair is GLSL 130");
        assert_eq!(
            *uniforms,
            GroundShadowUniforms {
                model: "u_model",
                view: "u_view",
                proj: "u_proj",
                intensity: "u_shadow_intensity",
                kind: "u_shadow_type",
            },
            "the Rust arm's five names"
        );

        // Row 1: the derived arm. Its names are block-qualified, which is the
        // whole point of keeping two sets.
        let (kind, vertex, fragment, uniforms) = GROUND_SHADOW_SOURCES[1];
        assert_eq!(kind, ShaderSourceKind::HlslDerived);
        assert_eq!(vertex, ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL);
        assert_eq!(fragment, ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL);
        assert!(vertex.starts_with("#version 450"), "the derived pair is GLSL 450");
        assert_eq!(
            *uniforms,
            GroundShadowUniforms {
                model: "GroundShadowFrame.u_model",
                view: "GroundShadowFrame.u_view",
                proj: "GroundShadowFrame.u_proj",
                intensity: "GroundShadowParams.u_shadow_intensity",
                kind: "GroundShadowParams.u_shadow_type",
            },
            "the derived arm's five names, each qualified by its cbuffer"
        );

        // `ground_shadow_row` maps a kind to its row. Comparing by value (a
        // `const` is inlined per use site, so pointer identity proves nothing)
        // catches swapped arms and reordered rows.
        for row in GROUND_SHADOW_SOURCES.iter() {
            let selected = ground_shadow_row(row.0);
            assert_eq!(selected.1, row.1, "{:?} row selected the wrong GLSL pair", row.0);
            assert_eq!(selected.2, row.2, "{:?} row selected the wrong fragment", row.0);
            assert_eq!(
                *selected.3, *row.3,
                "{:?} row selected the wrong uniform names",
                row.0
            );
            // The other two accessors duplicate the table's match arms; a
            // swap there would otherwise pass every pin in this file.
            assert_eq!(
                ground_shadow_sources_for(row.0),
                (row.1, row.2),
                "{:?} source accessor disagrees with the table",
                row.0
            );
            assert_eq!(
                ground_shadow_uniforms_for(row.0),
                row.3,
                "{:?} uniform accessor disagrees with the table",
                row.0
            );
        }

        // After the gate runs, the source pair and the name set describe the
        // arm it recorded, for any driver string.
        for (version, expected) in [
            ("4.6.0 NVIDIA 566.36", ShaderSourceKind::HlslDerived),
            ("3.3.0 - Build 10.18.10.5161", ShaderSourceKind::RustConstant),
            ("", ShaderSourceKind::RustConstant),
            ("not a version", ShaderSourceKind::RustConstant),
        ] {
            let kind = select_and_set_ground_shadow_source(version);
            assert_eq!(kind, expected, "{version:?} selection");
            assert_eq!(kind, ground_shadow_source(), "{version:?} switch");
            assert_eq!(
                ground_shadow_sources(),
                ground_shadow_sources_for(expected),
                "{version:?} pair"
            );
            assert_eq!(
                ground_shadow_uniforms(),
                ground_shadow_uniforms_for(expected),
                "{version:?} names"
            );
        }
        set_ground_shadow_source(ShaderSourceKind::RustConstant);
    }
    // -- bloom-downsample arm ----------------------------------------------

    #[test]
    fn downsample_selection_is_gated_on_the_reported_driver_version() {
        // Real `GL_VERSION` strings, the same table as ground shadow: the
        // floor is the driver's, not the pass's.
        assert_eq!(
            downsample_gate("4.6.0 NVIDIA 566.36"),
            ShaderSourceKind::HlslDerived
        );
        assert_eq!(
            downsample_gate("4.5.13447 Compatibility Profile Context"),
            ShaderSourceKind::HlslDerived
        );
        assert_eq!(
            downsample_gate("3.3.0 - Build 10.18.10.5161"),
            ShaderSourceKind::RustConstant
        );
        assert_eq!(downsample_gate("4.4.0 ATI"), ShaderSourceKind::RustConstant);
        // A string that is not a version must fall back, never panic.
        assert_eq!(downsample_gate(""), ShaderSourceKind::RustConstant);
        assert_eq!(downsample_gate("not a version"), ShaderSourceKind::RustConstant);
        assert_eq!(
            downsample_gate("OpenGL ES 3.2 NVIDIA 566.36"),
            ShaderSourceKind::RustConstant
        );
    }

    #[test]
    fn shipped_downsample_selection_follows_the_gate_once_the_arm_is_enabled() {
        // Enabling the derived arm was a deliberate act, justified by a UBO
        // upload path in the pass and a GPU-compared image (recorded on
        // `HLSL_DOWNSAMPLE_ARM_ENABLED`). This pin holds the shipped selector
        // to the gate: a driver that can run the arm must really select it, and
        // one that cannot must still fall back.
        // `black_box` because the flag is a compile-time constant: without it
        // the assertion folds to `assert!(true)`.
        let arm_enabled = std::hint::black_box(HLSL_DOWNSAMPLE_ARM_ENABLED);
        assert!(
            arm_enabled,
            "the HLSL downsample arm is disabled: the Rust constant is then the shipped \
             source, and this pin must be rewritten back to the disabled behaviour"
        );
        for version in ["4.6.0 NVIDIA 566.36", "4.5.13447 Compatibility Profile Context"] {
            assert_eq!(
                select_downsample_program(version),
                ShaderSourceKind::HlslDerived,
                "{version:?} can compile the derived pair, so the shipped selector must use it"
            );
        }
        // The derived source is GLSL 450 with a std140 block: a driver below
        // that floor must never see it, whatever the enable constant says.
        for version in [
            "4.4.0 ATI",
            "3.3.0 - Build 10.18.10.5161",
            "",
            "not a version",
        ] {
            assert_eq!(
                select_downsample_program(version),
                ShaderSourceKind::RustConstant,
                "{version:?} cannot compile the derived pair and must keep the Rust constant"
            );
            assert_eq!(downsample_gate(version), ShaderSourceKind::RustConstant);
        }
    }

    /// The Rust-side block table is pinned to the shipped golden: block type,
    /// instance, binding point and member order are what the std140 packer and
    /// `glGetUniformBlockIndex` address.
    #[test]
    fn downsample_block_table_matches_the_golden() {
        let interface = validate_glsl(
            ow_shader::shipped::DOWNSAMPLE_FRAGMENT_GLSL,
            ShaderStage::Fragment,
        )
        .expect("the downsample golden validates");
        let declared = interface
            .uniform_blocks
            .iter()
            .find(|declared| declared.instance == DOWNSAMPLE_PARAMS_BLOCK.instance)
            .unwrap_or_else(|| {
                panic!(
                    "{} is not declared in the golden",
                    DOWNSAMPLE_PARAMS_BLOCK.instance
                )
            });
        assert_eq!(declared.block_name, DOWNSAMPLE_PARAMS_BLOCK.block_name);
        assert_eq!(
            declared.binding,
            Some(DOWNSAMPLE_PARAMS_BLOCK.binding),
            "the upload binds its buffer at the golden's layout(binding = N)"
        );
        assert_eq!(
            declared
                .members
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            DOWNSAMPLE_PARAMS_BLOCK.members,
            "member order is the std140 byte layout"
        );
        // The texel is addressable only through the block instance; the one
        // loose uniform is the sampler spirv-cross recombined and renamed.
        assert_eq!(
            interface.uniforms,
            vec!["SPIRV_Cross_Combinedu_sourceu_source_sampler".to_string()],
            "the golden's only loose uniform is its combined sampler"
        );
        assert!(
            !interface
                .uniform_location_names()
                .iter()
                .any(|name| name == "u_texel"),
            "u_texel must not appear as a glUniform location"
        );
    }

    #[test]
    fn hlsl_derived_sources_are_the_embedded_goldens() {
        assert_eq!(
            ground_shadow_sources_for(ShaderSourceKind::HlslDerived).0,
            ow_shader::shipped::GROUND_SHADOW_VERTEX_GLSL
        );
        assert_eq!(
            ground_shadow_sources_for(ShaderSourceKind::HlslDerived).1,
            ow_shader::shipped::GROUND_SHADOW_FRAGMENT_GLSL
        );
        assert!(ground_shadow_sources_for(ShaderSourceKind::HlslDerived)
            .0
            .starts_with("#version 450"));
        assert!(ground_shadow_sources_for(ShaderSourceKind::RustConstant)
            .0
            .starts_with("#version 130"));
    }

    // -- sky-dome arm -------------------------------------------------------

    #[test]
    fn sky_dome_selection_is_gated_on_the_reported_driver_version() {
        // Real `GL_VERSION` strings, the same table as ground shadow: the
        // floor is the driver's, not the pass's.
        assert_eq!(
            sky_dome_gate("4.6.0 NVIDIA 566.36"),
            ShaderSourceKind::HlslDerived
        );
        assert_eq!(
            sky_dome_gate("4.5.13447 Compatibility Profile Context"),
            ShaderSourceKind::HlslDerived
        );
        assert_eq!(
            sky_dome_gate("3.3.0 - Build 10.18.10.5161"),
            ShaderSourceKind::RustConstant
        );
        assert_eq!(sky_dome_gate("4.4.0 ATI"), ShaderSourceKind::RustConstant);
        // A string that is not a version must fall back, never panic.
        assert_eq!(sky_dome_gate(""), ShaderSourceKind::RustConstant);
        assert_eq!(sky_dome_gate("not a version"), ShaderSourceKind::RustConstant);
        assert_eq!(
            sky_dome_gate("OpenGL ES 3.2 NVIDIA 566.36"),
            ShaderSourceKind::RustConstant
        );
    }

    #[test]
    fn shipped_sky_dome_selection_follows_the_gate_once_the_arm_is_enabled() {
        let _switch = switch_lock();
        // Enabling the derived arm was a deliberate act, justified by a UBO
        // upload path in the pass and a GPU-compared image (both recorded on
        // `HLSL_SKY_DOME_ARM_ENABLED`). This pin holds the shipped selector to
        // the gate: on a driver that can run the arm it must really select it,
        // and on one that cannot it must still fall back.
        // `black_box` because the flag is a compile-time constant: without it
        // the assertion folds to `assert!(true)`.
        let arm_enabled = std::hint::black_box(HLSL_SKY_DOME_ARM_ENABLED);
        assert!(
            arm_enabled,
            "the HLSL sky-dome arm is disabled: the Rust constant is then the shipped \
             source, and this pin must be rewritten back to the disabled behaviour"
        );
        for version in ["4.6.0 NVIDIA 566.36", "4.5.13447 Compatibility Profile Context"] {
            assert_eq!(
                select_sky_dome_program(version),
                ShaderSourceKind::HlslDerived,
                "{version:?} can compile the derived pair, so the shipped selector must use it"
            );
            assert_eq!(
                select_and_set_sky_dome_source(version),
                ShaderSourceKind::HlslDerived,
                "{version:?} must record the derived arm"
            );
            assert_eq!(sky_dome_source(), ShaderSourceKind::HlslDerived);
            assert_eq!(
                sky_dome_sources(),
                (
                    ow_shader::shipped::SKY_DOME_VERTEX_GLSL,
                    ow_shader::shipped::SKY_DOME_FRAGMENT_GLSL
                ),
                "{version:?} must use the derived GLSL pair"
            );
            assert_eq!(
                sky_dome_uniforms(),
                &SKY_DOME_UNIFORMS_HLSL,
                "{version:?} must use the block-qualified names"
            );
        }
        // The derived source is GLSL 450 with std140 blocks: a driver below
        // that floor must never see it, whatever the enable constant says.
        for version in [
            "4.4.0 ATI",
            "3.3.0 - Build 10.18.10.5161",
            "",
            "not a version",
        ] {
            assert_eq!(
                select_sky_dome_program(version),
                ShaderSourceKind::RustConstant,
                "{version:?} cannot compile the derived pair and must keep the Rust constant"
            );
            assert_eq!(
                select_and_set_sky_dome_source(version),
                ShaderSourceKind::RustConstant,
                "{version:?} must record the Rust constant"
            );
            assert_eq!(sky_dome_source(), ShaderSourceKind::RustConstant);
        }
        set_sky_dome_source(ShaderSourceKind::RustConstant);
    }

    #[test]
    fn sky_dome_uniform_set_matches_the_struct_table() {
        let mut from_table = [
            SKY_DOME_UNIFORMS_RUST.view_no_trans,
            SKY_DOME_UNIFORMS_RUST.proj,
            SKY_DOME_UNIFORMS_RUST.sun_dir,
            SKY_DOME_UNIFORMS_RUST.sun_color,
            SKY_DOME_UNIFORMS_RUST.env_mode,
        ];
        let mut from_list = SKY_DOME_SET_UNIFORMS.to_vec();
        from_table.sort_unstable();
        from_list.sort_unstable();
        assert_eq!(
            from_table.to_vec(),
            from_list,
            "SKY_DOME_SET_UNIFORMS must list exactly the Rust arm's five names"
        );
    }

    #[test]
    fn hlsl_derived_sky_dome_declares_the_same_interface() {
        let rust_vertex = validate_glsl(SKY_DOME_VERTEX_SHADER, ShaderStage::Vertex)
            .expect("the Rust sky vertex validates");
        let rust_fragment = validate_glsl(SKY_DOME_FRAGMENT_SHADER, ShaderStage::Fragment)
            .expect("the Rust sky fragment validates");
        let hlsl_vertex = validate_glsl(
            ow_shader::shipped::SKY_DOME_VERTEX_GLSL,
            ShaderStage::Vertex,
        )
        .expect("the HLSL-derived sky vertex golden validates as GLSL");
        let hlsl_fragment = validate_glsl(
            ow_shader::shipped::SKY_DOME_FRAGMENT_GLSL,
            ShaderStage::Fragment,
        )
        .expect("the HLSL-derived sky fragment golden validates as GLSL");

        // Attributes: the names differ on purpose (spirv-cross derives them
        // from semantics), the location may not - the dome draws through the
        // same vertex array as the Rust arm.
        let rust_locations: Vec<Option<u32>> = rust_vertex
            .vertex_attributes
            .iter()
            .map(|attribute| attribute.location)
            .collect();
        let hlsl_locations: Vec<Option<u32>> = hlsl_vertex
            .vertex_attributes
            .iter()
            .map(|attribute| attribute.location)
            .collect();
        assert_eq!(rust_locations, vec![Some(0)]);
        assert_eq!(
            hlsl_locations, rust_locations,
            "position must stay at 0, or the dome draws the wrong attribute"
        );
        assert_eq!(
            hlsl_vertex
                .vertex_attributes
                .iter()
                .map(|attribute| attribute.name.as_str())
                .collect::<Vec<_>>(),
            vec!["in_var_POSITION"],
            "the derived attribute name is a spirv-cross artefact, not an API"
        );

        // Varyings: GLSL 130 links by name, GLSL 450 by location.
        assert_eq!(rust_vertex.varyings_out, rust_fragment.varyings_in);
        assert_eq!(rust_vertex.varyings_out, vec!["v_ray_dir".to_string()]);
        assert_ne!(
            hlsl_vertex.varyings_out, hlsl_fragment.varyings_in,
            "the derived pair deliberately renames the varying between stages"
        );
        let out_locations: Vec<Option<u32>> = hlsl_vertex
            .varyings_out_locations
            .iter()
            .map(|(_, location)| *location)
            .collect();
        let in_locations: Vec<Option<u32>> = hlsl_fragment
            .varyings_in_locations
            .iter()
            .map(|(_, location)| *location)
            .collect();
        assert_eq!(out_locations, in_locations);

        // One fragment output on both paths.
        assert_eq!(rust_fragment.fragment_outputs.len(), 1);
        assert_eq!(hlsl_fragment.fragment_outputs.len(), 1);

        // The derived source declares its values only as block members; the
        // Rust source declares them loosely.
        assert_eq!(hlsl_vertex.uniform_blocks.len(), 1);
        assert_eq!(hlsl_vertex.uniform_blocks[0].instance, "SkyFrame");
        assert_eq!(hlsl_fragment.uniform_blocks.len(), 1);
        assert_eq!(hlsl_fragment.uniform_blocks[0].instance, "SkyParams");
        let declared: Vec<String> = hlsl_vertex
            .uniform_location_names()
            .into_iter()
            .chain(hlsl_fragment.uniform_location_names())
            .collect();
        for name in [
            SKY_DOME_UNIFORMS_HLSL.view_no_trans,
            SKY_DOME_UNIFORMS_HLSL.proj,
            SKY_DOME_UNIFORMS_HLSL.sun_dir,
            SKY_DOME_UNIFORMS_HLSL.sun_color,
            SKY_DOME_UNIFORMS_HLSL.env_mode,
        ] {
            assert!(
                declared.iter().any(|candidate| candidate == name),
                "{name} must be declared as a block-qualified name, got {declared:?}"
            );
        }
        assert!(
            declared
                .iter()
                .all(|name| !SKY_DOME_SET_UNIFORMS.contains(&name.as_str())),
            "no bare Rust uniform name may survive in the derived source"
        );

        // The Rust path stays clean under the same audit.
        let rust_declared = rust_vertex
            .uniforms
            .iter()
            .cloned()
            .chain(rust_fragment.uniforms.iter().cloned());
        let rust_audit = audit_uniforms(rust_declared, SKY_DOME_SET_UNIFORMS);
        assert!(
            rust_audit.is_clean(),
            "the Rust sky pair must stay clean: {rust_audit:?}"
        );
    }

    /// The Rust-side table of the derived arm's uniform blocks is pinned to the
    /// shipped goldens: block type, instance, binding point and member order.
    #[test]
    fn sky_dome_block_table_matches_the_goldens() {
        for (block, source, stage) in [
            (
                SKY_FRAME_BLOCK,
                ow_shader::shipped::SKY_DOME_VERTEX_GLSL,
                ShaderStage::Vertex,
            ),
            (
                SKY_PARAMS_BLOCK,
                ow_shader::shipped::SKY_DOME_FRAGMENT_GLSL,
                ShaderStage::Fragment,
            ),
        ] {
            let interface = validate_glsl(source, stage).expect("the golden validates");
            let declared = interface
                .uniform_blocks
                .iter()
                .find(|declared| declared.instance == block.instance)
                .unwrap_or_else(|| panic!("{} is not declared in the golden", block.instance));
            assert_eq!(declared.block_name, block.block_name);
            assert_eq!(
                declared.binding,
                Some(block.binding),
                "{} must keep layout(binding = {}): the upload binds its buffer there",
                block.instance,
                block.binding
            );
            assert_eq!(
                declared
                    .members
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                block.members,
                "{}'s member order is the upload's std140 byte layout",
                block.instance
            );
        }

        // The two blocks are linked into one program, so they cannot share a
        // binding point.
        assert_ne!(
            SKY_FRAME_BLOCK.binding, SKY_PARAMS_BLOCK.binding,
            "the two stages would alias one binding point"
        );

        // Every qualified upload name is exactly `<instance>.<member>`.
        for name in [
            SKY_DOME_UNIFORMS_HLSL.view_no_trans,
            SKY_DOME_UNIFORMS_HLSL.proj,
            SKY_DOME_UNIFORMS_HLSL.sun_dir,
            SKY_DOME_UNIFORMS_HLSL.sun_color,
            SKY_DOME_UNIFORMS_HLSL.env_mode,
        ] {
            assert!(
                SKY_DOME_BLOCKS.iter().any(|block| block
                    .members
                    .iter()
                    .any(|member| name == format!("{}.{}", block.instance, member))),
                "{name} is not an <instance>.<member> of the block table"
            );
        }
    }

    /// The std140 packing is the upload path's byte contract: matrices at their
    /// offsets in column-major order, params at 0/16/28, the pad zeroed.
    #[test]
    fn sky_dome_block_packing_matches_the_std140_layout() {
        let view = ow_math::Mat4::look_at(
            ow_math::Vec3::new(0.0, 1.0, 4.0),
            ow_math::Vec3::ZERO,
            ow_math::Vec3::UP,
        );
        let projection =
            ow_math::Mat4::perspective(60f32.to_radians(), 16.0 / 9.0, 0.1, 900.0);

        let frame = sky_frame_bytes(&view, &projection);
        for (offset, matrix) in SKY_FRAME_MATRIX_OFFSETS
            .into_iter()
            .zip([&view, &projection])
        {
            for (index, expected) in matrix.m.iter().enumerate() {
                let at = offset + index * 4;
                let actual = f32::from_ne_bytes(frame[at..at + 4].try_into().unwrap());
                assert_eq!(
                    actual, *expected,
                    "element {index} of the matrix at offset {offset}"
                );
            }
        }
        // The second matrix ends exactly at the block size: std140 laid the
        // two mat4 back to back with no padding between them.
        assert_eq!(
            SKY_FRAME_MATRIX_OFFSETS[1] + std::mem::size_of::<ow_math::Mat4>(),
            SKY_FRAME_SIZE
        );

        let sun_dir = ow_math::Vec3::new(0.42, 0.32, -0.85);
        let sun_color = ow_math::Vec3::new(1.0, 0.70, 0.46);
        let params = sky_params_bytes(sun_dir, sun_color, 1);
        assert_eq!(params.len(), SKY_PARAMS_SIZE);
        for (offset, expected) in [
            (SKY_SUN_DIR_OFFSET, sun_dir.x),
            (SKY_SUN_DIR_OFFSET + 4, sun_dir.y),
            (SKY_SUN_DIR_OFFSET + 8, sun_dir.z),
            (SKY_SUN_COLOR_OFFSET, sun_color.x),
            (SKY_SUN_COLOR_OFFSET + 4, sun_color.y),
            (SKY_SUN_COLOR_OFFSET + 8, sun_color.z),
        ] {
            assert_eq!(
                f32::from_ne_bytes(params[offset..offset + 4].try_into().unwrap()),
                expected,
                "float at offset {offset}"
            );
        }
        assert_eq!(
            i32::from_ne_bytes(
                params[SKY_ENV_MODE_OFFSET..SKY_ENV_MODE_OFFSET + 4]
                    .try_into()
                    .unwrap()
            ),
            1
        );
        // The declared pad closes the block: the int is not 16-byte aligned
        // after a vec3, only 4-byte aligned.
        assert_eq!(
            SKY_ENV_MODE_OFFSET + std::mem::size_of::<i32>(),
            SKY_PARAMS_PAD_OFFSET,
            "the pad follows the env mode"
        );
        assert_eq!(
            SKY_PARAMS_PAD_OFFSET + std::mem::size_of::<f32>(),
            SKY_PARAMS_SIZE,
            "the pad is the last member"
        );
        assert!(
            params[SKY_PARAMS_PAD_OFFSET..].iter().all(|byte| *byte == 0),
            "the D3D-packing pad must stay zero: {:?}",
            &params[SKY_PARAMS_PAD_OFFSET..]
        );
        // std140: each vec3 starts on a 16-byte boundary.
        assert_eq!(SKY_SUN_DIR_OFFSET % 16, 0);
        assert_eq!(SKY_SUN_COLOR_OFFSET % 16, 0);
    }

    #[test]
    fn sky_dome_source_table_agrees_with_the_accessors() {
        let _switch = switch_lock();
        assert_eq!(SKY_DOME_SOURCES.len(), 2);
        let (kind, vertex, fragment, uniforms) = SKY_DOME_SOURCES[0];
        assert_eq!(kind, ShaderSourceKind::RustConstant);
        assert_eq!(vertex, SKY_DOME_VERTEX_SHADER);
        assert_eq!(fragment, SKY_DOME_FRAGMENT_SHADER);
        assert!(vertex.starts_with("#version 130"));
        assert_eq!(*uniforms, SKY_DOME_UNIFORMS_RUST);
        let (kind, vertex, fragment, uniforms) = SKY_DOME_SOURCES[1];
        assert_eq!(kind, ShaderSourceKind::HlslDerived);
        assert_eq!(vertex, ow_shader::shipped::SKY_DOME_VERTEX_GLSL);
        assert_eq!(fragment, ow_shader::shipped::SKY_DOME_FRAGMENT_GLSL);
        assert!(vertex.starts_with("#version 450"));
        assert_eq!(*uniforms, SKY_DOME_UNIFORMS_HLSL);

        for row in SKY_DOME_SOURCES.iter() {
            let selected = sky_dome_row(row.0);
            assert_eq!(selected.1, row.1);
            assert_eq!(selected.2, row.2);
            assert_eq!(*selected.3, *row.3);
            assert_eq!(sky_dome_sources_for(row.0), (row.1, row.2));
            assert_eq!(sky_dome_uniforms_for(row.0), row.3);
        }

        // The Rust constant is the documented fallback: switch back to it.
        set_sky_dome_source(ShaderSourceKind::RustConstant);
        assert_eq!(sky_dome_source(), ShaderSourceKind::RustConstant);
        assert_eq!(
            sky_dome_sources(),
            (SKY_DOME_VERTEX_SHADER, SKY_DOME_FRAGMENT_SHADER)
        );
        assert_eq!(sky_dome_uniforms(), &SKY_DOME_UNIFORMS_RUST);

        set_sky_dome_source(ShaderSourceKind::HlslDerived);
        assert_eq!(
            sky_dome_sources(),
            (
                ow_shader::shipped::SKY_DOME_VERTEX_GLSL,
                ow_shader::shipped::SKY_DOME_FRAGMENT_GLSL
            )
        );
        assert_eq!(sky_dome_uniforms(), &SKY_DOME_UNIFORMS_HLSL);
        // `ShaderProgram::sky_dome` reads the same switch.
        let program = ShaderProgram::sky_dome();
        assert_eq!(
            program.vertex_shader.as_ref().expect("a vertex stage").source,
            ow_shader::shipped::SKY_DOME_VERTEX_GLSL
        );
        set_sky_dome_source(ShaderSourceKind::RustConstant);
    }

    // -- forward-PBR instanced arm -----------------------------------------

    #[test]
    fn pbr_instanced_gate_follows_the_driver_version() {
        for version in ["4.6.0 NVIDIA 566.36", "4.5.13447 Compatibility Profile Context"] {
            assert_eq!(
                pbr_instanced_gate(version),
                ShaderSourceKind::HlslDerived,
                "{version:?} can compile the derived pair"
            );
        }
        for version in [
            "4.4.0 ATI",
            "3.3.0 - Build 10.18.10.5161",
            "",
            "not a version",
            "OpenGL ES 3.2 NVIDIA 566.36",
        ] {
            assert_eq!(
                pbr_instanced_gate(version),
                ShaderSourceKind::RustConstant,
                "{version:?} cannot compile the derived pair"
            );
        }
    }

    #[test]
    fn shipped_pbr_instanced_selection_follows_the_gate_once_the_arm_is_enabled() {
        // `black_box` because the flag is a compile-time constant: without it
        // the assertion folds to `assert!(true)` and clippy rightly complains.
        let arm_enabled = std::hint::black_box(HLSL_PBR_INSTANCED_ARM_ENABLED);
        assert!(
            arm_enabled,
            "the HLSL instanced-PBR arm is disabled: the Rust constant is then the shipped \
             source, and this pin must be rewritten back to the disabled behaviour"
        );
        for version in ["4.6.0 NVIDIA 566.36", "4.5.13447 Compatibility Profile Context"] {
            assert_eq!(
                select_pbr_instanced_program(version),
                ShaderSourceKind::HlslDerived,
                "{version:?} can compile the derived pair, so the shipped selector must use it"
            );
        }
        for version in ["4.4.0 ATI", "3.3.0 - Build 10.18.10.5161", "", "not a version"] {
            assert_eq!(
                select_pbr_instanced_program(version),
                ShaderSourceKind::RustConstant,
                "{version:?} cannot compile the derived pair and must keep the Rust constant"
            );
        }
    }

    #[test]
    fn pbr_source_pair_matches_the_goldens_and_the_rust_base() {
        let (rust_vertex, rust_fragment) =
            pbr_instanced_sources_for(ShaderSourceKind::RustConstant);
        assert_eq!(rust_vertex, PBR_VERTEX_SHADER);
        assert_eq!(rust_fragment, PBR_FRAGMENT_SHADER);
        let (derived_vertex, derived_fragment) =
            pbr_instanced_sources_for(ShaderSourceKind::HlslDerived);
        assert_eq!(derived_vertex, ow_shader::shipped::PBR_INSTANCED_VERTEX_GLSL);
        assert_eq!(derived_fragment, ow_shader::shipped::PBR_FRAGMENT_GLSL);
        assert!(derived_vertex.starts_with("#version 450"));
        assert!(derived_fragment.starts_with("#version 450"));
    }

    /// The Rust-side block table is pinned to the shipped goldens: block type,
    /// instance, binding point and member order. The upload binds by block
    /// name and packs by member order, so a renamed `cbuffer` or a moved
    /// binding must fail here instead of writing into the wrong block.
    #[test]
    fn pbr_instanced_block_table_matches_the_goldens() {
        for (block, source, stage) in [
            (
                PBR_FRAGMENT_BLOCK,
                ow_shader::shipped::PBR_FRAGMENT_GLSL,
                ShaderStage::Fragment,
            ),
            (
                PBR_INSTANCED_VERTEX_BLOCK,
                ow_shader::shipped::PBR_INSTANCED_VERTEX_GLSL,
                ShaderStage::Vertex,
            ),
        ] {
            let interface = validate_glsl(source, stage).expect("the golden validates");
            let declared = interface
                .uniform_blocks
                .iter()
                .find(|declared| declared.instance == block.instance)
                .unwrap_or_else(|| panic!("{} is not declared in the golden", block.instance));
            assert_eq!(declared.block_name, block.block_name);
            assert_eq!(
                declared.binding,
                Some(block.binding),
                "{} must keep layout(binding = {}): the upload binds its buffer there",
                block.instance,
                block.binding
            );
            assert_eq!(
                declared
                    .members
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                block.members,
                "{}'s member order is the upload's std140 byte layout",
                block.instance
            );
        }
        // The two stages link into one program: their binding points must differ.
        assert_ne!(
            PBR_FRAGMENT_BLOCK.binding, PBR_INSTANCED_VERTEX_BLOCK.binding,
            "the two stages would alias one binding point"
        );
    }

    /// The packer is the upload's byte contract: every member lands at its
    /// declared offset, arrays use the std140 16-byte stride, and the default
    /// state is all zero (the GL default for a never-set uniform).
    #[test]
    fn pbr_instanced_packing_matches_the_std140_layout() {
        let default = pbr_fragment_bytes(&PbrFragmentParams::default());
        assert!(default.iter().all(|byte| *byte == 0), "defaults must be zero");

        let params = PbrFragmentParams {
            base_color: [0.1, 0.2, 0.3, 0.4],
            metallic: 0.5,
            roughness: 0.6,
            emissive: [0.7, 0.8, 0.9],
            alpha: 0.11,
            has_texture: 1,
            has_normal_map: 2,
            has_specular_map: 3,
            has_detail: 4,
            has_wrinkle: 5,
            detail_scale: [1.5, 2.5],
            wrinkle_strength: 0.12,
            sun_dir: [0.13, 0.14, 0.15],
            sun_color: [0.16, 0.17, 0.18],
            sun_intensity: 0.19,
            ambient_sky: [0.20, 0.21, 0.22],
            ambient_ground: [0.23, 0.24, 0.25],
            env_mode: 1,
            num_point_lights: 4,
            point_light_pos: [
                [1.0, 2.0, 3.0],
                [4.0, 5.0, 6.0],
                [7.0, 8.0, 9.0],
                [10.0, 11.0, 12.0],
            ],
            point_light_color: [[0.1, 0.2, 0.3]; 4],
            point_light_intensity: [1.1, 1.2, 1.3, 1.4],
            point_light_radius: [2.1, 2.2, 2.3, 2.4],
            fog_density: 0.26,
            fog_color: [0.27, 0.28, 0.29],
            cam_pos: [0.30, 0.31, 0.32],
        };

        let bytes = pbr_fragment_bytes(&params);
        assert_eq!(bytes.len(), PBR_FRAGMENT_SIZE);
        let read_f32 = |offset: usize| f32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let read_i32 = |offset: usize| i32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
        for (offset, expected) in [
            (PBR_METALLIC_OFFSET, 0.5),
            (PBR_ROUGHNESS_OFFSET, 0.6),
            (PBR_ALPHA_OFFSET, 0.11),
            (PBR_DETAIL_SCALE_OFFSET, 1.5),
            (PBR_DETAIL_SCALE_OFFSET + 4, 2.5),
            (PBR_WRINKLE_STRENGTH_OFFSET, 0.12),
            (PBR_SUN_INTENSITY_OFFSET, 0.19),
            (PBR_FOG_DENSITY_OFFSET, 0.26),
        ] {
            assert_eq!(read_f32(offset), expected, "float at offset {offset}");
        }
        for (offset, expected) in [
            (PBR_HAS_TEXTURE_OFFSET, 1),
            (PBR_HAS_NORMAL_MAP_OFFSET, 2),
            (PBR_HAS_SPECULAR_MAP_OFFSET, 3),
            (PBR_HAS_DETAIL_OFFSET, 4),
            (PBR_HAS_WRINKLE_OFFSET, 5),
            (PBR_ENV_MODE_OFFSET, 1),
            (PBR_NUM_POINT_LIGHTS_OFFSET, 4),
        ] {
            assert_eq!(read_i32(offset), expected, "int at offset {offset}");
        }
        // Arrays: element stride is 16 in std140, even for the float arrays.
        for (index, expected) in params.point_light_pos.into_iter().enumerate() {
            for (component, value) in expected.into_iter().enumerate() {
                assert_eq!(read_f32(PBR_POINT_LIGHT_POS_OFFSET + index * 16 + component * 4), value);
            }
        }
        for (index, expected) in params.point_light_intensity.into_iter().enumerate() {
            assert_eq!(read_f32(PBR_POINT_LIGHT_INTENSITY_OFFSET + index * 16), expected);
        }
        for (index, expected) in params.point_light_radius.into_iter().enumerate() {
            assert_eq!(read_f32(PBR_POINT_LIGHT_RADIUS_OFFSET + index * 16), expected);
        }
        // The last member closes the block: the driver reported 476 bytes,
        // i.e. exactly the end of `u_cam_pos`, with no tail padding.
        assert_eq!(PBR_CAM_POS_OFFSET + 12, PBR_FRAGMENT_SIZE);

        let vertex = PbrInstancedVertexParams {
            model: ow_math::Mat4::translation(ow_math::Vec3::new(1.0, 2.0, 3.0)),
            view: ow_math::Mat4::look_at(
                ow_math::Vec3::new(0.0, 1.0, 4.0),
                ow_math::Vec3::ZERO,
                ow_math::Vec3::UP,
            ),
            proj: ow_math::Mat4::perspective(60f32.to_radians(), 1.0, 0.1, 900.0),
            cam_pos: [4.0, 5.0, 6.0],
        };
        let bytes = pbr_instanced_vertex_bytes(&vertex);
        assert_eq!(bytes.len(), PBR_INSTANCED_VERTEX_SIZE);
        for (offset, matrix) in [
            (PBR_VERTEX_MODEL_OFFSET, &vertex.model),
            (PBR_VERTEX_VIEW_OFFSET, &vertex.view),
            (PBR_VERTEX_PROJ_OFFSET, &vertex.proj),
        ] {
            for (index, expected) in matrix.m.iter().enumerate() {
                let at = offset + index * 4;
                let actual = f32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
                assert_eq!(actual, *expected, "element {index} at offset {at}");
            }
        }
        for (component, expected) in vertex.cam_pos.into_iter().enumerate() {
            let at = PBR_VERTEX_CAM_POS_OFFSET + component * 4;
            assert_eq!(f32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap()), expected);
        }
        assert_eq!(PBR_VERTEX_CAM_POS_OFFSET + 12, 204);
        assert_eq!(PBR_INSTANCED_VERTEX_SIZE, 204);
    }

    /// Every sampler name is the one its stage actually declares: the Rust
    /// names come back from the GLSL interface, the derived names are the
    /// spirv-cross combined renames present in the golden text.
    #[test]
    fn pbr_sampler_names_match_the_sources() {
        let rust = validate_glsl(PBR_FRAGMENT_SHADER, ShaderStage::Fragment)
            .expect("the Rust fragment validates");
        for sampler in [
            PbrSampler::Albedo,
            PbrSampler::Normal,
            PbrSampler::Specular,
            PbrSampler::Detail,
            PbrSampler::Wrinkle,
        ] {
            let name = pbr_sampler_name(ShaderSourceKind::RustConstant, sampler);
            assert!(
                rust.uniforms.iter().any(|uniform| uniform == name),
                "the Rust fragment does not declare {name}"
            );
            let derived = pbr_sampler_name(ShaderSourceKind::HlslDerived, sampler);
            assert!(
                ow_shader::shipped::PBR_FRAGMENT_GLSL.contains(derived),
                "the golden does not declare {derived}"
            );
        }
    }

    // -- wave 25: resolved uniform-location audit ---------------------------

    /// Serialises the tests that read or drain the process-wide
    /// missing-location registry.
    fn missing_location_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Validates one named GLSL stage embedded in `gpu_deferred.rs`.
    fn validated_stage(sources: &BTreeMap<String, String>, name: &str) -> GlslInterface {
        let source = sources
            .get(name)
            .unwrap_or_else(|| panic!("missing GLSL source {name}"));
        validate_glsl(source, stage_for_name(name))
            .unwrap_or_else(|error| panic!("{name} does not validate: {error}"))
    }

    /// [`GEOMETRY_FRAGMENT`] with the detail/wrinkle declarations the
    /// `geometry_fragment` assembly injects, so the audit sees the interface
    /// the driver is actually given rather than the base source alone.
    fn assembled_geometry_fragment(text: &str, base: &str) -> String {
        let assembly = braced_block(text, "fn geometry_fragment() -> String {");
        let call = &assembly[assembly
            .find(".replace(")
            .expect("geometry_fragment replaces the base source")
            + ".replace(".len()..];
        let arguments = call_arguments(call);
        let (from, to) = split_argument(arguments);
        let from = resolve_cascade_argument(from, &[]);
        let to = resolve_cascade_argument(to, &[]);
        assert_eq!(
            from, "uniform sampler2D u_surface_map;",
            "the assembly anchor moved: the audit would assemble a different program"
        );
        base.replacen(&from, &format!("{from}\n{to}"), 1)
    }

    /// Every `impl <Name>Uniforms {` block opener in `text`, sorted.
    fn uniform_block_openers(text: &str) -> Vec<String> {
        let mut openers = Vec::new();
        let mut rest = text;
        while let Some(offset) = rest.find("impl ") {
            let tail = &rest[offset + "impl ".len()..];
            let name: String = tail
                .chars()
                .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
                .collect();
            if name.ends_with("Uniforms") && tail[name.len()..].trim_start().starts_with('{') {
                openers.push(format!("impl {name} {{"));
            }
            rest = &tail[name.len()..];
        }
        openers.sort();
        openers.dedup();
        openers
    }

    /// The `"..."` literal bodies in `text`, in order (no escapes are
    /// expected in the names this is used on).
    fn quoted_literals(text: &str) -> Vec<String> {
        let mut literals = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('"') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('"') else { break };
            literals.push(after[..close].to_string());
            rest = &after[close + 1..];
        }
        literals
    }

    /// Resolved names a program may legitimately not declare.
    ///
    /// Each entry is a deliberate no-op: the setter keeps its `>= 0` guard and
    /// the variant that declares the uniform is assembled separately. The
    /// audit filters these and pins each one in both directions, so an entry
    /// cannot outlive the resolve it excuses.
    const OPTIONAL_RESOLVED_UNIFORMS: &[(&str, &str, &str)] = &[(
        "geometry",
        "u_has_previous_instance",
        "declared only by the instanced G-buffer variant (PREVIOUS_INSTANCE_GLSL); \
         the base program resolves it to -1 on purpose",
    )];

    /// Every `UniformLocation::resolve` name in `gpu_deferred.rs` must be
    /// satisfiable by the interface its program declares. A typo or a removed
    /// declaration otherwise draws with the uniform's default and no GL error.
    #[test]
    fn gpu_deferred_resolved_names_match_declared_interfaces() {
        let text = std::fs::read_to_string(manifest_path("src/gpu_deferred.rs"))
            .expect("read gpu_deferred.rs");
        let sources: BTreeMap<String, String> =
            extract_glsl_literals(&text).into_iter().collect();
        let geometry_fragment = assembled_geometry_fragment(
            &text,
            sources.get("GEOMETRY_FRAGMENT").expect("GEOMETRY_FRAGMENT"),
        );
        let mut failures = Vec::new();

        // The `*Uniforms` blocks that resolve locations at program creation.
        let programs: &[(&str, &[&str], &str)] = &[
            (
                "geometry",
                &["GEOMETRY_VERTEX", "GEOMETRY_FRAGMENT"],
                "impl GeometryUniforms {",
            ),
            (
                "shadow",
                &["SHADOW_VERTEX", "SHADOW_FRAGMENT"],
                "impl ShadowUniforms {",
            ),
            (
                "point shadow",
                &["SHADOW_VERTEX", "POINT_SHADOW_FRAGMENT"],
                "impl ShadowUniforms {",
            ),
            (
                "lighting",
                &["QUAD_VERTEX", "LIGHTING_FRAGMENT"],
                "impl LightingUniforms {",
            ),
            ("taa", &["QUAD_VERTEX", "TAA_FRAGMENT"], "impl TaaUniforms {"),
        ];
        for (program, stages, opener) in programs {
            let interfaces: Vec<GlslInterface> = stages
                .iter()
                .map(|name| {
                    if *name == "GEOMETRY_FRAGMENT" {
                        validate_glsl(&geometry_fragment, ShaderStage::Fragment)
                            .expect("the assembled geometry fragment validates")
                    } else {
                        validated_stage(&sources, name)
                    }
                })
                .collect();
            let declared: Vec<String> = interfaces
                .iter()
                .flat_map(GlslInterface::uniform_location_names)
                .collect();
            let resolved = resolved_uniform_names(braced_block(&text, opener));
            for (allowed_program, allowed_name, _) in OPTIONAL_RESOLVED_UNIFORMS {
                if allowed_program != program {
                    continue;
                }
                if !resolved.iter().any(|name| name == allowed_name) {
                    failures.push(format!(
                        "{program}: `{allowed_name}` is no longer resolved; drop the allowance"
                    ));
                }
                if declared
                    .iter()
                    .any(|name| uniform_base_name(name) == *allowed_name)
                {
                    failures.push(format!(
                        "{program}: `{allowed_name}` is now declared; drop the allowance"
                    ));
                }
            }
            let audited: Vec<&str> = resolved
                .iter()
                .map(String::as_str)
                .filter(|name| {
                    !OPTIONAL_RESOLVED_UNIFORMS.iter().any(
                        |(allowed_program, allowed_name, _)| {
                            allowed_program == program && allowed_name == name
                        },
                    )
                })
                .collect();
            for mismatch in audit_resolved_locations(program, &interfaces, &audited) {
                failures.push(mismatch.to_string());
            }
        }

        // Every block is covered above except the cascade variant, which
        // `generated_cascade_lighting_program_uniforms_match_resolved_locations`
        // audits against its generated source.
        assert_eq!(
            uniform_block_openers(&text),
            vec![
                "impl CascadeLightingUniforms {",
                "impl GeometryUniforms {",
                "impl LightingUniforms {",
                "impl ShadowUniforms {",
                "impl TaaUniforms {",
            ]
        );

        // The loose post-process resolves.
        let loose_start = text.find("let bright_source").expect("bright_source resolve");
        let loose_end = text[loose_start..]
            .find("let copy_source")
            .expect("copy_source resolve")
            + loose_start
            + "let copy_source".len();
        let loose_resolved = resolved_uniform_names(&text[loose_start..loose_end]);
        let loose_programs: &[(&str, &[&str], &[&str])] = &[
            ("bright", &["QUAD_VERTEX", "BRIGHT_FRAGMENT"], &["u_source"]),
            (
                "post",
                &["QUAD_VERTEX", "POST_FRAGMENT"],
                &["u_hdr", "u_bloom_half", "u_bloom_quarter"],
            ),
            (
                "fxaa",
                &["QUAD_VERTEX", "FXAA_FRAGMENT"],
                &["u_source", "u_inv_resolution"],
            ),
            ("copy", &["QUAD_VERTEX", "COPY_FRAGMENT"], &["u_source"]),
        ];
        let mut listed: Vec<&str> = loose_programs
            .iter()
            .flat_map(|(_, _, names)| names.iter().copied())
            .collect();
        listed.sort_unstable();
        listed.dedup();
        let expected: Vec<&str> = loose_resolved.iter().map(String::as_str).collect();
        if listed != expected {
            failures.push(format!(
                "loose-resolve table drifted: listed {listed:?}, source resolves {expected:?}"
            ));
        }
        for (program, stages, names) in loose_programs {
            let interfaces: Vec<GlslInterface> = stages
                .iter()
                .map(|name| validated_stage(&sources, name))
                .collect();
            for mismatch in audit_resolved_locations(program, &interfaces, names) {
                failures.push(mismatch.to_string());
            }
        }

        // The bloom downsample, on both arms: the Rust constant addresses the
        // sampler loosely, the derived golden addresses it by its spirv-cross
        // name and its texel through the block instance.
        let sampler_names = quoted_literals(braced_block(&text, "fn downsample_sampler_name("));
        assert_eq!(
            sampler_names.len(),
            2,
            "the downsample sampler has two arms: {sampler_names:?}"
        );
        let texel = format!("{}.u_texel", DOWNSAMPLE_PARAMS_BLOCK.instance);
        let arms: &[(&str, Vec<GlslInterface>, Vec<&str>)] = &[
            (
                "downsample (rust)",
                vec![
                    validated_stage(&sources, "QUAD_VERTEX"),
                    validated_stage(&sources, "DOWNSAMPLE_FRAGMENT"),
                ],
                vec![sampler_names[0].as_str(), "u_texel"],
            ),
            (
                "downsample (hlsl)",
                vec![
                    validate_glsl(ow_shader::shipped::QUAD_VERTEX_GLSL, ShaderStage::Vertex)
                        .expect("the derived quad validates"),
                    validate_glsl(
                        ow_shader::shipped::DOWNSAMPLE_FRAGMENT_GLSL,
                        ShaderStage::Fragment,
                    )
                    .expect("the derived downsample validates"),
                ],
                vec![sampler_names[1].as_str(), texel.as_str()],
            ),
        ];
        for (program, interfaces, names) in arms {
            for mismatch in audit_resolved_locations(program, interfaces, names) {
                failures.push(mismatch.to_string());
            }
        }

        assert!(
            failures.is_empty(),
            "resolved uniform locations that no program declares:\n{}",
            failures.join("\n")
        );
    }

    /// The DoD case: a resolve name mutated from `u_light_dir` to
    /// `u_light_dri` fails the audit naming the program and the typo.
    #[test]
    fn a_mutated_resolve_name_fails_the_audit_with_program_and_name() {
        let text = std::fs::read_to_string(manifest_path("src/gpu_deferred.rs"))
            .expect("read gpu_deferred.rs");
        let sources: BTreeMap<String, String> =
            extract_glsl_literals(&text).into_iter().collect();
        let interfaces = vec![
            validated_stage(&sources, "QUAD_VERTEX"),
            validated_stage(&sources, "LIGHTING_FRAGMENT"),
        ];
        let mut resolved = resolved_uniform_names(braced_block(&text, "impl LightingUniforms {"));
        let index = resolved
            .iter()
            .position(|name| name == "u_light_dir")
            .expect("LightingUniforms resolves u_light_dir");
        resolved[index] = "u_light_dri".to_string();
        let names: Vec<&str> = resolved.iter().map(String::as_str).collect();

        let mismatches = audit_resolved_locations("lighting", &interfaces, &names);
        assert_eq!(
            mismatches,
            vec![UniformLocationMismatch {
                program: "lighting".to_string(),
                name: "u_light_dri".to_string(),
                suggestion: Some("u_light_dir".to_string()),
            }]
        );
        let message = mismatches[0].to_string();
        assert!(message.contains("lighting"), "{message}");
        assert!(message.contains("u_light_dri"), "{message}");

        // The unmutated list is clean: the failure above is the mutation, not
        // an unrelated missing declaration.
        resolved[index] = "u_light_dir".to_string();
        let names: Vec<&str> = resolved.iter().map(String::as_str).collect();
        assert!(audit_resolved_locations("lighting", &interfaces, &names).is_empty());
    }

    /// The other direction: a declaration removed from the GLSL while the host
    /// still resolves it fails the audit with the program and the name.
    #[test]
    fn a_removed_declaration_fails_the_audit_with_program_and_name() {
        let text = std::fs::read_to_string(manifest_path("src/gpu_deferred.rs"))
            .expect("read gpu_deferred.rs");
        let sources: BTreeMap<String, String> =
            extract_glsl_literals(&text).into_iter().collect();
        let lighting = sources.get("LIGHTING_FRAGMENT").expect("LIGHTING_FRAGMENT");
        assert!(lighting.contains("uniform vec3 u_light_dir;"));
        let without = lighting.replace("uniform vec3 u_light_dir;", "");
        let interfaces = vec![
            validated_stage(&sources, "QUAD_VERTEX"),
            validate_glsl(&without, ShaderStage::Fragment)
                .expect("the edited lighting source still parses"),
        ];
        let resolved = resolved_uniform_names(braced_block(&text, "impl LightingUniforms {"));
        let names: Vec<&str> = resolved.iter().map(String::as_str).collect();
        let mismatches = audit_resolved_locations("lighting", &interfaces, &names);
        assert_eq!(
            mismatches
                .iter()
                .map(|mismatch| (mismatch.program.as_str(), mismatch.name.as_str()))
                .collect::<Vec<_>>(),
            vec![("lighting", "u_light_dir")]
        );
    }

    /// The runtime report is once per name, not per frame: a hundred resolves
    /// of the same missing uniform produce one report entry, and the flag
    /// stays set afterwards.
    #[test]
    fn a_missing_uniform_is_reported_once_per_name_not_per_frame() {
        let mut reporter = MissingUniformReporter::default();
        assert!(reporter.is_empty());
        assert!(reporter.report("u_light_dri"), "the first resolve reports");
        for _ in 0..99 {
            assert!(!reporter.report("u_light_dri"), "later resolves stay silent");
        }
        assert_eq!(
            reporter.reports(),
            vec![MissingUniformLocation {
                name: "u_light_dri".to_string(),
                attempts: 100,
                reported: true,
            }]
        );
        // Array elements collapse to the base name: one entry for u_bones.
        assert!(reporter.report("u_bones[0]"));
        assert!(!reporter.report("u_bones[7]"));
        assert_eq!(
            reporter.reports()[0],
            MissingUniformLocation {
                name: "u_bones".to_string(),
                attempts: 2,
                reported: true,
            }
        );
        assert_eq!(reporter.take().len(), 2);
        assert!(reporter.is_empty(), "take drains the counter");
    }

    #[test]
    fn the_process_wide_missing_uniform_registry_drains_and_dedups() {
        let _lock = missing_location_lock();
        let _ = take_missing_uniform_location_reports();
        assert!(
            report_missing_uniform_location("u_light_dri"),
            "the first report is emitted"
        );
        assert!(
            !report_missing_uniform_location("u_light_dri"),
            "the second report of the same name is suppressed"
        );
        assert_eq!(missing_uniform_location_reports().len(), 1);
        let drained = take_missing_uniform_location_reports();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].name, "u_light_dri");
        assert_eq!(drained[0].attempts, 2);
        assert!(take_missing_uniform_location_reports().is_empty());
    }
}


