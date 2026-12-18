#version 450

uniform sampler2D SPIRV_Cross_Combinedu_sourceu_source_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    out_var_SV_Target = texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0);
}

