#version 450

layout(binding = 0, std140) uniform type_SkyFrame
{
    layout(row_major) mat4 u_view_no_trans;
    layout(row_major) mat4 u_proj;
} SkyFrame;

layout(location = 0) in vec3 in_var_POSITION;
layout(location = 0) out vec3 out_var_TEXCOORD0;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    out_var_TEXCOORD0 = normalize(in_var_POSITION);
    gl_Position = vec4(((vec4(in_var_POSITION, 1.0) * spvWorkaroundRowMajor(SkyFrame.u_view_no_trans)) * spvWorkaroundRowMajor(SkyFrame.u_proj)).xyww);
}

