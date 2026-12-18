#version 450

layout(binding = 0, std140) uniform type_GeometryVertexParams
{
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
    vec4 _73 = vec4(in_var_POSITION, 1.0);
    vec4 _422;
    vec3 _423;
    vec3 _424;
    vec3 _425;
    vec4 _426;
    if (GeometryVertexParams.u_is_skinned != 0)
    {
        bool _82 = GeometryVertexParams.u_use_bone_texture == 1;
        int _83 = _82 ? 255 : 63;
        float _91;
        if (in_var_BLENDINDICES.x > 0.0)
        {
            float _89 = float(_83);
            _91 = isnan(_89) ? in_var_BLENDINDICES.x : (isnan(in_var_BLENDINDICES.x) ? _89 : min(in_var_BLENDINDICES.x, _89));
        }
        else
        {
            _91 = 0.0;
        }
        int _92 = int(_91);
        float _100;
        if (in_var_BLENDINDICES.y > 0.0)
        {
            float _98 = float(_83);
            _100 = isnan(_98) ? in_var_BLENDINDICES.y : (isnan(in_var_BLENDINDICES.y) ? _98 : min(in_var_BLENDINDICES.y, _98));
        }
        else
        {
            _100 = 0.0;
        }
        int _101 = int(_100);
        float _109;
        if (in_var_BLENDINDICES.z > 0.0)
        {
            float _107 = float(_83);
            _109 = isnan(_107) ? in_var_BLENDINDICES.z : (isnan(in_var_BLENDINDICES.z) ? _107 : min(in_var_BLENDINDICES.z, _107));
        }
        else
        {
            _109 = 0.0;
        }
        int _110 = int(_109);
        float _118;
        if (in_var_BLENDINDICES.w > 0.0)
        {
            float _116 = float(_83);
            _118 = isnan(_116) ? in_var_BLENDINDICES.w : (isnan(in_var_BLENDINDICES.w) ? _116 : min(in_var_BLENDINDICES.w, _116));
        }
        else
        {
            _118 = 0.0;
        }
        int _119 = int(_118);
        float _126;
        if (in_var_BLENDWEIGHT.x > 0.0)
        {
            _126 = isnan(1.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 1.0 : min(in_var_BLENDWEIGHT.x, 1.0));
        }
        else
        {
            _126 = 0.0;
        }
        float _133;
        if (in_var_BLENDWEIGHT.y > 0.0)
        {
            _133 = isnan(1.0) ? in_var_BLENDWEIGHT.y : (isnan(in_var_BLENDWEIGHT.y) ? 1.0 : min(in_var_BLENDWEIGHT.y, 1.0));
        }
        else
        {
            _133 = 0.0;
        }
        float _140;
        if (in_var_BLENDWEIGHT.z > 0.0)
        {
            _140 = isnan(1.0) ? in_var_BLENDWEIGHT.z : (isnan(in_var_BLENDWEIGHT.z) ? 1.0 : min(in_var_BLENDWEIGHT.z, 1.0));
        }
        else
        {
            _140 = 0.0;
        }
        float _147;
        if (in_var_BLENDWEIGHT.w > 0.0)
        {
            _147 = isnan(1.0) ? in_var_BLENDWEIGHT.w : (isnan(in_var_BLENDWEIGHT.w) ? 1.0 : min(in_var_BLENDWEIGHT.w, 1.0));
        }
        else
        {
            _147 = 0.0;
        }
        float _150 = ((_126 + _133) + _140) + _147;
        vec4 _417;
        vec3 _418;
        vec3 _419;
        vec3 _420;
        vec4 _421;
        if (_150 > 0.0)
        {
            float _154 = _126 / _150;
            float _155 = _133 / _150;
            float _156 = _140 / _150;
            float _157 = _147 / _150;
            mat4 _183;
            do
            {
                if (_82)
                {
                    _183 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _92, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _92, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _92, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _92, 0).xy, 0)));
                    break;
                }
                _183 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_92, 0, 63)]);
                break;
            } while(false);
            mat4 _184 = _183 * _154;
            mat4 _210;
            do
            {
                if (_82)
                {
                    _210 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _101, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _101, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _101, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _101, 0).xy, 0)));
                    break;
                }
                _210 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_101, 0, 63)]);
                break;
            } while(false);
            mat4 _211 = _210 * _155;
            mat4 _249;
            do
            {
                if (_82)
                {
                    _249 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _110, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _110, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _110, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _110, 0).xy, 0)));
                    break;
                }
                _249 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_110, 0, 63)]);
                break;
            } while(false);
            mat4 _250 = _249 * _156;
            mat4 _284;
            do
            {
                if (_82)
                {
                    _284 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _119, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _119, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _119, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _119, 0).xy, 0)));
                    break;
                }
                _284 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_119, 0, 63)]);
                break;
            } while(false);
            mat4 _285 = _284 * _157;
            vec4 _287 = ((_184[0] + _211[0]) + _250[0]) + _285[0];
            vec4 _289 = ((_184[1] + _211[1]) + _250[1]) + _285[1];
            vec4 _291 = ((_184[2] + _211[2]) + _250[2]) + _285[2];
            mat3 _299 = mat3(_287.xyz, _289.xyz, _291.xyz);
            vec4 _416;
            if (GeometryVertexParams.u_is_skinned == 2)
            {
                int _306 = _92 + 256;
                mat4 _325 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _306, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _306, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _306, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _306, 0).xy, 0))) * _154;
                int _326 = _101 + 256;
                mat4 _345 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _326, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _326, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _326, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _326, 0).xy, 0))) * _155;
                int _358 = _110 + 256;
                mat4 _377 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _358, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _358, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _358, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _358, 0).xy, 0))) * _156;
                int _386 = _119 + 256;
                mat4 _405 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _386, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _386, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _386, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _386, 0).xy, 0))) * _157;
                _416 = _73 * mat4(((_325[0] + _345[0]) + _377[0]) + _405[0], ((_325[1] + _345[1]) + _377[1]) + _405[1], ((_325[2] + _345[2]) + _377[2]) + _405[2], ((_325[3] + _345[3]) + _377[3]) + _405[3]);
            }
            else
            {
                _416 = _73;
            }
            _417 = _416;
            _418 = in_var_BITANGENT * _299;
            _419 = in_var_TANGENT.xyz * _299;
            _420 = in_var_NORMAL * _299;
            _421 = _73 * mat4(_287, _289, _291, ((_184[3] + _211[3]) + _250[3]) + _285[3]);
        }
        else
        {
            _417 = _73;
            _418 = in_var_BITANGENT;
            _419 = in_var_TANGENT.xyz;
            _420 = in_var_NORMAL;
            _421 = _73;
        }
        _422 = _417;
        _423 = _418;
        _424 = _419;
        _425 = _420;
        _426 = _421;
    }
    else
    {
        _422 = _73;
        _423 = in_var_BITANGENT;
        _424 = in_var_TANGENT.xyz;
        _425 = in_var_NORMAL;
        _426 = _73;
    }
    mat3 _439 = mat3(spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[0].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[1].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[2].xyz);
    out_var_TEXCOORD0 = (_426 * spvWorkaroundRowMajor(GeometryVertexParams.u_model)).xyz;
    out_var_TEXCOORD1 = _425 * _439;
    out_var_TEXCOORD2 = in_var_COLOR;
    out_var_TEXCOORD3 = in_var_TEXCOORD0;
    out_var_TEXCOORD4 = _424 * _439;
    out_var_TEXCOORD5 = _423 * _439;
    out_var_TEXCOORD6 = _422 * spvWorkaroundRowMajor(GeometryVertexParams.u_prev_view_proj);
    gl_Position = _426 * (spvWorkaroundRowMajor(GeometryVertexParams.u_model) * spvWorkaroundRowMajor(GeometryVertexParams.u_mvp));
}

