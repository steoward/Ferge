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
    vec4 _398;
    vec3 _399;
    vec3 _400;
    vec3 _401;
    vec4 _402;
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
        float _121 = isnan(0.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 0.0 : max(in_var_BLENDWEIGHT.x, 0.0));
        float _123 = isnan(0.0) ? in_var_BLENDWEIGHT.y : (isnan(in_var_BLENDWEIGHT.y) ? 0.0 : max(in_var_BLENDWEIGHT.y, 0.0));
        float _125 = isnan(0.0) ? in_var_BLENDWEIGHT.z : (isnan(in_var_BLENDWEIGHT.z) ? 0.0 : max(in_var_BLENDWEIGHT.z, 0.0));
        float _127 = isnan(0.0) ? in_var_BLENDWEIGHT.w : (isnan(in_var_BLENDWEIGHT.w) ? 0.0 : max(in_var_BLENDWEIGHT.w, 0.0));
        vec4 _393;
        vec3 _394;
        vec3 _395;
        vec3 _396;
        vec4 _397;
        if ((((_121 + _123) + _125) + _127) > 0.0)
        {
            mat4 _159;
            do
            {
                if (_82)
                {
                    _159 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _92, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _92, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _92, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _92, 0).xy, 0)));
                    break;
                }
                _159 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_92, 0, 63)]);
                break;
            } while(false);
            mat4 _160 = _159 * _121;
            mat4 _186;
            do
            {
                if (_82)
                {
                    _186 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _101, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _101, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _101, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _101, 0).xy, 0)));
                    break;
                }
                _186 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_101, 0, 63)]);
                break;
            } while(false);
            mat4 _187 = _186 * _123;
            mat4 _225;
            do
            {
                if (_82)
                {
                    _225 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _110, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _110, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _110, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _110, 0).xy, 0)));
                    break;
                }
                _225 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_110, 0, 63)]);
                break;
            } while(false);
            mat4 _226 = _225 * _125;
            mat4 _260;
            do
            {
                if (_82)
                {
                    _260 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _119, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _119, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _119, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _119, 0).xy, 0)));
                    break;
                }
                _260 = spvWorkaroundRowMajor(GeometryVertexParams.u_bones[clamp(_119, 0, 63)]);
                break;
            } while(false);
            mat4 _261 = _260 * _127;
            vec4 _263 = ((_160[0] + _187[0]) + _226[0]) + _261[0];
            vec4 _265 = ((_160[1] + _187[1]) + _226[1]) + _261[1];
            vec4 _267 = ((_160[2] + _187[2]) + _226[2]) + _261[2];
            mat3 _275 = mat3(_263.xyz, _265.xyz, _267.xyz);
            vec4 _392;
            if (GeometryVertexParams.u_is_skinned == 2)
            {
                int _282 = _92 + 256;
                mat4 _301 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _282, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _282, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _282, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _282, 0).xy, 0))) * _121;
                int _302 = _101 + 256;
                mat4 _321 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _302, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _302, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _302, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _302, 0).xy, 0))) * _123;
                int _334 = _110 + 256;
                mat4 _353 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _334, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _334, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _334, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _334, 0).xy, 0))) * _125;
                int _362 = _119 + 256;
                mat4 _381 = transpose(mat4(texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(0, _362, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(1, _362, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(2, _362, 0).xy, 0), texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec3(3, _362, 0).xy, 0))) * _127;
                _392 = _73 * mat4(((_301[0] + _321[0]) + _353[0]) + _381[0], ((_301[1] + _321[1]) + _353[1]) + _381[1], ((_301[2] + _321[2]) + _353[2]) + _381[2], ((_301[3] + _321[3]) + _353[3]) + _381[3]);
            }
            else
            {
                _392 = _73;
            }
            _393 = _392;
            _394 = in_var_BITANGENT * _275;
            _395 = in_var_TANGENT.xyz * _275;
            _396 = in_var_NORMAL * _275;
            _397 = _73 * mat4(_263, _265, _267, ((_160[3] + _187[3]) + _226[3]) + _261[3]);
        }
        else
        {
            _393 = _73;
            _394 = in_var_BITANGENT;
            _395 = in_var_TANGENT.xyz;
            _396 = in_var_NORMAL;
            _397 = _73;
        }
        _398 = _393;
        _399 = _394;
        _400 = _395;
        _401 = _396;
        _402 = _397;
    }
    else
    {
        _398 = _73;
        _399 = in_var_BITANGENT;
        _400 = in_var_TANGENT.xyz;
        _401 = in_var_NORMAL;
        _402 = _73;
    }
    mat3 _415 = mat3(spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[0].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[1].xyz, spvWorkaroundRowMajor(GeometryVertexParams.u_normal_matrix)[2].xyz);
    out_var_TEXCOORD0 = (_402 * spvWorkaroundRowMajor(GeometryVertexParams.u_model)).xyz;
    out_var_TEXCOORD1 = _401 * _415;
    out_var_TEXCOORD2 = in_var_COLOR;
    out_var_TEXCOORD3 = in_var_TEXCOORD0;
    out_var_TEXCOORD4 = _400 * _415;
    out_var_TEXCOORD5 = _399 * _415;
    out_var_TEXCOORD6 = _398 * spvWorkaroundRowMajor(GeometryVertexParams.u_prev_view_proj);
    gl_Position = _402 * (spvWorkaroundRowMajor(GeometryVertexParams.u_model) * spvWorkaroundRowMajor(GeometryVertexParams.u_mvp));
}

