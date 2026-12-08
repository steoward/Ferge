//! OpenGL-backed deferred rendering.
//!
//! The software pipeline in [`crate::deferred`] stays as the reference
//! implementation; this module renders the same stages on the GPU:
//!
//! ```text
//! geometry pass  -> MRT G-buffer (albedo | normal | world position) + depth
//! lighting pass  -> full-screen shader reading the G-buffer into an HDR target
//! post pass      -> tone map + gamma into the default framebuffer
//! ```
//!
//! It requires a current OpenGL context (the Prologue window or a hidden
//! benchmark window). All GL constants that the platform binding does not
//! expose are declared locally so the pipeline stays self-contained.

// The test module sits next to the shadow helpers it covers; the remaining
// free functions after it are GL wrappers that predate it.
#![allow(clippy::items_after_test_module)]

use ow_math::{Mat4, Vec3, Vec4};
use ow_platform::gl;
use ow_platform::GlProgram;

use crate::mesh::Vertex;

/// Maximum bone matrices a G-buffer draw can upload through the uniform array.
///
/// 64 `mat4` is 1024 floats, the vertex uniform component minimum guaranteed
/// by OpenGL 3.0. Larger palettes (the GTA ped has 227 bones) go through
/// [`MAX_TEXTURE_BONES`] instead.
pub const MAX_GPU_BONES: usize = 64;

/// Maximum bone matrices addressable through the bone palette texture.
///
/// The palette is a 4 x `MAX_TEXTURE_BONES` RGBA32F texture: four texels per
/// bone (one per `mat4` column), one texel row per bone. 256 bones is 16 KiB,
/// covers the 227-bone GTA ped with headroom, and stays far below the OpenGL
/// 3.0 minimums for texture size (1024) and vertex texture units (16).
pub const MAX_TEXTURE_BONES: usize = 256;

/// Texture unit the bone palette is bound to during the geometry pass.
const BONE_TEXTURE_UNIT: u32 = 6;

// Framebuffer / texture constants (core GL 3.x values).
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8CA9;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_DEPTH_COMPONENT: u32 = 0x1902;
const GL_DEPTH_COMPONENT24: i32 = 0x81A6;
const GL_RGBA16F: i32 = 0x881A;
const GL_RGBA32F: i32 = 0x8814;
const GL_FLOAT: u32 = 0x1406;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_TEXTURE_CUBE_MAP: u32 = 0x8513;
const GL_TEXTURE_CUBE_MAP_POSITIVE_X: u32 = 0x8515;
const GL_TEXTURE_WRAP_R: u32 = 0x8072;

const GEOMETRY_VERTEX: &str = r#"#version 130
in vec3 in_position;
in vec3 in_normal;
in vec4 in_color;
in vec2 in_uv0;
in vec4 in_tangent;
in vec3 in_bitangent;
in vec4 in_bone_weights;
in vec4 in_bone_indices;
uniform mat4 u_mvp;
uniform mat4 u_model;
uniform mat4 u_normal_matrix;
uniform int u_is_skinned;
// 64 mat4 = 1024 floats: the guaranteed GL 3.0 vertex uniform minimum.
uniform mat4 u_bones[64];
// Bone palette texture: 4 texels per bone (one per mat4 column), one row per
// bone, used when the palette exceeds the uniform array.
uniform sampler2D u_bone_texture;
uniform int u_use_bone_texture;
out vec3 v_world;
out vec3 v_normal;
out vec4 v_color;
out vec2 v_uv;
out vec3 v_tangent;
out vec3 v_bitangent;
mat4 bone_matrix(int index) {
    if (u_use_bone_texture == 1) {
        return mat4(
            texelFetch(u_bone_texture, ivec2(0, index), 0),
            texelFetch(u_bone_texture, ivec2(1, index), 0),
            texelFetch(u_bone_texture, ivec2(2, index), 0),
            texelFetch(u_bone_texture, ivec2(3, index), 0));
    }
    return u_bones[clamp(index, 0, 63)];
}
void main() {
    vec4 local = vec4(in_position, 1.0);
    vec3 local_normal = in_normal;
    vec3 local_tangent = in_tangent.xyz;
    vec3 local_bitangent = in_bitangent;
    if (u_is_skinned == 1) {
        // 63/255 are MAX_GPU_BONES/MAX_TEXTURE_BONES - 1; keep in sync.
        int limit = u_use_bone_texture == 1 ? 255 : 63;
        int i0 = clamp(int(in_bone_indices.x), 0, limit);
        int i1 = clamp(int(in_bone_indices.y), 0, limit);
        int i2 = clamp(int(in_bone_indices.z), 0, limit);
        int i3 = clamp(int(in_bone_indices.w), 0, limit);
        float w0 = max(in_bone_weights.x, 0.0);
        float w1 = max(in_bone_weights.y, 0.0);
        float w2 = max(in_bone_weights.z, 0.0);
        float w3 = max(in_bone_weights.w, 0.0);
        float total = w0 + w1 + w2 + w3;
        if (total > 0.0) {
            mat4 skin = w0 * bone_matrix(i0) + w1 * bone_matrix(i1)
                + w2 * bone_matrix(i2) + w3 * bone_matrix(i3);
            local = skin * vec4(in_position, 1.0);
            mat3 rotation = mat3(skin);
            local_normal = rotation * in_normal;
            local_tangent = rotation * in_tangent.xyz;
            local_bitangent = rotation * in_bitangent;
        }
    }
    vec4 world = u_model * local;
    v_world = world.xyz;
    mat3 normal_matrix = mat3(u_normal_matrix);
    v_normal = normal_matrix * local_normal;
    v_tangent = normal_matrix * local_tangent;
    v_bitangent = normal_matrix * local_bitangent;
    v_color = in_color;
    v_uv = in_uv0;
    gl_Position = u_mvp * local;
}
"#;

const GEOMETRY_FRAGMENT: &str = r#"#version 130
in vec3 v_world;
in vec3 v_normal;
in vec4 v_color;
in vec2 v_uv;
in vec3 v_tangent;
in vec3 v_bitangent;
uniform sampler2D u_albedo_map;
uniform sampler2D u_normal_map;
uniform sampler2D u_surface_map;
uniform int u_has_albedo;
uniform int u_has_normal;
uniform int u_has_surface;
uniform float u_roughness;
uniform float u_metallic;
void main() {
    vec4 albedo = v_color;
    if (u_has_albedo == 1) {
        vec4 sampled = texture(u_albedo_map, v_uv);
        // Texture data is authored in sRGB; the lighting target is linear.
        sampled.rgb = pow(sampled.rgb, vec3(2.2));
        albedo *= sampled;
    }
    vec3 normal = normalize(v_normal);
    if (u_has_normal == 1) {
        vec3 sampled = texture(u_normal_map, v_uv).rgb * 2.0 - 1.0;
        mat3 tbn = mat3(normalize(v_tangent), normalize(v_bitangent), normal);
        normal = normalize(tbn * sampled);
    }
    float roughness = u_roughness;
    float metallic = u_metallic;
    if (u_has_surface == 1) {
        vec4 surface = texture(u_surface_map, v_uv);
        roughness = clamp(surface.r, 0.05, 1.0);
        metallic = clamp(surface.g, 0.0, 1.0);
    }
    gl_FragData[0] = vec4(albedo.rgb, roughness);
    gl_FragData[1] = vec4(normal, metallic);
    gl_FragData[2] = vec4(v_world, 1.0);
}
"#;

const QUAD_VERTEX: &str = r#"#version 130
in vec2 in_position;
out vec2 v_uv;
void main() {
    v_uv = in_position * 0.5 + 0.5;
    gl_Position = vec4(in_position, 0.0, 1.0);
}
"#;

const LIGHTING_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_albedo;
uniform sampler2D u_normal;
uniform sampler2D u_position;
uniform sampler2D u_shadow_map;
uniform mat4 u_light_view_proj;
uniform float u_shadow_bias;
uniform vec2 u_inv_resolution;
uniform vec2 u_shadow_inv_size;
uniform vec3 u_light_dir;
uniform vec3 u_light_color;
uniform vec3 u_eye;
uniform vec3 u_background;
uniform vec3 u_fog_color;
uniform float u_fog_density;
uniform int u_num_point_lights;
uniform vec3 u_point_light_pos[4];
uniform vec3 u_point_light_color[4];
uniform float u_point_light_intensity[4];
uniform float u_point_light_radius[4];
uniform int u_num_spot_lights;
uniform vec3 u_spot_light_pos[4];
uniform vec3 u_spot_light_dir[4];
uniform vec3 u_spot_light_color[4];
uniform float u_spot_light_intensity[4];
uniform float u_spot_light_radius[4];
uniform float u_spot_light_inner[4];
uniform float u_spot_light_outer[4];
uniform sampler2D u_spot_shadow_map;
uniform mat4 u_spot_light_vp;
uniform float u_spot_shadow_bias;
uniform vec2 u_spot_shadow_inv_size;
uniform samplerCube u_point_shadow_cube;
uniform vec3 u_point_shadow_pos;
uniform mat4 u_point_shadow_faces[6];
uniform float u_point_shadow_bias;
uniform int u_point_shadow_enabled;
out vec4 fragColor;

