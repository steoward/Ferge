#version 450

layout(binding = 0, std140) uniform type_LightingParams
{
    layout(row_major) mat4 u_light_view_proj;
    float u_shadow_bias;
    vec2 u_inv_resolution;
    vec2 u_shadow_inv_size;
    float u_shadow_texel_world;
    vec3 u_light_dir;
    vec3 u_light_color;
    vec3 u_eye;
    vec3 u_background;
    vec3 u_fog_color;
    float u_fog_density;
    int u_num_point_lights;
    vec3 u_point_light_pos[4];
    vec3 u_point_light_color[4];
    float u_point_light_intensity[4];
    float u_point_light_radius[4];
    int u_num_spot_lights;
    vec3 u_spot_light_pos[4];
    vec3 u_spot_light_dir[4];
    vec3 u_spot_light_color[4];
    float u_spot_light_intensity[4];
    float u_spot_light_radius[4];
    float u_spot_light_inner[4];
    float u_spot_light_outer[4];
    layout(row_major) mat4 u_spot_light_vp;
    float u_spot_shadow_bias;
    vec2 u_spot_shadow_inv_size;
    float u_spot_shadow_texel_per_unit;
    int u_spot_shadow_index;
    vec3 u_point_shadow_pos;
    layout(row_major) mat4 u_point_shadow_faces[6];
    float u_point_shadow_bias;
    float u_point_shadow_texel_per_unit;
    int u_point_shadow_index;
} LightingParams;

