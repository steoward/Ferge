#version 450

layout(location = 0) out vec4 out_var_SV_Target;

void main()
{
    out_var_SV_Target = vec4(gl_FragCoord.zzz, 1.0);
}

