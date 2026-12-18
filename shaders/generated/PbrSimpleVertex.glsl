#version 450

layout(binding = 1, std140) uniform type_PbrSimpleVertexParams
{
    layout(row_major) mat4 u_model;
    layout(row_major) mat4 u_view;
    layout(row_major) mat4 u_proj;
    vec3 u_cam_pos;
} PbrSimpleVertexParams;

layout(location = 0) in vec3 in_var_POSITION;
layout(location = 1) in vec3 in_var_NORMAL;
layout(location = 2) in vec4 in_var_COLOR;
layout(location = 3) in vec2 in_var_TEXCOORD0;
layout(location = 4) in vec4 in_var_TANGENT;
layout(location = 5) in vec3 in_var_BITANGENT;
layout(location = 0) out vec3 out_var_TEXCOORD0;
layout(location = 1) out vec3 out_var_TEXCOORD1;
layout(location = 2) out vec2 out_var_TEXCOORD2;
layout(location = 3) out vec4 out_var_TEXCOORD3;
layout(location = 4) out vec3 out_var_TEXCOORD4;
layout(location = 5) out vec3 out_var_TEXCOORD5;
layout(location = 6) out vec3 out_var_TEXCOORD6;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    vec4 _55 = vec4(in_var_POSITION, 1.0) * spvWorkaroundRowMajor(PbrSimpleVertexParams.u_model);
    vec3 _56 = _55.xyz;
    mat3 _63 = mat3(spvWorkaroundRowMajor(PbrSimpleVertexParams.u_model)[0].xyz, spvWorkaroundRowMajor(PbrSimpleVertexParams.u_model)[1].xyz, spvWorkaroundRowMajor(PbrSimpleVertexParams.u_model)[2].xyz);
    out_var_TEXCOORD0 = _56;
    out_var_TEXCOORD1 = normalize(in_var_NORMAL * _63);
    out_var_TEXCOORD2 = in_var_TEXCOORD0;
    out_var_TEXCOORD3 = in_var_COLOR;
    out_var_TEXCOORD4 = normalize(PbrSimpleVertexParams.u_cam_pos - _56);
    out_var_TEXCOORD5 = normalize(in_var_TANGENT.xyz * _63);
    out_var_TEXCOORD6 = normalize(in_var_BITANGENT * _63);
    gl_Position = (_55 * spvWorkaroundRowMajor(PbrSimpleVertexParams.u_view)) * spvWorkaroundRowMajor(PbrSimpleVertexParams.u_proj);
}

