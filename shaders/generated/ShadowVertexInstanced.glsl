#version 450

layout(binding = 0, std140) uniform type_ShadowFrame
{
    layout(row_major) mat4 u_light_mvp;
    layout(row_major) mat4 u_model;
} ShadowFrame;

layout(location = 0) in vec3 in_var_POSITION;
layout(location = 9) in vec4 in_var_INSTANCE0;
layout(location = 10) in vec4 in_var_INSTANCE1;
layout(location = 11) in vec4 in_var_INSTANCE2;
layout(location = 12) in vec4 in_var_INSTANCE3;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    gl_Position = vec4(in_var_POSITION, 1.0) * (transpose(mat4(in_var_INSTANCE0, in_var_INSTANCE1, in_var_INSTANCE2, in_var_INSTANCE3)) * (spvWorkaroundRowMajor(ShadowFrame.u_model) * spvWorkaroundRowMajor(ShadowFrame.u_light_mvp)));
}

