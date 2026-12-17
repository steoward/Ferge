#version 450

layout(binding = 0, std140) uniform type_TaaParams
{
    layout(row_major) mat4 u_prev_view_proj;
    vec2 u_inv_resolution;
    float u_history_weight;
} TaaParams;

uniform sampler2D SPIRV_Cross_Combinedu_positionu_position_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_currentu_current_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_prev_positionu_prev_position_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_historyu_history_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target0;
layout(location = 1) out vec4 out_var_SV_Target1;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    vec4 _58 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0);
    vec4 _62 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0);
    vec3 _63 = _62.xyz;
    bool _71;
    if (all(equal(_63, _63)))
    {
        _71 = all(lessThan(abs(_63), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _71 = false;
    }
    vec3 _76;
    if (_71)
    {
        _76 = clamp(_63, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _76 = vec3(0.0);
    }
    vec3 _78;
    vec3 _81;
    _78 = _76;
    _81 = _76;
    vec3 _79;
    vec3 _82;
    for (int _83 = -1; _83 <= 1; _78 = _79, _81 = _82, _83++)
    {
        _79 = _78;
        _82 = _81;
        vec3 _89;
        vec3 _91;
        for (int _92 = -1; _92 <= 1; _79 = _89, _82 = _91, _92++)
        {
            vec4 _107 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0 + (vec2(float(_92), float(_83)) * TaaParams.u_inv_resolution));
            vec3 _108 = _107.xyz;
            bool _116;
            if (all(equal(_108, _108)))
            {
                _116 = all(lessThan(abs(_108), vec3(1000000015047466219876688855040.0)));
            }
            else
            {
                _116 = false;
            }
            vec3 _121;
            if (_116)
            {
                _121 = clamp(_108, vec3(0.0), vec3(60000.0));
            }
            else
            {
                _121 = _76;
            }
            _91 = mix(mix(min(_82, _121), _121, isnan(_82)), _82, isnan(_121));
            _89 = mix(mix(max(_79, _121), _121, isnan(_79)), _79, isnan(_121));
        }
    }
    float _122 = _58.w;
    bool _129;
    if (_122 >= 0.5)
    {
        _129 = TaaParams.u_history_weight > 0.0;
    }
    else
    {
        _129 = false;
    }
    bool _141;
    if (_129)
    {
        vec3 _132 = _58.xyz;
        bool _140;
        if (all(equal(_132, _132)))
        {
            _140 = all(lessThan(abs(_132), vec3(1000000015047466219876688855040.0)));
        }
        else
        {
            _140 = false;
        }
        _141 = _140;
    }
    else
    {
        _141 = false;
    }
    vec3 _234;
    if (_141)
    {
        vec4 _151 = vec4(_58.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
        float _152 = _151.w;
        vec3 _233;
        if (_152 > 0.0)
        {
            vec2 _160 = ((_151.xy / vec2(_152)) * 0.5) + vec2(0.5);
            float _161 = _160.x;
            bool _166;
            if (_161 >= 0.0)
            {
                _166 = _161 <= 1.0;
            }
            else
            {
                _166 = false;
            }
            bool _171;
            if (_166)
            {
                _171 = _160.y >= 0.0;
            }
            else
            {
                _171 = false;
            }
            bool _176;
            if (_171)
            {
                _176 = _160.y <= 1.0;
            }
            else
            {
                _176 = false;
            }
            vec3 _232;
            if (_176)
            {
                vec4 _182 = texture(SPIRV_Cross_Combinedu_prev_positionu_prev_position_sampler, _160);
                float _183 = 0.0199999995529651641845703125 * _152;
                bool _198;
                if (_182.w >= 0.5)
                {
                    vec3 _189 = _182.xyz;
                    bool _197;
                    if (all(equal(_189, _189)))
                    {
                        _197 = all(lessThan(abs(_189), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _197 = false;
                    }
                    _198 = _197;
                }
                else
                {
                    _198 = false;
                }
                bool _205;
                if (_198)
                {
                    _205 = length(_182.xyz - _58.xyz) <= (isnan(_183) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _183 : max(0.0500000007450580596923828125, _183)));
                }
                else
                {
                    _205 = false;
                }
                vec3 _231;
                if (_205)
                {
                    vec4 _211 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, _160);
                    vec3 _212 = _211.xyz;
                    bool _220;
                    if (all(equal(_212, _212)))
                    {
                        _220 = all(lessThan(abs(_212), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _220 = false;
                    }
                    vec3 _225;
                    if (_220)
                    {
                        _225 = clamp(_212, vec3(0.0), vec3(60000.0));
                    }
                    else
                    {
                        _225 = _76;
                    }
                    _231 = mix(_76, clamp(_225, _81, _78), vec3(TaaParams.u_history_weight));
                }
                else
                {
                    _231 = _76;
                }
                _232 = _231;
            }
            else
            {
                _232 = _76;
            }
            _233 = _232;
        }
        else
        {
            _233 = _76;
        }
        _234 = _233;
    }
    else
    {
        _234 = _76;
    }
    bool _242;
    if (all(equal(_234, _234)))
    {
        _242 = all(lessThan(abs(_234), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _242 = false;
    }
    vec3 _247;
    if (_242)
    {
        _247 = clamp(_234, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _247 = _76;
    }
    vec3 _253 = _58.xyz;
    bool _261;
    if (all(equal(_253, _253)))
    {
        _261 = all(lessThan(abs(_253), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _261 = false;
    }
    vec3 _266;
    if (_261)
    {
        _266 = clamp(_253, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _266 = vec3(0.0);
    }
    out_var_SV_Target0 = vec4(_247, _62.w);
    out_var_SV_Target1 = vec4(_266, _122);
}