float spot_shadow_factor(vec3 world) {
    vec4 clip = u_spot_light_vp * vec4(world, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    vec3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0) {
        return 1.0;
    }
    float lit = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            float stored = texture(u_spot_shadow_map, proj.xy + vec2(x, y) * u_spot_shadow_inv_size).r;
            lit += (proj.z - u_spot_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return (lit >= 5.0) ? 1.0 : 0.0;
}

vec3 shade(vec3 n, vec3 v, vec3 l, vec3 radiance, vec3 albedo, float roughness, float metallic) {
    float n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0) {
        return vec3(0.0);
    }
    float n_dot_v = max(dot(n, v), 1.0e-4);
    vec3 h = normalize(l + v);
    float n_dot_h = max(dot(n, h), 0.0);
    float v_dot_h = max(dot(v, h), 0.0);

    float a = max(roughness * roughness, 1.0e-4);
    float a2 = a * a;
    float denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    float distribution = a2 / (3.14159265 * denom * denom);
    float k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    float geometry = (n_dot_l / (n_dot_l * (1.0 - k) + k))
        * (n_dot_v / (n_dot_v * (1.0 - k) + k));
    vec3 f0 = mix(vec3(0.04), albedo, metallic);
    vec3 fresnel = f0 + (vec3(1.0) - f0) * pow(1.0 - v_dot_h, 5.0);
    vec3 specular = fresnel * (distribution * geometry / max(4.0 * n_dot_l * n_dot_v, 1.0e-4));
    vec3 diffuse = albedo * ((1.0 - metallic) / 3.14159265);
    return (diffuse + specular) * n_dot_l * radiance;
}

int cube_face_index(vec3 direction) {
    vec3 magnitude = abs(direction);
    if (magnitude.x >= magnitude.y && magnitude.x >= magnitude.z) {
        return direction.x >= 0.0 ? 0 : 1;
    }
    if (magnitude.y >= magnitude.z) {
        return direction.y >= 0.0 ? 2 : 3;
    }
    return direction.z >= 0.0 ? 4 : 5;
}

float shadow_factor(vec3 world) {
    vec4 clip = u_light_view_proj * vec4(world, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    vec3 proj = clip.xyz / clip.w * 0.5 + 0.5;
    if (proj.z > 1.0 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0) {
        return 1.0;
    }
    float lit = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            float stored = texture(u_shadow_map, proj.xy + vec2(x, y) * u_shadow_inv_size * 1.5).r;
            lit += (proj.z - u_shadow_bias <= stored) ? 1.0 : 0.0;
        }
    }
    return lit / 9.0;
}

float ambient_occlusion(vec3 origin, vec3 normal) {
    float occlusion = 0.0;
    for (int i = 0; i < 8; i++) {
        float angle = float(i) / 8.0 * 6.2831853;
        vec2 offset = vec2(cos(angle), sin(angle)) * u_inv_resolution * 3.0;
        vec3 sample_pos = texture(u_position, v_uv + offset).xyz;
        vec3 diff = sample_pos - origin;
        float distance = length(diff);
        if (distance > 0.001 && distance < 0.6) {
            occlusion += max(0.0, dot(normalize(diff), normal) - 0.1);
        }
    }
    return clamp(1.0 - 0.12 * occlusion, 0.4, 1.0);
}

void main() {
    vec4 position = texture(u_position, v_uv);
    if (position.a < 0.5) {
        fragColor = vec4(u_background, 0.0);
        return;
    }
    vec4 albedo4 = texture(u_albedo, v_uv);
    vec3 albedo = albedo4.rgb;
    float roughness = clamp(albedo4.a, 0.05, 1.0);
    vec4 normal4 = texture(u_normal, v_uv);
    vec3 normal = normalize(normal4.xyz);
    float metallic = clamp(normal4.a, 0.0, 1.0);
    vec3 world = position.xyz;
    vec3 l = normalize(-u_light_dir);
    vec3 view = normalize(u_eye - world);

    float shadow = shadow_factor(world);
    float ao = ambient_occlusion(world, normal);
    vec3 color = shade(normal, view, l, u_light_color, albedo, roughness, metallic) * shadow * ao;
    for (int i = 0; i < 4; i++) {
        if (i >= u_num_point_lights) {
            break;
        }
        vec3 delta = u_point_light_pos[i] - world;
        float distance = length(delta);
        if (distance >= u_point_light_radius[i] || distance < 1.0e-5) {
            continue;
        }
        float falloff = 1.0 - distance / u_point_light_radius[i];
        float point_shadow = 1.0;
        if (i == 0 && u_point_shadow_enabled == 1) {
            vec3 offset = world - u_point_shadow_pos;
            vec3 direction = normalize(offset);
            vec4 clip = u_point_shadow_faces[cube_face_index(direction)] * vec4(world, 1.0);
            float fragment_depth = (clip.z / clip.w) * 0.5 + 0.5;
            vec3 helper = abs(direction.y) > 0.99 ? vec3(0.0, 0.0, 1.0) : vec3(0.0, 1.0, 0.0);
            vec3 tangent = normalize(cross(helper, direction));
            vec3 bitangent = cross(direction, tangent);
            float lit = 0.0;
            for (int y = -1; y <= 1; y++) {
                for (int x = -1; x <= 1; x++) {
                    vec3 sample_dir = normalize(
                        direction + (tangent * float(x) + bitangent * float(y)) * 0.004);
                    float stored = texture(u_point_shadow_cube, sample_dir).r;
                    lit += (fragment_depth - u_point_shadow_bias <= stored) ? 1.0 : 0.0;
                }
            }
            point_shadow = (lit >= 5.0) ? 1.0 : 0.0;
        }
        vec3 radiance = u_point_light_color[i] * u_point_light_intensity[i] * falloff * falloff * point_shadow;
        color += shade(normal, view, delta / distance, radiance, albedo, roughness, metallic) * ao;
    }
    for (int i = 0; i < 4; i++) {
        if (i >= u_num_spot_lights) {
            break;
        }
        vec3 delta = u_spot_light_pos[i] - world;
        float distance = length(delta);
        if (distance >= u_spot_light_radius[i] || distance < 1.0e-5) {
            continue;
        }
        vec3 to_light = delta / distance;
        float cos_angle = dot(-to_light, normalize(u_spot_light_dir[i]));
        if (cos_angle <= u_spot_light_outer[i]) {
            continue;
        }
        float cone = clamp(
            (cos_angle - u_spot_light_outer[i])
                / max(u_spot_light_inner[i] - u_spot_light_outer[i], 1.0e-4),
            0.0,
            1.0);
        float falloff = 1.0 - distance / u_spot_light_radius[i];
        float spot_shadow = (i == 0) ? spot_shadow_factor(world + normal * 0.02) : 1.0;
        vec3 radiance = u_spot_light_color[i] * u_spot_light_intensity[i] * falloff * falloff * cone * spot_shadow;
        color += shade(normal, view, to_light, radiance, albedo, roughness, metallic) * ao;
    }

    vec3 reflected = reflect(-view, normal);
    vec3 environment = mix(
        vec3(0.05, 0.05, 0.06),
        vec3(0.35, 0.42, 0.55),
        clamp(reflected.y * 0.5 + 0.5, 0.0, 1.0));
    vec3 f0 = mix(vec3(0.04), albedo, metallic);
    float n_dot_v = max(dot(normal, view), 1.0e-4);
    vec3 f_environment = f0 + (max(vec3(1.0 - roughness), f0) - f0) * pow(1.0 - n_dot_v, 5.0);
    color += environment * f_environment * ao;

    color += albedo * vec3(0.04, 0.045, 0.055) * ao;
    float fog = 1.0 - exp(-u_fog_density * length(world - u_eye));
    color = mix(color, u_fog_color, clamp(fog, 0.0, 1.0));
    fragColor = vec4(color, 1.0);
}
"#;

const POST_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_hdr;
uniform sampler2D u_bloom_half;
uniform sampler2D u_bloom_quarter;
out vec4 fragColor;
void main() {
    vec3 color = texture(u_hdr, v_uv).rgb
        + 0.6 * texture(u_bloom_half, v_uv).rgb
        + 0.6 * texture(u_bloom_quarter, v_uv).rgb;
    float alpha = texture(u_hdr, v_uv).a;
    color = color / (color + vec3(1.0));
    color = pow(color, vec3(1.0 / 2.2));
    fragColor = vec4(color, alpha);
}
"#;

const SHADOW_VERTEX: &str = r#"#version 130
in vec3 in_position;
uniform mat4 u_light_mvp;
uniform mat4 u_model;
void main() {
    gl_Position = u_light_mvp * u_model * vec4(in_position, 1.0);
}
"#;

const SHADOW_FRAGMENT: &str = r#"#version 130
void main() { }
"#;

