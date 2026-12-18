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
    vec4 _444;
    vec3 _445;
    vec3 _446;
    vec3 _447;
    vec4 _448;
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
        float _148;
        if (in_var_BLENDWEIGHT.x > 0.0)
        {
            _148 = isnan(1.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 1.0 : min(in_var_BLENDWEIGHT.x, 1.0));
        }
        else
        {
            _148 = 0.0;
        }
        float _155;
        if (in_var_BLENDWEIGHT.y > 0.0)
        {
            _155 = isnan(1.0) ? in_var_BLENDWEIGHT.y : (isnan(in_var_BLENDWEIGHT.y) ? 1.0 : min(in_var_BLENDWEIGHT.y, 1.0));
        }
        else
        {
            _155 = 0.0;
        }
        float _162;
        if (in_var_BLENDWEIGHT.z > 0.0)
        {
            _162 = isnan(1.0) ? in_var_BLENDWEIGHT.z : (isnan(in_var_BLENDWEIGHT.z) ? 1.0 : min(in_var_BLENDWEIGHT.z, 1.0));
        }
        else
        {
            _162 = 0.0;
        }
        float _169;
        if (in_var_BLENDWEIGHT.w > 0.0)
        {
            _169 = isnan(1.0) ? in_var_BLENDWEIGHT.w : (isnan(in_var_BLENDWEIGHT.w) ? 1.0 : min(in_var_BLENDWEIGHT.w, 1.0));
        }
        else
        {
            _169 = 0.0;
        }
        float _172 = ((_148 + _155) + _162) + _169;
        vec4 _439;
        vec3 _440;
        vec3 _441;
        vec3 _442;
        vec4 _443;
        if (_172 > 0.0)
        {
            float _176 = _148 / _172;
            float _177 = _155 / _172;
            float _178 = _162 / _172;
            float _179 = _169 / _172;
            mat4 _205;
            do
            {
                if (_104)
                {
                    _205 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _114, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _114, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _114, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _114, 0).xy, 0)));
                    break;
                }
                _205 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_114, 0, 63)]);
                break;
            } while(false);
            mat4 _206 = _205 * _176;
            mat4 _232;
            do
            {
                if (_104)
                {
                    _232 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _123, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _123, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _123, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _123, 0).xy, 0)));
                    break;
                }
                _232 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_123, 0, 63)]);
                break;
            } while(false);
            mat4 _233 = _232 * _177;
            mat4 _271;
            do
            {
                if (_104)
                {
                    _271 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _132, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _132, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _132, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _132, 0).xy, 0)));
                    break;
                }
                _271 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_132, 0, 63)]);
                break;
            } while(false);
            mat4 _272 = _271 * _178;
            mat4 _306;
            do
            {
                if (_104)
                {
                    _306 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _141, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _141, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _141, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _141, 0).xy, 0)));
                    break;
                }
                _306 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_141, 0, 63)]);
                break;
            } while(false);
            mat4 _307 = _306 * _179;
            vec4 _309 = ((_206[0] + _233[0]) + _272[0]) + _307[0];
            vec4 _311 = ((_206[1] + _233[1]) + _272[1]) + _307[1];
            vec4 _313 = ((_206[2] + _233[2]) + _272[2]) + _307[2];
            mat3 _321 = mat3(_309.xyz, _311.xyz, _313.xyz);
            vec4 _438;
            if (GeometryVertexParams.u_is_skinned == 2)
            {
                int _328 = _114 + 256;
                mat4 _347 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _328, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _328, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _328, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _328, 0).xy, 0))) * _176;
                int _348 = _123 + 256;
                mat4 _367 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _348, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _348, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _348, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _348, 0).xy, 0))) * _177;
                int _380 = _132 + 256;
                mat4 _399 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _380, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _380, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _380, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _380, 0).xy, 0))) * _178;
                int _408 = _141 + 256;
                mat4 _427 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _408, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _408, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _408, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _408, 0).xy, 0))) * _179;
                _438 = _95 * mat4(((_347[0] + _367[0]) + _399[0]) + _427[0], ((_347[1] + _367[1]) + _399[1]) + _427[1], ((_347[2] + _367[2]) + _399[2]) + _427[2], ((_347[3] + _367[3]) + _399[3]) + _427[3]);
            }
            else
            {
                _438 = _95;
            }
            _439 = _438;
            _440 = in_var_BITANGENT * _321;
            _441 = in_var_TANGENT.xyz * _321;
            _442 = in_var_NORMAL * _321;
            _443 = _95 * mat4(_309, _311, _313, ((_206[3] + _233[3]) + _272[3]) + _307[3]);
        }
        else
        {
            _439 = _95;
            _440 = in_var_BITANGENT;
            _441 = in_var_TANGENT.xyz;
            _442 = in_var_NORMAL;
            _443 = _95;
        }
        _444 = _439;
        _445 = _440;
        _446 = _441;
        _447 = _442;
        _448 = _443;
    }
    else
    {
        _444 = _95;
        _445 = in_var_BITANGENT;
        _446 = in_var_TANGENT.xyz;
        _447 = in_var_NORMAL;
        _448 = _95;
    }
    mat4 _450 = transpose(mat4(in_var_INSTANCE0, in_var_INSTANCE1, in_var_INSTANCE2, in_var_INSTANCE3));
    mat3 _496;
    do
    {
        mat3 _474 = transpose(mat3(_450[0].xyz, _450[1].xyz, _450[2].xyz));
        vec3 _475 = _474[1];
        vec3 _476 = _474[2];
        vec3 _477 = cross(_475, _476);
        vec3 _478 = _474[0];
        float _481 = dot(_478, _477);
        if (abs(_481) < 9.9999999392252902907785028219223e-09)
        {
            _496 = mat3(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0));
            break;
        }
        mat3 _487 = transpose(mat3(_477, cross(_476, _478), cross(_478, _475)));
        vec3 _488 = vec3(_481);
        _496 = mat3(_487[0] / _488, _487[1] / _488, _487[2] / _488);
        break;
    } while(false);
    mat3 _497 = _496 * mat3(spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[0].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[1].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[2].xyz);
    mat4 _513;
    if (GeometryVertexParams.u_has_previous_instance == 1)
    {
        _513 = transpose(mat4(in_var_PREVINSTANCE0, in_var_PREVINSTANCE1, in_var_PREVINSTANCE2, in_var_PREVINSTANCE3));
    }
    else
    {
        _513 = _450;
    }
    out_var_TEXCOORD0 = (_448 * (_450 * spvWorkaroundRowMajor(GeometryVertexParams.u_model))).xyz;
    out_var_TEXCOORD1 = _447 * _497;
    out_var_TEXCOORD2 = in_var_COLOR;
    out_var_TEXCOORD3 = in_var_TEXCOORD0;
    out_var_TEXCOORD4 = _446 * _497;
    out_var_TEXCOORD5 = _445 * _497;
    out_var_TEXCOORD6 = _444 * (_513 * spvWorkaroundRowMajor(GeometryVertexParams.u_prev_view_proj));
    gl_Position = _448 * (_450 * (spvWorkaroundRowMajor(GeometryVertexParams.u_model) * spvWorkaroundRowMajor(GeometryVertexParams.u_mvp)));
}

