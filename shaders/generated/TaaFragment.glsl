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
    vec4 _60 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0);
    vec4 _64 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0);
    vec3 _65 = _64.xyz;
    bool _73;
    if (all(equal(_65, _65)))
    {
        _73 = all(lessThan(abs(_65), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _73 = false;
    }
    vec3 _78;
    if (_73)
    {
        _78 = clamp(_65, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _78 = vec3(0.0);
    }
    vec3 _80;
    vec3 _83;
    _80 = _78;
    _83 = _78;
    vec3 _81;
    vec3 _84;
    for (int _85 = -1; _85 <= 1; _80 = _81, _83 = _84, _85++)
    {
        _81 = _80;
        _84 = _83;
        vec3 _91;
        vec3 _93;
        for (int _94 = -1; _94 <= 1; _81 = _91, _84 = _93, _94++)
        {
            vec4 _109 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0 + (vec2(float(_94), float(_85)) * TaaParams.u_inv_resolution));
            vec3 _110 = _109.xyz;
            bool _118;
            if (all(equal(_110, _110)))
            {
                _118 = all(lessThan(abs(_110), vec3(1000000015047466219876688855040.0)));
            }
            else
            {
                _118 = false;
            }
            vec3 _123;
            if (_118)
            {
                _123 = clamp(_110, vec3(0.0), vec3(60000.0));
            }
            else
            {
                _123 = _78;
            }
            _93 = mix(mix(min(_84, _123), _123, isnan(_84)), _84, isnan(_123));
            _91 = mix(mix(max(_81, _123), _123, isnan(_81)), _81, isnan(_123));
        }
    }
    float _124 = _60.w;
    bool _131;
    if (_124 >= 0.5)
    {
        _131 = TaaParams.u_history_weight > 0.0;
    }
    else
    {
        _131 = false;
    }
    bool _143;
    if (_131)
    {
        vec3 _134 = _60.xyz;
        bool _142;
        if (all(equal(_134, _134)))
        {
            _142 = all(lessThan(abs(_134), vec3(1000000015047466219876688855040.0)));
        }
        else
        {
            _142 = false;
        }
        _143 = _142;
    }
    else
    {
        _143 = false;
    }
    vec3 _236;
    if (_143)
    {
        vec4 _153 = vec4(_60.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
        float _154 = _153.w;
        vec3 _235;
        if (_154 > 0.0)
        {
            vec2 _162 = ((_153.xy / vec2(_154)) * 0.5) + vec2(0.5);
            float _163 = _162.x;
            bool _168;
            if (_163 >= 0.0)
            {
                _168 = _163 <= 1.0;
            }
            else
            {
                _168 = false;
            }
            bool _173;
            if (_168)
            {
                _173 = _162.y >= 0.0;
            }
            else
            {
                _173 = false;
            }
            bool _178;
            if (_173)
            {
                _178 = _162.y <= 1.0;
            }
            else
            {
                _178 = false;
            }
            vec3 _234;
            if (_178)
            {
                vec4 _184 = texture(SPIRV_Cross_Combinedu_prev_positionu_prev_position_sampler, _162);
                float _185 = 0.0199999995529651641845703125 * _154;
                bool _200;
                if (_184.w >= 0.5)
                {
                    vec3 _191 = _184.xyz;
                    bool _199;
                    if (all(equal(_191, _191)))
                    {
                        _199 = all(lessThan(abs(_191), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _199 = false;
                    }
                    _200 = _199;
                }
                else
                {
                    _200 = false;
                }
                bool _207;
                if (_200)
                {
                    _207 = length(_184.xyz - _60.xyz) <= (isnan(_185) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _185 : max(0.0500000007450580596923828125, _185)));
                }
                else
                {
                    _207 = false;
                }
                vec3 _233;
                if (_207)
                {
                    vec4 _213 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, _162);
                    vec3 _214 = _213.xyz;
                    bool _222;
                    if (all(equal(_214, _214)))
                    {
                        _222 = all(lessThan(abs(_214), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _222 = false;
                    }
                    vec3 _227;
                    if (_222)
                    {
                        _227 = clamp(_214, vec3(0.0), vec3(60000.0));
                    }
                    else
                    {
                        _227 = _78;
                    }
                    _233 = mix(_78, clamp(_227, _83, _80), vec3(TaaParams.u_history_weight));
                }
                else
                {
                    _233 = _78;
                }
                _234 = _233;
            }
            else
            {
                _234 = _78;
            }
            _235 = _234;
        }
        else
        {
            _235 = _78;
        }
        _236 = _235;
    }
    else
    {
        _236 = _78;
    }
    bool _244;
    if (all(equal(_236, _236)))
    {
        _244 = all(lessThan(abs(_236), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _244 = false;
    }
    vec3 _249;
    if (_244)
    {
        _249 = clamp(_236, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _249 = _78;
    }
    vec3 _255 = _60.xyz;
    bool _263;
    if (all(equal(_255, _255)))
    {
        _263 = all(lessThan(abs(_255), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _263 = false;
    }
    vec3 _268;
    if (_263)
    {
        _268 = clamp(_255, vec3(-60000.0), vec3(60000.0));
    }
    else
    {
        _268 = vec3(0.0);
    }
    out_var_SV_Target0 = vec4(_249, _64.w);
    out_var_SV_Target1 = vec4(_268, _124);
}

