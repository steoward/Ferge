#version 450

layout(binding = 0, std140) uniform type_ShadowFrame
{
    layout(row_major) mat4 u_light_mvp;
    layout(row_major) mat4 u_model;
} ShadowFrame;

layout(location = 0) in vec3 in_var_POSITION;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    gl_Position = (vec4(in_var_POSITION, 1.0) * spvWorkaroundRowMajor(ShadowFrame.u_model)) * spvWorkaroundRowMajor(ShadowFrame.u_light_mvp);
}

