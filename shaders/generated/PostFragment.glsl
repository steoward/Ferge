#version 450

uniform sampler2D SPIRV_Cross_Combinedu_hdru_hdr_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_bloom_halfu_bloom_half_sampler;
uniform sampler2D SPIRV_Cross_Combinedu_bloom_quarteru_bloom_quarter_sampler;

layout(location = 0) in vec2 in_var_TEXCOORD0;
layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    vec3 _49 = (texture(SPIRV_Cross_Combinedu_hdru_hdr_sampler, in_var_TEXCOORD0).xyz + (texture(SPIRV_Cross_Combinedu_bloom_halfu_bloom_half_sampler, in_var_TEXCOORD0).xyz * 0.60000002384185791015625)) + (texture(SPIRV_Cross_Combinedu_bloom_quarteru_bloom_quarter_sampler, in_var_TEXCOORD0).xyz * 0.60000002384185791015625);
    out_var_SV_Target = vec4(pow(_49 / (_49 + vec3(1.0)), vec3(0.4545454680919647216796875)), texture(SPIRV_Cross_Combinedu_hdru_hdr_sampler, in_var_TEXCOORD0).w);
}

