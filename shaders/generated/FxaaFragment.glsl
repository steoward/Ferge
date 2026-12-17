#version 450

layout(binding = 0, std140) uniform type_FxaaParams
{
    vec2 u_inv_resolution;
} FxaaParams;

uniform sampler2D SPIRV_Cross_Combinedu_sourceu_source_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    vec4 _40 = texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0);
    vec2 _45 = vec2(FxaaParams.u_inv_resolution.x, 0.0);
    vec4 _48 = texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 - _45);
    vec3 _49 = _48.xyz;
    vec4 _54 = texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 + _45);
    vec3 _55 = _54.xyz;
    vec2 _60 = vec2(0.0, FxaaParams.u_inv_resolution.y);
    vec4 _63 = texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 - _60);
    vec3 _64 = _63.xyz;
    vec4 _69 = texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 + _60);
    vec3 _70 = _69.xyz;
    float _71 = dot(_49, vec3(0.2125999927520751953125, 0.715200006961822509765625, 0.072200000286102294921875));
    float _72 = dot(_55, vec3(0.2125999927520751953125, 0.715200006961822509765625, 0.072200000286102294921875));
    float _73 = isnan(_72) ? _71 : (isnan(_71) ? _72 : min(_71, _72));
    float _74 = dot(_64, vec3(0.2125999927520751953125, 0.715200006961822509765625, 0.072200000286102294921875));
    float _75 = dot(_70, vec3(0.2125999927520751953125, 0.715200006961822509765625, 0.072200000286102294921875));
    float _76 = isnan(_75) ? _74 : (isnan(_74) ? _75 : min(_74, _75));
    float _78 = isnan(_72) ? _71 : (isnan(_71) ? _72 : max(_71, _72));
    float _79 = isnan(_75) ? _74 : (isnan(_74) ? _75 : max(_74, _75));
    vec4 _97;
    if (((isnan(_79) ? _78 : (isnan(_78) ? _79 : max(_78, _79))) - (isnan(_76) ? _73 : (isnan(_73) ? _76 : min(_73, _76)))) > 0.119999997317790985107421875)
    {
        _97 = vec4(((((_49 + _55) + _64) + _70) + _40.xyz) * 0.20000000298023223876953125, _40.w);
    }
    else
    {
        _97 = _40;
    }
    out_var_SV_Target = _97;
}

