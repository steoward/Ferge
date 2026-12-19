#version 450

layout(binding = 1, std140) uniform type_PbrInstancedVertexParams
{
    layout(row_major) mat4 u_model;
    layout(row_major) mat4 u_view;
    layout(row_major) mat4 u_proj;
    vec3 u_cam_pos;
} PbrInstancedVertexParams;

layout(location = 0) in vec3 in_var_POSITION;
layout(location = 1) in vec3 in_var_NORMAL;
layout(location = 2) in vec4 in_var_COLOR;
layout(location = 3) in vec2 in_var_TEXCOORD0;
layout(location = 4) in vec4 in_var_TANGENT;
layout(location = 5) in vec3 in_var_BITANGENT;
layout(location = 9) in vec4 in_var_INSTANCE0;
layout(location = 10) in vec4 in_var_INSTANCE1;
layout(location = 11) in vec4 in_var_INSTANCE2;
layout(location = 12) in vec4 in_var_INSTANCE3;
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
    mat4 _61 = transpose(mat4(in_var_INSTANCE0, in_var_INSTANCE1, in_var_INSTANCE2, in_var_INSTANCE3)) * spvWorkaroundRowMajor(PbrInstancedVertexParams.u_model);
    vec4 _66 = vec4(in_var_POSITION, 1.0) * _61;
    vec3 _67 = _66.xyz;
    mat3 _74 = mat3(_61[0].xyz, _61[1].xyz, _61[2].xyz);
    out_var_TEXCOORD0 = _67;
    out_var_TEXCOORD1 = normalize(in_var_NORMAL * _74);
    out_var_TEXCOORD2 = in_var_TEXCOORD0;
    out_var_TEXCOORD3 = in_var_COLOR;
    out_var_TEXCOORD4 = normalize(PbrInstancedVertexParams.u_cam_pos - _67);
    out_var_TEXCOORD5 = normalize(in_var_TANGENT.xyz * _74);
    out_var_TEXCOORD6 = normalize(in_var_BITANGENT * _74);
    gl_Position = (_66 * spvWorkaroundRowMajor(PbrInstancedVertexParams.u_view)) * spvWorkaroundRowMajor(PbrInstancedVertexParams.u_proj);
}

