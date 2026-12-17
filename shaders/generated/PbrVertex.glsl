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
    vec3 _163;
    vec3 _164;
    vec3 _165;
    vec4 _166;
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
        mat4 _113 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_84)]) * in_var_BLENDWEIGHT.x;
        mat4 _117 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_92)]) * in_var_BLENDWEIGHT.y;
        mat4 _133 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_100)]) * in_var_BLENDWEIGHT.z;
        mat4 _145 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_108)]) * in_var_BLENDWEIGHT.w;
        vec4 _147 = ((_113[0] + _117[0]) + _133[0]) + _145[0];
        vec4 _149 = ((_113[1] + _117[1]) + _133[1]) + _145[1];
        vec4 _151 = ((_113[2] + _117[2]) + _133[2]) + _145[2];
        mat3 _159 = mat3(_147.xyz, _149.xyz, _151.xyz);
        _163 = in_var_BITANGENT * _159;
        _164 = in_var_TANGENT * _159;
        _165 = in_var_NORMAL * _159;
        _166 = _72 * mat4(_147, _149, _151, ((_113[3] + _117[3]) + _133[3]) + _145[3]);
    }
    else
    {
        _163 = in_var_BITANGENT;
        _164 = in_var_TANGENT;
        _165 = in_var_NORMAL;
        _166 = _72;
    }
    vec4 _169 = _166 * spvWorkaroundRowMajor(PbrVertexParams.u_model);
    vec3 _170 = _169.xyz;
    mat3 _177 = mat3(spvWorkaroundRowMajor(PbrVertexParams.u_model)[0].xyz, spvWorkaroundRowMajor(PbrVertexParams.u_model)[1].xyz, spvWorkaroundRowMajor(PbrVertexParams.u_model)[2].xyz);
    vec3 _178 = _165 * _177;
    float _179 = length(_178);
    bool _184;
    if (_179 > 0.0)
    {
        _184 = _179 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _184 = false;
    }
    vec3 _190;
    if (_184)
    {
        _190 = _178 / vec3(_179);
    }
    else
    {
        _190 = vec3(0.0, 1.0, 0.0);
    }
    vec3 _191 = _164 * _177;
    float _192 = length(_191);
    bool _197;
    if (_192 > 0.0)
    {
        _197 = _192 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _197 = false;
    }
    vec3 _203;
    if (_197)
    {
        _203 = _191 / vec3(_192);
    }
    else
    {
        _203 = vec3(1.0, 0.0, 0.0);
    }
    vec3 _204 = _163 * _177;
    float _205 = length(_204);
    bool _210;
    if (_205 > 0.0)
    {
        _210 = _205 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _210 = false;
    }
    vec3 _216;
    if (_210)
    {
        _216 = _204 / vec3(_205);
    }
    else
    {
        _216 = vec3(0.0, 0.0, 1.0);
    }
    vec3 _219 = PbrVertexParams.u_cam_pos - _170;
    float _220 = length(_219);
    bool _225;
    if (_220 > 0.0)
    {
        _225 = _220 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _225 = false;
    }
    vec3 _231;
    if (_225)
    {
        _231 = _219 / vec3(_220);
    }
    else
    {
        _231 = vec3(0.0, 0.0, 1.0);
    }
    out_var_TEXCOORD0 = _170;
    out_var_TEXCOORD1 = _190;
    out_var_TEXCOORD2 = _203;
    out_var_TEXCOORD3 = _216;
    out_var_TEXCOORD4 = in_var_TEXCOORD0;
    out_var_TEXCOORD5 = in_var_COLOR;
    out_var_TEXCOORD6 = _231;
    out_var_TEXCOORD7 = _169 * spvWorkaroundRowMajor(PbrVertexParams.u_light_space_matrix);
    gl_Position = (_169 * spvWorkaroundRowMajor(PbrVertexParams.u_view)) * spvWorkaroundRowMajor(PbrVertexParams.u_proj);
}

