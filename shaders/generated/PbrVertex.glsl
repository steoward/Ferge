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
    vec3 _201;
    vec3 _202;
    vec3 _203;
    vec4 _204;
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
        float _116;
        if (in_var_BLENDWEIGHT.x > 0.0)
        {
            _116 = isnan(1.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 1.0 : min(in_var_BLENDWEIGHT.x, 1.0));
        }
        else
        {
            _116 = 0.0;
        }
        float _123;
        if (in_var_BLENDWEIGHT.y > 0.0)
        {
            _123 = isnan(1.0) ? in_var_BLENDWEIGHT.y : (isnan(in_var_BLENDWEIGHT.y) ? 1.0 : min(in_var_BLENDWEIGHT.y, 1.0));
        }
        else
        {
            _123 = 0.0;
        }
        float _130;
        if (in_var_BLENDWEIGHT.z > 0.0)
        {
            _130 = isnan(1.0) ? in_var_BLENDWEIGHT.z : (isnan(in_var_BLENDWEIGHT.z) ? 1.0 : min(in_var_BLENDWEIGHT.z, 1.0));
        }
        else
        {
            _130 = 0.0;
        }
        float _137;
        if (in_var_BLENDWEIGHT.w > 0.0)
        {
            _137 = isnan(1.0) ? in_var_BLENDWEIGHT.w : (isnan(in_var_BLENDWEIGHT.w) ? 1.0 : min(in_var_BLENDWEIGHT.w, 1.0));
        }
        else
        {
            _137 = 0.0;
        }
        float _140 = ((_116 + _123) + _130) + _137;
        vec3 _197;
        vec3 _198;
        vec3 _199;
        vec4 _200;
        if (_140 > 0.0)
        {
            mat4 _147 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_84)]) * (_116 / _140);
            mat4 _151 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_92)]) * (_123 / _140);
            mat4 _167 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_100)]) * (_130 / _140);
            mat4 _179 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_108)]) * (_137 / _140);
            vec4 _181 = ((_147[0] + _151[0]) + _167[0]) + _179[0];
            vec4 _183 = ((_147[1] + _151[1]) + _167[1]) + _179[1];
            vec4 _185 = ((_147[2] + _151[2]) + _167[2]) + _179[2];
            mat3 _193 = mat3(_181.xyz, _183.xyz, _185.xyz);
            _197 = in_var_BITANGENT * _193;
            _198 = in_var_TANGENT * _193;
            _199 = in_var_NORMAL * _193;
            _200 = _72 * mat4(_181, _183, _185, ((_147[3] + _151[3]) + _167[3]) + _179[3]);
        }
        else
        {
            _197 = in_var_BITANGENT;
            _198 = in_var_TANGENT;
            _199 = in_var_NORMAL;
            _200 = _72;
        }
        _201 = _197;
        _202 = _198;
        _203 = _199;
        _204 = _200;
    }
    else
    {
        _201 = in_var_BITANGENT;
        _202 = in_var_TANGENT;
        _203 = in_var_NORMAL;
        _204 = _72;
    }
    vec4 _207 = _204 * spvWorkaroundRowMajor(PbrVertexParams.u_model);
    vec3 _208 = _207.xyz;
    mat3 _215 = mat3(spvWorkaroundRowMajor(PbrVertexParams.u_model)[0].xyz, spvWorkaroundRowMajor(PbrVertexParams.u_model)[1].xyz, spvWorkaroundRowMajor(PbrVertexParams.u_model)[2].xyz);
    vec3 _216 = _203 * _215;
    float _217 = length(_216);
    bool _222;
    if (_217 > 0.0)
    {
        _222 = _217 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _222 = false;
    }
    vec3 _228;
    if (_222)
    {
        _228 = _216 / vec3(_217);
    }
    else
    {
        _228 = vec3(0.0, 1.0, 0.0);
    }
    vec3 _229 = _202 * _215;
    float _230 = length(_229);
    bool _235;
    if (_230 > 0.0)
    {
        _235 = _230 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _235 = false;
    }
    vec3 _241;
    if (_235)
    {
        _241 = _229 / vec3(_230);
    }
    else
    {
        _241 = vec3(1.0, 0.0, 0.0);
    }
    vec3 _242 = _201 * _215;
    float _243 = length(_242);
    bool _248;
    if (_243 > 0.0)
    {
        _248 = _243 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _248 = false;
    }
    vec3 _254;
    if (_248)
    {
        _254 = _242 / vec3(_243);
    }
    else
    {
        _254 = vec3(0.0, 0.0, 1.0);
    }
    vec3 _257 = PbrVertexParams.u_cam_pos - _208;
    float _258 = length(_257);
    bool _263;
    if (_258 > 0.0)
    {
        _263 = _258 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _263 = false;
    }
    vec3 _269;
    if (_263)
    {
        _269 = _257 / vec3(_258);
    }
    else
    {
        _269 = vec3(0.0, 0.0, 1.0);
    }
    out_var_TEXCOORD0 = _208;
    out_var_TEXCOORD1 = _228;
    out_var_TEXCOORD2 = _241;
    out_var_TEXCOORD3 = _254;
    out_var_TEXCOORD4 = in_var_TEXCOORD0;
    out_var_TEXCOORD5 = in_var_COLOR;
    out_var_TEXCOORD6 = _269;
    out_var_TEXCOORD7 = _207 * spvWorkaroundRowMajor(PbrVertexParams.u_light_space_matrix);
    gl_Position = (_207 * spvWorkaroundRowMajor(PbrVertexParams.u_view)) * spvWorkaroundRowMajor(PbrVertexParams.u_proj);
}

