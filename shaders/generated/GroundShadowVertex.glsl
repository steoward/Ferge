#version 450

layout(binding = 0, std140) uniform type_GroundShadowFrame
{
    layout(row_major) mat4 u_model;
    layout(row_major) mat4 u_view;
    layout(row_major) mat4 u_proj;
} GroundShadowFrame;

layout(location = 0) in vec3 in_var_POSITION;
layout(location = 3) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec2 out_var_TEXCOORD0;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    out_var_TEXCOORD0 = (in_var_TEXCOORD0 * 2.0) - vec2(1.0);
    gl_Position = ((vec4(in_var_POSITION, 1.0) * spvWorkaroundRowMajor(GroundShadowFrame.u_model)) * spvWorkaroundRowMajor(GroundShadowFrame.u_view)) * spvWorkaroundRowMajor(GroundShadowFrame.u_proj);
}

