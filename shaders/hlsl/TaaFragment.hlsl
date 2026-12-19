// TaaFragment.hlsl - HLSL port of TAA_FRAGMENT (crates/render/src/gpu_deferred.rs),
// the temporal resolve: reprojects last frame's colour with the per-pixel motion
// vector, rejects history that no longer belongs to the same surface
// (disocclusions, untracked motion) and clamps the rest to the current 3x3
// neighbourhood so it cannot ghost. Non-finite colours are sanitised so one
// NaN can never enter the history. When the camera is static the resolve
// switches to an exact-cycle accumulation (running mean + count in layer 1 of
// the history array) instead of the EMA.
//
// Port notes, and why this shader was chosen as the seventh port:
//   * It is the first port with MORE THAN ONE fragment output: the original
//     writes gl_FragData[0] (resolved HDR colour), gl_FragData[1] (world
//     position saved for next frame's rejection test) and gl_FragData[2] (the
//     cycle state: running mean in RGB, count in alpha). HLSL spells that as
//     three SV_Target members of the return struct; spirv-cross lowers them to
//     three `layout(location = N) out` variables, so attachment order becomes an
//     explicit location instead of an implicit gl_FragData index.
//   * It is the first port that samples an ARRAY texture: `u_history` is a
//     sampler2DArray (layer 0 = previous colour, layer 1 = cycle mean + count).
//     HLSL declares it `Texture2DArray<float4>` and samples it with a float3
//     (uv + layer); spirv-cross lowers the pair to a `sampler2DArray`.
//   * It samples five textures in all (current, history, position, previous
//     position, velocity), so the combined-sampler rename (shaders/README.md
//     trap 5) is exercised five times in one golden and the register pairing
//     tN/sN is what the interface pin reconstructs.
//   * It is the first port with loops (the 3x3 neighbourhood) nested inside
//     branches, and the first fragment port with a matrix uniform.
//   * bool3 helpers are kept in their GLSL shape: `all(equal(c, c))` becomes
//     `all(c == c)` and `all(lessThan(abs(c), vec3(1.0e30)))` becomes
//     `all(abs(c) < float3(...))`; both are component-wise comparisons in HLSL
//     and lower to the same SPIR-V.
//   * The struct field order for SV_Target0/1/2 is the attachment order. Do not
//     reorder the members: location 0 is the resolved colour, location 1 is the
//     position buffer the next frame reads, location 2 is the cycle state.

cbuffer TaaParams : register(b0)
{
    column_major float4x4 u_prev_view_proj;
    float2 u_inv_resolution;
    float  u_history_weight;
    // No explicit pad: the payload is 64 + 8 + 4 = 76 bytes and std140 rounds
    // the block up to 80, which is exactly what D3D packing does too.
};

Texture2D<float4>      u_current          : register(t0);
SamplerState          u_current_sampler  : register(s0);
Texture2DArray<float4> u_history          : register(t1);
SamplerState          u_history_sampler  : register(s1);
Texture2D<float4>      u_position         : register(t2);
SamplerState          u_position_sampler : register(s2);
Texture2D<float4>      u_prev_position    : register(t3);
SamplerState          u_prev_position_sampler : register(s3);
Texture2D<float4>      u_velocity         : register(t4);
SamplerState          u_velocity_sampler : register(s4);

struct PSInput
{
    float2 v_uv : TEXCOORD0;
};

struct PSOutput
{
    float4 color         : SV_Target0;
    float4 next_position : SV_Target1;
    float4 accumulation  : SV_Target2;
};

// Whether a clip-space position is inside the view volume: in front of the
// camera (w > 0) and between the near and far planes (-w <= z <= w). Under a
// perspective projection w is the view depth, so the sign test is the
// behind-camera test; under an orthographic projection w is a constant 1 and
// only the z bounds reject a point behind the camera.
bool clip_in_view(float4 clip)
{
    return clip.w > 0.0 && abs(clip.z) <= clip.w;
}

// Whether the previous view-projection is orthographic. `clip.w` is the dot of
// (position, 1) with the matrix's last row, so w is independent of the position
// - the meaning of an orthographic projection here - exactly when that row's
// xyz part is zero. Under perspective the row is the camera's forward axis
// (unit length for a rigid view); under ortho it is (0, 0, 0, 1).
// HLSL indexes a matrix by ROW, so the last row is [3] - the GLSL original
// reads [0].w, [1].w, [2].w, NOT [3].xyz. Column 3 is the clip-space image of
// the origin and moves with the eye and the depth range: at eye z=8 an ortho
// far=100 reads 0.84 there (past the threshold, the measured
// misclassification) while far=20 reads 0.21.
bool orthographic_projection()
{
    return length(u_prev_view_proj[3].xyz) < 0.5;
}

