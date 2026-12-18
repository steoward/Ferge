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
    vec4 _72 = vec4(in_var_POSITION, 1.0);
    vec3 _282;
    vec3 _283;
    vec3 _284;
    vec4 _285;
    if (GeometryVertexParams.u_is_skinned == 1)
    {
        bool _81 = GeometryVertexParams.u_use_bone_texture == 1;
        int _82 = _81 ? 255 : 63;
        float _90;
        if (in_var_BLENDINDICES.x > 0.0)
        {
            float _88 = float(_82);
            _90 = isnan(_88) ? in_var_BLENDINDICES.x : (isnan(in_var_BLENDINDICES.x) ? _88 : min(in_var_BLENDINDICES.x, _88));
        }
        else
        {
            _90 = 0.0;
        }
        int _91 = int(_90);
        float _99;
        if (in_var_BLENDINDICES.y > 0.0)
        {
            float _97 = float(_82);
            _99 = isnan(_97) ? in_var_BLENDINDICES.y : (isnan(in_var_BLENDINDICES.y) ? _97 : min(in_var_BLENDINDICES.y, _97));
        }
        else
        {
            _99 = 0.0;
        }
        int _100 = int(_99);
        float _108;
        if (in_var_BLENDINDICES.z > 0.0)
        {
            float _106 = float(_82);
            _108 = isnan(_106) ? in_var_BLENDINDICES.z : (isnan(in_var_BLENDINDICES.z) ? _106 : min(in_var_BLENDINDICES.z, _106));
        }
        else
        {
            _108 = 0.0;
        }
        int _109 = int(_108);
        float _117;
        if (in_var_BLENDINDICES.w > 0.0)
        {
            float _115 = float(_82);
            _117 = isnan(_115) ? in_var_BLENDINDICES.w : (isnan(in_var_BLENDINDICES.w) ? _115 : min(in_var_BLENDINDICES.w, _115));
        }
        else
        {
            _117 = 0.0;
        }
        int _118 = int(_117);
        float _120 = isnan(0.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 0.0 : max(in_var_BLENDWEIGHT.x, 0.0));
        float _122 = isnan(0.0) ? in_var_BLENDWEIGHT.y : (isnan(in_var_BLENDWEIGHT.y) ? 0.0 : max(in_var_BLENDWEIGHT.y, 0.0));
        float _124 = isnan(0.0) ? in_var_BLENDWEIGHT.z : (isnan(in_var_BLENDWEIGHT.z) ? 0.0 : max(in_var_BLENDWEIGHT.z, 0.0));
        float _126 = isnan(0.0) ? in_var_BLENDWEIGHT.w : (isnan(in_var_BLENDWEIGHT.w) ? 0.0 : max(in_var_BLENDWEIGHT.w, 0.0));
        vec3 _278;
        vec3 _279;
        vec3 _280;
        vec4 _281;
        if ((((_120 + _122) + _124) + _126) > 0.0)
        {
            mat4 _158;
            do
            {
                if (_81)
                {
                    _158 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _91, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _91, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _91, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _91, 0).xy, 0)));
                    break;
                }
                _158 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_91, 0, 63)]);
                break;
            } while(false);
            mat4 _159 = _158 * _120;
            mat4 _185;
            do
            {
                if (_81)
                {
                    _185 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _100, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _100, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _100, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _100, 0).xy, 0)));
                    break;
                }
                _185 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_100, 0, 63)]);
                break;
            } while(false);
            mat4 _186 = _185 * _122;
            mat4 _224;
            do
            {
                if (_81)
                {
                    _224 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _109, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _109, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _109, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _109, 0).xy, 0)));
                    break;
                }
                _224 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_109, 0, 63)]);
                break;
            } while(false);
            mat4 _225 = _224 * _124;
            mat4 _259;
            do
            {
                if (_81)
                {
                    _259 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _118, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _118, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _118, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _118, 0).xy, 0)));
                    break;
                }
                _259 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_118, 0, 63)]);
                break;
            } while(false);
            mat4 _260 = _259 * _126;
            vec4 _262 = ((_159[0] + _186[0]) + _225[0]) + _260[0];
            vec4 _264 = ((_159[1] + _186[1]) + _225[1]) + _260[1];
            vec4 _266 = ((_159[2] + _186[2]) + _225[2]) + _260[2];
            mat3 _274 = mat3(_262.xyz, _264.xyz, _266.xyz);
            _278 = in_var_BITANGENT * _274;
            _279 = in_var_TANGENT.xyz * _274;
            _280 = in_var_NORMAL * _274;
            _281 = _72 * mat4(_262, _264, _266, ((_159[3] + _186[3]) + _225[3]) + _260[3]);
        }
        else
        {
            _278 = in_var_BITANGENT;
            _279 = in_var_TANGENT.xyz;
            _280 = in_var_NORMAL;
            _281 = _72;
        }
        _282 = _278;
        _283 = _279;
        _284 = _280;
        _285 = _281;
    }
    else
    {
        _282 = in_var_BITANGENT;
        _283 = in_var_TANGENT.xyz;
        _284 = in_var_NORMAL;
        _285 = _72;
    }
    mat3 _298 = mat3(spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[0].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[1].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[2].xyz);
    out_var_TEXCOORD0 = (_285 * spvWorkaroundRowMajor(GeometryVertexParams.u_model)).xyz;
    out_var_TEXCOORD1 = _284 * _298;
    out_var_TEXCOORD2 = in_var_COLOR;
    out_var_TEXCOORD3 = in_var_TEXCOORD0;
    out_var_TEXCOORD4 = _283 * _298;
    out_var_TEXCOORD5 = _282 * _298;
    out_var_TEXCOORD6 = _285 * (spvWorkaroundRowMajor(GeometryVertexParams.u_model) * spvWorkaroundRowMajor(GeometryVertexParams.u_prev_view_proj));
    gl_Position = _285 * (spvWorkaroundRowMajor(GeometryVertexParams.u_model) * spvWorkaroundRowMajor(GeometryVertexParams.u_mvp));
}

