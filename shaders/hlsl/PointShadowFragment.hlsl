// PointShadowFragment.hlsl - HLSL port of POINT_SHADOW_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the fragment stage of the point (cube)
// shadow program.
//
// Port notes:
//   * `gl_FragCoord` is a builtin, not a varying: the HLSL spelling is the
//     `SV_Position` system-value input, and spirv-cross lowers it back to
//     `gl_FragCoord` (shaders/README.md trap 7). It carries no location and is
//     not part of the varying contract.
//   * The GLSL original mirrors the rasterised depth into the colour
//     attachment of each cube face (a diagnostic copy; the cube's depth
//     attachment is what `samplerCube` and `read_point_shadow_face` use). The
//     single `SV_Target` return is that same write, so the ordinary
//     scalar-return check applies - this is not a depth-only fragment.
//   * This is interface equivalence, not pixel parity: the image can only be
//     compared by running the shadow program on a GPU.

struct PSInput
{
    float4 position : SV_Position;
};

float4 PSMain(PSInput input) : SV_Target
{
    return float4(input.position.z, input.position.z, input.position.z, 1.0);
}