/// Writes the rasterised depth into the colour attachment so it can be read
/// back with `glReadPixels` for GPU/software comparisons.
const POINT_SHADOW_FRAGMENT: &str = r#"#version 130
out vec4 fragColor;
void main() {
    fragColor = vec4(gl_FragCoord.z, gl_FragCoord.z, gl_FragCoord.z, 1.0);
}
"#;

const BRIGHT_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_source;
out vec4 fragColor;
void main() {
    vec3 color = texture(u_source, v_uv).rgb;
    float luma = dot(color, vec3(0.2126, 0.7152, 0.0722));
    vec3 bright = (luma > 1.0) ? color * ((luma - 1.0) / luma) : vec3(0.0);
    fragColor = vec4(bright, 1.0);
}
"#;

const DOWNSAMPLE_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_source;
uniform vec2 u_texel;
out vec4 fragColor;
void main() {
    vec3 color = 0.25 * (
        texture(u_source, v_uv + u_texel * vec2(-0.5, -0.5)).rgb +
        texture(u_source, v_uv + u_texel * vec2( 0.5, -0.5)).rgb +
        texture(u_source, v_uv + u_texel * vec2(-0.5,  0.5)).rgb +
        texture(u_source, v_uv + u_texel * vec2( 0.5,  0.5)).rgb);
    fragColor = vec4(color, 1.0);
}
"#;

const FXAA_FRAGMENT: &str = r#"#version 130
in vec2 v_uv;
uniform sampler2D u_source;
uniform vec2 u_inv_resolution;
out vec4 fragColor;
float luma(vec3 color) { return dot(color, vec3(0.2126, 0.7152, 0.0722)); }
void main() {
    vec4 center = texture(u_source, v_uv);
    vec3 left = texture(u_source, v_uv - vec2(u_inv_resolution.x, 0.0)).rgb;
    vec3 right = texture(u_source, v_uv + vec2(u_inv_resolution.x, 0.0)).rgb;
    vec3 up = texture(u_source, v_uv - vec2(0.0, u_inv_resolution.y)).rgb;
    vec3 down = texture(u_source, v_uv + vec2(0.0, u_inv_resolution.y)).rgb;
    float lo = min(min(luma(left), luma(right)), min(luma(up), luma(down)));
    float hi = max(max(luma(left), luma(right)), max(luma(up), luma(down)));
    if (hi - lo > 0.12) {
        fragColor = vec4((left + right + up + down + center.rgb) * 0.2, center.a);
    } else {
        fragColor = center;
    }
}
"#;

/// Per-object material for the GPU deferred G-buffer.
#[derive(Default, Clone, Copy)]
pub struct GpuMaterial {
    pub albedo: u32,
    pub normal: u32,
    /// Packed surface map: `r` = roughness, `g` = metallic.
    pub surface: u32,
    /// Constant fallbacks used when the maps are absent.
    pub roughness: f32,
    pub metallic: f32,
}

impl GpuMaterial {
    pub fn flat(roughness: f32, metallic: f32) -> Self {
        Self {
            roughness,
            metallic,
            ..Self::default()
        }
    }
}

/// One dynamic point light for the GPU lighting pass.
#[derive(Debug, Clone, Copy)]
pub struct GpuPointLight {
    pub position: Vec3,
    pub color: Vec3,
    pub intensity: f32,
    pub radius: f32,
    /// Whether this light's cube shadow map is rendered and sampled.
    pub cast_shadows: bool,
}

/// One dynamic spot light for the GPU lighting pass.
#[derive(Debug, Clone, Copy)]
pub struct GpuSpotLight {
    pub position: Vec3,
    pub direction: Vec3,
    pub color: Vec3,
    pub intensity: f32,
    pub radius: f32,
    pub inner_cone_cosine: f32,
    pub outer_cone_cosine: f32,
}

/// Lighting inputs for one GPU deferred frame.
pub struct GpuLighting<'a> {
    pub direction: Vec3,
    pub color: Vec3,
    pub eye: Vec3,
    pub background: Vec3,
    pub fog_color: Vec3,
    pub fog_density: f32,
    pub point_lights: &'a [GpuPointLight],
    pub spot_lights: &'a [GpuSpotLight],
}

impl<'a> GpuLighting<'a> {
    pub fn new(direction: Vec3, color: Vec3, eye: Vec3, background: Vec3) -> Self {
        Self {
            direction,
            color,
            eye,
            background,
            fog_color: Vec3::ZERO,
            fog_density: 0.0,
            point_lights: &[],
            spot_lights: &[],
        }
    }
}

/// One drawable submitted to the GPU deferred pipeline.
pub struct GpuObject<'a> {
    pub vertices: &'a [Vertex],
    pub indices: &'a [u32],
    pub model: Mat4,
    pub material: GpuMaterial,
    /// Optional bone palette indexed by each vertex's `bone_indices`. When
    /// present, the G-buffer vertex shader skins the vertex with the weighted
    /// sum of the referenced matrices (linear blend skinning): palettes up to
    /// [`MAX_GPU_BONES`] use the uniform array, larger ones (up to
    /// [`MAX_TEXTURE_BONES`]) the bone palette texture. The shadow passes
    /// ignore the palette and draw the bind pose, and scene bounds are still
    /// derived from the bind-pose vertices.
    pub bones: Option<&'a [Mat4]>,
    /// Number of valid entries in `bones`; the shader only sees
    /// [`MAX_GPU_BONES`] of them through the uniform array, or
    /// [`MAX_TEXTURE_BONES`] through the bone texture. Ignored when `bones`
    /// is `None`.
    pub bone_count: u32,
}

/// Deferred GPU pipeline owning its framebuffers and programs.
pub struct GpuDeferred {
    width: i32,
    height: i32,
    framebuffer: u32,
    albedo: u32,
    normal: u32,
    position: u32,
    depth: u32,
    lighting_framebuffer: u32,
    lighting: u32,
    shadow_framebuffer: u32,
    shadow_color: u32,
    shadow_depth: u32,
    shadow_size: i32,
    spot_shadow_framebuffer: u32,
    spot_shadow_color: u32,
    spot_shadow_depth: u32,
    spot_shadow_size: i32,
    point_shadow_framebuffer: u32,
    point_shadow_color: u32,
    point_shadow_cube: u32,
    point_shadow_size: i32,
    point_shadow_program: GlProgram,
    bloom_half_framebuffer: u32,
    bloom_half: u32,
    bloom_quarter_framebuffer: u32,
    bloom_quarter: u32,
    ldr_framebuffer: u32,
    ldr: u32,
    /// RGBA32F bone palette: 4 texels per bone (mat4 columns), one row per bone.
    bone_texture: u32,
    geometry: GlProgram,
    shadow_program: GlProgram,
    lighting_program: GlProgram,
    bright_program: GlProgram,
    downsample_program: GlProgram,
    post: GlProgram,
    fxaa_program: GlProgram,
    quad: [f32; 8],
}

impl GpuDeferred {
    /// Creates the pipeline. Requires a current OpenGL context.
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let width = width.max(1) as i32;
        let height = height.max(1) as i32;
        let geometry = GlProgram::from_source_with_attribs(
            GEOMETRY_VERTEX,
            GEOMETRY_FRAGMENT,
            &[
                (0, "in_position"),
                (1, "in_normal"),
                (2, "in_color"),
                (3, "in_uv0"),
                (4, "in_tangent"),
                (5, "in_bitangent"),
                (7, "in_bone_weights"),
                (8, "in_bone_indices"),
            ],
        )
        .map_err(|e| format!("geometry: {e}"))?;
        let shadow_program = GlProgram::from_source(SHADOW_VERTEX, SHADOW_FRAGMENT).map_err(|e| format!("shadow: {e}"))?;
        let point_shadow_program = GlProgram::from_source(SHADOW_VERTEX, POINT_SHADOW_FRAGMENT)
            .map_err(|e| format!("point shadow: {e}"))?;
        let lighting_program = GlProgram::from_source_with_attribs(
            QUAD_VERTEX,
            LIGHTING_FRAGMENT,
            &[(0, "in_position")],
        )
        .map_err(|e| format!("lighting: {e}"))?;
        let bright_program = GlProgram::from_source_with_attribs(
            QUAD_VERTEX,
            BRIGHT_FRAGMENT,
            &[(0, "in_position")],
        )
        .map_err(|e| format!("bright: {e}"))?;
        let downsample_program = GlProgram::from_source_with_attribs(
            QUAD_VERTEX,
            DOWNSAMPLE_FRAGMENT,
            &[(0, "in_position")],
        )
        .map_err(|e| format!("downsample: {e}"))?;
        let post = GlProgram::from_source_with_attribs(QUAD_VERTEX, POST_FRAGMENT, &[(0, "in_position")])
            .map_err(|e| format!("post: {e}"))?;
        let fxaa_program =
            GlProgram::from_source_with_attribs(QUAD_VERTEX, FXAA_FRAGMENT, &[(0, "in_position")])
                .map_err(|e| format!("fxaa: {e}"))?;

