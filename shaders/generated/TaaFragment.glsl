#version 450

layout(binding = 0, std140) uniform type_TaaParams
{
    layout(row_major) mat4 u_prev_view_proj;
    vec2 u_inv_resolution;
    float u_history_weight;
} TaaParams;

uniform sampler2D SPIRV_Cross_Combinedu_positionu_position_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_velocityu_velocity_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_currentu_current_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_prev_positionu_prev_position_sampler;
uniform sampler2DArray SPIRV_Cross_Combinedu_historyu_history_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target0;
layout(location = 1) out vec4 out_var_SV_Target1;
layout(location = 2) out vec4 out_var_SV_Target2;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    vec4 _74 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0);
    vec4 _78 = texture(SPIRV_Cross_Combinedu_velocityu_velocity_sampler, in_var_TEXCOORD0);
    vec4 _82 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0);
    vec3 _83 = _82.xyz;
    bool _91;
    if (all(equal(_83, _83)))
    {
        _91 = all(lessThan(abs(_83), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _91 = false;
    }
    vec3 _96;
    if (_91)
    {
        _96 = clamp(_83, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _96 = vec3(0.0);
    }
    vec3 _98;
    vec3 _101;
    _98 = _96;
    _101 = _96;
    vec3 _99;
    vec3 _102;
    for (int _103 = -1; _103 <= 1; _98 = _99, _101 = _102, _103++)
    {
        _99 = _98;
        _102 = _101;
        vec3 _109;
        vec3 _111;
        for (int _112 = -1; _112 <= 1; _99 = _109, _102 = _111, _112++)
        {
            vec4 _127 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0 + (vec2(float(_112), float(_103)) * TaaParams.u_inv_resolution));
            vec3 _128 = _127.xyz;
            bool _136;
            if (all(equal(_128, _128)))
            {
                _136 = all(lessThan(abs(_128), vec3(1000000015047466219876688855040.0)));
            }
            else
            {
                _136 = false;
            }
            vec3 _141;
            if (_136)
            {
                _141 = clamp(_128, vec3(0.0), vec3(60000.0));
            }
            else
            {
                _141 = _96;
            }
            _111 = mix(mix(min(_102, _141), _141, isnan(_102)), _102, isnan(_141));
            _109 = mix(mix(max(_99, _141), _141, isnan(_99)), _99, isnan(_141));
        }
    }
    float _145 = -TaaParams.u_history_weight;
    float _146 = isnan(1.0) ? _145 : (isnan(_145) ? 1.0 : max(_145, 1.0));
    float _147 = _74.w;
    bool _160;
    if (_147 >= 0.5)
    {
        vec3 _151 = _74.xyz;
        bool _159;
        if (all(equal(_151, _151)))
        {
            _159 = all(lessThan(abs(_151), vec3(1000000015047466219876688855040.0)));
        }
        else
        {
            _159 = false;
        }
        _160 = _159;
    }
    else
    {
        _160 = false;
    }
    bool _164;
    if (_160)
    {
        _164 = TaaParams.u_history_weight != 0.0;
    }
    else
    {
        _164 = false;
    }
    vec4 _457;
    vec3 _458;
    if (_164)
    {
        vec2 _167 = _78.xy;
        vec2 _171 = in_var_TEXCOORD0 + (_167 * TaaParams.u_inv_resolution);
        bool _178;
        if (_78.w >= 0.5)
        {
            _178 = all(equal(_167, _167));
        }
        else
        {
            _178 = false;
        }
        bool _184;
        if (_178)
        {
            _184 = all(lessThan(abs(_167), vec2(1000000015047466219876688855040.0)));
        }
        else
        {
            _184 = false;
        }
        bool _190 = length(TaaParams.u_prev_view_proj[3u].xyz) < 0.5;
        vec4 _197 = vec4(_74.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
        vec4 _455;
        vec3 _456;
        if (_184)
        {
            float _200 = _171.x;
            bool _205;
            if (_200 >= 0.0)
            {
                _205 = _200 <= 1.0;
            }
            else
            {
                _205 = false;
            }
            bool _210;
            if (_205)
            {
                _210 = _171.y >= 0.0;
            }
            else
            {
                _210 = false;
            }
            bool _215;
            if (_210)
            {
                _215 = _171.y <= 1.0;
            }
            else
            {
                _215 = false;
            }
            vec4 _453;
            vec3 _454;
            if (_215)
            {
                vec4 _221 = texture(SPIRV_Cross_Combinedu_prev_positionu_prev_position_sampler, _171);
                bool _235;
                if (_221.w >= 0.5)
                {
                    vec3 _226 = _221.xyz;
                    bool _234;
                    if (all(equal(_226, _226)))
                    {
                        _234 = all(lessThan(abs(_226), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _234 = false;
                    }
                    _235 = _234;
                }
                else
                {
                    _235 = false;
                }
                vec4 _241 = vec4(_221.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
                float _242 = _197.w;
                bool _249;
                if (_242 > 0.0)
                {
                    _249 = abs(_197.z) <= _242;
                }
                else
                {
                    _249 = false;
                }
                bool _394;
                if (_249)
                {
                    bool _393;
                    if (length((_171 - (((_197.xy / vec2(_242)) * 0.5) + vec2(0.5))) / TaaParams.u_inv_resolution) <= 1.0)
                    {
                        bool _266;
                        float _277;
                        do
                        {
                            _266 = !_190;
                            if (_266)
                            {
                                _277 = _242;
                                break;
                            }
                            _277 = (-(_197.z - transpose(spvWorkaroundRowMajor(TaaParams.u_prev_view_proj))[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                            break;
                        } while(false);
                        float _278 = 0.0199999995529651641845703125 * _277;
                        float _279 = isnan(_278) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _278 : max(0.0500000007450580596923828125, _278));
                        bool _317;
                        if (_190)
                        {
                            float _296;
                            do
                            {
                                if (_266)
                                {
                                    _296 = _241.w;
                                    break;
                                }
                                _296 = (-(_241.z - transpose(spvWorkaroundRowMajor(TaaParams.u_prev_view_proj))[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                break;
                            } while(false);
                            float _309;
                            do
                            {
                                if (_266)
                                {
                                    _309 = _242;
                                    break;
                                }
                                _309 = (-(_197.z - transpose(spvWorkaroundRowMajor(TaaParams.u_prev_view_proj))[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                break;
                            } while(false);
                            _317 = abs(_296 - _309) <= _279;
                        }
                        else
                        {
                            _317 = abs(_78.z - _242) <= _279;
                        }
                        bool _323;
                        if (_317 ? _235 : false)
                        {
                            _323 = distance(_221.xyz, _74.xyz) <= _279;
                        }
                        else
                        {
                            _323 = false;
                        }
                        _393 = _323;
                    }
                    else
                    {
                        bool _392;
                        if (_235)
                        {
                            bool _328;
                            float _340;
                            do
                            {
                                _328 = !_190;
                                if (_328)
                                {
                                    _340 = _241.w;
                                    break;
                                }
                                _340 = (-(_241.z - transpose(spvWorkaroundRowMajor(TaaParams.u_prev_view_proj))[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                break;
                            } while(false);
                            float _342 = 0.0199999995529651641845703125 * abs(_340);
                            float _343 = isnan(_342) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _342 : max(0.0500000007450580596923828125, _342));
                            bool _382;
                            if (_190)
                            {
                                float _360;
                                do
                                {
                                    if (_328)
                                    {
                                        _360 = _241.w;
                                        break;
                                    }
                                    _360 = (-(_241.z - transpose(spvWorkaroundRowMajor(TaaParams.u_prev_view_proj))[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                    break;
                                } while(false);
                                float _373;
                                do
                                {
                                    if (_328)
                                    {
                                        _373 = _242;
                                        break;
                                    }
                                    _373 = (-(_197.z - transpose(spvWorkaroundRowMajor(TaaParams.u_prev_view_proj))[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                    break;
                                } while(false);
                                _382 = abs(_360 - _373) <= _343;
                            }
                            else
                            {
                                _382 = abs(_78.z - _241.w) <= _343;
                            }
                            float _383 = _241.w;
                            bool _390;
                            if (_383 > 0.0)
                            {
                                _390 = abs(_241.z) <= _383;
                            }
                            else
                            {
                                _390 = false;
                            }
                            _392 = _390 ? _382 : false;
                        }
                        else
                        {
                            _392 = false;
                        }
                        _393 = _392;
                    }
                    _394 = _393;
                }
                else
                {
                    _394 = false;
                }
                vec4 _451;
                vec3 _452;
                if (_394)
                {
                    vec4 _402 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(_200, _171.y, 0.0));
                    vec3 _403 = _402.xyz;
                    bool _411;
                    if (all(equal(_403, _403)))
                    {
                        _411 = all(lessThan(abs(_403), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _411 = false;
                    }
                    vec3 _416;
                    if (_411)
                    {
                        _416 = clamp(_403, vec3(0.0), vec3(60000.0));
                    }
                    else
                    {
                        _416 = _96;
                    }
                    vec4 _449;
                    vec3 _450;
                    if (TaaParams.u_history_weight < 0.0)
                    {
                        vec4 _426 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(in_var_TEXCOORD0, 1.0));
                        float _427 = _426.w;
                        bool _429 = _427 >= _146;
                        vec3 _432 = mix(_426.xyz, vec3(0.0), bvec3(_429));
                        float _434 = (_429 ? 0.0 : _427) + 1.0;
                        vec3 _437 = _432 + ((_96 - _432) / vec3(_434));
                        float _438 = _434 / _146;
                        _449 = vec4(_437, _434);
                        _450 = mix(_416, _437, vec3(isnan(1.0) ? _438 : (isnan(_438) ? 1.0 : min(_438, 1.0))));
                    }
                    else
                    {
                        _449 = vec4(0.0);
                        _450 = mix(_96, clamp(_416, _101, _98), vec3(TaaParams.u_history_weight));
                    }
                    _451 = _449;
                    _452 = _450;
                }
                else
                {
                    _451 = vec4(0.0);
                    _452 = _96;
                }
                _453 = _451;
                _454 = _452;
            }
            else
            {
                _453 = vec4(0.0);
                _454 = _96;
            }
            _455 = _453;
            _456 = _454;
        }
        else
        {
            _455 = vec4(0.0);
            _456 = _96;
        }
        _457 = _455;
        _458 = _456;
    }
    else
    {
        _457 = vec4(0.0);
        _458 = _96;
    }
    vec3 _459 = clamp(_458, _101, _98);
    bool _467;
    if (all(equal(_459, _459)))
    {
        _467 = all(lessThan(abs(_459), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _467 = false;
    }
    vec3 _472;
    if (_467)
    {
        _472 = clamp(_459, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _472 = _96;
    }
    vec3 _478 = _74.xyz;
    bool _486;
    if (all(equal(_478, _478)))
    {
        _486 = all(lessThan(abs(_478), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _486 = false;
    }
    vec3 _491;
    if (_486)
    {
        _491 = clamp(_478, vec3(-60000.0), vec3(60000.0));
    }
    else
    {
        _491 = vec3(0.0);
    }
    out_var_SV_Target0 = vec4(_472, _82.w);
    out_var_SV_Target1 = vec4(_491, _147);
    out_var_SV_Target2 = _457;
}