uniform sampler2D SPIRV_Cross_Combinedu_positionu_position_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_albedou_albedo_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_normalu_normal_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_shadow_mapu_shadow_map_sampler;
uniform samplerCube SPIRV_Cross_Combinedu_point_shadow_cubeu_point_shadow_cube_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_spot_shadow_mapu_spot_shadow_map_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    vec4 _907;
    do
    {
        vec4 _135 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0);
        if (_135.w < 0.5)
        {
            _907 = vec4(LightingParams.u_background, 0.0);
            break;
        }
        vec4 _149 = texture(SPIRV_Cross_Combinedu_albedou_albedo_sampler, in_var_TEXCOORD0);
        vec3 _150 = _149.xyz;
        float _152 = clamp(_149.w, 0.0500000007450580596923828125, 1.0);
        vec4 _156 = texture(SPIRV_Cross_Combinedu_normalu_normal_sampler, in_var_TEXCOORD0);
        vec3 _157 = _156.xyz;
        vec3 _164;
        if (length(_157) > 9.9999997473787516355514526367188e-06)
        {
            _164 = normalize(_157);
        }
        else
        {
            _164 = vec3(0.0, 1.0, 0.0);
        }
        float _166 = clamp(_156.w, 0.0, 1.0);
        vec3 _167 = _135.xyz;
        vec3 _170 = -LightingParams.u_light_dir;
        float _171 = length(_170);
        vec3 _178;
        if (_171 > 9.9999997473787516355514526367188e-06)
        {
            _178 = _170 / vec3(_171);
        }
        else
        {
            _178 = vec3(0.0);
        }
        vec3 _181 = LightingParams.u_eye - _167;
        float _182 = length(_181);
        vec3 _189;
        if (_182 > 9.9999997473787516355514526367188e-06)
        {
            _189 = _181 / vec3(_182);
        }
        else
        {
            _189 = vec3(0.0);
        }
        float _192 = isnan(0.0) ? LightingParams.u_shadow_texel_world : (isnan(LightingParams.u_shadow_texel_world) ? 0.0 : max(LightingParams.u_shadow_texel_world, 0.0));
        float _277;
        do
        {
            vec4 _204 = vec4(_167 + (_164 * (isnan(_192) ? 0.0199999995529651641845703125 : (isnan(0.0199999995529651641845703125) ? _192 : max(0.0199999995529651641845703125, _192)))), 1.0) * spvWorkaroundRowMajor(LightingParams.u_light_view_proj);
            float _205 = _204.w;
            if (_205 <= 0.0)
            {
                _277 = 1.0;
                break;
            }
            vec3 _213 = ((_204.xyz / vec3(_205)) * 0.5) + vec3(0.5);
            float _214 = _213.z;
            bool _220;
            if (!(_214 > 1.0))
            {
                _220 = _213.x < 0.0;
            }
            else
            {
                _220 = true;
            }
            bool _226;
            if (!_220)
            {
                _226 = _213.x > 1.0;
            }
            else
            {
                _226 = true;
            }
            bool _232;
            if (!_226)
            {
                _232 = _213.y < 0.0;
            }
            else
            {
                _232 = true;
            }
            bool _238;
            if (!_232)
            {
                _238 = _213.y > 1.0;
            }
            else
            {
                _238 = true;
            }
            if (_238)
            {
                _277 = 1.0;
                break;
            }
            float _242;
            int _245;
            _242 = 0.0;
            _245 = -1;
            float _243;
            for (; _245 <= 1; _242 = _243, _245++)
            {
                _243 = _242;
                for (int _253 = -1; _253 <= 1; )
                {
                    _243 += float((_214 - LightingParams.u_shadow_bias) <= texture(SPIRV_Cross_Combinedu_shadow_mapu_shadow_map_sampler, _213.xy + ((vec2(float(_253), float(_245)) * LightingParams.u_shadow_inv_size) * 1.5)).x);
                    _253++;
                    continue;
                }
            }
            _277 = _242 * 0.111111111938953399658203125;
            break;
        } while(false);
        vec3 _281 = (-_181) / vec3(isnan(9.9999997473787516355514526367188e-06) ? _182 : (isnan(_182) ? 9.9999997473787516355514526367188e-06 : max(_182, 9.9999997473787516355514526367188e-06)));
        float _282 = _182 * 0.0500000007450580596923828125;
        float _283 = isnan(_282) ? 0.100000001490116119384765625 : (isnan(0.100000001490116119384765625) ? _282 : max(0.100000001490116119384765625, _282));
        float _285;
        _285 = 0.0;
        float _286;
        for (int _288 = 0; _288 < 8; _285 = _286, _288++)
        {
            float _294 = float(_288) * 0.785398185253143310546875;
            vec4 _306 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0 + ((vec2(cos(_294), sin(_294)) * LightingParams.u_inv_resolution) * 3.0));
            if (_306.w < 0.5)
            {
                _286 = _285;
                continue;
            }
            vec3 _311 = _306.xyz;
            if (abs(dot(_311 - LightingParams.u_eye, _281) - _182) > _283)
            {
                _286 = _285;
                continue;
            }
            vec3 _319 = _311 - _167;
            float _320 = length(_319);
            bool _325;
            if (_320 > 0.001000000047497451305389404296875)
            {
                _325 = _320 < 0.60000002384185791015625;
            }
            else
            {
                _325 = false;
            }
            float _333;
            if (_325)
            {
                float _330 = dot(normalize(_319), _164) - 0.100000001490116119384765625;
                _333 = _285 + (isnan(_330) ? 0.0 : (isnan(0.0) ? _330 : max(0.0, _330)));
            }
            else
            {
                _333 = _285;
            }
            _286 = _333;
        }
        float _336 = clamp(1.0 - (0.119999997317790985107421875 * _285), 0.4000000059604644775390625, 1.0);
        vec3 _402;
        do
        {
            float _341 = dot(_164, _178);
            float _342 = isnan(0.0) ? _341 : (isnan(_341) ? 0.0 : max(_341, 0.0));
            if (_342 <= 0.0)
            {
                _402 = vec3(0.0);
                break;
            }
            float _346 = dot(_164, _189);
            float _347 = isnan(9.9999997473787516355514526367188e-05) ? _346 : (isnan(_346) ? 9.9999997473787516355514526367188e-05 : max(_346, 9.9999997473787516355514526367188e-05));
            vec3 _348 = _178 + _189;
            float _349 = length(_348);
            vec3 _356;
            if (_349 > 9.9999997473787516355514526367188e-06)
            {
                _356 = _348 / vec3(_349);
            }
            else
            {
                _356 = vec3(0.0);
            }
            float _357 = dot(_164, _356);
            float _358 = isnan(0.0) ? _357 : (isnan(_357) ? 0.0 : max(_357, 0.0));
            float _359 = dot(_189, _356);
            float _361 = _152 * _152;
            float _362 = isnan(9.9999997473787516355514526367188e-05) ? _361 : (isnan(_361) ? 9.9999997473787516355514526367188e-05 : max(_361, 9.9999997473787516355514526367188e-05));
            float _363 = _362 * _362;
            float _367 = ((_358 * _358) * (_363 - 1.0)) + 1.0;
            float _371 = _152 + 1.0;
            float _373 = (_371 * _371) * 0.125;
            float _374 = 1.0 - _373;
            vec3 _383 = mix(vec3(0.039999999105930328369140625), _150, vec3(_166));
            float _392 = (4.0 * _342) * _347;
            _402 = (((_150 * ((1.0 - _166) * 0.3183098733425140380859375)) + ((_383 + ((vec3(1.0) - _383) * pow(clamp(1.0 - (isnan(0.0) ? _359 : (isnan(_359) ? 0.0 : max(_359, 0.0))), 0.0, 1.0), 5.0))) * (((_363 / ((3.1415927410125732421875 * _367) * _367)) * ((_342 / ((_342 * _374) + _373)) * (_347 / ((_347 * _374) + _373)))) / (isnan(9.9999997473787516355514526367188e-05) ? _392 : (isnan(_392) ? 9.9999997473787516355514526367188e-05 : max(_392, 9.9999997473787516355514526367188e-05)))))) * _342) * LightingParams.u_light_color;
            break;
        } while(false);
        vec3 _406;
        _406 = (_402 * _277) * _336;
        vec3 _407;
        for (int _409 = 0; _409 < 4; _406 = _407, _409++)
        {
            if (_409 >= LightingParams.u_num_point_lights)
            {
                break;
            }
            vec3 _421 = LightingParams.u_point_light_pos[_409] - _167;
            float _422 = length(_421);
            bool _429;
            if (!(_422 >= LightingParams.u_point_light_radius[_409]))
            {
                _429 = _422 < 9.9999997473787516355514526367188e-06;
            }
            else
            {
                _429 = true;
            }
            if (_429)
            {
                _407 = _406;
                continue;
            }
            float _433 = 1.0 - (_422 / LightingParams.u_point_light_radius[_409]);
            float _561;
            if (_409 == LightingParams.u_point_shadow_index)
            {
                float _441 = LightingParams.u_point_shadow_texel_per_unit * _422;
                float _442 = isnan(0.0) ? _441 : (isnan(_441) ? 0.0 : max(_441, 0.0));
                vec3 _445 = _167 + (_164 * (isnan(_442) ? 0.0199999995529651641845703125 : (isnan(0.0199999995529651641845703125) ? _442 : max(0.0199999995529651641845703125, _442))));
                float _560;
                do
                {
                    vec3 _450 = _445 - LightingParams.u_point_shadow_pos;
                    float _451 = length(_450);
                    vec3 _458;
                    if (_451 > 9.9999997473787516355514526367188e-06)
                    {
                        _458 = _450 / vec3(_451);
                    }
                    else
                    {
                        _458 = vec3(0.0);
                    }
                    int _485;
                    do
                    {
                        vec3 _461 = abs(_458);
                        float _462 = _461.x;
                        float _463 = _461.y;
                        bool _469;
                        if (_462 >= _463)
                        {
                            _469 = _462 >= _461.z;
                        }
                        else
                        {
                            _469 = false;
                        }
                        if (_469)
                        {
                            _485 = (_458.x >= 0.0) ? 0 : 1;
                            break;
                        }
                        if (_463 >= _461.z)
                        {
                            _485 = (_458.y >= 0.0) ? 2 : 3;
                            break;
                        }
                        _485 = (_458.z >= 0.0) ? 4 : 5;
                        break;
                    } while(false);
                    vec4 _492 = vec4(_445, 1.0) * spvWorkaroundRowMajor(LightingParams.u_point_shadow_faces[_485]);
                    float _493 = _492.w;
                    if (_493 <= 0.0)
                    {
                        _560 = 1.0;
                        break;
                    }
                    float _500 = ((_492.z / _493) * 0.5) + 0.5;
                    vec3 _506 = cross(mix(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0), bvec3(abs(_458.y) > 0.9900000095367431640625)), _458);
                    float _507 = length(_506);
                    vec3 _514;
                    if (_507 > 9.9999997473787516355514526367188e-06)
                    {
                        _514 = _506 / vec3(_507);
                    }
                    else
                    {
                        _514 = vec3(0.0);
                    }
                    vec3 _515 = cross(_458, _514);
                    float _517;
                    _517 = 0.0;
                    float _518;
                    for (int _520 = -1; _520 <= 1; _517 = _518, _520++)
                    {
                        _518 = _517;
                        float _526;
                        for (int _528 = -1; _528 <= 1; _518 = _526, _528++)
                        {
                            vec3 _539 = _458 + (((_514 * float(_528)) + (_515 * float(_520))) * 0.0040000001899898052215576171875);
                            float _540 = length(_539);
                            vec3 _547;
                            if (_540 > 9.9999997473787516355514526367188e-06)
                            {
                                _547 = _539 / vec3(_540);
                            }
                            else
                            {
                                _547 = vec3(0.0);
                            }
                            _526 = _518 + float((_500 - LightingParams.u_point_shadow_bias) <= texture(SPIRV_Cross_Combinedu_point_shadow_cubeu_point_shadow_cube_sampler, _547).x);
                        }
                    }
                    _560 = float(_517 >= 5.0);
                    break;
                } while(false);
                _561 = _560;
            }
            else
            {
                _561 = 1.0;
            }
            vec3 _571 = _421 / vec3(_422);
            vec3 _635;
            do
            {
                float _574 = dot(_164, _571);
                float _575 = isnan(0.0) ? _574 : (isnan(_574) ? 0.0 : max(_574, 0.0));
                if (_575 <= 0.0)
                {
                    _635 = vec3(0.0);
                    break;
                }
                float _579 = dot(_164, _189);
                float _580 = isnan(9.9999997473787516355514526367188e-05) ? _579 : (isnan(_579) ? 9.9999997473787516355514526367188e-05 : max(_579, 9.9999997473787516355514526367188e-05));
                vec3 _581 = _571 + _189;
                float _582 = length(_581);
                vec3 _589;
                if (_582 > 9.9999997473787516355514526367188e-06)
                {
                    _589 = _581 / vec3(_582);
                }
                else
                {
                    _589 = vec3(0.0);
                }
                float _590 = dot(_164, _589);
                float _591 = isnan(0.0) ? _590 : (isnan(_590) ? 0.0 : max(_590, 0.0));
                float _592 = dot(_189, _589);
                float _594 = _152 * _152;
                float _595 = isnan(9.9999997473787516355514526367188e-05) ? _594 : (isnan(_594) ? 9.9999997473787516355514526367188e-05 : max(_594, 9.9999997473787516355514526367188e-05));
                float _596 = _595 * _595;
                float _600 = ((_591 * _591) * (_596 - 1.0)) + 1.0;
                float _604 = _152 + 1.0;
                float _606 = (_604 * _604) * 0.125;
                float _607 = 1.0 - _606;
                vec3 _616 = mix(vec3(0.039999999105930328369140625), _150, vec3(_166));
                float _625 = (4.0 * _575) * _580;
                _635 = (((_150 * ((1.0 - _166) * 0.3183098733425140380859375)) + ((_616 + ((vec3(1.0) - _616) * pow(clamp(1.0 - (isnan(0.0) ? _592 : (isnan(_592) ? 0.0 : max(_592, 0.0))), 0.0, 1.0), 5.0))) * (((_596 / ((3.1415927410125732421875 * _600) * _600)) * ((_575 / ((_575 * _607) + _606)) * (_580 / ((_580 * _607) + _606)))) / (isnan(9.9999997473787516355514526367188e-05) ? _625 : (isnan(_625) ? 9.9999997473787516355514526367188e-05 : max(_625, 9.9999997473787516355514526367188e-05)))))) * _575) * ((((LightingParams.u_point_light_color[_409] * LightingParams.u_point_light_intensity[_409]) * _433) * _433) * _561);
                break;
            } while(false);
            _407 = _406 + (_635 * _336);
        }
        vec3 _639;
        _639 = _406;
        vec3 _640;
        for (int _642 = 0; _642 < 4; _639 = _640, _642++)
        {
            if (_642 >= LightingParams.u_num_spot_lights)
            {
                break;
            }
            vec3 _654 = LightingParams.u_spot_light_pos[_642] - _167;
            float _655 = length(_654);
            bool _662;
            if (!(_655 >= LightingParams.u_spot_light_radius[_642]))
            {
                _662 = _655 < 9.9999997473787516355514526367188e-06;
            }
            else
            {
                _662 = true;
            }
            if (_662)
            {
                _640 = _639;
                continue;
            }
            vec3 _666 = _654 / vec3(_655);
            float _670 = length(LightingParams.u_spot_light_dir[_642]);
            vec3 _677;
            if (_670 > 9.9999997473787516355514526367188e-06)
            {
                _677 = LightingParams.u_spot_light_dir[_642] / vec3(_670);
            }
            else
            {
                _677 = vec3(0.0);
            }
            float _678 = dot(-_666, _677);
            if (_678 <= LightingParams.u_spot_light_outer[_642])
            {
                _640 = _639;
                continue;
            }
            float _687 = LightingParams.u_spot_light_inner[_642] - LightingParams.u_spot_light_outer[_642];
            float _692 = 1.0 - (_655 / LightingParams.u_spot_light_radius[_642]);
            float _787;
            if (_642 == LightingParams.u_spot_shadow_index)
            {
                float _700 = LightingParams.u_spot_shadow_texel_per_unit * _655;
                float _701 = isnan(0.0) ? _700 : (isnan(_700) ? 0.0 : max(_700, 0.0));
                float _786;
                do
                {
                    vec4 _713 = vec4(_167 + (_164 * (isnan(_701) ? 0.0199999995529651641845703125 : (isnan(0.0199999995529651641845703125) ? _701 : max(0.0199999995529651641845703125, _701)))), 1.0) * spvWorkaroundRowMajor(LightingParams.u_spot_light_vp);
                    float _714 = _713.w;
                    if (_714 <= 0.0)
                    {
                        _786 = 1.0;
                        break;
                    }
                    vec3 _722 = ((_713.xyz / vec3(_714)) * 0.5) + vec3(0.5);
                    float _723 = _722.z;
                    bool _729;
                    if (!(_723 > 1.0))
                    {
                        _729 = _722.x < 0.0;
                    }
                    else
                    {
                        _729 = true;
                    }
                    bool _735;
                    if (!_729)
                    {
                        _735 = _722.x > 1.0;
                    }
                    else
                    {
                        _735 = true;
                    }
                    bool _741;
                    if (!_735)
                    {
                        _741 = _722.y < 0.0;
                    }
                    else
                    {
                        _741 = true;
                    }
                    bool _747;
                    if (!_741)
                    {
                        _747 = _722.y > 1.0;
                    }
                    else
                    {
                        _747 = true;
                    }
                    if (_747)
                    {
                        _786 = 1.0;
                        break;
                    }
                    float _751;
                    int _754;
                    _751 = 0.0;
                    _754 = -1;
                    float _752;
                    for (; _754 <= 1; _751 = _752, _754++)
                    {
                        _752 = _751;
                        for (int _762 = -1; _762 <= 1; )
                        {
                            _752 += float((_723 - LightingParams.u_spot_shadow_bias) <= texture(SPIRV_Cross_Combinedu_spot_shadow_mapu_spot_shadow_map_sampler, _722.xy + (vec2(float(_762), float(_754)) * LightingParams.u_spot_shadow_inv_size)).x);
                            _762++;
                            continue;
                        }
                    }
                    _786 = float(_751 >= 5.0);
                    break;
                } while(false);
                _787 = _786;
            }
            else
            {
                _787 = 1.0;
            }
            vec3 _860;
            do
            {
                float _799 = dot(_164, _666);
                float _800 = isnan(0.0) ? _799 : (isnan(_799) ? 0.0 : max(_799, 0.0));
                if (_800 <= 0.0)
                {
                    _860 = vec3(0.0);
                    break;
                }
                float _804 = dot(_164, _189);
                float _805 = isnan(9.9999997473787516355514526367188e-05) ? _804 : (isnan(_804) ? 9.9999997473787516355514526367188e-05 : max(_804, 9.9999997473787516355514526367188e-05));
                vec3 _806 = _666 + _189;
                float _807 = length(_806);
                vec3 _814;
                if (_807 > 9.9999997473787516355514526367188e-06)
                {
                    _814 = _806 / vec3(_807);
                }
                else
                {
                    _814 = vec3(0.0);
                }
                float _815 = dot(_164, _814);
                float _816 = isnan(0.0) ? _815 : (isnan(_815) ? 0.0 : max(_815, 0.0));
                float _817 = dot(_189, _814);
                float _819 = _152 * _152;
                float _820 = isnan(9.9999997473787516355514526367188e-05) ? _819 : (isnan(_819) ? 9.9999997473787516355514526367188e-05 : max(_819, 9.9999997473787516355514526367188e-05));
                float _821 = _820 * _820;
                float _825 = ((_816 * _816) * (_821 - 1.0)) + 1.0;
                float _829 = _152 + 1.0;
                float _831 = (_829 * _829) * 0.125;
                float _832 = 1.0 - _831;
                vec3 _841 = mix(vec3(0.039999999105930328369140625), _150, vec3(_166));
                float _850 = (4.0 * _800) * _805;
                _860 = (((_150 * ((1.0 - _166) * 0.3183098733425140380859375)) + ((_841 + ((vec3(1.0) - _841) * pow(clamp(1.0 - (isnan(0.0) ? _817 : (isnan(_817) ? 0.0 : max(_817, 0.0))), 0.0, 1.0), 5.0))) * (((_821 / ((3.1415927410125732421875 * _825) * _825)) * ((_800 / ((_800 * _832) + _831)) * (_805 / ((_805 * _832) + _831)))) / (isnan(9.9999997473787516355514526367188e-05) ? _850 : (isnan(_850) ? 9.9999997473787516355514526367188e-05 : max(_850, 9.9999997473787516355514526367188e-05)))))) * _800) * (((((LightingParams.u_spot_light_color[_642] * LightingParams.u_spot_light_intensity[_642]) * _692) * _692) * clamp((_678 - LightingParams.u_spot_light_outer[_642]) / (isnan(9.9999997473787516355514526367188e-05) ? _687 : (isnan(_687) ? 9.9999997473787516355514526367188e-05 : max(_687, 9.9999997473787516355514526367188e-05))), 0.0, 1.0)) * _787);
                break;
            } while(false);
            _640 = _639 + (_860 * _336);
        }
        vec3 _872 = mix(vec3(0.039999999105930328369140625), _150, vec3(_166));
        float _873 = dot(_164, _189);
        vec3 _876 = vec3(1.0 - _152);
        _907 = vec4(mix((_639 + ((mix(vec3(0.0500000007450580596923828125, 0.0500000007450580596923828125, 0.0599999986588954925537109375), vec3(0.3499999940395355224609375, 0.4199999868869781494140625, 0.550000011920928955078125), vec3(clamp((reflect(-_189, _164).y * 0.5) + 0.5, 0.0, 1.0))) * (_872 + ((mix(mix(max(_876, _872), _872, isnan(_876)), _876, isnan(_872)) - _872) * pow(clamp(1.0 - (isnan(9.9999997473787516355514526367188e-05) ? _873 : (isnan(_873) ? 9.9999997473787516355514526367188e-05 : max(_873, 9.9999997473787516355514526367188e-05))), 0.0, 1.0), 5.0)))) * _336)) + ((_150 * vec3(0.039999999105930328369140625, 0.04500000178813934326171875, 0.054999999701976776123046875)) * _336), LightingParams.u_fog_color, vec3(clamp(1.0 - exp((-LightingParams.u_fog_density) * length(_167 - LightingParams.u_eye)), 0.0, 1.0))), 1.0);
        break;
    } while(false);
    out_var_SV_Target = _907;
}

