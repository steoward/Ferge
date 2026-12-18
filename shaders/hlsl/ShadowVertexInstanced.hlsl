// ShadowVertexInstanced.hlsl - HLSL port of shadow_vertex_instanced()
// (crates/render/src/gpu_deferred.rs), the depth-only shadow-map vertex stage
// for instanced batches: SHADOW_VERTEX with the per-instance matrix columns
// joined to the light and object transforms.
//
// Why this shader: it is one of the three ASSEMBLED programs - the renderer
// derives it from the base literal by string replacement, so there is no Rust
// constant that holds it whole. The port mirrors the assembled text; the
// interface pin reconstructs the same assembly from `gpu_deferred.rs` and
// compares against it, not against the base literal alone.
//
// Faithfulness notes:
//   * `column_major` matrices with `mul(M, v)` are the correct lowering of the
//     GLSL column-major `M * v` for this engine's uploads (shaders/README.md
//     trap 2). The multiplication order is the original's left-to-right
//     association: `u_light_mvp * u_model * instance_model * vec4(...)`, i.e.
//     `mul(mul(mul(u_light_mvp, u_model), instance_model), vec4(...))` - the
//     instance matrix is applied after the object transform, never folded into
//     it, so an instanced draw computes the identical clip position.
//   - `mat4(c0, c1, c2, c3)` in GLSL takes the four attribute columns as
//     COLUMNS; the HLSL `float4x4(...)` constructor takes them as ROWS.
//     `transpose(...)` is the same matrix (shaders/README.md trap 10).
//   * Attribute slots are explicit: in_position keeps 0 and the instance
//     columns take 9..12, exactly what crate::gpu_mesh::InstancedMeshBatch
//     binds on its VAO (trap 1; HLSL would otherwise assign by declaration
//     order). The instance columns advance once per instance on the host.
//
// This is INTERFACE equivalence, not pixel equivalence: no GPU parity
// comparison is claimed for this shader.

cbuffer ShadowFrame : register(b0)
{
    column_major float4x4 u_light_mvp;
    column_major float4x4 u_model;
};

struct VSInput
{
    [[vk::location(0)]] float3 in_position : POSITION;
    // One vec4 per instance-matrix column, at the locations
    // crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + column binds.
    [[vk::location(9)]]  float4 in_instance_col0 : INSTANCE0;
    [[vk::location(10)]] float4 in_instance_col1 : INSTANCE1;
    [[vk::location(11)]] float4 in_instance_col2 : INSTANCE2;
    [[vk::location(12)]] float4 in_instance_col3 : INSTANCE3;
};

struct VSOutput
{
    float4 position : SV_Position;
};

// GLSL mat4(c0, c1, c2, c3) builds the matrix from COLUMNS; the HLSL
// constructor takes ROWS, so the transpose is the same matrix.
float4x4 instance_matrix(float4 col0, float4 col1, float4 col2, float4 col3)
{
    return transpose(float4x4(col0, col1, col2, col3));
}

VSOutput VSMain(VSInput input)
{
    VSOutput output;
    float4x4 instance_model = instance_matrix(
        input.in_instance_col0, input.in_instance_col1,
        input.in_instance_col2, input.in_instance_col3);
    // GLSL: gl_Position = u_light_mvp * u_model * instance_model * vec4(in_position, 1.0);
    output.position = mul(
        mul(mul(u_light_mvp, u_model), instance_model),
        float4(input.in_position, 1.0));
    return output;
}
