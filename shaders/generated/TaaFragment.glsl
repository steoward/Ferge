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
    vec4 _69 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0);
    vec4 _73 = texture(SPIRV_Cross_Combinedu_velocityu_velocity_sampler, in_var_TEXCOORD0);
    vec4 _77 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0);
    vec3 _78 = _77.xyz;
    bool _86;
    if (all(equal(_78, _78)))
    {
        _86 = all(lessThan(abs(_78), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _86 = false;
    }
    vec3 _91;
    if (_86)
    {
        _91 = clamp(_78, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _91 = vec3(0.0);
    }
    vec3 _93;
    vec3 _96;
    _93 = _91;
    _96 = _91;
    vec3 _94;
    vec3 _97;
    for (int _98 = -1; _98 <= 1; _93 = _94, _96 = _97, _98++)
    {
        _94 = _93;
        _97 = _96;
        vec3 _104;
        vec3 _106;
        for (int _107 = -1; _107 <= 1; _94 = _104, _97 = _106, _107++)
        {
            vec4 _122 = texture(SPIRV_Cross_Combinedu_currentu_current_sampler, in_var_TEXCOORD0 + (vec2(float(_107), float(_98)) * TaaParams.u_inv_resolution));
            vec3 _123 = _122.xyz;
            bool _131;
            if (all(equal(_123, _123)))
            {
                _131 = all(lessThan(abs(_123), vec3(1000000015047466219876688855040.0)));
            }
            else
            {
                _131 = false;
            }
            vec3 _136;
            if (_131)
            {
                _136 = clamp(_123, vec3(0.0), vec3(60000.0));
            }
            else
            {
                _136 = _91;
            }
            _106 = mix(mix(min(_97, _136), _136, isnan(_97)), _97, isnan(_136));
            _104 = mix(mix(max(_94, _136), _136, isnan(_94)), _94, isnan(_136));
        }
    }
    float _140 = -TaaParams.u_history_weight;
    float _141 = isnan(1.0) ? _140 : (isnan(_140) ? 1.0 : max(_140, 1.0));
    float _142 = _69.w;
    bool _155;
    if (_142 >= 0.5)
    {
        vec3 _146 = _69.xyz;
        bool _154;
        if (all(equal(_146, _146)))
        {
            _154 = all(lessThan(abs(_146), vec3(1000000015047466219876688855040.0)));
        }
        else
        {
            _154 = false;
        }
        _155 = _154;
    }
    else
    {
        _155 = false;
    }
    bool _159;
    if (_155)
    {
        _159 = TaaParams.u_history_weight != 0.0;
    }
    else
    {
        _159 = false;
    }
    vec4 _339;
    vec3 _340;
    if (_159)
    {
        vec2 _162 = _73.xy;
        vec2 _166 = in_var_TEXCOORD0 + (_162 * TaaParams.u_inv_resolution);
        bool _173;
        if (_73.w >= 0.5)
        {
            _173 = all(equal(_162, _162));
        }
        else
        {
            _173 = false;
        }
        bool _179;
        if (_173)
        {
            _179 = all(lessThan(abs(_162), vec2(1000000015047466219876688855040.0)));
        }
        else
        {
            _179 = false;
        }
        vec4 _187 = vec4(_69.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
        vec4 _337;
        vec3 _338;
        if (_179)
        {
            float _190 = _166.x;
            bool _195;
            if (_190 >= 0.0)
            {
                _195 = _190 <= 1.0;
            }
            else
            {
                _195 = false;
            }
            bool _200;
            if (_195)
            {
                _200 = _166.y >= 0.0;
            }
            else
            {
                _200 = false;
            }
            bool _205;
            if (_200)
            {
                _205 = _166.y <= 1.0;
            }
            else
            {
                _205 = false;
            }
            vec4 _335;
            vec3 _336;
            if (_205)
            {
                vec4 _211 = texture(SPIRV_Cross_Combinedu_prev_positionu_prev_position_sampler, _166);
                bool _225;
                if (_211.w >= 0.5)
                {
                    vec3 _216 = _211.xyz;
                    bool _224;
                    if (all(equal(_216, _216)))
                    {
                        _224 = all(lessThan(abs(_216), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _224 = false;
                    }
                    _225 = _224;
                }
                else
                {
                    _225 = false;
                }
                float _226 = _187.w;
                bool _276;
                if (_226 > 0.0)
                {
                    bool _275;
                    if (length((_166 - (((_187.xy / vec2(_226)) * 0.5) + vec2(0.5))) / TaaParams.u_inv_resolution) <= 1.0)
                    {
                        float _242 = 0.0199999995529651641845703125 * _226;
                        float _243 = isnan(_242) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _242 : max(0.0500000007450580596923828125, _242));
                        bool _254;
                        if ((abs(_73.z - _226) <= _243) ? _225 : false)
                        {
                            _254 = distance(_211.xyz, _69.xyz) <= _243;
                        }
                        else
                        {
                            _254 = false;
                        }
                        _275 = _254;
                    }
                    else
                    {
                        bool _274;
                        if (_225)
                        {
                            vec4 _261 = vec4(_211.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj);
                            float _262 = _261.w;
                            float _264 = 0.0199999995529651641845703125 * abs(_262);
                            bool _273;
                            if (_262 > 0.0)
                            {
                                _273 = abs(_73.z - _262) <= (isnan(_264) ? 0.0500000007450580596923828125 : (isnan(0.0500000007450580596923828125) ? _264 : max(0.0500000007450580596923828125, _264)));
                            }
                            else
                            {
                                _273 = false;
                            }
                            _274 = _273;
                        }
                        else
                        {
                            _274 = false;
                        }
                        _275 = _274;
                    }
                    _276 = _275;
                }
                else
                {
                    _276 = false;
                }
                vec4 _333;
                vec3 _334;
                if (_276)
                {
                    vec4 _284 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(_190, _166.y, 0.0));
                    vec3 _285 = _284.xyz;
                    bool _293;
                    if (all(equal(_285, _285)))
                    {
                        _293 = all(lessThan(abs(_285), vec3(1000000015047466219876688855040.0)));
                    }
                    else
                    {
                        _293 = false;
                    }
                    vec3 _298;
                    if (_293)
                    {
                        _298 = clamp(_285, vec3(0.0), vec3(60000.0));
                    }
                    else
                    {
                        _298 = _91;
                    }
                    vec4 _331;
                    vec3 _332;
                    if (TaaParams.u_history_weight < 0.0)
                    {
                        vec4 _308 = texture(SPIRV_Cross_Combinedu_historyu_history_sampler, vec3(in_var_TEXCOORD0, 1.0));
                        float _309 = _308.w;
                        bool _311 = _309 >= _141;
                        vec3 _314 = mix(_308.xyz, vec3(0.0), bvec3(_311));
                        float _316 = (_311 ? 0.0 : _309) + 1.0;
                        vec3 _319 = _314 + ((_91 - _314) / vec3(_316));
                        float _320 = _316 / _141;
                        _331 = vec4(_319, _316);
                        _332 = mix(_298, _319, vec3(isnan(1.0) ? _320 : (isnan(_320) ? 1.0 : min(_320, 1.0))));
                    }
                    else
                    {
                        _331 = vec4(0.0);
                        _332 = mix(_91, clamp(_298, _96, _93), vec3(TaaParams.u_history_weight));
                    }
                    _333 = _331;
                    _334 = _332;
                }
                else
                {
                    _333 = vec4(0.0);
                    _334 = _91;
                }
                _335 = _333;
                _336 = _334;
            }
            else
            {
                _335 = vec4(0.0);
                _336 = _91;
            }
            _337 = _335;
            _338 = _336;
        }
        else
        {
            _337 = vec4(0.0);
            _338 = _91;
        }
        _339 = _337;
        _340 = _338;
    }
    else
    {
        _339 = vec4(0.0);
        _340 = _91;
    }
    vec3 _341 = clamp(_340, _96, _93);
    bool _349;
    if (all(equal(_341, _341)))
    {
        _349 = all(lessThan(abs(_341), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _349 = false;
    }
    vec3 _354;
    if (_349)
    {
        _354 = clamp(_341, vec3(0.0), vec3(60000.0));
    }
    else
    {
        _354 = _91;
    }
    vec3 _360 = _69.xyz;
    bool _368;
    if (all(equal(_360, _360)))
    {
        _368 = all(lessThan(abs(_360), vec3(1000000015047466219876688855040.0)));
    }
    else
    {
        _368 = false;
    }
    vec3 _373;
    if (_368)
    {
        _373 = clamp(_360, vec3(-60000.0), vec3(60000.0));
    }
    else
    {
        _373 = vec3(0.0);
    }
    out_var_SV_Target0 = vec4(_354, _77.w);
    out_var_SV_Target1 = vec4(_373, _142);
    out_var_SV_Target2 = _339;
}