        unsafe {
            let mut resources = GlResources::new();
            let bone_texture = create_bone_texture();
            resources.texture(bone_texture);
            let mut framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut framebuffer);
            resources.framebuffer(framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
            let albedo = create_color_texture(width, height, gl::GL_RGBA as i32, gl::GL_RGBA, gl::GL_UNSIGNED_BYTE);
            let normal = create_color_texture(width, height, GL_RGBA16F, gl::GL_RGBA, GL_FLOAT);
            let position =
                create_color_texture(width, height, GL_RGBA32F, gl::GL_RGBA, GL_FLOAT);
            let depth = create_depth_texture(width, height);
            for (index, texture) in [albedo, normal, position].into_iter().enumerate() {
                gl::glFramebufferTexture2D(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0 + index as u32,
                    gl::GL_TEXTURE_2D,
                    texture,
                    0,
                );
            }
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                depth,
                0,
            );
            let attachments = [GL_COLOR_ATTACHMENT0, GL_COLOR_ATTACHMENT0 + 1, GL_COLOR_ATTACHMENT0 + 2];
            gl::glDrawBuffers(3, attachments.as_ptr());
            resources.textures.extend([albedo, normal, position, depth]);
            resources.framebuffers.push(framebuffer);
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("G-buffer framebuffer incomplete ({status:#x})"));
            }

            let mut lighting_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut lighting_framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, lighting_framebuffer);
            let lighting = create_color_texture(width, height, GL_RGBA16F, gl::GL_RGBA, GL_FLOAT);
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                lighting,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            resources.textures.push(lighting);
            resources.framebuffers.push(lighting_framebuffer);
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("lighting framebuffer incomplete ({status:#x})"));
            }
            let shadow_size = 1024i32;
            let mut shadow_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut shadow_framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, shadow_framebuffer);
            let shadow_color = create_color_texture(
                shadow_size,
                shadow_size,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            );
            let shadow_depth = create_depth_texture(shadow_size, shadow_size);
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                shadow_color,
                0,
            );
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                shadow_depth,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            resources.textures.extend([shadow_color, shadow_depth]);
            resources.framebuffers.push(shadow_framebuffer);
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("shadow framebuffer incomplete ({status:#x})"));
            }

            let spot_shadow_size = 512i32;
            let mut spot_shadow_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut spot_shadow_framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, spot_shadow_framebuffer);
            let spot_shadow_color = create_color_texture(
                spot_shadow_size,
                spot_shadow_size,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            );
            let spot_shadow_depth = create_depth_texture(spot_shadow_size, spot_shadow_size);
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                spot_shadow_color,
                0,
            );
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                gl::GL_TEXTURE_2D,
                spot_shadow_depth,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
            resources.textures.extend([spot_shadow_color, spot_shadow_depth]);
            resources.framebuffers.push(spot_shadow_framebuffer);
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("spot shadow framebuffer incomplete ({status:#x})"));
            }

            let point_shadow_size = 256i32;
            let mut point_shadow_framebuffer = 0u32;
            gl::glGenFramebuffers(1, &mut point_shadow_framebuffer);
            resources.framebuffer(point_shadow_framebuffer);
            gl::glBindFramebuffer(GL_FRAMEBUFFER, point_shadow_framebuffer);
            let point_shadow_color = create_color_texture(
                point_shadow_size,
                point_shadow_size,
                gl::GL_RGBA as i32,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
            );
            resources.texture(point_shadow_color);
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                gl::GL_TEXTURE_2D,
                point_shadow_color,
                0,
            );
            gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());

            let mut point_shadow_cube = 0u32;
            gl::glGenTextures(1, &mut point_shadow_cube);
            resources.texture(point_shadow_cube);
            gl::glBindTexture(GL_TEXTURE_CUBE_MAP, point_shadow_cube);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
            gl::glTexParameteri(GL_TEXTURE_CUBE_MAP, GL_TEXTURE_WRAP_R, gl::GL_CLAMP_TO_EDGE as i32);
            for face in 0..6 {
                gl::glTexImage2D(
                    GL_TEXTURE_CUBE_MAP_POSITIVE_X + face,
                    0,
                    GL_DEPTH_COMPONENT24,
                    point_shadow_size,
                    point_shadow_size,
                    0,
                    GL_DEPTH_COMPONENT,
                    gl::GL_UNSIGNED_INT,
                    std::ptr::null(),
                );
            }
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                GL_TEXTURE_CUBE_MAP_POSITIVE_X,
                point_shadow_cube,
                0,
            );
            let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                return Err(format!("point shadow framebuffer incomplete ({status:#x})"));
            }

            let (bloom_half_framebuffer, bloom_half) =
                create_target(width / 2, height / 2, true, &mut resources)?;
            let (bloom_quarter_framebuffer, bloom_quarter) =
                create_target(width / 4, height / 4, true, &mut resources)?;
            let (ldr_framebuffer, ldr) =
                create_target(width, height, false, &mut resources)?;

            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            resources.disarm();

            Ok(Self {
                width,
                height,
                framebuffer,
                albedo,
                normal,
                position,
                depth,
                lighting_framebuffer,
                lighting,
                shadow_framebuffer,
                shadow_color,
                shadow_depth,
                shadow_size,
                spot_shadow_framebuffer,
                spot_shadow_color,
                spot_shadow_depth,
                spot_shadow_size,
                point_shadow_framebuffer,
                point_shadow_color,
                point_shadow_cube,
                point_shadow_size,
                point_shadow_program,
                bloom_half_framebuffer,
                bloom_half,
                bloom_quarter_framebuffer,
                bloom_quarter,
                ldr_framebuffer,
                ldr,
                bone_texture,
                geometry,
                shadow_program,
                lighting_program,
                bright_program,
                downsample_program,
                post,
                fxaa_program,
                // Full-screen triangle strip in clip space.
                quad: [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0],
            })
        }
    }

    pub fn width(&self) -> u32 {
        self.width as u32
    }

    pub fn height(&self) -> u32 {
        self.height as u32
    }

    /// Runs the three deferred stages for one frame.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        objects: &[GpuObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
    ) {
        let bounds = object_bounds(objects);
        self.render_with_bounds(objects, view, projection, lighting, bounds);
    }

    /// Renders with explicit scene bounds, avoiding a per-vertex scan when the
    /// caller already knows the world extents.
    pub fn render_with_bounds(
        &self,
        objects: &[GpuObject],
        view: &Mat4,
        projection: &Mat4,
        lighting: &GpuLighting,
        bounds: (Vec3, Vec3),
    ) {
        let light_direction = lighting.direction;
        let light_color = lighting.color;
        let eye = lighting.eye;
        let background = lighting.background;
        let fog_color = lighting.fog_color;
        let fog_density = lighting.fog_density;
        let point_lights = lighting.point_lights;
        let spot_lights = lighting.spot_lights;
        let view_projection = *projection * *view;
        let trace = trace_enabled();
        let mut mark = std::time::Instant::now();
        let mut stage = |name: &str| {
            if trace {
                eprintln!("[GPU-STAGE] {name}: {:?}", mark.elapsed());
            }
            mark = std::time::Instant::now();
        };
        let light_view_projection = light_view_projection(bounds, light_direction);
        stage("light-volume");
        unsafe {
            // -- Shadow map --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.shadow_framebuffer);
            gl::glViewport(0, 0, self.shadow_size, self.shadow_size);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);
            gl::glColorMask(0, 0, 0, 0);
            gl::glClearColor(0.0, 0.0, 0.0, 1.0);
            gl::glClearDepth(1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
            self.shadow_program.bind();
            for object in objects {
                if object.vertices.is_empty() || object.indices.is_empty() {
                    continue;
                }
                let light_mvp = light_view_projection;
                self.shadow_program.set_uniform_mat4("u_light_mvp", &light_mvp);
                self.shadow_program.set_uniform_mat4("u_model", &object.model);
                bind_vertex_layout(object.vertices);
                gl::glDrawElements(
                    gl::GL_TRIANGLES,
                    object.indices.len() as i32,
                    gl::GL_UNSIGNED_INT,
                    object.indices.as_ptr() as *const _,
                );
            }
            disable_vertex_layout();
            gl::glColorMask(1, 1, 1, 1);
            stage("shadow");

            // -- Spot shadow map (perspective from the cone apex) --
            let spot_view_projection = spot_lights.first().map(|light| {
                let direction = light.direction.normalize();
                let fov = (2.0 * light.outer_cone_cosine.acos()).clamp(0.1, 3.0);
                let projection = Mat4::perspective(fov, 1.0, 0.1, light.radius.max(1.0));
                let up = if direction.dot(&Vec3::UP).abs() > 0.99 {
                    Vec3::FORWARD
                } else {
                    Vec3::UP
                };
                let view = Mat4::look_at(light.position, light.position + direction, up);
                projection * view
            });
            if let Some(spot_view_projection) = spot_view_projection {
                gl::glBindFramebuffer(GL_FRAMEBUFFER, self.spot_shadow_framebuffer);
                gl::glViewport(0, 0, self.spot_shadow_size, self.spot_shadow_size);
                gl::glEnable(gl::GL_DEPTH_TEST);
                gl::glColorMask(0, 0, 0, 0);
                gl::glClearColor(0.0, 0.0, 0.0, 1.0);
                gl::glClearDepth(1.0);
                gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                self.shadow_program.bind();
                for object in objects {
                    if object.vertices.is_empty() || object.indices.is_empty() {
                        continue;
                    }
                    let mvp = spot_view_projection * object.model;
                    self.shadow_program.set_uniform_mat4("u_light_mvp", &mvp);
                    self.shadow_program.set_uniform_mat4("u_model", &object.model);
                    bind_vertex_layout(object.vertices);
                    gl::glDrawElements(
                        gl::GL_TRIANGLES,
                        object.indices.len() as i32,
                        gl::GL_UNSIGNED_INT,
                        object.indices.as_ptr() as *const _,
                    );
                }
                disable_vertex_layout();
                gl::glColorMask(1, 1, 1, 1);
            }
            stage("spot-shadow");

            // -- Point shadow map (cube, first shadow-casting point light) --
            if let Some(point) = point_lights.iter().find(|light| light.cast_shadows) {
                let faces =
                    cube_face_view_projections(point.position, 0.1, point.radius.max(1.0));
                gl::glBindFramebuffer(GL_FRAMEBUFFER, self.point_shadow_framebuffer);
                gl::glViewport(0, 0, self.point_shadow_size, self.point_shadow_size);
                gl::glEnable(gl::GL_DEPTH_TEST);
                gl::glColorMask(1, 1, 1, 1);
                gl::glClearColor(0.0, 0.0, 0.0, 1.0);
                gl::glClearDepth(1.0);
                self.point_shadow_program.bind();
                for (face, matrix) in faces.iter().enumerate() {
                    gl::glFramebufferTexture2D(
                        GL_FRAMEBUFFER,
                        GL_DEPTH_ATTACHMENT,
                        GL_TEXTURE_CUBE_MAP_POSITIVE_X + face as u32,
                        self.point_shadow_cube,
                        0,
                    );
                    gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);
                    for object in objects {
                        if object.vertices.is_empty() || object.indices.is_empty() {
                            continue;
                        }
                        self.point_shadow_program.set_uniform_mat4("u_light_mvp", matrix);
                        self.point_shadow_program.set_uniform_mat4("u_model", &object.model);
                        bind_vertex_layout(object.vertices);
                        gl::glDrawElements(
                            gl::GL_TRIANGLES,
                            object.indices.len() as i32,
                            gl::GL_UNSIGNED_INT,
                            object.indices.as_ptr() as *const _,
                        );
                    }
                    disable_vertex_layout();
                }
                gl::glColorMask(1, 1, 1, 1);
            }
            stage("point-shadow");

            // -- Geometry into the G-buffer --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.framebuffer);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDisable(gl::GL_BLEND);
            gl::glDisable(gl::GL_CULL_FACE);
            gl::glClearColor(0.0, 0.0, 0.0, 0.0);
            gl::glClearDepth(1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT | gl::GL_DEPTH_BUFFER_BIT);

            self.geometry.bind();
            self.geometry.set_uniform_1i("u_albedo_map", 0);
            self.geometry.set_uniform_1i("u_normal_map", 1);
            self.geometry.set_uniform_1i("u_surface_map", 2);
            self.geometry
                .set_uniform_1i("u_bone_texture", BONE_TEXTURE_UNIT as i32);
            bind_unit(BONE_TEXTURE_UNIT, self.bone_texture);
            let mut bone_palette: Vec<f32> = Vec::new();
            for object in objects {
                if object.vertices.is_empty() || object.indices.is_empty() {
                    continue;
                }
                let mvp = view_projection * object.model;
                self.geometry.set_uniform_mat4("u_mvp", &mvp);
                self.geometry.set_uniform_mat4("u_model", &object.model);
                self.geometry
                    .set_uniform_mat4("u_normal_matrix", &normal_matrix(&object.model));
                let bone_count = match object.bones {
                    Some(bones) if object.bone_count > 0 => {
                        (object.bone_count as usize).min(bones.len())
                    }
                    _ => 0,
                };
                // Small palettes keep using the uniform array; anything past
                // its 64 matrices (the GTA ped has 227 bones) goes through the
                // palette texture.
                let use_bone_texture = bone_count > MAX_GPU_BONES;
                let bone_count = bone_count.min(if use_bone_texture {
                    MAX_TEXTURE_BONES
                } else {
                    MAX_GPU_BONES
                });
                self.geometry
                    .set_uniform_1i("u_is_skinned", i32::from(bone_count > 0));
                self.geometry
                    .set_uniform_1i("u_use_bone_texture", i32::from(use_bone_texture));
                if bone_count > 0 {
                    let bones = &object.bones.unwrap_or(&[])[..bone_count];
                    if use_bone_texture {
                        let palette = bone_palette_texels(bones);
                        bind_unit(BONE_TEXTURE_UNIT, self.bone_texture);
                        gl::glTexSubImage2D(
                            gl::GL_TEXTURE_2D,
                            0,
                            0,
                            0,
                            4,
                            bone_count as i32,
                            gl::GL_RGBA,
                            GL_FLOAT,
                            palette.as_ptr() as *const _,
                        );
                    } else {
                        bone_palette.clear();
                        for matrix in bones {
                            bone_palette.extend_from_slice(&matrix.m);
                        }
                        self.geometry.set_uniform_matrix4fv_array(
                            "u_bones[0]",
                            &bone_palette,
                            bone_count as i32,
                        );
                    }
                }
                let material = object.material;
                self.geometry
                    .set_uniform_1i("u_has_albedo", i32::from(material.albedo != 0));
                self.geometry
                    .set_uniform_1i("u_has_normal", i32::from(material.normal != 0));
                self.geometry
                    .set_uniform_1i("u_has_surface", i32::from(material.surface != 0));
                self.geometry.set_uniform_1f("u_roughness", material.roughness);
                self.geometry.set_uniform_1f("u_metallic", material.metallic);
                bind_unit(0, material.albedo);
                bind_unit(1, material.normal);
                bind_unit(2, material.surface);
                bind_vertex_layout(object.vertices);
                gl::glDrawElements(
                    gl::GL_TRIANGLES,
                    object.indices.len() as i32,
                    gl::GL_UNSIGNED_INT,
                    object.indices.as_ptr() as *const _,
                );
            }
            disable_vertex_layout();

            // -- Lighting into the HDR target --
            stage("geometry");
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.lighting_framebuffer);
            gl::glDisable(gl::GL_DEPTH_TEST);
            gl::glClearColor(0.0, 0.0, 0.0, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);

            self.lighting_program.bind();
            bind_unit(0, self.albedo);
            bind_unit(1, self.normal);
            bind_unit(2, self.position);
            self.lighting_program.set_uniform_1i("u_albedo", 0);
            self.lighting_program.set_uniform_1i("u_normal", 1);
            self.lighting_program.set_uniform_1i("u_position", 2);
            bind_unit(3, self.shadow_depth);
            self.lighting_program.set_uniform_1i("u_shadow_map", 3);
            self.lighting_program
                .set_uniform_mat4("u_light_view_proj", &light_view_projection);
            self.lighting_program.set_uniform_1f("u_shadow_bias", 0.0025);
            self.lighting_program.set_uniform_2f(
                "u_inv_resolution",
                1.0 / self.width as f32,
                1.0 / self.height as f32,
            );
            self.lighting_program.set_uniform_2f(
                "u_shadow_inv_size",
                1.0 / self.shadow_size as f32,
                1.0 / self.shadow_size as f32,
            );
            self.lighting_program
                .set_uniform_3f("u_light_dir", light_direction.x, light_direction.y, light_direction.z);
            self.lighting_program
                .set_uniform_3f("u_light_color", light_color.x, light_color.y, light_color.z);
            self.lighting_program.set_uniform_3f("u_eye", eye.x, eye.y, eye.z);
            self.lighting_program
                .set_uniform_3f("u_background", background.x, background.y, background.z);
            self.lighting_program
                .set_uniform_3f("u_fog_color", fog_color.x, fog_color.y, fog_color.z);
            self.lighting_program.set_uniform_1f("u_fog_density", fog_density);
            self.lighting_program
                .set_uniform_1i("u_num_point_lights", point_lights.len().min(4) as i32);
            for (index, light) in point_lights.iter().take(4).enumerate() {
                self.lighting_program.set_uniform_3f(
                    &format!("u_point_light_pos[{index}]"),
                    light.position.x,
                    light.position.y,
                    light.position.z,
                );
                self.lighting_program.set_uniform_3f(
                    &format!("u_point_light_color[{index}]"),
                    light.color.x,
                    light.color.y,
                    light.color.z,
                );
                self.lighting_program.set_uniform_1f(
                    &format!("u_point_light_intensity[{index}]"),
                    light.intensity,
                );
                self.lighting_program.set_uniform_1f(
                    &format!("u_point_light_radius[{index}]"),
                    light.radius,
                );
            }
            self.lighting_program
                .set_uniform_1i("u_num_spot_lights", spot_lights.len().min(4) as i32);
            for (index, light) in spot_lights.iter().take(4).enumerate() {
                self.lighting_program.set_uniform_3f(
                    &format!("u_spot_light_pos[{index}]"),
                    light.position.x,
                    light.position.y,
                    light.position.z,
                );
                self.lighting_program.set_uniform_3f(
                    &format!("u_spot_light_dir[{index}]"),
                    light.direction.x,
                    light.direction.y,
                    light.direction.z,
                );
                self.lighting_program.set_uniform_3f(
                    &format!("u_spot_light_color[{index}]"),
                    light.color.x,
                    light.color.y,
                    light.color.z,
                );
                self.lighting_program.set_uniform_1f(
                    &format!("u_spot_light_intensity[{index}]"),
                    light.intensity,
                );
                self.lighting_program.set_uniform_1f(
                    &format!("u_spot_light_radius[{index}]"),
                    light.radius,
                );
                self.lighting_program.set_uniform_1f(
                    &format!("u_spot_light_inner[{index}]"),
                    light.inner_cone_cosine,
                );
                self.lighting_program.set_uniform_1f(
                    &format!("u_spot_light_outer[{index}]"),
                    light.outer_cone_cosine,
                );
            }
            if let Some(spot_view_projection) = spot_view_projection {
                bind_unit(4, self.spot_shadow_depth);
                self.lighting_program.set_uniform_1i("u_spot_shadow_map", 4);
                self.lighting_program
                    .set_uniform_mat4("u_spot_light_vp", &spot_view_projection);
                self.lighting_program.set_uniform_1f("u_spot_shadow_bias", 0.005);
                self.lighting_program.set_uniform_2f(
                    "u_spot_shadow_inv_size",
                    1.0 / self.spot_shadow_size as f32,
                    1.0 / self.spot_shadow_size as f32,
                );
            }
            if let Some(point) = point_lights.iter().find(|light| light.cast_shadows) {
                bind_unit(5, self.point_shadow_cube);
                self.lighting_program.set_uniform_1i("u_point_shadow_cube", 5);
                self.lighting_program.set_uniform_1i("u_point_shadow_enabled", 1);
                self.lighting_program.set_uniform_3f(
                    "u_point_shadow_pos",
                    point.position.x,
                    point.position.y,
                    point.position.z,
                );
                let faces =
                    cube_face_view_projections(point.position, 0.1, point.radius.max(1.0));
                for (face, matrix) in faces.iter().enumerate() {
                    self.lighting_program
                        .set_uniform_mat4(&format!("u_point_shadow_faces[{face}]"), matrix);
                }
                self.lighting_program.set_uniform_1f("u_point_shadow_bias", 0.005);
            } else {
                self.lighting_program.set_uniform_1i("u_point_shadow_enabled", 0);
            }
            draw_quad(&self.quad);
            stage("lighting");

            // -- Bloom: bright pass + downsample --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.bloom_half_framebuffer);
            gl::glViewport(0, 0, self.width / 2, self.height / 2);
            gl::glClearColor(0.0, 0.0, 0.0, 1.0);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);
            self.bright_program.bind();
            bind_unit(0, self.lighting);
            self.bright_program.set_uniform_1i("u_source", 0);
            draw_quad(&self.quad);

            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.bloom_quarter_framebuffer);
            gl::glViewport(0, 0, self.width / 4, self.height / 4);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);
            self.downsample_program.bind();
            bind_unit(0, self.bloom_half);
            self.downsample_program.set_uniform_1i("u_source", 0);
            self.downsample_program.set_uniform_2f(
                "u_texel",
                2.0 / self.width as f32,
                2.0 / self.height as f32,
            );
            draw_quad(&self.quad);
            stage("bloom");

            // -- Tone map into the LDR target --
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.ldr_framebuffer);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glClear(gl::GL_COLOR_BUFFER_BIT);
            self.post.bind();
            bind_unit(0, self.lighting);
            bind_unit(1, self.bloom_half);
            bind_unit(2, self.bloom_quarter);
            self.post.set_uniform_1i("u_hdr", 0);
            self.post.set_uniform_1i("u_bloom_half", 1);
            self.post.set_uniform_1i("u_bloom_quarter", 2);
            draw_quad(&self.quad);
            stage("post");

            // -- Copy depth for forward overlays, then FXAA over the image --
            gl::glBindFramebuffer(GL_READ_FRAMEBUFFER, self.framebuffer);
            gl::glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
            gl::glBlitFramebuffer(
                0,
                0,
                self.width,
                self.height,
                0,
                0,
                self.width,
                self.height,
                gl::GL_DEPTH_BUFFER_BIT,
                gl::GL_NEAREST,
            );
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
            gl::glViewport(0, 0, self.width, self.height);
            gl::glEnable(gl::GL_BLEND);
            gl::glBlendFunc(gl::GL_SRC_ALPHA, gl::GL_ONE_MINUS_SRC_ALPHA);
            self.fxaa_program.bind();
            bind_unit(0, self.ldr);
            self.fxaa_program.set_uniform_1i("u_source", 0);
            self.fxaa_program.set_uniform_2f(
                "u_inv_resolution",
                1.0 / self.width as f32,
                1.0 / self.height as f32,
            );
            draw_quad(&self.quad);
            gl::glDisable(gl::GL_BLEND);
            gl::glEnable(gl::GL_DEPTH_TEST);
            gl::glDepthFunc(gl::GL_LEQUAL);
            stage("fxaa");
        }
    }

    /// Reads the HDR lighting target as top-down RGBA rows.
    pub fn read_lighting(&self) -> Vec<Vec4> {
        let width = self.width as usize;
        let height = self.height as usize;
        let mut raw = vec![0f32; width * height * 4];
        unsafe {
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.lighting_framebuffer);
            gl::glReadPixels(
                0,
                0,
                self.width,
                self.height,
                gl::GL_RGBA,
                GL_FLOAT,
                raw.as_mut_ptr() as *mut _,
            );
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
        }
        let mut out = vec![Vec4::ZERO; width * height];
        for y in 0..height {
            let source = (height - 1 - y) * width;
            for x in 0..width {
                let at = (source + x) * 4;
                out[y * width + x] = Vec4::new(raw[at], raw[at + 1], raw[at + 2], raw[at + 3]);
            }
        }
        out
    }

    /// Reads one pixel from each G-buffer attachment (albedo, normal, position).
    pub fn read_gbuffer_pixel(&self, x: i32, y: i32) -> [Vec4; 3] {
        let mut out = [Vec4::ZERO; 3];
        unsafe {
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.framebuffer);
            for (index, slot) in out.iter_mut().enumerate() {
                gl::glReadBuffer(GL_COLOR_ATTACHMENT0 + index as u32);
                let mut pixel = [0f32; 4];
                gl::glReadPixels(
                    x,
                    y,
                    1,
                    1,
                    gl::GL_RGBA,
                    GL_FLOAT,
                    pixel.as_mut_ptr() as *mut _,
                );
                *slot = Vec4::new(pixel[0], pixel[1], pixel[2], pixel[3]);
            }
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
        }
        out
    }

    /// Reads the stored depth of one cube face pixel from the colour
    /// attachment (written by [`POINT_SHADOW_FRAGMENT`]).
    pub fn read_point_shadow_face(&self, face: u32, x: i32, y: i32) -> f32 {
        let mut pixel = [0f32; 4];
        unsafe {
            gl::glBindFramebuffer(GL_FRAMEBUFFER, self.point_shadow_framebuffer);
            gl::glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                GL_TEXTURE_CUBE_MAP_POSITIVE_X + face,
                self.point_shadow_cube,
                0,
            );
            gl::glReadBuffer(GL_COLOR_ATTACHMENT0);
            gl::glReadPixels(
                x,
                y,
                1,
                1,
                gl::GL_RGBA,
                GL_FLOAT,
                pixel.as_mut_ptr() as *mut _,
            );
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
        }
        pixel[0]
    }

    /// Blocks until the GPU is idle (used for benchmark timing).
    pub fn finish(&self) {
        unsafe { gl::glFinish() }
    }

    /// Reads one RGBA pixel from the final framebuffer.
    pub fn read_pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let mut pixel = [0u8; 4];
        unsafe {
            gl::glReadPixels(
                x,
                y,
                1,
                1,
                gl::GL_RGBA,
                gl::GL_UNSIGNED_BYTE,
                pixel.as_mut_ptr() as *mut _,
            );
        }
        pixel
    }
}

