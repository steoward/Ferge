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
    vec4 _451;
    vec3 _452;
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
        vec4 _449;
        vec3 _450;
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
            vec4 _447;
            vec3 _448;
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
                bool _388;
                if (_249)
                {
                    bool _387;
                    if (length((_171 - (((_197.xy / vec2(_242)) * 0.5) + vec2(0.5))) / TaaParams.u_inv_resolution) <= 1.0)
                    {
                        bool _266;
                        float _276;
                        do
                        {
                            _266 = !_190;
                            if (_266)
                            {
                                _276 = _242;
                                break;
                            }
                            _276 = (_197.z + 1.0) / length(TaaParams.u_prev_view_proj[2u].xyz);
                            break;
                        } while(false);
                        float _277 = 0.0199999995529651641845703125 * _276;
                        float _278 = isnan(_277) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _277 : max(0.0500000007450580596923828125, _277));
                        bool _314;
                        if (_190)
                        {
                            float _294;
                            do
                            {
                                if (_266)
                                {
                                    _294 = _241.w;
                                    break;
                                }
                                _294 = (_241.z + 1.0) / length(TaaParams.u_prev_view_proj[2u].xyz);
                                break;
                            } while(false);
                            float _306;
                            do
                            {
                                if (_266)
                                {
                                    _306 = _242;
                                    break;
                                }
                                _306 = (_197.z + 1.0) / length(TaaParams.u_prev_view_proj[2u].xyz);
                                break;
                            } while(false);
                            _314 = abs(_294 - _306) <= _278;
                        }
                        else
                        {
                            _314 = abs(_78.z - _242) <= _278;
                        }
                        bool _320;
                        if (_314 ? _235 : false)
                        {
                            _320 = distance(_221.xyz, _74.xyz) <= _278;
                        }
                        else
                        {
                            _320 = false;
                        }
                        _387 = _320;
                    }
                    else
                    {
                        bool _386;
                        if (_235)
                        {
                            bool _325;
                            float _336;
                            do
                            {
                                _325 = !_190;
                                if (_325)
                                {
                                    _336 = _241.w;
                                    break;
                                }
                                _336 = (_241.z + 1.0) / length(TaaParams.u_prev_view_proj[2u].xyz);
                                break;
                            } while(false);
                            float _338 = 0.0199999995529651641845703125 * abs(_336);
                            float _339 = isnan(_338) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _338 : max(0.0500000007450580596923828125, _338));
                            bool _376;
                            if (_190)
                            {
                                float _355;
                                do
                                {
                                    if (_325)
                                    {
                                        _355 = _241.w;
                                        break;
                                    }
                                    _355 = (_241.z + 1.0) / length(TaaParams.u_prev_view_proj[2u].xyz);
                                    break;
                                } while(false);
                                float _367;
                                do
                                {
                                    if (_325)
                                    {
                                        _367 = _242;
                                        break;
                                    }
                                    _367 = (_197.z + 1.0) / length(TaaParams.u_prev_view_proj[2u].xyz);
                                    break;
                                } while(false);
                                _376 = abs(_355 - _367) <= _339;
                            }
                            else
                            {
                                _376 = abs(_78.z - _241.w) <= _339;
                            }
                            float _377 = _241.w;
                            bool _384;
                            if (_377 > 0.0)
                            {
                                _384 = abs(_241.z) <= _377;
                            }
                            else
                            {
                                _384 = false;
                            }
                            _386 = _384 ? _376 : false;
                        }
                        else
                        {
                            _386 = false;
                        }
                        _387 = _386;
                    }
                    _388 = _387;
                }
                else
                {
                    _388 = false;
                }
                vec4 _445;
                vec3 _446;
                if (_388)
                {
                    vec4 _396 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(_200, _171.y, 0.0));
                    vec3 _397 = _396.xyz;
                    bool _405;
                    if (all(equal(_397, _397)))
                    {
                        _405 = all(lessThan(abs(_397), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _405 = false;
                    }
                    vec3 _410;
                    if (_405)
                    {
                        _410 = clamp(_397, vec3(0.0), vec3(60000.0));
                    }
                    else
                    {
                        _410 = _96;
                    }
                    vec4 _443;
                    vec3 _444;
                    if (TaaParams.u_history_weight < 0.0)
                    {
                        vec4 _420 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(in_var_TEXCOORD0, 1.0));
                        float _421 = _420.w;
                        bool _423 = _421 >= _146;
                        vec3 _426 = mix(_420.xyz, vec3(0.0), bvec3(_423));
                        float _428 = (_423 ? 0.0 : _421) + 1.0;
                        vec3 _431 = _426 + ((_96 - _426) / vec3(_428));
                        float _432 = _428 / _146;
                        _443 = vec4(_431, _428);
                        _444 = mix(_410, _431, vec3(isnan(1.0) ? _432 : (isnan(_432) ? 1.0 : min(_432, 1.0))));
                    }
                    else
                    {
                        _443 = vec4(0.0);
                        _444 = mix(_96, clamp(_410, _101, _98), vec3(TaaParams.u_history_weight));
                    }
                    _445 = _443;
                    _446 = _444;
                }
                else
                {
                    _445 = vec4(0.0);
                    _446 = _96;
                }
                _447 = _445;
                _448 = _446;
            }
            else
            {
                _447 = vec4(0.0);
                _448 = _96;
            }
            _449 = _447;
            _450 = _448;
        }
        else
        {
            _449 = vec4(0.0);
            _450 = _96;
        }
        _451 = _449;
        _452 = _450;
    }
    else
    {
        _451 = vec4(0.0);
        _452 = _96;
    }
    vec3 _453 = clamp(_452, _101, _98);
    bool _461;
    if (all(equal(_453, _453)))
    {
        _461 = all(lessThan(abs(_453), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _461 = false;
    }
    vec3 _466;
    if (_461)
    {
        _466 = clamp(_453, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _466 = _96;
    }
    vec3 _472 = _74.xyz;
    bool _480;
    if (all(equal(_472, _472)))
    {
        _480 = all(lessThan(abs(_472), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _480 = false;
    }
    vec3 _485;
    if (_480)
    {
        _485 = clamp(_472, vec3(-60000.0), vec3(60000.0));
    }
    else
    {
        _485 = vec3(0.0);
    }
    out_var_SV_Target0 = vec4(_466, _82.w);
    out_var_SV_Target1 = vec4(_485, _147);
    out_var_SV_Target2 = _451;
}

