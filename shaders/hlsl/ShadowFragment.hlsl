// ShadowFragment.hlsl - HLSL port of SHADOW_FRAGMENT
// (crates/render/src/gpu_deferred.rs), the depth-only shadow-map fragment
// stage of the directional shadow program.
//
// Port notes:
//   * The GLSL original is an empty main: the fragment stage writes nothing,
//     and the depth attachment is the only output. The HLSL entry is empty too;
//     `PSMain` exists because dxc needs a declared entry point
//     (-T ps_6_0 -E PSMain).
//   * Nothing is declared, so the interface pin compares three empty
//     interfaces: no uniforms, samplers, varyings or render targets.
//     `DEPTH_ONLY_FRAGMENTS` in crates/shader/tests/pipeline.rs records why the
//     usual "a scalar fragment return has one target" check does not apply.
//   * This is interface equivalence, not pixel parity: the image can only be
//     compared by running the shadow program on a GPU.

void PSMain()
{
}