/// Whether per-stage GPU timing is requested (cached once per process).
fn trace_enabled() -> bool {
    use std::sync::OnceLock;
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("FERGE_GPU_TRACE").is_some())
}

/// Inverse-transpose of the upper-left 3x3, for transforming normals.
fn normal_matrix(model: &Mat4) -> Mat4 {
    let m = &model.m;
    let a = [m[0], m[1], m[2]];
    let b = [m[4], m[5], m[6]];
    let c = [m[8], m[9], m[10]];
    let cross = |u: [f32; 3], v: [f32; 3]| {
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    };
    let bc = cross(b, c);
    let ca = cross(c, a);
    let ab = cross(a, b);
    let determinant = a[0] * bc[0] + a[1] * bc[1] + a[2] * bc[2];
    if determinant.abs() < 1.0e-8 {
        return Mat4::IDENTITY;
    }
    let inverse_columns = [bc, ca, ab];
    let inverse_determinant = 1.0 / determinant;
    let mut out = Mat4::IDENTITY;
    for (column, inverse_column) in inverse_columns.iter().enumerate() {
        for (row, value) in inverse_column.iter().enumerate() {
            out.m[column * 4 + row] = value * inverse_determinant;
        }
    }
    out
}

/// Cube map face order used everywhere: +X, -X, +Y, -Y, +Z, -Z (GL order).
pub const CUBE_FACE_DIRECTIONS: [Vec3; 6] = [
    Vec3::new(1.0, 0.0, 0.0),
    Vec3::new(-1.0, 0.0, 0.0),
    Vec3::new(0.0, 1.0, 0.0),
    Vec3::new(0.0, -1.0, 0.0),
    Vec3::new(0.0, 0.0, 1.0),
    Vec3::new(0.0, 0.0, -1.0),
];

