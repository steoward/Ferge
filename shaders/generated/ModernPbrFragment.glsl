#version 450

layout(binding = 1, std140) uniform type_ModernPbrFragmentParams
{
    vec4 u_base_color;
    float u_metallic;
    float u_roughness;
    vec3 u_emissive;
    float u_clearcoat;
    float u_clearcoat_roughness;
    int u_has_albedo_map;
    int u_has_normal_map;
    int u_has_specular_map;
    int u_has_detail;
    int u_has_wrinkle;
    vec2 u_detail_scale;
    float u_wrinkle_strength;
    int u_has_shadow_map;
    vec3 u_sun_dir;
    vec3 u_sun_color;
    float u_sun_intensity;
    vec3 u_ambient_sky;
    vec3 u_ambient_ground;
    int u_num_point_lights;
    vec3 u_point_pos[8];
    vec3 u_point_color[8];
    float u_point_radius[8];
    int u_headlights_enabled;
    vec3 u_headlight_pos[2];
    vec3 u_headlight_dir[2];
    vec3 u_headlight_color[2];
    float u_fog_density;
    vec3 u_fog_color;
    vec3 u_cam_pos;
} ModernPbrFragmentParams;

uniform sampler2D SPIRV_Cross_Combinedu_albedo_mapu_albedo_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_detail_mapu_detail_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_normal_mapu_normal_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_wrinkle_mapu_wrinkle_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_specular_mapu_specular_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_shadow_mapSPIRV_Cross_DummySampler;
uniform sampler2D SPIRV_Cross_Combinedu_shadow_mapu_shadow_map_sampler;

