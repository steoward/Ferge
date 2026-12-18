#version 450

layout(binding = 0, std140) uniform type_GeometryFragmentParams
{
    int u_has_detail;
    int u_has_wrinkle;
    vec2 u_detail_scale;
    float u_wrinkle_strength;
    vec2 u_resolution;
    int u_has_albedo;
    int u_has_normal;
    int u_has_surface;
    float u_roughness;
    float u_metallic;
} GeometryFragmentParams;

uniform sampler2D SPIRV_Cross_Combinedu_albedo_mapu_albedo_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_detail_mapu_detail_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_normal_mapu_normal_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_wrinkle_mapu_wrinkle_map_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_surface_mapu_surface_map_sampler;

layout(location = 0) in vec3 in_var_TEXCOORD0;
layout(location = 1) in vec3 in_var_TEXCOORD1;
layout(location = 2) in vec4 in_var_TEXCOORD2;
layout(location = 3) in vec2 in_var_TEXCOORD3;
layout(location = 4) in vec3 in_var_TEXCOORD4;
layout(location = 5) in vec3 in_var_TEXCOORD5;
layout(location = 6) in vec4 in_var_TEXCOORD6;
layout(location = 0) out vec4 out_var_SV_Target0;
layout(location = 1) out vec4 out_var_SV_Target1;
layout(location = 2) out vec4 out_var_SV_Target2;
layout(location = 3) out vec4 out_var_SV_Target3;