/// Index of the cube face a world direction points at.
pub fn cube_face_for_direction(direction: Vec3) -> usize {
    let (x, y, z) = (
        direction.x.abs(),
        direction.y.abs(),
        direction.z.abs(),
    );
    if x >= y && x >= z {
        if direction.x >= 0.0 { 0 } else { 1 }
    } else if y >= z {
        if direction.y >= 0.0 { 2 } else { 3 }
    } else if direction.z >= 0.0 {
        4
    } else {
        5
    }
}

/// The six 90-degree view-projection matrices used to render a point light's
/// cube shadow map. Face order matches [`CUBE_FACE_DIRECTIONS`].
pub fn cube_face_view_projections(position: Vec3, near: f32, far: f32) -> [Mat4; 6] {
    let ups: [Vec3; 6] = [
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, 0.0, -1.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
    ];
    let projection = Mat4::perspective(
        std::f32::consts::FRAC_PI_2,
        1.0,
        near.max(0.01),
        far.max(near + 0.01),
    );
    let mut out = [Mat4::IDENTITY; 6];
    for face in 0..6 {
        let view = Mat4::look_at(
            position,
            position + CUBE_FACE_DIRECTIONS[face],
            ups[face],
        );
        out[face] = projection * view;
    }
    out
}

/// Deletes partially created GL objects when [`GpuDeferred::new`] fails.
///
/// Resources are registered as soon as they are created; on success the guard
/// is disarmed because the pipeline takes ownership, on any error return its
/// `Drop` deletes everything and rebinds the default framebuffer.
struct GlResources {
    textures: Vec<u32>,
    framebuffers: Vec<u32>,
}

