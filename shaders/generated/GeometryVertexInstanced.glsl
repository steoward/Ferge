#version 450

layout(binding = 0, std140) uniform type_GeometryVertexParams
{
    int u_has_previous_instance;
    layout(row_major) mat4 u_mvp;
    layout(row_major) mat4 u_model;
    layout(row_major) mat4 u_prev_view_proj;
    layout(row_major) mat4 u_normal_matrix;
    int u_is_skinned;
    layout(row_major) mat4 u_bones[64];
    int u_use_bone_texture;
} GeometryVertexParams;

uniform sampler2D SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler;

layout(location = 0) in vec3 in_var_POSITION;
layout(location = 1) in vec3 in_var_NORMAL;
layout(location = 2) in vec4 in_var_COLOR;
layout(location = 3) in vec2 in_var_TEXCOORD0;
layout(location = 4) in vec4 in_var_TANGENT;
layout(location = 5) in vec3 in_var_BITANGENT;
layout(location = 7) in vec4 in_var_BLENDWEIGHT;
layout(location = 8) in vec4 in_var_BLENDINDICES;
layout(location = 9) in vec4 in_var_INSTANCE0;
layout(location = 10) in vec4 in_var_INSTANCE1;
layout(location = 11) in vec4 in_var_INSTANCE2;
layout(location = 12) in vec4 in_var_INSTANCE3;
layout(location = 6) in vec4 in_var_PREVINSTANCE0;
layout(location = 13) in vec4 in_var_PREVINSTANCE1;
layout(location = 14) in vec4 in_var_PREVINSTANCE2;
layout(location = 15) in vec4 in_var_PREVINSTANCE3;
layout(location = 0) out vec3 out_var_TEXCOORD0;
layout(location = 1) out vec3 out_var_TEXCOORD1;
layout(location = 2) out vec4 out_var_TEXCOORD2;
layout(location = 3) out vec2 out_var_TEXCOORD3;
layout(location = 4) out vec3 out_var_TEXCOORD4;
layout(location = 5) out vec3 out_var_TEXCOORD5;
layout(location = 6) out vec4 out_var_TEXCOORD6;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    vec4 _95 = vec4(in_var_POSITION, 1.0);
    vec4 _420;
    vec3 _421;
    vec3 _422;
    vec3 _423;
    vec4 _424;
    if (GeometryVertexParams.u_is_skinned != 0)
    {
        bool _104 = GeometryVertexParams.u_use_bone_texture == 1;
        int _105 = _104 ? 255 : 63;
        float _113;
        if (in_var_BLENDINDICES.x > 0.0)
        {
            float _111 = float(_105);
            _113 = isnan(_111) ? in_var_BLENDINDICES.x : (isnan(in_var_BLENDINDICES.x) ? _111 : min(in_var_BLENDINDICES.x, _111));
        }
        else
        {
            _113 = 0.0;
        }
        int _114 = int(_113);
        float _122;
        if (in_var_BLENDINDICES.y > 0.0)
        {
            float _120 = float(_105);
            _122 = isnan(_120) ? in_var_BLENDINDICES.y : (isnan(in_var_BLENDINDICES.y) ? _120 : min(in_var_BLENDINDICES.y, _120));
        }
        else
        {
            _122 = 0.0;
        }
        int _123 = int(_122);
        float _131;
        if (in_var_BLENDINDICES.z > 0.0)
        {
            float _129 = float(_105);
            _131 = isnan(_129) ? in_var_BLENDINDICES.z : (isnan(in_var_BLENDINDICES.z) ? _129 : min(in_var_BLENDINDICES.z, _129));
        }
        else
        {
            _131 = 0.0;
        }
        int _132 = int(_131);
        float _140;
        if (in_var_BLENDINDICES.w > 0.0)
        {
            float _138 = float(_105);
            _140 = isnan(_138) ? in_var_BLENDINDICES.w : (isnan(in_var_BLENDINDICES.w) ? _138 : min(in_var_BLENDINDICES.w, _138));
        }
        else
        {
            _140 = 0.0;
        }
        int _141 = int(_140);
        float _143 = isnan(0.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 0.0 : max(in_var_BLENDWEIGHT.x, 0.0));
        float _145 = isnan(0.0) ? in_var_BLENDWEIGHT.y : (isnan(in_var_BLENDWEIGHT.y) ? 0.0 : max(in_var_BLENDWEIGHT.y, 0.0));
        float _147 = isnan(0.0) ? in_var_BLENDWEIGHT.z : (isnan(in_var_BLENDWEIGHT.z) ? 0.0 : max(in_var_BLENDWEIGHT.z, 0.0));
        float _149 = isnan(0.0) ? in_var_BLENDWEIGHT.w : (isnan(in_var_BLENDWEIGHT.w) ? 0.0 : max(in_var_BLENDWEIGHT.w, 0.0));
        vec4 _415;
        vec3 _416;
        vec3 _417;
        vec3 _418;
        vec4 _419;
        if ((((_143 + _145) + _147) + _149) > 0.0)
        {
            mat4 _181;
            do
            {
                if (_104)
                {
                    _181 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _114, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _114, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _114, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _114, 0).xy, 0)));
                    break;
                }
                _181 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_114, 0, 63)]);
                break;
            } while(false);
            mat4 _182 = _181 * _143;
            mat4 _208;
            do
            {
                if (_104)
                {
                    _208 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _123, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _123, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _123, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _123, 0).xy, 0)));
                    break;
                }
                _208 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_123, 0, 63)]);
                break;
            } while(false);
            mat4 _209 = _208 * _145;
            mat4 _247;
            do
            {
                if (_104)
                {
                    _247 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _132, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _132, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _132, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _132, 0).xy, 0)));
                    break;
                }
                _247 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_132, 0, 63)]);
                break;
            } while(false);
            mat4 _248 = _247 * _147;
            mat4 _282;
            do
            {
                if (_104)
                {
                    _282 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _141, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _141, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _141, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _141, 0).xy, 0)));
                    break;
                }
                _282 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_141, 0, 63)]);
                break;
            } while(false);
            mat4 _283 = _282 * _149;
            vec4 _285 = ((_182[0] + _209[0]) + _248[0]) + _283[0];
            vec4 _287 = ((_182[1] + _209[1]) + _248[1]) + _283[1];
            vec4 _289 = ((_182[2] + _209[2]) + _248[2]) + _283[2];
            mat3 _297 = mat3(_285.xyz, _287.xyz, _289.xyz);
            vec4 _414;
            if (GeometryVertexParams.u_is_skinned == 2)
            {
                int _304 = _114 + 256;
                mat4 _323 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _304, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _304, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _304, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _304, 0).xy, 0))) * _143;
                int _324 = _123 + 256;
                mat4 _343 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _324, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _324, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _324, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _324, 0).xy, 0))) * _145;
                int _356 = _132 + 256;
                mat4 _375 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _356, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _356, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _356, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _356, 0).xy, 0))) * _147;
                int _384 = _141 + 256;
                mat4 _403 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _384, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _384, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _384, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _384, 0).xy, 0))) * _149;
                _414 = _95 * mat4(((_323[0] + _343[0]) + _375[0]) + _403[0], ((_323[1] + _343[1]) + _375[1]) + _403[1], ((_323[2] + _343[2]) + _375[2]) + _403[2], ((_323[3] + _343[3]) + _375[3]) + _403[3]);
            }
            else
            {
                _414 = _95;
            }
            _415 = _414;
            _416 = in_var_BITANGENT * _297;
            _417 = in_var_TANGENT.xyz * _297;
            _418 = in_var_NORMAL * _297;
            _419 = _95 * mat4(_285, _287, _289, ((_182[3] + _209[3]) + _248[3]) + _283[3]);
        }
        else
        {
            _415 = _95;
            _416 = in_var_BITANGENT;
            _417 = in_var_TANGENT.xyz;
            _418 = in_var_NORMAL;
            _419 = _95;
        }
        _420 = _415;
        _421 = _416;
        _422 = _417;
        _423 = _418;
        _424 = _419;
    }
    else
    {
        _420 = _95;
        _421 = in_var_BITANGENT;
        _422 = in_var_TANGENT.xyz;
        _423 = in_var_NORMAL;
        _424 = _95;
    }
    mat4 _426 = transpose(mat4(in_var_INSTANCE0, in_var_INSTANCE1, in_var_INSTANCE2, in_var_INSTANCE3));
    mat3 _472;
    do
    {
        mat3 _450 = transpose(mat3(_426[0].xyz, _426[1].xyz, _426[2].xyz));
        vec3 _451 = _450[1];
        vec3 _452 = _450[2];
        vec3 _453 = cross(_451, _452);
        vec3 _454 = _450[0];
        float _457 = dot(_454, _453);
        if (abs(_457) < 9.9999999392252902907785028219223e-09)
        {
            _472 = mat3(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0));
            break;
        }
        mat3 _463 = transpose(mat3(_453, cross(_452, _454), cross(_454, _451)));
        vec3 _464 = vec3(_457);
        _472 = mat3(_463[0] / _464, _463[1] / _464, _463[2] / _464);
        break;
    } while(false);
    mat3 _473 = _472 * mat3(spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[0].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[1].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[2].xyz);
    mat4 _489;
    if (GeometryVertexParams.u_has_previous_instance == 1)
    {
        _489 = transpose(mat4(in_var_PREVINSTANCE0, in_var_PREVINSTANCE1, in_var_PREVINSTANCE2, in_var_PREVINSTANCE3));
    }
    else
    {
        _489 = _426;
    }
    out_var_TEXCOORD0 = (_424 * (_426 * spvWorkaroundRowMajor(GeometryVertexParams.u_model))).xyz;
    out_var_TEXCOORD1 = _423 * _473;
    out_var_TEXCOORD2 = in_var_COLOR;
    out_var_TEXCOORD3 = in_var_TEXCOORD0;
    out_var_TEXCOORD4 = _422 * _473;
    out_var_TEXCOORD5 = _421 * _473;
    out_var_TEXCOORD6 = _420 * (_489 * spvWorkaroundRowMajor(GeometryVertexParams.u_prev_view_proj));
    gl_Position = _424 * (_426 * (spvWorkaroundRowMajor(GeometryVertexParams.u_model) * spvWorkaroundRowMajor(GeometryVertexParams.u_mvp)));
}

