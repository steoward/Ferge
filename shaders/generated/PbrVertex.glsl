#version 450

layout(binding = 0, std140) uniform type_PbrVertexParams
{
    layout(row_major) mat4 u_model;
    layout(row_major) mat4 u_view;
    layout(row_major) mat4 u_proj;
    layout(row_major) mat4 u_light_space_matrix;
    vec3 u_cam_pos;
    int u_is_skinned;
    layout(row_major) mat4 u_bones[128];
} PbrVertexParams;

layout(location = 0) in vec3 in_var_POSITION;
layout(location = 1) in vec3 in_var_NORMAL;
layout(location = 2) in vec3 in_var_TANGENT;
layout(location = 3) in vec3 in_var_BITANGENT;
layout(location = 4) in vec4 in_var_COLOR;
layout(location = 5) in vec2 in_var_TEXCOORD0;
layout(location = 7) in vec4 in_var_BLENDWEIGHT;
layout(location = 8) in vec4 in_var_BLENDINDICES;
layout(location = 0) out vec3 out_var_TEXCOORD0;
layout(location = 1) out vec3 out_var_TEXCOORD1;
layout(location = 2) out vec3 out_var_TEXCOORD2;
layout(location = 3) out vec3 out_var_TEXCOORD3;
layout(location = 4) out vec2 out_var_TEXCOORD4;
layout(location = 5) out vec4 out_var_TEXCOORD5;
layout(location = 6) out vec3 out_var_TEXCOORD6;
layout(location = 7) out vec4 out_var_TEXCOORD7;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    vec4 _72 = vec4(in_var_POSITION, 1.0);
    vec3 _187;
    vec3 _188;
    vec3 _189;
    vec4 _190;
    if (PbrVertexParams.u_is_skinned == 1)
    {
        float _84;
        if (in_var_BLENDINDICES.x > 0.0)
        {
            _84 = isnan(127.0) ? in_var_BLENDINDICES.x : (isnan(in_var_BLENDINDICES.x) ? 127.0 : min(in_var_BLENDINDICES.x, 127.0));
        }
        else
        {
            _84 = 0.0;
        }
        float _92;
        if (in_var_BLENDINDICES.y > 0.0)
        {
            _92 = isnan(127.0) ? in_var_BLENDINDICES.y : (isnan(in_var_BLENDINDICES.y) ? 127.0 : min(in_var_BLENDINDICES.y, 127.0));
        }
        else
        {
            _92 = 0.0;
        }
        float _100;
        if (in_var_BLENDINDICES.z > 0.0)
        {
            _100 = isnan(127.0) ? in_var_BLENDINDICES.z : (isnan(in_var_BLENDINDICES.z) ? 127.0 : min(in_var_BLENDINDICES.z, 127.0));
        }
        else
        {
            _100 = 0.0;
        }
        float _108;
        if (in_var_BLENDINDICES.w > 0.0)
        {
            _108 = isnan(127.0) ? in_var_BLENDINDICES.w : (isnan(in_var_BLENDINDICES.w) ? 127.0 : min(in_var_BLENDINDICES.w, 127.0));
        }
        else
        {
            _108 = 0.0;
        }
        float _118;
        if (in_var_BLENDWEIGHT.x > 0.0)
        {
            _118 = isnan(1.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 1.0 : min(in_var_BLENDWEIGHT.x, 1.0));
        }
        else
        {
            _118 = 0.0;
        }
        mat4 _119 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_84)]) * _118;
        float _128;
        if (in_var_BLENDWEIGHT.y > 0.0)
        {
            _128 = isnan(1.0) ? in_var_BLENDWEIGHT.y : (isnan(in_var_BLENDWEIGHT.y) ? 1.0 : min(in_var_BLENDWEIGHT.y, 1.0));
        }
        else
        {
            _128 = 0.0;
        }
        mat4 _129 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_92)]) * _128;
        float _150;
        if (in_var_BLENDWEIGHT.z > 0.0)
        {
            _150 = isnan(1.0) ? in_var_BLENDWEIGHT.z : (isnan(in_var_BLENDWEIGHT.z) ? 1.0 : min(in_var_BLENDWEIGHT.z, 1.0));
        }
        else
        {
            _150 = 0.0;
        }
        mat4 _151 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_100)]) * _150;
        float _168;
        if (in_var_BLENDWEIGHT.w > 0.0)
        {
            _168 = isnan(1.0) ? in_var_BLENDWEIGHT.w : (isnan(in_var_BLENDWEIGHT.w) ? 1.0 : min(in_var_BLENDWEIGHT.w, 1.0));
        }
        else
        {
            _168 = 0.0;
        }
        mat4 _169 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_108)]) * _168;
        vec4 _171 = ((_119[0] + _129[0]) + _151[0]) + _169[0];
        vec4 _173 = ((_119[1] + _129[1]) + _151[1]) + _169[1];
        vec4 _175 = ((_119[2] + _129[2]) + _151[2]) + _169[2];
        mat3 _183 = mat3(_171.xyz, _173.xyz, _175.xyz);
        _187 = in_var_BITANGENT * _183;
        _188 = in_var_TANGENT * _183;
        _189 = in_var_NORMAL * _183;
        _190 = _72 * mat4(_171, _173, _175, ((_119[3] + _129[3]) + _151[3]) + _169[3]);
    }
    else
    {
        _187 = in_var_BITANGENT;
        _188 = in_var_TANGENT;
        _189 = in_var_NORMAL;
        _190 = _72;
    }
    vec4 _193 = _190 * spvWorkaroundRowMajor(PbrVertexParams.u_model);
    vec3 _194 = _193.xyz;
    mat3 _201 = mat3(spvWorkaroundRowMajor(PbrVertexParams.u_model)[0].xyz, spvWorkaroundRowMajor(PbrVertexParams.u_model)[1].xyz, spvWorkaroundRowMajor(PbrVertexParams.u_model)[2].xyz);
    vec3 _202 = _189 * _201;
    float _203 = length(_202);
    bool _208;
    if (_203 > 0.0)
    {
        _208 = _203 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _208 = false;
    }
    vec3 _214;
    if (_208)
    {
        _214 = _202 / vec3(_203);
    }
    else
    {
        _214 = vec3(0.0, 1.0, 0.0);
    }
    vec3 _215 = _188 * _201;
    float _216 = length(_215);
    bool _221;
    if (_216 > 0.0)
    {
        _221 = _216 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _221 = false;
    }
    vec3 _227;
    if (_221)
    {
        _227 = _215 / vec3(_216);
    }
    else
    {
        _227 = vec3(1.0, 0.0, 0.0);
    }
    vec3 _228 = _187 * _201;
    float _229 = length(_228);
    bool _234;
    if (_229 > 0.0)
    {
        _234 = _229 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _234 = false;
    }
    vec3 _240;
    if (_234)
    {
        _240 = _228 / vec3(_229);
    }
    else
    {
        _240 = vec3(0.0, 0.0, 1.0);
    }
    vec3 _243 = PbrVertexParams.u_cam_pos - _194;
    float _244 = length(_243);
    bool _249;
    if (_244 > 0.0)
    {
        _249 = _244 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _249 = false;
    }
    vec3 _255;
    if (_249)
    {
        _255 = _243 / vec3(_244);
    }
    else
    {
        _255 = vec3(0.0, 0.0, 1.0);
    }
    out_var_TEXCOORD0 = _194;
    out_var_TEXCOORD1 = _214;
    out_var_TEXCOORD2 = _227;
    out_var_TEXCOORD3 = _240;
    out_var_TEXCOORD4 = in_var_TEXCOORD0;
    out_var_TEXCOORD5 = in_var_COLOR;
    out_var_TEXCOORD6 = _255;
    out_var_TEXCOORD7 = _193 * spvWorkaroundRowMajor(PbrVertexParams.u_light_space_matrix);
    gl_Position = (_193 * spvWorkaroundRowMajor(PbrVertexParams.u_view)) * spvWorkaroundRowMajor(PbrVertexParams.u_proj);
}