impl GlResources {
    fn new() -> Self {
        Self {
            textures: Vec::new(),
            framebuffers: Vec::new(),
        }
    }

    fn texture(&mut self, texture: u32) -> u32 {
        self.textures.push(texture);
        texture
    }

    fn framebuffer(&mut self, framebuffer: u32) -> u32 {
        self.framebuffers.push(framebuffer);
        framebuffer
    }

    fn disarm(&mut self) {
        self.textures.clear();
        self.framebuffers.clear();
    }
}

impl Drop for GlResources {
    fn drop(&mut self) {
        if self.textures.is_empty() && self.framebuffers.is_empty() {
            return;
        }
        unsafe {
            for texture in &self.textures {
                gl::glDeleteTextures(1, texture);
            }
            for framebuffer in &self.framebuffers {
                gl::glDeleteFramebuffers(1, framebuffer);
            }
            gl::glBindFramebuffer(GL_FRAMEBUFFER, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_faces_cover_each_axis_direction() {
        let position = Vec3::new(10.0, -4.0, 3.0);
        let faces = cube_face_view_projections(position, 0.1, 100.0);
        for (index, direction) in CUBE_FACE_DIRECTIONS.iter().enumerate() {
            assert_eq!(cube_face_for_direction(*direction), index);
            // A point straight down the face axis lands in the face centre.
            let point = position + *direction * 5.0;
            let clip = faces[index] * Vec4::new(point.x, point.y, point.z, 1.0);
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            assert!(
                ndc.x.abs() < 0.01 && ndc.y.abs() < 0.01,
                "face {index} centre ndc {ndc:?}"
            );
            assert!((-1.0..=1.0).contains(&ndc.z), "face {index} depth {ndc:?}");
        }
    }

    #[test]
    fn direction_picks_the_dominant_axis() {
        assert_eq!(cube_face_for_direction(Vec3::new(0.1, -3.0, 0.2)), 3);
        assert_eq!(cube_face_for_direction(Vec3::new(2.0, 1.0, 0.5)), 0);
        assert_eq!(cube_face_for_direction(Vec3::new(-1.0, 1.0, 2.5)), 4);
    }

    /// GL cube-map (s, t) for a direction, per the OpenGL specification.
    fn gl_cube_uv(direction: Vec3) -> (usize, f32, f32) {
        let (x, y, z) = (direction.x, direction.y, direction.z);
        let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
        if ax >= ay && ax >= az {
            if x >= 0.0 {
                (0, (-z / ax + 1.0) * 0.5, (-y / ax + 1.0) * 0.5)
            } else {
                (1, (z / ax + 1.0) * 0.5, (-y / ax + 1.0) * 0.5)
            }
        } else if ay >= az {
            if y >= 0.0 {
                (2, (x / ay + 1.0) * 0.5, (z / ay + 1.0) * 0.5)
            } else {
                (3, (x / ay + 1.0) * 0.5, (-z / ay + 1.0) * 0.5)
            }
        } else if z >= 0.0 {
            (4, (x / az + 1.0) * 0.5, (-y / az + 1.0) * 0.5)
        } else {
            (5, (-x / az + 1.0) * 0.5, (-y / az + 1.0) * 0.5)
        }
    }

    #[test]
    fn face_projections_match_the_gl_cubemap_convention() {
        let position = Vec3::new(1.0, 2.0, -3.0);
        let faces = cube_face_view_projections(position, 0.1, 100.0);
        let mut probes = Vec::new();
        for direction in CUBE_FACE_DIRECTIONS {
            let helper = if direction.y.abs() > 0.9 {
                Vec3::new(0.0, 0.0, 1.0)
            } else {
                Vec3::UP
            };
            let tangent = direction.cross(helper).normalize();
            let bitangent = direction.cross(tangent).normalize();
            for (tx, ty) in [(0.0, 0.0), (0.25, 0.1), (-0.2, 0.3)] {
                probes.push((direction + tangent * tx + bitangent * ty).normalize());
            }
        }
        for direction in probes {
            let (face, s, t) = gl_cube_uv(direction);
            let point = position + direction * 4.0;
            let clip = faces[face] * Vec4::new(point.x, point.y, point.z, 1.0);
            let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
            let u = (ndc.x + 1.0) * 0.5;
            let v = (1.0 - ndc.y) * 0.5;
            assert!(
                (u - s).abs() < 1.0e-3 && (v - t).abs() < 1.0e-3,
                "face {face} dir {direction:?}: gl ({s:.3},{t:.3}) ours ({u:.3},{v:.3})"
            );
        }
    }

    /// Deterministic palette: one distinct affine matrix per bone.
    fn synthetic_bones(count: usize) -> Vec<Mat4> {
        (0..count)
            .map(|bone| {
                let mut m = [0.0f32; 16];
                for (index, value) in m.iter_mut().enumerate() {
                    *value = (bone * 16 + index) as f32 * 0.125 - 3.0;
                }
                m[3] = 0.0;
                m[7] = 0.0;
                m[11] = 0.0;
                m[15] = 1.0;
                Mat4 { m }
            })
            .collect()
    }

    /// Mirrors the vertex shader:
    /// `texelFetch(u_bone_texture, ivec2(column, bone), 0)` per column.
    fn fetch_bone(texels: &[f32], bone: usize) -> Mat4 {
        let mut m = [0.0f32; 16];
        for column in 0..4 {
            let texel = (bone * 4 + column) * 4;
            m[column * 4..column * 4 + 4].copy_from_slice(&texels[texel..texel + 4]);
        }
        Mat4 { m }
    }

    /// Linear blend skinning of a point, the same weighted sum the shader
    /// builds for `skin`.
    fn skin_position(
        palette: &[Mat4],
        indices: [usize; 4],
        weights: [f32; 4],
        position: Vec3,
    ) -> Vec3 {
        let mut m = [0.0f32; 16];
        for (index, weight) in indices.iter().zip(weights) {
            for (slot, value) in palette[*index].m.iter().enumerate() {
                m[slot] += weight * value;
            }
        }
        Mat4 { m }.transform_point(position)
    }

    #[test]
    fn bone_texture_layout_round_trips_every_matrix() {
        let bones = synthetic_bones(MAX_TEXTURE_BONES);
        let texels = bone_palette_texels(&bones);
        // Four texels per bone, four floats per texel, one row per bone.
        assert_eq!(texels.len(), MAX_TEXTURE_BONES * 4 * 4);
        for (index, expected) in bones.iter().enumerate() {
            assert_eq!(fetch_bone(&texels, index), *expected, "bone {index}");
        }
        // The 227-bone GTA ped fits in the documented texture limit.
        assert_eq!(fetch_bone(&texels, 227), bones[227]);
        // Column 2 of bone 227 lives at texel (2, 227).
        let texel = (227 * 4 + 2) * 4;
        assert_eq!(&texels[texel..texel + 4], &bones[227].m[8..12]);
    }

    #[test]
    fn texture_skinning_matches_cpu_reference_past_64_bones() {
        let bones = synthetic_bones(100);
        let texels = bone_palette_texels(&bones);
        let fetched: Vec<Mat4> = (0..bones.len()).map(|bone| fetch_bone(&texels, bone)).collect();
        let indices = [3usize, 42, 77, 99];
        let weights = [0.1f32, 0.2, 0.3, 0.4];
        let position = Vec3::new(0.5, -1.5, 2.0);

        let reference = skin_position(&bones, indices, weights, position);
        let from_texture = skin_position(&fetched, indices, weights, position);
        assert!(
            (reference - from_texture).length() < 1.0e-3,
            "cpu {reference:?} texture {from_texture:?}"
        );
        // Clamping the indices to the 64-bone uniform range gives a different
        // pose, so this really exercises bones past the old limit.
        let clamped = skin_position(&bones[..MAX_GPU_BONES], [3, 42, 63, 63], weights, position);
        assert!((clamped - reference).length() > 1.0e-1);
    }
}

/// World bounds of the submitted objects, deduplicating shared vertex arrays.
fn object_bounds(objects: &[GpuObject]) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut seen: Vec<(*const Vertex, usize, Mat4)> = Vec::new();
    for object in objects {
        let key = (object.vertices.as_ptr(), object.vertices.len(), object.model);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        for vertex in object.vertices {
            let p = if object.model == Mat4::IDENTITY {
                vertex.position
            } else {
                object.model.transform_point(vertex.position)
            };
            min = Vec3::new(min.x.min(p.x), min.y.min(p.y), min.z.min(p.z));
            max = Vec3::new(max.x.max(p.x), max.y.max(p.y), max.z.max(p.z));
        }
    }
    if min.x.is_finite() {
        (min, max)
    } else {
        (Vec3::splat(-1.0), Vec3::splat(1.0))
    }
}

/// Orthographic light volume fitted to explicit world bounds.
fn light_view_projection((min, max): (Vec3, Vec3), direction: Vec3) -> Mat4 {
    let center = (min + max) * 0.5;
    let radius = ((max - min).length() * 0.5).max(1.0);
    let direction = direction.normalize();
    let eye = center - direction * radius * 2.5;
    let up = if direction.dot(&Vec3::UP).abs() > 0.99 {
        Vec3::FORWARD
    } else {
        Vec3::UP
    };
    let view = Mat4::look_at(eye, center, up);
    let projection = Mat4::orthographic(-radius, radius, -radius, radius, 0.05, radius * 6.0);
    projection * view
}

impl Drop for GpuDeferred {
    fn drop(&mut self) {
        unsafe {
            for texture in [
                self.albedo,
                self.normal,
                self.position,
                self.depth,
                self.lighting,
                self.shadow_color,
                self.shadow_depth,
                self.spot_shadow_color,
                self.spot_shadow_depth,
                self.point_shadow_color,
                self.point_shadow_cube,
                self.bloom_half,
                self.bloom_quarter,
                self.ldr,
                self.bone_texture,
            ] {
                gl::glDeleteTextures(1, &texture);
            }
            for framebuffer in [
                self.framebuffer,
                self.lighting_framebuffer,
                self.shadow_framebuffer,
                self.spot_shadow_framebuffer,
                self.point_shadow_framebuffer,
                self.bloom_half_framebuffer,
                self.bloom_quarter_framebuffer,
                self.ldr_framebuffer,
            ] {
                gl::glDeleteFramebuffers(1, &framebuffer);
            }
        }
    }
}

/// Creates a color-only framebuffer with one texture.
unsafe fn create_target(
    width: i32,
    height: i32,
    hdr: bool,
    resources: &mut GlResources,
) -> Result<(u32, u32), String> {
    let width = width.max(1);
    let height = height.max(1);
    let mut framebuffer = 0u32;
    gl::glGenFramebuffers(1, &mut framebuffer);
    resources.framebuffer(framebuffer);
    gl::glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    let texture = if hdr {
        create_color_texture(width, height, GL_RGBA16F, gl::GL_RGBA, GL_FLOAT)
    } else {
        create_color_texture(width, height, gl::GL_RGBA as i32, gl::GL_RGBA, gl::GL_UNSIGNED_BYTE)
    };
    resources.texture(texture);
    gl::glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, gl::GL_TEXTURE_2D, texture, 0);
    gl::glDrawBuffers(1, [GL_COLOR_ATTACHMENT0].as_ptr());
    let status = gl::glCheckFramebufferStatus(GL_FRAMEBUFFER);
    if status != GL_FRAMEBUFFER_COMPLETE {
        return Err(format!("framebuffer incomplete ({status:#x})"));
    }
    Ok((framebuffer, texture))
}

fn create_color_texture(
    width: i32,
    height: i32,
    internal_format: i32,
    format: u32,
    type_: u32,
) -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            internal_format,
            width,
            height,
            0,
            format,
            type_,
            std::ptr::null(),
        );
        texture
    }
}