// View depth of a clip position, the quantity the tolerances below are
// relative to. Under a perspective projection it is clip.w, the exact
// distance along the view axis. Under an orthographic one w is constant, so
// the depth is recovered from clip.z instead:
//
//   clip.z = m10 * z_view + m14       (the projection is affine in z)
//   depth past the near plane = -z_view - near
//                             = (clip.z + 1) * (far - near) / 2
//   far - near = 2 / length(row2.xyz) (row2 = -m10 * forward, |forward| = 1)
//
// so (clip.z + 1) / length(row2.xyz) is exact from the matrix alone. The
// distance from the eye is that plus `near`, the one offset a combined
// view-projection cannot recover: sliding the eye along the view axis and
// shifting both planes by the same amount leaves every matrix entry
// unchanged (the eye only appears in column 3 and the w entries, which the
// projection's own offsets absorb). Differences between samples are exact
// either way, which is all the tests below compare, and the tolerance is
// scaled by this near-relative value. Positive inside the view volume,
// negative behind the camera.
float view_depth(float4 clip, bool orthographic)
{
    if (!orthographic)
    {
        return clip.w;
    }
    // HLSL indexes a matrix by row, so row 2 is [2] - the GLSL original
    // spells the same row as [0].z, [1].z, [2].z.
    return (clip.z + 1.0) / length(u_prev_view_proj[2].xyz);
}

// GLSL 1.30 has no isnan; a value is finite when it equals itself and stays
// far below the half-float ceiling. Same test, same ceiling as the original.
bool finite3(float3 c)
{
    return all(c == c) && all(abs(c) < float3(1.0e30, 1.0e30, 1.0e30));
}

// Rejects NaN/Inf and clamps into the finite half-float range so the
// RGBA16F history can neither poison nor saturate.
float3 sanitize3(float3 c, float3 fallback)
{
    return finite3(c)
        ? clamp(c, float3(0.0, 0.0, 0.0), float3(60000.0, 60000.0, 60000.0))
        : fallback;
}

// The world-position attachment is RGBA32F, so it only needs the non-finite
// guard: clamping it to the HDR colour range would fold every negative world
// coordinate to zero, and the next frame's rejection test would then discard
// valid history for every pixel with a negative x/y/z.
float3 sanitize_position3(float3 p)
{
    return finite3(p)
        ? clamp(p, float3(-60000.0, -60000.0, -60000.0), float3(60000.0, 60000.0, 60000.0))
        : float3(0.0, 0.0, 0.0);
}

