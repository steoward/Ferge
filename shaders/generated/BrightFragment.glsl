#version 450

uniform sampler2D SPIRV_Cross_Combinedu_sourceu_source_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    vec4 _32 = texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0);
    vec3 _33 = _32.xyz;
    float _34 = dot(_33, vec3(0.2125999927520751953125, 0.715200006961822509765625, 0.072200000286102294921875));
    vec3 _42;
    if (_34 > 1.0)
    {
        _42 = _33 * ((_34 - 1.0) / _34);
    }
    else
    {
        _42 = vec3(0.0);
    }
    out_var_SV_Target = vec4(_42, 1.0);
}

