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
    vec4 _72 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0);
    vec4 _76 = texture(SPIRV_Cross_Combinedu_velocityu_velocity_sampler, in_var_TEXCOORD0);
    vec4 _80 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0);
    vec3 _81 = _80.xyz;
    bool _89;
    if (all(equal(_81, _81)))
    {
        _89 = all(lessThan(abs(_81), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _89 = false;
    }
    vec3 _94;
    if (_89)
    {
        _94 = clamp(_81, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _94 = vec3(0.0);
    }
    vec3 _96;
    vec3 _99;
    _96 = _94;
    _99 = _94;
    vec3 _97;
    vec3 _100;
    for (int _101 = -1; _101 <= 1; _96 = _97, _99 = _100, _101++)
    {
        _97 = _96;
        _100 = _99;
        vec3 _107;
        vec3 _109;
        for (int _110 = -1; _110 <= 1; _97 = _107, _100 = _109, _110++)
        {
            vec4 _125 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0 + (vec2(float(_110), float(_101)) * TaaParams.u_inv_resolution));
            vec3 _126 = _125.xyz;
            bool _134;
            if (all(equal(_126, _126)))
            {
                _134 = all(lessThan(abs(_126), vec3(1000000015047466219876688855040.0)));
            }
            else
            {
                _134 = false;
            }
            vec3 _139;
            if (_134)
            {
                _139 = clamp(_126, vec3(0.0), vec3(60000.0));
            }
            else
            {
                _139 = _94;
            }
            _109 = mix(mix(min(_100, _139), _139, isnan(_100)), _100, isnan(_139));
            _107 = mix(mix(max(_97, _139), _139, isnan(_97)), _97, isnan(_139));
        }
    }
    float _143 = -TaaParams.u_history_weight;
    float _144 = isnan(1.0) ? _143 : (isnan(_143) ? 1.0 : max(_143, 1.0));
    float _145 = _72.w;
    bool _158;
    if (_145 >= 0.5)
    {
        vec3 _149 = _72.xyz;
        bool _157;
        if (all(equal(_149, _149)))
        {
            _157 = all(lessThan(abs(_149), vec3(1000000015047466219876688855040.0)));
        }
        else
        {
            _157 = false;
        }
        _158 = _157;
    }
    else
    {
        _158 = false;
    }
    bool _162;
    if (_158)
    {
        _162 = TaaParams.u_history_weight != 0.0;
    }
    else
    {
        _162 = false;
    }
    vec4 _449;
    vec3 _450;
    if (_162)
    {
        vec2 _165 = _76.xy;
        vec2 _169 = in_var_TEXCOORD0 + (_165 * TaaParams.u_inv_resolution);
        bool _176;
        if (_76.w >= 0.5)
        {
            _176 = all(equal(_165, _165));
        }
        else
        {
            _176 = false;
        }
        bool _182;
        if (_176)
        {
            _182 = all(lessThan(abs(_165), vec2(1000000015047466219876688855040.0)));
        }
        else
        {
            _182 = false;
        }
        mat4 _185 = transpose(spvWorkaroundRowMajor(TaaParams.u_prev_view_proj));
        bool _189 = length(_185[3].xyz) < 0.5;
        vec4 _195 = vec4(_72.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
        vec4 _447;
        vec3 _448;
        if (_182)
        {
            float _198 = _169.x;
            bool _203;
            if (_198 >= 0.0)
            {
                _203 = _198 <= 1.0;
            }
            else
            {
                _203 = false;
            }
            bool _208;
            if (_203)
            {
                _208 = _169.y >= 0.0;
            }
            else
            {
                _208 = false;
            }
            bool _213;
            if (_208)
            {
                _213 = _169.y <= 1.0;
            }
            else
            {
                _213 = false;
            }
            vec4 _445;
            vec3 _446;
            if (_213)
            {
                vec4 _219 = texture(SPIRV_Cross_Combinedu_prev_positionu_prev_position_sampler, _169);
                bool _233;
                if (_219.w >= 0.5)
                {
                    vec3 _224 = _219.xyz;
                    bool _232;
                    if (all(equal(_224, _224)))
                    {
                        _232 = all(lessThan(abs(_224), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _232 = false;
                    }
                    _233 = _232;
                }
                else
                {
                    _233 = false;
                }
                vec4 _239 = vec4(_219.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
                float _240 = _195.w;
                bool _247;
                if (_240 > 0.0)
                {
                    _247 = abs(_195.z) <= _240;
                }
                else
                {
                    _247 = false;
                }
                bool _386;
                if (_247)
                {
                    bool _385;
                    if (length((_169 - (((_195.xy / vec2(_240)) * 0.5) + vec2(0.5))) / TaaParams.u_inv_resolution) <= 1.0)
                    {
                        bool _264;
                        float _274;
                        do
                        {
                            _264 = !_189;
                            if (_264)
                            {
                                _274 = _240;
                                break;
                            }
                            _274 = (-(_195.z - _185[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                            break;
                        } while(false);
                        float _275 = 0.0199999995529651641845703125 * _274;
                        float _276 = isnan(_275) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _275 : max(0.0500000007450580596923828125, _275));
                        bool _312;
                        if (_189)
                        {
                            float _292;
                            do
                            {
                                if (_264)
                                {
                                    _292 = _239.w;
                                    break;
                                }
                                _292 = (-(_239.z - _185[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                break;
                            } while(false);
                            float _304;
                            do
                            {
                                if (_264)
                                {
                                    _304 = _240;
                                    break;
                                }
                                _304 = (-(_195.z - _185[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                break;
                            } while(false);
                            _312 = abs(_292 - _304) <= _276;
                        }
                        else
                        {
                            _312 = abs(_76.z - _240) <= _276;
                        }
                        bool _318;
                        if (_312 ? _233 : false)
                        {
                            _318 = distance(_219.xyz, _72.xyz) <= _276;
                        }
                        else
                        {
                            _318 = false;
                        }
                        _385 = _318;
                    }
                    else
                    {
                        bool _384;
                        if (_233)
                        {
                            bool _323;
                            float _334;
                            do
                            {
                                _323 = !_189;
                                if (_323)
                                {
                                    _334 = _239.w;
                                    break;
                                }
                                _334 = (-(_239.z - _185[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                break;
                            } while(false);
                            float _336 = 0.0199999995529651641845703125 * abs(_334);
                            float _337 = isnan(_336) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _336 : max(0.0500000007450580596923828125, _336));
                            bool _374;
                            if (_189)
                            {
                                float _353;
                                do
                                {
                                    if (_323)
                                    {
                                        _353 = _239.w;
                                        break;
                                    }
                                    _353 = (-(_239.z - _185[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                    break;
                                } while(false);
                                float _365;
                                do
                                {
                                    if (_323)
                                    {
                                        _365 = _240;
                                        break;
                                    }
                                    _365 = (-(_195.z - _185[3].z)) / TaaParams.u_prev_view_proj[2u].z;
                                    break;
                                } while(false);
                                _374 = abs(_353 - _365) <= _337;
                            }
                            else
                            {
                                _374 = abs(_76.z - _239.w) <= _337;
                            }
                            float _375 = _239.w;
                            bool _382;
                            if (_375 > 0.0)
                            {
                                _382 = abs(_239.z) <= _375;
                            }
                            else
                            {
                                _382 = false;
                            }
                            _384 = _382 ? _374 : false;
                        }
                        else
                        {
                            _384 = false;
                        }
                        _385 = _384;
                    }
                    _386 = _385;
                }
                else
                {
                    _386 = false;
                }
                vec4 _443;
                vec3 _444;
                if (_386)
                {
                    vec4 _394 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(_198, _169.y, 0.0));
                    vec3 _395 = _394.xyz;
                    bool _403;
                    if (all(equal(_395, _395)))
                    {
                        _403 = all(lessThan(abs(_395), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _403 = false;
                    }
                    vec3 _408;
                    if (_403)
                    {
                        _408 = clamp(_395, vec3(0.0), vec3(60000.0));
                    }
                    else
                    {
                        _408 = _94;
                    }
                    vec4 _441;
                    vec3 _442;
                    if (TaaParams.u_history_weight < 0.0)
                    {
                        vec4 _418 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(in_var_TEXCOORD0, 1.0));
                        float _419 = _418.w;
                        bool _421 = _419 >= _144;
                        vec3 _424 = mix(_418.xyz, vec3(0.0), bvec3(_421));
                        float _426 = (_421 ? 0.0 : _419) + 1.0;
                        vec3 _429 = _424 + ((_94 - _424) / vec3(_426));
                        float _430 = _426 / _144;
                        _441 = vec4(_429, _426);
                        _442 = mix(_408, _429, vec3(isnan(1.0) ? _430 : (isnan(_430) ? 1.0 : min(_430, 1.0))));
                    }
                    else
                    {
                        _441 = vec4(0.0);
                        _442 = mix(_94, clamp(_408, _99, _96), vec3(TaaParams.u_history_weight));
                    }
                    _443 = _441;
                    _444 = _442;
                }
                else
                {
                    _443 = vec4(0.0);
                    _444 = _94;
                }
                _445 = _443;
                _446 = _444;
            }
            else
            {
                _445 = vec4(0.0);
                _446 = _94;
            }
            _447 = _445;
            _448 = _446;
        }
        else
        {
            _447 = vec4(0.0);
            _448 = _94;
        }
        _449 = _447;
        _450 = _448;
    }
    else
    {
        _449 = vec4(0.0);
        _450 = _94;
    }
    vec3 _451 = clamp(_450, _99, _96);
    bool _459;
    if (all(equal(_451, _451)))
    {
        _459 = all(lessThan(abs(_451), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _459 = false;
    }
    vec3 _464;
    if (_459)
    {
        _464 = clamp(_451, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _464 = _94;
    }
    vec3 _470 = _72.xyz;
    bool _478;
    if (all(equal(_470, _470)))
    {
        _478 = all(lessThan(abs(_470), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _478 = false;
    }
    vec3 _483;
    if (_478)
    {
        _483 = clamp(_470, vec3(-60000.0), vec3(60000.0));
    }
    else
    {
        _483 = vec3(0.0);
    }
    out_var_SV_Target0 = vec4(_464, _80.w);
    out_var_SV_Target1 = vec4(_483, _145);
    out_var_SV_Target2 = _449;
}

