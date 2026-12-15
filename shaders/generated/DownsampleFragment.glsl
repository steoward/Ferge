#version 450

layout(binding = 0, std140) uniform type_DownsampleParams
{
    vec2 u_texel;
    vec2 _downsample_pad0;
} DownsampleParams;

uniform sampler2D SPIRV_Cross_Combinedu_sourceu_source_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    out_var_SV_Target = vec4((((texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 + (DownsampleParams.u_texel * vec2(-0.5))).xyz + texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 + (DownsampleParams.u_texel * vec2(0.5, -0.5))).xyz) + texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 + (DownsampleParams.u_texel * vec2(-0.5, 0.5))).xyz) + texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, in_var_TEXCOORD0 + (DownsampleParams.u_texel * vec2(0.5))).xyz) * 0.25, 1.0);
}