layout(location = 0) in vec3 in_var_TEXCOORD0;
layout(location = 1) in vec3 in_var_TEXCOORD1;
layout(location = 2) in vec3 in_var_TEXCOORD2;
layout(location = 3) in vec3 in_var_TEXCOORD3;
layout(location = 4) in vec2 in_var_TEXCOORD4;
layout(location = 5) in vec4 in_var_TEXCOORD5;
layout(location = 6) in vec3 in_var_TEXCOORD6;
layout(location = 7) in vec4 in_var_TEXCOORD7;
layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    bool _167 = ModernPbrFragmentParams.u_has_albedo_map == 1;
    vec4 _175;
    if (_167)
    {
        _175 = texture(SPIRV_Cross_Combinedu_albedo_mapu_albedo_map_sampler, in_var_TEXCOORD4);
    }
    else
    {
        _175 = vec4(1.0);
    }
    vec3 _182;
    if (_167)
    {
        _182 = pow(_175.xyz, vec3(2.2000000476837158203125));
    }
    else
    {
        _182 = _175.xyz;
    }
    vec4 _198 = vec4((_182 * ModernPbrFragmentParams.u_base_color.xyz) * in_var_TEXCOORD5.xyz, (_175.w * ModernPbrFragmentParams.u_base_color.w) * in_var_TEXCOORD5.w);
    vec4 _216;
    if (ModernPbrFragmentParams.u_has_detail == 1)
    {
        vec3 _214 = _198.xyz * clamp(texture(SPIRV_Cross_Combinedu_detail_mapu_detail_map_sampler, in_var_TEXCOORD4 * ModernPbrFragmentParams.u_detail_scale).xyz, vec3(0.0), vec3(1.0));
        _216 = vec4(_214.x, _214.y, _214.z, _198.w);
    }
    else
    {
        _216 = _198;
    }
    float _223;
    if (_216.x > 0.0)
    {
        _223 = isnan(1.0) ? _216.x : (isnan(_216.x) ? 1.0 : min(_216.x, 1.0));
    }
    else
    {
        _223 = 0.0;
    }
    float _230;
    if (_216.y > 0.0)
    {
        _230 = isnan(1.0) ? _216.y : (isnan(_216.y) ? 1.0 : min(_216.y, 1.0));
    }
    else
    {
        _230 = 0.0;
    }
    float _237;
    if (_216.z > 0.0)
    {
        _237 = isnan(1.0) ? _216.z : (isnan(_216.z) ? 1.0 : min(_216.z, 1.0));
    }
    else
    {
        _237 = 0.0;
    }
    float _245;
    if (_216.w > 0.0)
    {
        _245 = isnan(1.0) ? _216.w : (isnan(_216.w) ? 1.0 : min(_216.w, 1.0));
    }
    else
    {
        _245 = 0.0;
    }
    if (_245 < 0.0500000007450580596923828125)
    {
        discard;
    }
    float _249 = length(in_var_TEXCOORD1);
    bool _254;
    if (_249 > 0.0)
    {
        _254 = _249 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _254 = false;
    }
    vec3 _260;
    if (_254)
    {
        _260 = in_var_TEXCOORD1 / vec3(_249);
    }
    else
    {
        _260 = vec3(0.0, 1.0, 0.0);
    }
    vec3 _333;
    if (ModernPbrFragmentParams.u_has_normal_map == 1)
    {
        vec4 _269 = texture(SPIRV_Cross_Combinedu_normal_mapu_normal_map_sampler, in_var_TEXCOORD4);
        vec3 _275 = in_var_TEXCOORD2 - (_260 * dot(in_var_TEXCOORD2, _260));
        vec3 _281 = cross(_260, mix(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), bvec3(abs(_260.y) < 0.9900000095367431640625)));
        float _282 = length(_281);
        bool _287;
        if (_282 > 0.0)
        {
            _287 = _282 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _287 = false;
        }
        vec3 _293;
        if (_287)
        {
            _293 = _281 / vec3(_282);
        }
        else
        {
            _293 = vec3(1.0, 0.0, 0.0);
        }
        float _294 = length(_275);
        bool _299;
        if (_294 > 0.0)
        {
            _299 = _294 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _299 = false;
        }
        vec3 _305;
        if (_299)
        {
            _305 = _275 / vec3(_294);
        }
        else
        {
            _305 = _293;
        }
        vec3 _306 = cross(_260, _305);
        float _307 = length(_306);
        bool _312;
        if (_307 > 0.0)
        {
            _312 = _307 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _312 = false;
        }
        vec3 _318;
        if (_312)
        {
            _318 = _306 / vec3(_307);
        }
        else
        {
            _318 = vec3(0.0, 0.0, 1.0);
        }
        vec3 _320 = mat3(_305, _318, _260) * ((_269.xyz * 2.0) - vec3(1.0));
        float _321 = length(_320);
        bool _326;
        if (_321 > 0.0)
        {
            _326 = _321 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _326 = false;
        }
        vec3 _332;
        if (_326)
        {
            _332 = _320 / vec3(_321);
        }
        else
        {
            _332 = _260;
        }
        _333 = _332;
    }
    else
    {
        _333 = _260;
    }
    vec3 _422;
    if (ModernPbrFragmentParams.u_has_wrinkle == 1)
    {
        vec4 _345 = texture(SPIRV_Cross_Combinedu_wrinkle_mapu_wrinkle_map_sampler, in_var_TEXCOORD4 * ModernPbrFragmentParams.u_detail_scale);
        vec3 _349 = clamp((_345.xyz * 2.0) - vec3(1.0), vec3(-1.0), vec3(1.0));
        float _350 = length(in_var_TEXCOORD2);
        bool _355;
        if (_350 > 0.0)
        {
            _355 = _350 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _355 = false;
        }
        vec3 _361;
        if (_355)
        {
            _361 = in_var_TEXCOORD2 / vec3(_350);
        }
        else
        {
            _361 = vec3(1.0, 0.0, 0.0);
        }
        float _362 = length(in_var_TEXCOORD3);
        bool _367;
        if (_362 > 0.0)
        {
            _367 = _362 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _367 = false;
        }
        vec3 _373;
        if (_367)
        {
            _373 = in_var_TEXCOORD3 / vec3(_362);
        }
        else
        {
            _373 = vec3(0.0, 0.0, 1.0);
        }
        vec3 _381 = ((_361 * _349.x) + (_373 * _349.y)) + (_333 * _349.z);
        float _382 = length(_381);
        bool _387;
        if (_382 > 0.0)
        {
            _387 = _382 <= 3.4028234663852885981170418348452e+38;
        }
        else
        {
            _387 = false;
        }
        vec3 _393;
        if (_387)
        {
            _393 = _381 / vec3(_382);
        }
        else
        {
            _393 = _333;
        }
        float _401;
        if (ModernPbrFragmentParams.u_wrinkle_strength > 0.0)
        {
            _401 = isnan(1.0) ? ModernPbrFragmentParams.u_wrinkle_strength : (isnan(ModernPbrFragmentParams.u_wrinkle_strength) ? 1.0 : min(ModernPbrFragmentParams.u_wrinkle_strength, 1.0));
        }
        else
        {
            _401 = 0.0;
        }
        vec3 _421;
        if (_401 > 0.0)
        {
            vec3 _408 = (_333 * (1.0 - _401)) + (_393 * _401);
            float _409 = length(_408);
            bool _414;
            if (_409 > 0.0)
            {
                _414 = _409 <= 3.4028234663852885981170418348452e+38;
            }
            else
            {
                _414 = false;
            }
            vec3 _420;
            if (_414)
            {
                _420 = _408 / vec3(_409);
            }
            else
            {
                _420 = _333;
            }
            _421 = _420;
        }
        else
        {
            _421 = _333;
        }
        _422 = _421;
    }
    else
    {
        _422 = _333;
    }
    float _430;
    if (ModernPbrFragmentParams.u_metallic > 0.0)
    {
        _430 = isnan(1.0) ? ModernPbrFragmentParams.u_metallic : (isnan(ModernPbrFragmentParams.u_metallic) ? 1.0 : min(ModernPbrFragmentParams.u_metallic, 1.0));
    }
    else
    {
        _430 = 0.0;
    }
    float _438;
    if (ModernPbrFragmentParams.u_roughness > 0.039999999105930328369140625)
    {
        _438 = isnan(1.0) ? ModernPbrFragmentParams.u_roughness : (isnan(ModernPbrFragmentParams.u_roughness) ? 1.0 : min(ModernPbrFragmentParams.u_roughness, 1.0));
    }
    else
    {
        _438 = 0.039999999105930328369140625;
    }
    float _464;
    float _465;
    if (ModernPbrFragmentParams.u_has_specular_map == 1)
    {
        vec4 _447 = texture(SPIRV_Cross_Combinedu_specular_mapu_specular_map_sampler, in_var_TEXCOORD4);
        float _449 = 1.0 - _447.y;
        float _455;
        if (_449 > 0.039999999105930328369140625)
        {
            _455 = isnan(1.0) ? _449 : (isnan(_449) ? 1.0 : min(_449, 1.0));
        }
        else
        {
            _455 = 0.039999999105930328369140625;
        }
        float _456 = _447.z;
        float _462;
        if (_456 > 0.0)
        {
            _462 = isnan(1.0) ? _456 : (isnan(_456) ? 1.0 : min(_456, 1.0));
        }
        else
        {
            _462 = 0.0;
        }
        _464 = _455;
        _465 = _462 * _430;
    }
    else
    {
        _464 = _438;
        _465 = _430;
    }
    float _466 = length(in_var_TEXCOORD6);
    bool _471;
    if (_466 > 0.0)
    {
        _471 = _466 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _471 = false;
    }
    vec3 _477;
    if (_471)
    {
        _477 = in_var_TEXCOORD6 / vec3(_466);
    }
    else
    {
        _477 = _422;
    }
    float _478 = dot(_422, _477);
    float _479 = isnan(0.0) ? _478 : (isnan(_478) ? 0.0 : max(_478, 0.0));
    vec3 _480 = vec3(_223, _230, _237).xyz;
    vec3 _482 = mix(vec3(0.039999999105930328369140625), _480, vec3(_465));
    float _485 = length(ModernPbrFragmentParams.u_sun_dir);
    bool _490;
    if (_485 > 0.0)
    {
        _490 = _485 <= 3.4028234663852885981170418348452e+38;
    }
    else
    {
        _490 = false;
    }
    vec3 _496;
    if (_490)
    {
        _496 = ModernPbrFragmentParams.u_sun_dir / vec3(_485);
    }
    else
    {
        _496 = vec3(0.0, 1.0, 0.0);
    }
    vec3 _497 = _477 + _496;
    float _498 = length(_497);
    vec3 _505;
    if (_498 > 9.9999999747524270787835121154785e-07)
    {
        _505 = _497 / vec3(_498);
    }
    else
    {
        _505 = _422;
    }
    float _506 = dot(_422, _496);
    float _507 = isnan(0.0) ? _506 : (isnan(_506) ? 0.0 : max(_506, 0.0));
    float _508 = _464 * _464;
    float _509 = _508 * _508;
    float _510 = dot(_422, _505);
    float _511 = isnan(0.0) ? _510 : (isnan(_510) ? 0.0 : max(_510, 0.0));
    float _512 = _511 * _511;
    float _513 = _509 - 1.0;
    float _515 = (_512 * _513) + 1.0;
    float _520 = _464 + 1.0;
    float _522 = (_520 * _520) * 0.125;
    float _523 = 1.0 - _522;
    float _527 = _479 / (((_479 * _523) + _522) + 1.0000000116860974230803549289703e-07);
    float _533 = dot(_505, _477);
    vec3 _535 = vec3(1.0) - _482;
    float _536 = 1.0 - (isnan(0.0) ? _533 : (isnan(_533) ? 0.0 : max(_533, 0.0)));
    vec3 _540 = _482 + (_535 * pow(clamp(_536, 0.0, 1.0), 5.0));
    float _543 = 4.0 * _479;
    float _545 = (_543 * _507) + 9.9999997473787516355514526367188e-05;
    vec3 _551 = mix(clamp((_540 * ((_509 / (((3.1415927410125732421875 * _515) * _515) + 1.0000000116860974230803549289703e-07)) * (_527 * (_507 / (((_507 * _523) + _522) + 1.0000000116860974230803549289703e-07))))) / vec3(_545), vec3(0.0), vec3(8.0)), vec3(0.0), bvec3(_498 <= 9.9999999747524270787835121154785e-07));
    float _559;
    if (ModernPbrFragmentParams.u_clearcoat > 0.0)
    {
        _559 = isnan(1.0) ? ModernPbrFragmentParams.u_clearcoat : (isnan(ModernPbrFragmentParams.u_clearcoat) ? 1.0 : min(ModernPbrFragmentParams.u_clearcoat, 1.0));
    }
    else
    {
        _559 = 0.0;
    }
    vec3 _597;
    if (_559 > 0.00999999977648258209228515625)
    {
        float _570;
        if (ModernPbrFragmentParams.u_clearcoat_roughness > 0.07999999821186065673828125)
        {
            _570 = isnan(1.0) ? ModernPbrFragmentParams.u_clearcoat_roughness : (isnan(ModernPbrFragmentParams.u_clearcoat_roughness) ? 1.0 : min(ModernPbrFragmentParams.u_clearcoat_roughness, 1.0));
        }
        else
        {
            _570 = 0.07999999821186065673828125;
        }
        float _571 = _570 * _570;
        float _572 = _571 * _571;
        float _575 = (_512 * (_572 - 1.0)) + 1.0;
        _597 = _551 + (clamp(vec3((((_572 / (((3.1415927410125732421875 * _575) * _575) + 1.0000000116860974230803549289703e-07)) * (0.039999999105930328369140625 + (0.959999978542327880859375 * pow(_536, 5.0)))) * ((_479 / ((_479 * 0.7721874713897705078125) + 0.2278126180171966552734375)) * (_507 / ((_507 * 0.7721874713897705078125) + 0.2278126180171966552734375)))) / _545), vec3(0.0), vec3(6.0)) * _559);
    }
    else
    {
        _597 = _551;
    }
    float _599 = 1.0 - _465;
    float _612;
    if (ModernPbrFragmentParams.u_sun_color.x > 0.0)
    {
        _612 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_sun_color.x : (isnan(ModernPbrFragmentParams.u_sun_color.x) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_sun_color.x, 999999986991104.0));
    }
    else
    {
        _612 = 0.0;
    }
    float _619;
    if (ModernPbrFragmentParams.u_sun_color.y > 0.0)
    {
        _619 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_sun_color.y : (isnan(ModernPbrFragmentParams.u_sun_color.y) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_sun_color.y, 999999986991104.0));
    }
    else
    {
        _619 = 0.0;
    }
    float _626;
    if (ModernPbrFragmentParams.u_sun_color.z > 0.0)
    {
        _626 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_sun_color.z : (isnan(ModernPbrFragmentParams.u_sun_color.z) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_sun_color.z, 999999986991104.0));
    }
    else
    {
        _626 = 0.0;
    }
    float _636;
    if (ModernPbrFragmentParams.u_sun_intensity > 0.0)
    {
        _636 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_sun_intensity : (isnan(ModernPbrFragmentParams.u_sun_intensity) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_sun_intensity, 999999986991104.0));
    }
    else
    {
        _636 = 0.0;
    }
    float _728;
    do
    {
        if (ModernPbrFragmentParams.u_has_shadow_map == 0)
        {
            _728 = 0.0;
            break;
        }
        if (abs(in_var_TEXCOORD7.w) < 9.9999999747524270787835121154785e-07)
        {
            _728 = 0.0;
            break;
        }
        vec3 _655 = ((in_var_TEXCOORD7.xyz / vec3(in_var_TEXCOORD7.w)) * 0.5) + vec3(0.5);
        float _656 = _655.x;
        bool _661;
        if (_656 >= 0.0)
        {
            _661 = _656 <= 1.0;
        }
        else
        {
            _661 = false;
        }
        bool _666;
        if (_661)
        {
            _666 = _655.y >= 0.0;
        }
        else
        {
            _666 = false;
        }
        bool _671;
        if (_666)
        {
            _671 = _655.y <= 1.0;
        }
        else
        {
            _671 = false;
        }
        bool _676;
        if (_671)
        {
            _676 = _655.z >= 0.0;
        }
        else
        {
            _676 = false;
        }
        bool _681;
        if (_676)
        {
            _681 = _655.z <= 1.0;
        }
        else
        {
            _681 = false;
        }
        if (!_681)
        {
            _728 = 0.0;
            break;
        }
        float _685 = _655.z;
        float _687 = 0.0035000001080334186553955078125 * (1.0 - _506);
        float _688 = isnan(0.0007999999797903001308441162109375) ? _687 : (isnan(_687) ? 0.0007999999797903001308441162109375 : max(_687, 0.0007999999797903001308441162109375));
        uvec2 _690 = uvec2(textureSize(SPIRV_Cross_Combinedu_shadow_mapSPIRV_Cross_DummySampler, 0));
        vec2 _696 = vec2(1.0) / vec2(float(_690.x), float(_690.y));
        float _698;
        int _701;
        _698 = 0.0;
        _701 = -1;
        float _699;
        for (; _701 <= 2; _698 = _699, _701++)
        {
            _699 = _698;
            for (int _709 = -1; _709 <= 2; )
            {
                _699 += float((_685 - _688) > texture(SPIRV_Cross_Combinedu_shadow_mapu_shadow_map_sampler, _655.xy + (vec2(float(_701), float(_709)) * _696)).x);
                _709++;
                continue;
            }
        }
        _728 = _698 * 0.0625;
        break;
    } while(false);
    float _740;
    if (ModernPbrFragmentParams.u_ambient_sky.x > 0.0)
    {
        _740 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_ambient_sky.x : (isnan(ModernPbrFragmentParams.u_ambient_sky.x) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_ambient_sky.x, 999999986991104.0));
    }
    else
    {
        _740 = 0.0;
    }
    float _747;
    if (ModernPbrFragmentParams.u_ambient_sky.y > 0.0)
    {
        _747 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_ambient_sky.y : (isnan(ModernPbrFragmentParams.u_ambient_sky.y) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_ambient_sky.y, 999999986991104.0));
    }
    else
    {
        _747 = 0.0;
    }
    float _754;
    if (ModernPbrFragmentParams.u_ambient_sky.z > 0.0)
    {
        _754 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_ambient_sky.z : (isnan(ModernPbrFragmentParams.u_ambient_sky.z) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_ambient_sky.z, 999999986991104.0));
    }
    else
    {
        _754 = 0.0;
    }
    vec3 _755 = vec3(_740, _747, _754);
    float _764;
    if (ModernPbrFragmentParams.u_ambient_ground.x > 0.0)
    {
        _764 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_ambient_ground.x : (isnan(ModernPbrFragmentParams.u_ambient_ground.x) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_ambient_ground.x, 999999986991104.0));
    }
    else
    {
        _764 = 0.0;
    }
    float _771;
    if (ModernPbrFragmentParams.u_ambient_ground.y > 0.0)
    {
        _771 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_ambient_ground.y : (isnan(ModernPbrFragmentParams.u_ambient_ground.y) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_ambient_ground.y, 999999986991104.0));
    }
    else
    {
        _771 = 0.0;
    }
    float _778;
    if (ModernPbrFragmentParams.u_ambient_ground.z > 0.0)
    {
        _778 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_ambient_ground.z : (isnan(ModernPbrFragmentParams.u_ambient_ground.z) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_ambient_ground.z, 999999986991104.0));
    }
    else
    {
        _778 = 0.0;
    }
    vec3 _779 = vec3(_764, _771, _778);
    vec3 _786 = mix(_779, _755, vec3(clamp((_422.y * 0.5) + 0.5, 0.0, 1.0))) * _480;
    vec3 _804;
    if (_464 < 0.4000000059604644775390625)
    {
        _804 = _786 + ((mix(_779, _755 * 1.5, vec3(clamp((reflect(-_477, _422).y * 0.5) + 0.5, 0.0, 1.0))) * _540) * pow(1.0 - _464, 2.0));
    }
    else
    {
        _804 = _786;
    }
    int _807 = min(ModernPbrFragmentParams.u_num_point_lights, 8);
    vec3 _809;
    _809 = vec3(0.0);
    vec3 _810;
    for (int _812 = 0; _812 < _807; _809 = _810, _812++)
    {
        vec3 _819 = ModernPbrFragmentParams.u_point_pos[_812] - in_var_TEXCOORD0;
        float _820 = length(_819);
        bool _827;
        if (ModernPbrFragmentParams.u_point_radius[_812] > 0.0)
        {
            _827 = _820 < ModernPbrFragmentParams.u_point_radius[_812];
        }
        else
        {
            _827 = false;
        }
        if (_827)
        {
            bool _834;
            if (_820 > 0.0)
            {
                _834 = _820 <= 3.4028234663852885981170418348452e+38;
            }
            else
            {
                _834 = false;
            }
            vec3 _840;
            if (_834)
            {
                _840 = _819 / vec3(_820);
            }
            else
            {
                _840 = _422;
            }
            vec3 _841 = _477 + _840;
            float _842 = length(_841);
            vec3 _849;
            if (_842 > 9.9999999747524270787835121154785e-07)
            {
                _849 = _841 / vec3(_842);
            }
            else
            {
                _849 = _422;
            }
            float _850 = dot(_422, _840);
            float _851 = isnan(0.0) ? _850 : (isnan(_850) ? 0.0 : max(_850, 0.0));
            float _854 = clamp(1.0 - (_820 / ModernPbrFragmentParams.u_point_radius[_812]), 0.0, 1.0);
            float _856 = dot(_422, _849);
            float _857 = isnan(0.0) ? _856 : (isnan(_856) ? 0.0 : max(_856, 0.0));
            float _860 = ((_857 * _857) * _513) + 1.0;
            float _870 = dot(_849, _477);
            vec3 _876 = _482 + (_535 * pow(clamp(1.0 - (isnan(0.0) ? _870 : (isnan(_870) ? 0.0 : max(_870, 0.0))), 0.0, 1.0), 5.0));
            float _900;
            if (ModernPbrFragmentParams.u_point_color[_812].x > 0.0)
            {
                _900 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_point_color[_812].x : (isnan(ModernPbrFragmentParams.u_point_color[_812].x) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_point_color[_812].x, 999999986991104.0));
            }
            else
            {
                _900 = 0.0;
            }
            float _907;
            if (ModernPbrFragmentParams.u_point_color[_812].y > 0.0)
            {
                _907 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_point_color[_812].y : (isnan(ModernPbrFragmentParams.u_point_color[_812].y) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_point_color[_812].y, 999999986991104.0));
            }
            else
            {
                _907 = 0.0;
            }
            float _914;
            if (ModernPbrFragmentParams.u_point_color[_812].z > 0.0)
            {
                _914 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_point_color[_812].z : (isnan(ModernPbrFragmentParams.u_point_color[_812].z) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_point_color[_812].z, 999999986991104.0));
            }
            else
            {
                _914 = 0.0;
            }
            _810 = _809 + ((((((((vec3(1.0) - _876) * _599) * _480) * vec3(0.3183098733425140380859375)) + mix(clamp((_876 * ((_509 / (((3.1415927410125732421875 * _860) * _860) + 1.0000000116860974230803549289703e-07)) * (_527 * (_851 / (((_851 * _523) + _522) + 1.0000000116860974230803549289703e-07))))) / vec3((_543 * _851) + 9.9999997473787516355514526367188e-05), vec3(0.0), vec3(8.0)), vec3(0.0), bvec3(_842 <= 9.9999999747524270787835121154785e-07))) * vec3(_900, _907, _914)) * _851) * (_854 * _854));
        }
        else
        {
            _810 = _809;
        }
    }
    vec3 _1003;
    if (ModernPbrFragmentParams.u_headlights_enabled == 1)
    {
        vec3 _926;
        _926 = vec3(0.0);
        vec3 _927;
        for (int _929 = 0; _929 < 2; _926 = _927, _929++)
        {
            vec3 _936 = in_var_TEXCOORD0 - ModernPbrFragmentParams.u_headlight_pos[_929];
            float _937 = length(_936);
            bool _942;
            if (_937 < 45.0)
            {
                _942 = _937 > 0.100000001490116119384765625;
            }
            else
            {
                _942 = false;
            }
            if (_942)
            {
                vec3 _947 = (-_936) / vec3(_937);
                float _950 = length(ModernPbrFragmentParams.u_headlight_dir[_929]);
                bool _955;
                if (_950 > 0.0)
                {
                    _955 = _950 <= 3.4028234663852885981170418348452e+38;
                }
                else
                {
                    _955 = false;
                }
                vec3 _961;
                if (_955)
                {
                    _961 = ModernPbrFragmentParams.u_headlight_dir[_929] / vec3(_950);
                }
                else
                {
                    _961 = vec3(0.0, 0.0, -1.0);
                }
                float _963 = dot(-_947, _961);
                vec3 _1002;
                if (_963 > 0.85000002384185791015625)
                {
                    float _971 = dot(_422, _947);
                    float _981;
                    if (ModernPbrFragmentParams.u_headlight_color[_929].x > 0.0)
                    {
                        _981 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_headlight_color[_929].x : (isnan(ModernPbrFragmentParams.u_headlight_color[_929].x) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_headlight_color[_929].x, 999999986991104.0));
                    }
                    else
                    {
                        _981 = 0.0;
                    }
                    float _988;
                    if (ModernPbrFragmentParams.u_headlight_color[_929].y > 0.0)
                    {
                        _988 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_headlight_color[_929].y : (isnan(ModernPbrFragmentParams.u_headlight_color[_929].y) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_headlight_color[_929].y, 999999986991104.0));
                    }
                    else
                    {
                        _988 = 0.0;
                    }
                    float _995;
                    if (ModernPbrFragmentParams.u_headlight_color[_929].z > 0.0)
                    {
                        _995 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_headlight_color[_929].z : (isnan(ModernPbrFragmentParams.u_headlight_color[_929].z) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_headlight_color[_929].z, 999999986991104.0));
                    }
                    else
                    {
                        _995 = 0.0;
                    }
                    _1002 = _926 + ((((_480 * vec3(_981, _988, _995)) * (isnan(0.0) ? _971 : (isnan(_971) ? 0.0 : max(_971, 0.0)))) * ((1.0 - (_937 * 0.02222222276031970977783203125)) * smoothstep(0.85000002384185791015625, 0.949999988079071044921875, _963))) * 2.5);
                }
                else
                {
                    _1002 = _926;
                }
                _927 = _1002;
            }
            else
            {
                _927 = _926;
            }
        }
        _1003 = _926;
    }
    else
    {
        _1003 = vec3(0.0);
    }
    float _1015;
    if (ModernPbrFragmentParams.u_emissive.x > 0.0)
    {
        _1015 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_emissive.x : (isnan(ModernPbrFragmentParams.u_emissive.x) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_emissive.x, 999999986991104.0));
    }
    else
    {
        _1015 = 0.0;
    }
    float _1022;
    if (ModernPbrFragmentParams.u_emissive.y > 0.0)
    {
        _1022 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_emissive.y : (isnan(ModernPbrFragmentParams.u_emissive.y) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_emissive.y, 999999986991104.0));
    }
    else
    {
        _1022 = 0.0;
    }
    float _1029;
    if (ModernPbrFragmentParams.u_emissive.z > 0.0)
    {
        _1029 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_emissive.z : (isnan(ModernPbrFragmentParams.u_emissive.z) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_emissive.z, 999999986991104.0));
    }
    else
    {
        _1029 = 0.0;
    }
    float _1035 = length(ModernPbrFragmentParams.u_cam_pos - in_var_TEXCOORD0);
    float _1046;
    if (ModernPbrFragmentParams.u_fog_density > 0.0)
    {
        _1046 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_fog_density : (isnan(ModernPbrFragmentParams.u_fog_density) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_fog_density, 999999986991104.0));
    }
    else
    {
        _1046 = 0.0;
    }
    float _1058;
    if (ModernPbrFragmentParams.u_fog_color.x > 0.0)
    {
        _1058 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_fog_color.x : (isnan(ModernPbrFragmentParams.u_fog_color.x) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_fog_color.x, 999999986991104.0));
    }
    else
    {
        _1058 = 0.0;
    }
    float _1065;
    if (ModernPbrFragmentParams.u_fog_color.y > 0.0)
    {
        _1065 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_fog_color.y : (isnan(ModernPbrFragmentParams.u_fog_color.y) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_fog_color.y, 999999986991104.0));
    }
    else
    {
        _1065 = 0.0;
    }
    float _1072;
    if (ModernPbrFragmentParams.u_fog_color.z > 0.0)
    {
        _1072 = isnan(999999986991104.0) ? ModernPbrFragmentParams.u_fog_color.z : (isnan(ModernPbrFragmentParams.u_fog_color.z) ? 999999986991104.0 : min(ModernPbrFragmentParams.u_fog_color.z, 999999986991104.0));
    }
    else
    {
        _1072 = 0.0;
    }
    vec3 _1076 = mix((((_804 + (((((((((vec3(1.0) - _540) * _599) * _480) * vec3(0.3183098733425140380859375)) + _597) * vec3(_612, _619, _626)) * _636) * _507) * (1.0 - (_728 * 0.87999999523162841796875)))) + _809) + _1003) + vec3(_1015, _1022, _1029), vec3(_1058, _1065, _1072), vec3(clamp(1.0 - exp((-((_1035 >= 0.0) ? _1035 : 0.0)) * _1046), 0.0, 0.949999988079071044921875)));
    float _1077 = _1076.x;
    float _1083;
    if (_1077 == _1077)
    {
        _1083 = clamp(_1077, 0.0, 999999986991104.0);
    }
    else
    {
        _1083 = 0.0;
    }
    float _1084 = _1076.y;
    float _1090;
    if (_1084 == _1084)
    {
        _1090 = clamp(_1084, 0.0, 999999986991104.0);
    }
    else
    {
        _1090 = 0.0;
    }
    float _1091 = _1076.z;
    float _1097;
    if (_1091 == _1091)
    {
        _1097 = clamp(_1091, 0.0, 999999986991104.0);
    }
    else
    {
        _1097 = 0.0;
    }
    vec3 _1099 = vec3(_1083, _1090, _1097) * 1.14999997615814208984375;
    out_var_SV_Target = vec4(pow(clamp((_1099 * ((_1099 * 2.5099999904632568359375) + vec3(0.02999999932944774627685546875))) / ((_1099 * ((_1099 * 2.4300000667572021484375) + vec3(0.589999973773956298828125))) + vec3(0.14000000059604644775390625)), vec3(0.0), vec3(1.0)), vec3(0.4545454680919647216796875)), _245);
}