PSOutput PSMain(PSInput input)
{
    PSOutput output;

    float4 position4 = u_position.Sample(u_position_sampler, input.v_uv);
    float4 motion = u_velocity.Sample(u_velocity_sampler, input.v_uv);
    float4 current4 = u_current.Sample(u_current_sampler, input.v_uv);
    float3 current = sanitize3(current4.rgb, float3(0.0, 0.0, 0.0));

    // Axis-aligned neighbourhood box of the current frame. Non-finite
    // neighbours are replaced by the centre so min/max stay defined.
    float3 lo = current;
    float3 hi = current;
    for (int y = -1; y <= 1; y++)
    {
        for (int x = -1; x <= 1; x++)
        {
            float3 neighbor = sanitize3(
                u_current.Sample(
                    u_current_sampler,
                    input.v_uv + float2(x, y) * u_inv_resolution).rgb,
                current);
            lo = min(lo, neighbor);
            hi = max(hi, neighbor);
        }
    }

    float3 resolved = current;
    // Written every frame: the cycle state when the cycle path runs, zero
    // otherwise, so a moving frame can never leave a stale mean behind.
    float4 accumulation = float4(0.0, 0.0, 0.0, 0.0);
    bool cycle = u_history_weight < 0.0;
    float cycle_length = max(-u_history_weight, 1.0);

    if (position4.a >= 0.5 && finite3(position4.xyz) && u_history_weight != 0.0)
    {
        // Motion-vector reprojection: the attachment holds previous-minus-
        // current UV in pixels, so scaling it back to UV gives the pixel this
        // surface covered last frame. For static geometry this is the exact
        // camera reprojection; a moving object that supplied its previous
        // transform is reprojected to its own previous position instead (see
        // the acceptance tests below).
        float2 prev_uv = input.v_uv + motion.xy * u_inv_resolution;
        bool motion_valid = motion.w >= 0.5
            && all(motion.xy == motion.xy)
            && all(abs(motion.xy) < float2(1.0e30, 1.0e30));
        bool orthographic = orthographic_projection();
        float4 clip = mul(u_prev_view_proj, float4(position4.xyz, 1.0));
        if (motion_valid)
        {
            if (prev_uv.x >= 0.0 && prev_uv.x <= 1.0 && prev_uv.y >= 0.0 && prev_uv.y <= 1.0)
            {
                float4 previous = u_prev_position.Sample(u_prev_position_sampler, prev_uv);
                bool previous_valid = previous.a >= 0.5 && finite3(previous.xyz);
                float4 previous_clip = mul(u_prev_view_proj, float4(previous.xyz, 1.0));
                bool accept = false;
                // The clip-volume test replaces the bare w sign: under an
                // orthographic projection w never rejects (it is a constant),
                // the z bounds do - and they also reject a point past the far
                // plane, which has no history either.
                if (clip_in_view(clip))
                {
                    // Velocity agreement: the stored vector and the camera
                    // reprojection of the same world point must name the same
                    // previous pixel to within one pixel. They always agree
                    // for a static object; a disagreement means the object
                    // supplied its own previous transform, so the vector
                    // follows the surface instead of the camera.
                    float2 expected = clip.xy / clip.w * 0.5 + 0.5;
                    float velocity_error_px = length((prev_uv - expected) / u_inv_resolution);
                    if (velocity_error_px <= 1.0)
                    {
                        // Camera-only vector: the original strict tests.
                        // Depth-relative tolerance shared by the depth and
                        // position tests: one texel footprint of world
                        // position at this depth, floored so very near
                        // surfaces still clear interpolation. The previous
                        // surface must be this same point, so object motion
                        // and disocclusions are rejected. Under ortho w is
                        // constant, so the depth agreement is the stored
                        // surface's view depth against this fragment's.
                        float tolerance = max(0.05, 0.02 * view_depth(clip, orthographic));
                        bool depth_agrees = orthographic
                            ? (abs(view_depth(previous_clip, orthographic)
                                - view_depth(clip, orthographic)) <= tolerance)
                            : (abs(motion.z - clip.w) <= tolerance);
                        accept = depth_agrees
                            && previous_valid
                            && distance(previous.xyz, position4.xyz) <= tolerance;
                    }
                    else if (previous_valid)
                    {
                        // Object motion: the vector names a different pixel
                        // than the camera reprojection, and that pixel must
                        // hold the surface this fragment came from. Its own
                        // clip w is the view depth the vector carried, so a
                        // correct object vector agrees exactly, while a
                        // pixel the object just uncovered reads the
                        // background there and fails by its depth gap.
                        // Ortho: w is constant, so the depth agreement is
                        // the stored surface's view depth against this
                        // fragment's under the previous camera.
                        float tolerance = max(0.05, 0.02 * abs(view_depth(previous_clip, orthographic)));
                        bool depth_agrees = orthographic
                            ? (abs(view_depth(previous_clip, orthographic)
                                - view_depth(clip, orthographic)) <= tolerance)
                            : (abs(motion.z - previous_clip.w) <= tolerance);
                        accept = clip_in_view(previous_clip) && depth_agrees;
                    }
                }
                if (accept)
                {
                    float3 history = sanitize3(
                        u_history.Sample(u_history_sampler, float3(prev_uv, 0.0)).rgb, current);
                    if (cycle)
                    {
                        // Bounded window: a pixel's mean restarts at the cycle
                        // length, so it never averages more than one cycle.
                        float4 stored = u_history.Sample(u_history_sampler, float3(input.v_uv, 1.0));
                        float count = stored.a;
                        float3 running = stored.rgb;
                        if (count >= cycle_length)
                        {
                            count = 0.0;
                            running = float3(0.0, 0.0, 0.0);
                        }
                        running += (current - running) / (count + 1.0);
                        count += 1.0;
                        // t = 1 on the last phase: the completed cycle mean.
                        float t = min(count / cycle_length, 1.0);
                        resolved = lerp(history, running, t);
                        accumulation = float4(running, count);
                    }
                    else
                    {
                        resolved = lerp(current, clamp(history, lo, hi), u_history_weight);
                    }
                }
            }
        }
    }

    // The anti-ghosting invariant: neither path may leave the current
    // neighbourhood, whatever the history holds.
    resolved = clamp(resolved, lo, hi);
    // gl_FragData[0], [1] and [2], in attachment order.
    output.color = float4(sanitize3(resolved, current), current4.a);
    output.next_position = float4(sanitize_position3(position4.xyz), position4.a);
    output.accumulation = accumulation;
    return output;
}
