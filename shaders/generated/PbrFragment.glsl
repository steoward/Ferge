#version 450

layout(binding = 0, std140) uniform type_PbrFragmentParams
{
    vec4 u_base_color;
    float u_metallic;
    float u_roughness;
    vec3 u_emissive;
    float u_alpha;
    int u_has_texture;
    int u_has_normal_map;
    int u_has_specular_map;
    int u_has_detail;
    int u_has_wrinkle;
    vec2 u_detail_scale;
    float u_wrinkle_strength;
    vec3 u_sun_dir;
    vec3 u_sun_color;
    float u_sun_intensity;
    vec3 u_ambient_sky;
    vec3 u_ambient_ground;
    int u_env_mode;
    int u_num_point_lights;
    vec3 u_point_light_pos[4];
    vec3 u_point_light_color[4];
    float u_point_light_intensity[4];
    float u_point_light_radius[4];
    float u_fog_density;
    vec3 u_fog_color;
    vec3 u_cam_pos;
} PbrFragmentParams;

uniform sampler2D SPIRV_Cross_Combinedu_albedo_mapu_albedo_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_detail_mapu_detail_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_normal_mapu_normal_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_wrinkle_mapu_wrinkle_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_specular_mapu_specular_map_sampler;

layout(location = 0) in vec3 in_var_TEXCOORD0;
layout(location = 1) in vec3 in_var_TEXCOORD1;
layout(location = 2) in vec2 in_var_TEXCOORD2;
layout(location = 3) in vec4 in_var_TEXCOORD3;
layout(location = 4) in vec3 in_var_TEXCOORD4;
layout(location = 5) in vec3 in_var_TEXCOORD5;
layout(location = 6) in vec3 in_var_TEXCOORD6;
layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    vec4 _178;
    if (PbrFragmentParams.u_has_texture == 1)
    {
        _178 = texture(SPIRV_Cross_Combinedu_albedo_mapu_albedo_map_sampler, in_var_TEXCOORD2);
    }
    else
    {
        _178 = vec4(1.0);
    }
    vec3 _185 = (PbrFragmentParams.u_base_color.xyz * in_var_TEXCOORD3.xyz) * _178.xyz;
    float _194 = ((PbrFragmentParams.u_base_color.w * in_var_TEXCOORD3.w) * _178.w) * PbrFragmentParams.u_alpha;
    if (_194 <= 0.00999999977648258209228515625)
    {
        discard;
    }
    vec3 _213;
    if (PbrFragmentParams.u_has_detail == 1)
    {
        _213 = _185 * clamp(texture(SPIRV_Cross_Combinedu_detail_mapu_detail_map_sampler, in_var_TEXCOORD2 * PbrFragmentParams.u_detail_scale).xyz, vec3(0.0), vec3(1.0));
    }
    else
    {
        _213 = _185;
    }
    float _214 = length(in_var_TEXCOORD1);
    bool _219;
    if (_214 > 9.9999997473787516355514526367188e-06)
    {
        _219 = _214 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _219 = false;
    }
    vec3 _225;
    if (_219)
    {
        _225 = in_var_TEXCOORD1 / vec3(_214);
    }
    else
    {
        _225 = vec3(0.0);
    }
    vec3 _276;
    if (PbrFragmentParams.u_has_normal_map == 1)
    {
        vec4 _234 = texture(SPIRV_Cross_Combinedu_normal_mapu_normal_map_sampler, in_var_TEXCOORD2);
        float _238 = length(in_var_TEXCOORD5);
        bool _243;
        if (_238 > 9.9999997473787516355514526367188e-06)
        {
            _243 = _238 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _243 = false;
        }
        vec3 _249;
        if (_243)
        {
            _249 = in_var_TEXCOORD5 / vec3(_238);
        }
        else
        {
            _249 = vec3(0.0);
        }
        float _250 = length(in_var_TEXCOORD6);
        bool _255;
        if (_250 > 9.9999997473787516355514526367188e-06)
        {
            _255 = _250 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _255 = false;
        }
        vec3 _261;
        if (_255)
        {
            _261 = in_var_TEXCOORD6 / vec3(_250);
        }
        else
        {
            _261 = vec3(0.0);
        }
        vec3 _263 = mat3(_249, _261, _225) * ((_234.xyz * 2.0) - vec3(1.0));
        float _264 = length(_263);
        bool _269;
        if (_264 > 9.9999997473787516355514526367188e-06)
        {
            _269 = _264 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _269 = false;
        }
        vec3 _275;
        if (_269)
        {
            _275 = _263 / vec3(_264);
        }
        else
        {
            _275 = vec3(0.0);
        }
        _276 = _275;
    }
    else
    {
        _276 = _225;
    }
    vec3 _369;
    if (PbrFragmentParams.u_has_wrinkle == 1)
    {
        vec4 _288 = texture(SPIRV_Cross_Combinedu_wrinkle_mapu_wrinkle_map_sampler, in_var_TEXCOORD2 * PbrFragmentParams.u_detail_scale);
        vec3 _292 = clamp((_288.xyz * 2.0) - vec3(1.0), vec3(-1.0), vec3(1.0));
        float _293 = length(in_var_TEXCOORD5);
        bool _298;
        if (_293 > 9.9999997473787516355514526367188e-06)
        {
            _298 = _293 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _298 = false;
        }
        vec3 _304;
        if (_298)
        {
            _304 = in_var_TEXCOORD5 / vec3(_293);
        }
        else
        {
            _304 = vec3(0.0);
        }
        float _305 = length(in_var_TEXCOORD6);
        bool _310;
        if (_305 > 9.9999997473787516355514526367188e-06)
        {
            _310 = _305 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _310 = false;
        }
        vec3 _316;
        if (_310)
        {
            _316 = in_var_TEXCOORD6 / vec3(_305);
        }
        else
        {
            _316 = vec3(0.0);
        }
        vec3 _324 = ((_304 * _292.x) + (_316 * _292.y)) + (_276 * _292.z);
        float _325 = length(_324);
        bool _330;
        if (_325 > 9.9999997473787516355514526367188e-06)
        {
            _330 = _325 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _330 = false;
        }
        vec3 _336;
        if (_330)
        {
            _336 = _324 / vec3(_325);
        }
        else
        {
            _336 = vec3(0.0);
        }
        float _339 = clamp(PbrFragmentParams.u_wrinkle_strength, 0.0, 1.0);
        bool _345;
        if (_339 > 0.0)
        {
            _345 = dot(_336, _336) > 9.9999999392252902907785028219223e-09;
        }
        else
        {
            _345 = false;
        }
        vec3 _368;
        if (_345)
        {
            vec3 _351 = (_276 * (1.0 - _339)) + (_336 * _339);
            float _352 = length(_351);
            bool _357;
            if (_352 > 9.9999997473787516355514526367188e-06)
            {
                _357 = _352 <= 3.4028234663852885981170418348452e+38;
            }
            else
            {
                _357 = false;
            }
            vec3 _363;
            if (_357)
            {
                _363 = _351 / vec3(_352);
            }
            else
            {
                _363 = vec3(0.0);
            }
            _368 = mix(_363, _276, bvec3(dot(_363, _363) < 9.9999999392252902907785028219223e-09));
        }
        else
        {
            _368 = _276;
        }
        _369 = _368;
    }
    else
    {
        _369 = _276;
    }
    vec3 _370 = normalize(in_var_TEXCOORD4);
    vec3 _373 = normalize(PbrFragmentParams.u_sun_dir);
    vec3 _375 = normalize(_370 + _373);
    float _376 = dot(_369, _370);
    float _377 = isnan(9.9999997473787516355514526367188e-05) ? _376 : (isnan(_376) ? 9.9999997473787516355514526367188e-05 : max(_376, 9.9999997473787516355514526367188e-05));
    float _378 = dot(_369, _373);
    float _379 = isnan(0.0) ? _378 : (isnan(_378) ? 0.0 : max(_378, 0.0));
    vec3 _383 = mix(vec3(0.039999999105930328369140625), _213, vec3(PbrFragmentParams.u_metallic));
    float _386 = PbrFragmentParams.u_roughness * PbrFragmentParams.u_roughness;
    float _387 = _386 * _386;
    float _388 = dot(_369, _375);
    float _389 = isnan(0.0) ? _388 : (isnan(_388) ? 0.0 : max(_388, 0.0));
    float _391 = _387 - 1.0;
    float _393 = ((_389 * _389) * _391) + 1.0;
    float _395 = (3.1415927410125732421875 * _393) * _393;
    float _398 = isnan(0.0) ? _376 : (isnan(_376) ? 0.0 : max(_376, 0.0));
    float _399 = PbrFragmentParams.u_roughness + 1.0;
    float _401 = (_399 * _399) * 0.125;
    float _402 = 1.0 - _401;
    float _404 = (_398 * _402) + _401;
    float _406 = _398 / (isnan(1.0000000116860974230803549289703e-07) ? _404 : (isnan(_404) ? 1.0000000116860974230803549289703e-07 : max(_404, 1.0000000116860974230803549289703e-07)));
    float _408 = (_379 * _402) + _401;
    float _412 = dot(_375, _370);
    vec3 _414 = vec3(1.0) - _383;
    vec3 _419 = _383 + (_414 * pow(clamp(1.0 - (isnan(0.0) ? _412 : (isnan(_412) ? 0.0 : max(_412, 0.0))), 0.0, 1.0), 5.0));
    float _422 = 4.0 * _377;
    vec3 _426 = (_419 * ((_387 / (isnan(1.0000000116860974230803549289703e-07) ? _395 : (isnan(_395) ? 1.0000000116860974230803549289703e-07 : max(_395, 1.0000000116860974230803549289703e-07)))) * ((_379 / (isnan(1.0000000116860974230803549289703e-07) ? _408 : (isnan(_408) ? 1.0000000116860974230803549289703e-07 : max(_408, 1.0000000116860974230803549289703e-07)))) * _406))) / vec3((_422 * _379) + 9.9999997473787516355514526367188e-05);
    vec3 _438;
    if (PbrFragmentParams.u_has_specular_map == 1)
    {
        _438 = _426 * texture(SPIRV_Cross_Combinedu_specular_mapu_specular_map_sampler, in_var_TEXCOORD2).x;
    }
    else
    {
        _438 = _426;
    }
    float _440 = 1.0 - PbrFragmentParams.u_metallic;
    vec3 _453;
    _453 = ((((((vec3(1.0) - _419) * _440) * _213) * vec3(0.3183098733425140380859375)) + _438) * (PbrFragmentParams.u_sun_color * PbrFragmentParams.u_sun_intensity)) * _379;
    vec3 _454;
    for (int _456 = 0; _456 < 4; _453 = _454, _456++)
    {
        if (_456 >= PbrFragmentParams.u_num_point_lights)
        {
            break;
        }
        vec3 _468 = PbrFragmentParams.u_point_light_pos[_456] - in_var_TEXCOORD0;
        float _469 = length(_468);
        bool _476;
        if (_469 < PbrFragmentParams.u_point_light_radius[_456])
        {
            _476 = _469 > 9.9999997473787516355514526367188e-05;
        }
        else
        {
            _476 = false;
        }
        if (_476)
        {
            vec3 _479 = normalize(_468);
            vec3 _481 = normalize(_370 + _479);
            float _482 = dot(_369, _479);
            float _483 = isnan(0.0) ? _482 : (isnan(_482) ? 0.0 : max(_482, 0.0));
            vec3 _536;
            if (_483 > 0.0)
            {
                float _490 = clamp(1.0 - pow(_469 / PbrFragmentParams.u_point_light_radius[_456], 4.0), 0.0, 1.0);
                float _495 = dot(_369, _481);
                float _496 = isnan(0.0) ? _495 : (isnan(_495) ? 0.0 : max(_495, 0.0));
                float _499 = ((_496 * _496) * _391) + 1.0;
                float _501 = (3.1415927410125732421875 * _499) * _499;
                float _505 = (_483 * _402) + _401;
                float _509 = dot(_481, _370);
                vec3 _515 = _383 + (_414 * pow(clamp(1.0 - (isnan(0.0) ? _509 : (isnan(_509) ? 0.0 : max(_509, 0.0))), 0.0, 1.0), 5.0));
                _536 = _453 + (((((((vec3(1.0) - _515) * _440) * _213) * vec3(0.3183098733425140380859375)) + ((_515 * ((_387 / (isnan(1.0000000116860974230803549289703e-07) ? _501 : (isnan(_501) ? 1.0000000116860974230803549289703e-07 : max(_501, 1.0000000116860974230803549289703e-07)))) * ((_483 / (isnan(1.0000000116860974230803549289703e-07) ? _505 : (isnan(_505) ? 1.0000000116860974230803549289703e-07 : max(_505, 1.0000000116860974230803549289703e-07)))) * _406))) / vec3((_422 * _483) + 9.9999997473787516355514526367188e-05))) * ((PbrFragmentParams.u_point_light_color[_456] * PbrFragmentParams.u_point_light_intensity[_456]) * ((_490 * _490) / ((_469 * _469) + 1.0)))) * _483);
            }
            else
            {
                _536 = _453;
            }
            _454 = _536;
        }
        else
        {
            _454 = _453;
        }
    }
    vec3 _538 = reflect(-_370, _369);
    vec3 _615;
    do
    {
        if (PbrFragmentParams.u_env_mode == 1)
        {
            float _547 = _538.y;
            _615 = mix(vec3(0.75, 0.7799999713897705078125, 0.819999992847442626953125), mix(vec3(0.819999992847442626953125, 0.85000002384185791015625, 0.89999997615814208984375), vec3(0.579999983310699462890625, 0.64999997615814208984375, 0.7400000095367431640625), vec3(clamp(_547, 0.0, 1.0))), vec3(smoothstep(-0.100000001490116119384765625, 0.100000001490116119384765625, _547)));
            break;
        }
        else
        {
            if (PbrFragmentParams.u_env_mode == 2)
            {
                _615 = mix(vec3(0.0500000007450580596923828125, 0.0500000007450580596923828125, 0.0599999986588954925537109375), vec3(0.119999997317790985107421875, 0.10999999940395355224609375, 0.100000001490116119384765625), vec3(clamp((_538.y * 0.5) + 0.5, 0.0, 1.0)));
                break;
            }
        }
        float _563 = _538.y;
        float _564 = clamp(_563, 0.0, 1.0);
        float _571 = dot(_538, _373);
        vec3 _578 = mix(mix(vec3(0.980000019073486328125, 0.579999983310699462890625, 0.2599999904632568359375), vec3(0.4799999892711639404296875, 0.2800000011920928955078125, 0.4199999868869781494140625), vec3(smoothstep(0.0, 0.300000011920928955078125, _564))), vec3(0.07999999821186065673828125, 0.14000000059604644775390625, 0.319999992847442626953125), vec3(smoothstep(0.300000011920928955078125, 1.0, _564))) + (PbrFragmentParams.u_sun_color * (pow(isnan(0.0) ? _571 : (isnan(_571) ? 0.0 : max(_571, 0.0)), mix(256.0, 8.0, PbrFragmentParams.u_roughness)) * mix(3.5, 0.5, PbrFragmentParams.u_roughness)));
        float _581 = atan(_538.z, _538.x);
        bool _596;
        if (_563 > 0.0)
        {
            _596 = _563 < ((0.039999999105930328369140625 + (0.07999999821186065673828125 * abs(sin(_581 * 6.0)))) + (0.119999997317790985107421875 * abs(cos(_581 * 14.0))));
        }
        else
        {
            _596 = false;
        }
        vec3 _611;
        if (_596)
        {
            _611 = mix(vec3(0.0500000007450580596923828125, 0.0599999986588954925537109375, 0.0900000035762786865234375) + (vec3(1.7999999523162841796875, 1.39999997615814208984375, 0.800000011920928955078125) * (step(0.64999997615814208984375, fract(_581 * 32.0)) * step(0.60000002384185791015625, fract(_563 * 50.0)))), _578, vec3(PbrFragmentParams.u_roughness * 0.699999988079071044921875));
        }
        else
        {
            _611 = _578;
        }
        _615 = mix(vec3(0.07999999821186065673828125, 0.070000000298023223876953125, 0.0900000035762786865234375), _611, vec3(smoothstep(-0.1500000059604644775390625, 0.0500000007450580596923828125, _563)));
        break;
    } while(false);
    vec3 _627 = vec3(1.0 - PbrFragmentParams.u_roughness);
    vec3 _634 = _383 + ((mix(mix(max(_627, _383), _383, isnan(_627)), _627, isnan(_383)) - _383) * pow(clamp(1.0 - _377, 0.0, 1.0), 5.0));
    vec3 _659 = mix((_453 + (((((vec3(1.0) - _634) * _440) * mix(PbrFragmentParams.u_ambient_ground, PbrFragmentParams.u_ambient_sky, vec3(clamp((_369.y * 0.5) + 0.5, 0.0, 1.0)))) * _213) + (_634 * _615))) + PbrFragmentParams.u_emissive, PbrFragmentParams.u_fog_color, vec3(clamp(1.0 - exp((-length(PbrFragmentParams.u_cam_pos - in_var_TEXCOORD0)) * PbrFragmentParams.u_fog_density), 0.0, 1.0)));
    out_var_SV_Target = vec4(pow(clamp((_659 * ((_659 * 2.5099999904632568359375) + vec3(0.02999999932944774627685546875))) / ((_659 * ((_659 * 2.4300000667572021484375) + vec3(0.589999973773956298828125))) + vec3(0.14000000059604644775390625)), vec3(0.0), vec3(1.0)), vec3(0.4545454680919647216796875)), _194);
}