fn create_depth_texture(width: i32, height: i32) -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            GL_DEPTH_COMPONENT24,
            width,
            height,
            0,
            GL_DEPTH_COMPONENT,
            gl::GL_UNSIGNED_INT,
            std::ptr::null(),
        );
        texture
    }
}

/// Creates the RGBA32F bone palette texture: four texels per bone (one per
/// `mat4` column) and one texel row per bone. The contents are uploaded per
/// skinned draw with [`gl::glTexSubImage2D`].
fn create_bone_texture() -> u32 {
    unsafe {
        let mut texture = 0u32;
        gl::glGenTextures(1, &mut texture);
        gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MIN_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_MAG_FILTER, gl::GL_NEAREST as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_S, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexParameteri(gl::GL_TEXTURE_2D, gl::GL_TEXTURE_WRAP_T, gl::GL_CLAMP_TO_EDGE as i32);
        gl::glTexImage2D(
            gl::GL_TEXTURE_2D,
            0,
            GL_RGBA32F,
            4,
            MAX_TEXTURE_BONES as i32,
            0,
            gl::GL_RGBA,
            GL_FLOAT,
            std::ptr::null(),
        );
        texture
    }
}

/// Packs a bone palette into the bone texture layout read by the vertex
/// shader with `texelFetch(u_bone_texture, ivec2(column, bone), 0)`.
///
/// [`Mat4`] stores its columns contiguously, so each bone's 16 floats are
/// exactly its four column texels and the flattened palette is already the
/// texel stream in (column, bone) order.
pub fn bone_palette_texels(bones: &[Mat4]) -> Vec<f32> {
    let mut texels = Vec::with_capacity(bones.len() * 16);
    for bone in bones {
        texels.extend_from_slice(&bone.m);
    }
    texels
}

unsafe fn bind_unit(unit: u32, texture: u32) {
    gl::glActiveTexture(GL_TEXTURE0 + unit);
    gl::glBindTexture(gl::GL_TEXTURE_2D, texture);
}

/// Matches the engine's interleaved `Vertex`: position 0, normal 12,
/// tangent 24, bitangent 36, colour 48, uv 64, bone weights 80,
/// bone indices 96.
unsafe fn bind_vertex_layout(vertices: &[Vertex]) {
    let stride = std::mem::size_of::<Vertex>() as i32;
    let base = vertices.as_ptr() as *const u8;
    for (index, components, offset) in [
        (0u32, 3i32, 0usize),
        (1, 3, 12),
        (2, 4, 48),
        (3, 2, 64),
        (4, 3, 24),
        (5, 3, 36),
        (7, 4, 80),
    ] {
        gl::glEnableVertexAttribArray(index);
        gl::glVertexAttribPointer(
            index,
            components,
            gl::GL_FLOAT,
            false,
            stride,
            base.add(offset) as *const _,
        );
    }
    // Bone indices are stored as u32; GL converts them to floats for the
    // shader (bone counts are far below the exact-integer float range).
    gl::glEnableVertexAttribArray(8);
    gl::glVertexAttribPointer(
        8,
        4,
        gl::GL_UNSIGNED_INT,
        false,
        stride,
        base.add(96) as *const _,
    );
}

unsafe fn disable_vertex_layout() {
    for index in (0..=8).rev() {
        gl::glDisableVertexAttribArray(index);
    }
}

unsafe fn draw_quad(quad: &[f32; 8]) {
    gl::glEnableVertexAttribArray(0);
    gl::glVertexAttribPointer(
        0,
        2,
        gl::GL_FLOAT,
        false,
        0,
        quad.as_ptr() as *const _,
    );
    gl::glDrawArrays(gl::GL_TRIANGLE_STRIP, 0, 4);
    gl::glDisableVertexAttribArray(0);
}
