#version 450

layout(binding = 0, std140) uniform type_LightingParams
{
    layout(row_major) mat4 u_cascade_light_vp[8];
    float u_cascade_splits[8];
    float u_cascade_bias[8];
    float u_cascade_texel[8];
    int u_cascade_count;
    layout(row_major) mat4 u_cascade_view;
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
uniform sampler2DArray SPIRV_Cross_Combinedu_cascade_shadow_mapu_cascade_shadow_map_sampler;
uniform samplerCube SPIRV_Cross_Combinedu_point_shadow_cubeu_point_shadow_cube_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_spot_shadow_mapu_spot_shadow_map_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target;

mat4 spvWorkaroundRowMajor(mat4 wrap) { return wrap; }

void main()
{
    vec4 _953;
    do
    {
        vec4 _144 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0);
        if (_144.w < 0.5)
        {
            _953 = vec4(LightingParams.u_background, 0.0);
            break;
        }
        vec4 _158 = texture(SPIRV_Cross_Combinedu_albedou_albedo_sampler, in_var_TEXCOORD0);
        vec3 _159 = _158.xyz;
        float _161 = clamp(_158.w, 0.0500000007450580596923828125, 1.0);
        vec4 _165 = texture(SPIRV_Cross_Combinedu_normalu_normal_sampler, in_var_TEXCOORD0);
        vec3 _166 = _165.xyz;
        vec3 _173;
        if (length(_166) > 9.9999997473787516355514526367188e-06)
        {
            _173 = normalize(_166);
        }
        else
        {
            _173 = vec3(0.0, 1.0, 0.0);
        }
        float _175 = clamp(_165.w, 0.0, 1.0);
        vec3 _176 = _144.xyz;
        vec3 _179 = -LightingParams.u_light_dir;
        float _180 = length(_179);
        vec3 _187;
        if (_180 > 9.9999997473787516355514526367188e-06)
        {
            _187 = _179 / vec3(_180);
        }
        else
        {
            _187 = vec3(0.0);
        }
        vec3 _190 = LightingParams.u_eye - _176;
        float _191 = length(_190);
        vec3 _198;
        if (_191 > 9.9999997473787516355514526367188e-06)
        {
            _198 = _190 / vec3(_191);
        }
        else
        {
            _198 = vec3(0.0);
        }
        float _323;
        do
        {
            float _209 = -(vec4(_144.xyz, 1.0) * spvWorkaroundRowMajor(LightingParams.u_cascade_view)).z;
            int _214;
            _214 = 0;
            int _215;
            for (int _211 = 0; _211 < 8; _211++, _214 = _215)
            {
                if (_211 >= LightingParams.u_cascade_count)
                {
                    break;
                }
                if (_209 >= LightingParams.u_cascade_splits[_211])
                {
                    _215 = _211 + 1;
                }
                else
                {
                    _215 = _214;
                }
            }
            int _234 = min(_214, max((LightingParams.u_cascade_count - 1), 0));
            vec4 _246 = vec4(_176 + (_173 * (isnan(LightingParams.u_cascade_texel[_234]) ? 0.0199999995529651641845703125 : (isnan(0.0199999995529651641845703125) ? LightingParams.u_cascade_texel[_234] : max(0.0199999995529651641845703125, LightingParams.u_cascade_texel[_234])))), 1.0) * spvWorkaroundRowMajor(LightingParams.u_cascade_light_vp[_234]);
            float _247 = _246.w;
            if (_247 <= 0.0)
            {
                _323 = 1.0;
                break;
            }
            vec3 _255 = ((_246.xyz / vec3(_247)) * 0.5) + vec3(0.5);
            float _256 = _255.z;
            bool _262;
            if (!(_256 > 1.0))
            {
                _262 = _255.x < 0.0;
            }
            else
            {
                _262 = true;
            }
            bool _268;
            if (!_262)
            {
                _268 = _255.x > 1.0;
            }
            else
            {
                _268 = true;
            }
            bool _274;
            if (!_268)
            {
                _274 = _255.y < 0.0;
            }
            else
            {
                _274 = true;
            }
            bool _280;
            if (!_274)
            {
                _280 = _255.y > 1.0;
            }
            else
            {
                _280 = true;
            }
            if (_280)
            {
                _323 = 1.0;
                break;
            }
            float _284;
            int _287;
            _284 = 0.0;
            _287 = -1;
            float _285;
            for (; _287 <= 1; _284 = _285, _287++)
            {
                _285 = _284;
                for (int _295 = -1; _295 <= 1; )
                {
                    _285 += float((_256 - LightingParams.u_cascade_bias[_234]) <= texture(SPIRV_Cross_Combinedu_cascade_shadow_mapu_cascade_shadow_map_sampler, vec3(_255.xy + ((vec2(float(_295), float(_287)) * LightingParams.u_shadow_inv_size) * 1.5), float(_234))).x);
                    _295++;
                    continue;
                }
            }
            _323 = _284 * 0.111111111938953399658203125;
            break;
        } while(false);
        vec3 _327 = (-_190) / vec3(isnan(9.9999997473787516355514526367188e-06) ? _191 : (isnan(_191) ? 9.9999997473787516355514526367188e-06 : max(_191, 9.9999997473787516355514526367188e-06)));
        float _328 = _191 * 0.0500000007450580596923828125;
        float _329 = isnan(_328) ? 0.100000001490116119384765625 : (isnan(0.100000001490116119384765625) ? _328 : max(0.100000001490116119384765625, _328));
        float _331;
        _331 = 0.0;
        float _332;
        for (int _334 = 0; _334 < 8; _331 = _332, _334++)
        {
            float _340 = float(_334) * 0.785398185253143310546875;
            vec4 _352 = texture(SPIRV_Cross_Combinedu_positionu_position_sampler, in_var_TEXCOORD0 + ((vec2(cos(_340), sin(_340)) * LightingParams.u_inv_resolution) * 3.0));
            if (_352.w < 0.5)
            {
                _332 = _331;
                continue;
            }
            vec3 _357 = _352.xyz;
            if (abs(dot(_357 - LightingParams.u_eye, _327) - _191) > _329)
            {
                _332 = _331;
                continue;
            }
            vec3 _365 = _357 - _176;
            float _366 = length(_365);
            bool _371;
            if (_366 > 0.001000000047497451305389404296875)
            {
                _371 = _366 < 0.60000002384185791015625;
            }
            else
            {
                _371 = false;
            }
            float _379;
            if (_371)
            {
                float _376 = dot(normalize(_365), _173) - 0.100000001490116119384765625;
                _379 = _331 + (isnan(_376) ? 0.0 : (isnan(0.0) ? _376 : max(0.0, _376)));
            }
            else
            {
                _379 = _331;
            }
            _332 = _379;
        }
        float _382 = clamp(1.0 - (0.119999997317790985107421875 * _331), 0.4000000059604644775390625, 1.0);
        vec3 _448;
        do
        {
            float _387 = dot(_173, _187);
            float _388 = isnan(0.0) ? _387 : (isnan(_387) ? 0.0 : max(_387, 0.0));
            if (_388 <= 0.0)
            {
                _448 = vec3(0.0);
                break;
            }
            float _392 = dot(_173, _198);
            float _393 = isnan(9.9999997473787516355514526367188e-05) ? _392 : (isnan(_392) ? 9.9999997473787516355514526367188e-05 : max(_392, 9.9999997473787516355514526367188e-05));
            vec3 _394 = _187 + _198;
            float _395 = length(_394);
            vec3 _402;
            if (_395 > 9.9999997473787516355514526367188e-06)
            {
                _402 = _394 / vec3(_395);
            }
            else
            {
                _402 = vec3(0.0);
            }
            float _403 = dot(_173, _402);
            float _404 = isnan(0.0) ? _403 : (isnan(_403) ? 0.0 : max(_403, 0.0));
            float _405 = dot(_198, _402);
            float _407 = _161 * _161;
            float _408 = isnan(9.9999997473787516355514526367188e-05) ? _407 : (isnan(_407) ? 9.9999997473787516355514526367188e-05 : max(_407, 9.9999997473787516355514526367188e-05));
            float _409 = _408 * _408;
            float _413 = ((_404 * _404) * (_409 - 1.0)) + 1.0;
            float _417 = _161 + 1.0;
            float _419 = (_417 * _417) * 0.125;
            float _420 = 1.0 - _419;
            vec3 _429 = mix(vec3(0.039999999105930328369140625), _159, vec3(_175));
            float _438 = (4.0 * _388) * _393;
            _448 = (((_159 * ((1.0 - _175) * 0.3183098733425140380859375)) + ((_429 + ((vec3(1.0) - _429) * pow(clamp(1.0 - (isnan(0.0) ? _405 : (isnan(_405) ? 0.0 : max(_405, 0.0))), 0.0, 1.0), 5.0))) * (((_409 / ((3.1415927410125732421875 * _413) * _413)) * ((_388 / ((_388 * _420) + _419)) * (_393 / ((_393 * _420) + _419)))) / (isnan(9.9999997473787516355514526367188e-05) ? _438 : (isnan(_438) ? 9.9999997473787516355514526367188e-05 : max(_438, 9.9999997473787516355514526367188e-05)))))) * _388) * LightingParams.u_light_color;
            break;
        } while(false);
        vec3 _452;
        _452 = (_448 * _323) * _382;
        vec3 _453;
        for (int _455 = 0; _455 < 4; _452 = _453, _455++)
        {
            if (_455 >= LightingParams.u_num_point_lights)
            {
                break;
            }
            vec3 _467 = LightingParams.u_point_light_pos[_455] - _176;
            float _468 = length(_467);
            bool _475;
            if (!(_468 >= LightingParams.u_point_light_radius[_455]))
            {
                _475 = _468 < 9.9999997473787516355514526367188e-06;
            }
            else
            {
                _475 = true;
            }
            if (_475)
            {
                _453 = _452;
                continue;
            }
            float _479 = 1.0 - (_468 / LightingParams.u_point_light_radius[_455]);
            float _607;
            if (_455 == LightingParams.u_point_shadow_index)
            {
                float _487 = LightingParams.u_point_shadow_texel_per_unit * _468;
                float _488 = isnan(0.0) ? _487 : (isnan(_487) ? 0.0 : max(_487, 0.0));
                vec3 _491 = _176 + (_173 * (isnan(_488) ? 0.0199999995529651641845703125 : (isnan(0.0199999995529651641845703125) ? _488 : max(0.0199999995529651641845703125, _488))));
                float _606;
                do
                {
                    vec3 _496 = _491 - LightingParams.u_point_shadow_pos;
                    float _497 = length(_496);
                    vec3 _504;
                    if (_497 > 9.9999997473787516355514526367188e-06)
                    {
                        _504 = _496 / vec3(_497);
                    }
                    else
                    {
                        _504 = vec3(0.0);
                    }
                    int _531;
                    do
                    {
                        vec3 _507 = abs(_504);
                        float _508 = _507.x;
                        float _509 = _507.y;
                        bool _515;
                        if (_508 >= _509)
                        {
                            _515 = _508 >= _507.z;
                        }
                        else
                        {
                            _515 = false;
                        }
                        if (_515)
                        {
                            _531 = (_504.x >= 0.0) ? 0 : 1;
                            break;
                        }
                        if (_509 >= _507.z)
                        {
                            _531 = (_504.y >= 0.0) ? 2 : 3;
                            break;
                        }
                        _531 = (_504.z >= 0.0) ? 4 : 5;
                        break;
                    } while(false);
                    vec4 _538 = vec4(_491, 1.0) * spvWorkaroundRowMajor(LightingParams.u_point_shadow_faces[_531]);
                    float _539 = _538.w;
                    if (_539 <= 0.0)
                    {
                        _606 = 1.0;
                        break;
                    }
                    float _546 = ((_538.z / _539) * 0.5) + 0.5;
                    vec3 _552 = cross(mix(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0), bvec3(abs(_504.y) > 0.9900000095367431640625)), _504);
                    float _553 = length(_552);
                    vec3 _560;
                    if (_553 > 9.9999997473787516355514526367188e-06)
                    {
                        _560 = _552 / vec3(_553);
                    }
                    else
                    {
                        _560 = vec3(0.0);
                    }
                    vec3 _561 = cross(_504, _560);
                    float _563;
                    _563 = 0.0;
                    float _564;
                    for (int _566 = -1; _566 <= 1; _563 = _564, _566++)
                    {
                        _564 = _563;
                        float _572;
                        for (int _574 = -1; _574 <= 1; _564 = _572, _574++)
                        {
                            vec3 _585 = _504 + (((_560 * float(_574)) + (_561 * float(_566))) * 0.0040000001899898052215576171875);
                            float _586 = length(_585);
                            vec3 _593;
                            if (_586 > 9.9999997473787516355514526367188e-06)
                            {
                                _593 = _585 / vec3(_586);
                            }
                            else
                            {
                                _593 = vec3(0.0);
                            }
                            _572 = _564 + float((_546 - LightingParams.u_point_shadow_bias) <= texture(SPIRV_Cross_Combinedu_point_shadow_cubeu_point_shadow_cube_sampler, _593).x);
                        }
                    }
                    _606 = float(_563 >= 5.0);
                    break;
                } while(false);
                _607 = _606;
            }
            else
            {
                _607 = 1.0;
            }
            vec3 _617 = _467 / vec3(_468);
            vec3 _681;
            do
            {
                float _620 = dot(_173, _617);
                float _621 = isnan(0.0) ? _620 : (isnan(_620) ? 0.0 : max(_620, 0.0));
                if (_621 <= 0.0)
                {
                    _681 = vec3(0.0);
                    break;
                }
                float _625 = dot(_173, _198);
                float _626 = isnan(9.9999997473787516355514526367188e-05) ? _625 : (isnan(_625) ? 9.9999997473787516355514526367188e-05 : max(_625, 9.9999997473787516355514526367188e-05));
                vec3 _627 = _617 + _198;
                float _628 = length(_627);
                vec3 _635;
                if (_628 > 9.9999997473787516355514526367188e-06)
                {
                    _635 = _627 / vec3(_628);
                }
                else
                {
                    _635 = vec3(0.0);
                }
                float _636 = dot(_173, _635);
                float _637 = isnan(0.0) ? _636 : (isnan(_636) ? 0.0 : max(_636, 0.0));
                float _638 = dot(_198, _635);
                float _640 = _161 * _161;
                float _641 = isnan(9.9999997473787516355514526367188e-05) ? _640 : (isnan(_640) ? 9.9999997473787516355514526367188e-05 : max(_640, 9.9999997473787516355514526367188e-05));
                float _642 = _641 * _641;
                float _646 = ((_637 * _637) * (_642 - 1.0)) + 1.0;
                float _650 = _161 + 1.0;
                float _652 = (_650 * _650) * 0.125;
                float _653 = 1.0 - _652;
                vec3 _662 = mix(vec3(0.039999999105930328369140625), _159, vec3(_175));
                float _671 = (4.0 * _621) * _626;
                _681 = (((_159 * ((1.0 - _175) * 0.3183098733425140380859375)) + ((_662 + ((vec3(1.0) - _662) * pow(clamp(1.0 - (isnan(0.0) ? _638 : (isnan(_638) ? 0.0 : max(_638, 0.0))), 0.0, 1.0), 5.0))) * (((_642 / ((3.1415927410125732421875 * _646) * _646)) * ((_621 / ((_621 * _653) + _652)) * (_626 / ((_626 * _653) + _652)))) / (isnan(9.9999997473787516355514526367188e-05) ? _671 : (isnan(_671) ? 9.9999997473787516355514526367188e-05 : max(_671, 9.9999997473787516355514526367188e-05)))))) * _621) * ((((LightingParams.u_point_light_color[_455] * LightingParams.u_point_light_intensity[_455]) * _479) * _479) * _607);
                break;
            } while(false);
            _453 = _452 + (_681 * _382);
        }
        vec3 _685;
        _685 = _452;
        vec3 _686;
        for (int _688 = 0; _688 < 4; _685 = _686, _688++)
        {
            if (_688 >= LightingParams.u_num_spot_lights)
            {
                break;
            }
            vec3 _700 = LightingParams.u_spot_light_pos[_688] - _176;
            float _701 = length(_700);
            bool _708;
            if (!(_701 >= LightingParams.u_spot_light_radius[_688]))
            {
                _708 = _701 < 9.9999997473787516355514526367188e-06;
            }
            else
            {
                _708 = true;
            }
            if (_708)
            {
                _686 = _685;
                continue;
            }
            vec3 _712 = _700 / vec3(_701);
            float _716 = length(LightingParams.u_spot_light_dir[_688]);
            vec3 _723;
            if (_716 > 9.9999997473787516355514526367188e-06)
            {
                _723 = LightingParams.u_spot_light_dir[_688] / vec3(_716);
            }
            else
            {
                _723 = vec3(0.0);
            }
            float _724 = dot(-_712, _723);
            if (_724 <= LightingParams.u_spot_light_outer[_688])
            {
                _686 = _685;
                continue;
            }
            float _733 = LightingParams.u_spot_light_inner[_688] - LightingParams.u_spot_light_outer[_688];
            float _738 = 1.0 - (_701 / LightingParams.u_spot_light_radius[_688]);
            float _833;
            if (_688 == LightingParams.u_spot_shadow_index)
            {
                float _746 = LightingParams.u_spot_shadow_texel_per_unit * _701;
                float _747 = isnan(0.0) ? _746 : (isnan(_746) ? 0.0 : max(_746, 0.0));
                float _832;
                do
                {
                    vec4 _759 = vec4(_176 + (_173 * (isnan(_747) ? 0.0199999995529651641845703125 : (isnan(0.0199999995529651641845703125) ? _747 : max(0.0199999995529651641845703125, _747)))), 1.0) * spvWorkaroundRowMajor(LightingParams.u_spot_light_vp);
                    float _760 = _759.w;
                    if (_760 <= 0.0)
                    {
                        _832 = 1.0;
                        break;
                    }
                    vec3 _768 = ((_759.xyz / vec3(_760)) * 0.5) + vec3(0.5);
                    float _769 = _768.z;
                    bool _775;
                    if (!(_769 > 1.0))
                    {
                        _775 = _768.x < 0.0;
                    }
                    else
                    {
                        _775 = true;
                    }
                    bool _781;
                    if (!_775)
                    {
                        _781 = _768.x > 1.0;
                    }
                    else
                    {
                        _781 = true;
                    }
                    bool _787;
                    if (!_781)
                    {
                        _787 = _768.y < 0.0;
                    }
                    else
                    {
                        _787 = true;
                    }
                    bool _793;
                    if (!_787)
                    {
                        _793 = _768.y > 1.0;
                    }
                    else
                    {
                        _793 = true;
                    }
                    if (_793)
                    {
                        _832 = 1.0;
                        break;
                    }
                    float _797;
                    int _800;
                    _797 = 0.0;
                    _800 = -1;
                    float _798;
                    for (; _800 <= 1; _797 = _798, _800++)
                    {
                        _798 = _797;
                        for (int _808 = -1; _808 <= 1; )
                        {
                            _798 += float((_769 - LightingParams.u_spot_shadow_bias) <= texture(SPIRV_Cross_Combinedu_spot_shadow_mapu_spot_shadow_map_sampler, _768.xy + (vec2(float(_808), float(_800)) * LightingParams.u_spot_shadow_inv_size)).x);
                            _808++;
                            continue;
                        }
                    }
                    _832 = float(_797 >= 5.0);
                    break;
                } while(false);
                _833 = _832;
            }
            else
            {
                _833 = 1.0;
            }
            vec3 _906;
            do
            {
                float _845 = dot(_173, _712);
                float _846 = isnan(0.0) ? _845 : (isnan(_845) ? 0.0 : max(_845, 0.0));
                if (_846 <= 0.0)
                {
                    _906 = vec3(0.0);
                    break;
                }
                float _850 = dot(_173, _198);
                float _851 = isnan(9.9999997473787516355514526367188e-05) ? _850 : (isnan(_850) ? 9.9999997473787516355514526367188e-05 : max(_850, 9.9999997473787516355514526367188e-05));
                vec3 _852 = _712 + _198;
                float _853 = length(_852);
                vec3 _860;
                if (_853 > 9.9999997473787516355514526367188e-06)
                {
                    _860 = _852 / vec3(_853);
                }
                else
                {
                    _860 = vec3(0.0);
                }
                float _861 = dot(_173, _860);
                float _862 = isnan(0.0) ? _861 : (isnan(_861) ? 0.0 : max(_861, 0.0));
                float _863 = dot(_198, _860);
                float _865 = _161 * _161;
                float _866 = isnan(9.9999997473787516355514526367188e-05) ? _865 : (isnan(_865) ? 9.9999997473787516355514526367188e-05 : max(_865, 9.9999997473787516355514526367188e-05));
                float _867 = _866 * _866;
                float _871 = ((_862 * _862) * (_867 - 1.0)) + 1.0;
                float _875 = _161 + 1.0;
                float _877 = (_875 * _875) * 0.125;
                float _878 = 1.0 - _877;
                vec3 _887 = mix(vec3(0.039999999105930328369140625), _159, vec3(_175));
                float _896 = (4.0 * _846) * _851;
                _906 = (((_159 * ((1.0 - _175) * 0.3183098733425140380859375)) + ((_887 + ((vec3(1.0) - _887) * pow(clamp(1.0 - (isnan(0.0) ? _863 : (isnan(_863) ? 0.0 : max(_863, 0.0))), 0.0, 1.0), 5.0))) * (((_867 / ((3.1415927410125732421875 * _871) * _871)) * ((_846 / ((_846 * _878) + _877)) * (_851 / ((_851 * _878) + _877)))) / (isnan(9.9999997473787516355514526367188e-05) ? _896 : (isnan(_896) ? 9.9999997473787516355514526367188e-05 : max(_896, 9.9999997473787516355514526367188e-05)))))) * _846) * (((((LightingParams.u_spot_light_color[_688] * LightingParams.u_spot_light_intensity[_688]) * _738) * _738) * clamp((_724 - LightingParams.u_spot_light_outer[_688]) / (isnan(9.9999997473787516355514526367188e-05) ? _733 : (isnan(_733) ? 9.9999997473787516355514526367188e-05 : max(_733, 9.9999997473787516355514526367188e-05))), 0.0, 1.0)) * _833);
                break;
            } while(false);
            _686 = _685 + (_906 * _382);
        }
        vec3 _918 = mix(vec3(0.039999999105930328369140625), _159, vec3(_175));
        float _919 = dot(_173, _198);
        vec3 _922 = vec3(1.0 - _161);
        _953 = vec4(mix((_685 + ((mix(vec3(0.0500000007450580596923828125, 0.0500000007450580596923828125, 0.0599999986588954925537109375), vec3(0.3499999940395355224609375, 0.4199999868869781494140625, 0.550000011920928955078125), vec3(clamp((reflect(-_198, _173).y * 0.5) + 0.5, 0.0, 1.0))) * (_918 + ((mix(mix(max(_922, _918), _918, isnan(_922)), _922, isnan(_918)) - _918) * pow(clamp(1.0 - (isnan(9.9999997473787516355514526367188e-05) ? _919 : (isnan(_919) ? 9.9999997473787516355514526367188e-05 : max(_919, 9.9999997473787516355514526367188e-05))), 0.0, 1.0), 5.0)))) * _382)) + ((_159 * vec3(0.039999999105930328369140625, 0.04500000178813934326171875, 0.054999999701976776123046875)) * _382), LightingParams.u_fog_color, vec3(clamp(1.0 - exp((-LightingParams.u_fog_density) * length(_176 - LightingParams.u_eye)), 0.0, 1.0))), 1.0);
        break;
    } while(false);
    out_var_SV_Target = _953;
}

