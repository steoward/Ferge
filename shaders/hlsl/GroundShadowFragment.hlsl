// GroundShadowFragment.hlsl ??? HLSL port of GROUND_SHADOW_FRAGMENT_SHADER
// (crates/render/src/shader.rs). Contact-Occlusion blob for vehicles
// (u_shadow_type == 0: chassis box + four tyre patches) and characters on foot
// (u_shadow_type == 1: two foot ellipses + torso core).
//
// Port notes:
//   * smoothstep(e0, e1, x) has the same definition in HLSL and GLSL, including
//     when e0 > e1 (the character branch relies on the reversed-edge form
//     smoothstep(0.38, 0.04, d) to make the blob fall off outwards). Reversing
//     the arguments "to be safe" would invert the shadow, so they are copied
//     verbatim.
//   * clip() is the HLSL spelling of GLSL's discard; the 0.005 cutoff is the
//     original early-out and is kept as an explicit `discard` rather than
//     relying on an alpha-test state.
//   * The u_shadow_type branch is a uniform (not a spec constant) in both
//     languages, so dxc must not flatten it into a select ??? if it ever does,
//     the two branches still agree bit-for-bit, but the generated GLSL becomes
//     unreadable. That is a review signal, not a correctness bug.

// HLSL registers are per stage, but a GL uniform block's binding point is
// program-global: the ground-shadow vertex and fragment stages are linked
// into ONE program, so this block must not claim the vertex block's point.
// register(b1) is what makes spirv-cross emit layout(binding = 1).
cbuffer GroundShadowParams : register(b1)
{
    float u_shadow_intensity;
    int   u_shadow_type; // 0 = vehicle (chassis + 4 tyres), 1 = character on foot
};

struct PSInput
{
    float2 v_local_uv : TEXCOORD0;
};

float4 PSMain(PSInput input) : SV_Target
{
    float2 uv = input.v_local_uv;
    float total_shadow = 0.0;

    if (u_shadow_type == 1)
    {
        // Character on foot: dual soft foot contact ellipses + torso core AO.
        float2 left_foot  = float2(-0.25, 0.0);
        float2 right_foot = float2( 0.25, 0.0);
        float foot_radius = 0.38;
        float d_left  = length((uv - left_foot)  * float2(1.2, 0.9));
        float d_right = length((uv - right_foot) * float2(1.2, 0.9));
        float foot_ao = smoothstep(foot_radius, 0.04, d_left)
                      + smoothstep(foot_radius, 0.04, d_right);

        float center_dist = length(uv * float2(1.0, 1.2));
        float center_ao = smoothstep(0.65, 0.1, center_dist) * 0.55;

        total_shadow = clamp(foot_ao * 0.75 + center_ao, 0.0, 0.92) * u_shadow_intensity;
    }
    else
    {
        // 1. Central chassis ambient occlusion (rounded box).
        float2 box_size = float2(0.68, 0.72);
        float2 d = max(abs(uv) - box_size, 0.0);
        float dist_box = length(d);
        float chassis_ao = smoothstep(0.32, 0.0, dist_box) * 0.78;

        // 2. Tyre contact ambient occlusion patches (4 corners).
        float2 fl_tire = float2(-0.62,  0.58);
        float2 fr_tire = float2( 0.62,  0.58);
        float2 rl_tire = float2(-0.62, -0.58);
        float2 rr_tire = float2( 0.62, -0.58);

        float tire_radius = 0.28;
        float tire_ao = 0.0;
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - fl_tire));
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - fr_tire));
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - rl_tire));
        tire_ao += smoothstep(tire_radius, 0.02, length(uv - rr_tire));
        tire_ao = clamp(tire_ao * 0.88, 0.0, 0.95);

        total_shadow = clamp(chassis_ao + tire_ao, 0.0, 1.0) * u_shadow_intensity;
    }

    if (total_shadow <= 0.005)
    {
        discard;
    }

    return float4(0.015, 0.015, 0.02, total_shadow);
}