void main()
{
    vec4 _106;
    if (GeometryFragmentParams.u_has_albedo == 1)
    {
        vec4 _101 = texture(SPIRV_Cross_Combinedu_albedo_mapu_albedo_map_sampler, in_var_TEXCOORD3);
        vec3 _103 = pow(_101.xyz, vec3(2.2000000476837158203125));
        _106 = in_var_TEXCOORD2 * vec4(_103.x, _103.y, _103.z, _101.w);
    }
    else
    {
        _106 = in_var_TEXCOORD2;
    }
    vec4 _124;
    if (GeometryFragmentParams.u_has_detail == 1)
    {
        vec3 _122 = _106.xyz * clamp(texture(SPIRV_Cross_Combinedu_detail_mapu_detail_map_sampler, in_var_TEXCOORD3 * GeometryFragmentParams.u_detail_scale).xyz, vec3(0.0), vec3(1.0));
        _124 = vec4(_122.x, _122.y, _122.z, _106.w);
    }
    else
    {
        _124 = _106;
    }
    float _125 = length(in_var_TEXCOORD1);
    vec3 _132;
    if (_125 > 9.9999997473787516355514526367188e-06)
    {
        _132 = in_var_TEXCOORD1 / vec3(_125);
    }
    else
    {
        _132 = vec3(0.0);
    }
    vec3 _171;
    if (GeometryFragmentParams.u_has_normal == 1)
    {
        vec4 _141 = texture(SPIRV_Cross_Combinedu_normal_mapu_normal_map_sampler, in_var_TEXCOORD3);
        float _145 = length(in_var_TEXCOORD4);
        vec3 _152;
        if (_145 > 9.9999997473787516355514526367188e-06)
        {
            _152 = in_var_TEXCOORD4 / vec3(_145);
        }
        else
        {
            _152 = vec3(0.0);
        }
        float _153 = length(in_var_TEXCOORD5);
        vec3 _160;
        if (_153 > 9.9999997473787516355514526367188e-06)
        {
            _160 = in_var_TEXCOORD5 / vec3(_153);
        }
        else
        {
            _160 = vec3(0.0);
        }
        vec3 _162 = mat3(_152, _160, _132) * ((_141.xyz * 2.0) - vec3(1.0));
        float _163 = length(_162);
        vec3 _170;
        if (_163 > 9.9999997473787516355514526367188e-06)
        {
            _170 = _162 / vec3(_163);
        }
        else
        {
            _170 = vec3(0.0);
        }
        _171 = _170;
    }
    else
    {
        _171 = _132;
    }
    vec3 _298;
    if (GeometryFragmentParams.u_has_wrinkle == 1)
    {
        vec4 _183 = texture(SPIRV_Cross_Combinedu_wrinkle_mapu_wrinkle_map_sampler, in_var_TEXCOORD3 * GeometryFragmentParams.u_detail_scale);
        vec3 _297;
        do
        {
            float _191 = length(_171);
            vec3 _198;
            if (_191 > 9.9999997473787516355514526367188e-06)
            {
                _198 = _171 / vec3(_191);
            }
            else
            {
                _198 = vec3(0.0);
            }
            vec3 _202 = mix(_198, vec3(0.0, 1.0, 0.0), bvec3(dot(_198, _198) < 9.9999999392252902907785028219223e-09));
            vec3 _203 = clamp((_183.xyz * 2.0) - vec3(1.0), vec3(-1.0), vec3(1.0));
            float _204 = clamp(GeometryFragmentParams.u_wrinkle_strength, 0.0, 1.0);
            bool _210;
            if (!(_204 <= 0.0))
            {
                _210 = dot(_203, _203) < 9.9999999392252902907785028219223e-09;
            }
            else
            {
                _210 = true;
            }
            if (_210)
            {
                _297 = _202;
                break;
            }
            float _213 = length(in_var_TEXCOORD4);
            vec3 _220;
            if (_213 > 9.9999997473787516355514526367188e-06)
            {
                _220 = in_var_TEXCOORD4 / vec3(_213);
            }
            else
            {
                _220 = vec3(0.0);
            }
            float _221 = length(in_var_TEXCOORD5);
            vec3 _228;
            if (_221 > 9.9999997473787516355514526367188e-06)
            {
                _228 = in_var_TEXCOORD5 / vec3(_221);
            }
            else
            {
                _228 = vec3(0.0);
            }
            bool _235;
            if (!(dot(_220, _220) < 9.9999999392252902907785028219223e-09))
            {
                _235 = dot(_228, _228) < 9.9999999392252902907785028219223e-09;
            }
            else
            {
                _235 = true;
            }
            vec3 _263;
            vec3 _264;
            if (_235)
            {
                vec3 _242 = mix(vec3(0.0, 0.0, 1.0), vec3(1.0, 0.0, 0.0), bvec3(abs(_202.x) < 0.9900000095367431640625));
                vec3 _245 = _242 - (_202 * dot(_242, _202));
                float _246 = length(_245);
                vec3 _253;
                if (_246 > 9.9999997473787516355514526367188e-06)
                {
                    _253 = _245 / vec3(_246);
                }
                else
                {
                    _253 = vec3(0.0);
                }
                vec3 _254 = cross(_202, _253);
                float _255 = length(_254);
                vec3 _262;
                if (_255 > 9.9999997473787516355514526367188e-06)
                {
                    _262 = _254 / vec3(_255);
                }
                else
                {
                    _262 = vec3(0.0);
                }
                _263 = _262;
                _264 = _253;
            }
            else
            {
                _263 = _228;
                _264 = _220;
            }
            vec3 _272 = ((_264 * _203.x) + (_263 * _203.y)) + (_202 * _203.z);
            float _273 = length(_272);
            vec3 _280;
            if (_273 > 9.9999997473787516355514526367188e-06)
            {
                _280 = _272 / vec3(_273);
            }
            else
            {
                _280 = vec3(0.0);
            }
            vec3 _284 = (_202 * (1.0 - _204)) + (_280 * _204);
            if (dot(_284, _284) < 9.9999999392252902907785028219223e-09)
            {
                _297 = _202;
                break;
            }
            float _289 = length(_284);
            vec3 _296;
            if (_289 > 9.9999997473787516355514526367188e-06)
            {
                _296 = _284 / vec3(_289);
            }
            else
            {
                _296 = vec3(0.0);
            }
            _297 = _296;
            break;
        } while(false);
        _298 = _297;
    }
    else
    {
        _298 = _171;
    }
    float _316;
    float _317;
    if (GeometryFragmentParams.u_has_surface == 1)
    {
        vec4 _311 = texture(SPIRV_Cross_Combinedu_surface_mapu_surface_map_sampler, in_var_TEXCOORD3);
        _316 = clamp(_311.y, 0.0, 1.0);
        _317 = clamp(_311.x, 0.0500000007450580596923828125, 1.0);
    }
    else
    {
        _316 = GeometryFragmentParams.u_metallic;
        _317 = GeometryFragmentParams.u_roughness;
    }
    bool _335;
    if (in_var_TEXCOORD6.w > 9.9999997473787516355514526367188e-06)
    {
        _335 = in_var_TEXCOORD6.w < 1000000015047466219876688855040.0;
    }
    else
    {
        _335 = false;
    }
    vec4 _354;
    if (_335)
    {
        _354 = vec4((((in_var_TEXCOORD6.xy / vec2(in_var_TEXCOORD6.w)) - (((gl_FragCoord.xy / GeometryFragmentParams.u_resolution) * 2.0) - vec2(1.0))) * 0.5) * GeometryFragmentParams.u_resolution, in_var_TEXCOORD6.w, 1.0);
    }
    else
    {
        _354 = vec4(0.0);
    }
    out_var_SV_Target0 = vec4(_124.xyz, _317);
    out_var_SV_Target1 = vec4(_298, _316);
    out_var_SV_Target2 = vec4(in_var_TEXCOORD0, 1.0);
    out_var_SV_Target3 = _354;
}

