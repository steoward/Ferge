// PbrInstancedVertex.hlsl - HLSL port of the assembled instanced
// forward-PBR vertex variant, instanced_pbr_vertex_source(PBR_VERTEX_SHADER)
// (prologue/src/render.rs), the PbrSimpleVertex program with the per-instance
// model matrix joined in.
//
// Why this shader: it is an ASSEMBLED program - the district renderer derives
// it from PBR_VERTEX_SHADER by string replacement (three anchors: the `u_model`
// declaration, the world-position multiply and the normal matrix), so no Rust
// constant holds it whole. The port mirrors the assembled text; the interface
// pin re-evaluates the same assembly from `prologue/src/render.rs` and compares
// against that, not against the base literal alone.
//
// Faithfulness notes:
//   * `column_major` matrices with `mul(M, v)` are the correct lowering of the
//     GLSL column-major `M * v` for this engine's uploads (shaders/README.md
//     trap 2). The multiplication order keeps the original association:
//     `u_model * instance_model * vec4(in_position, 1.0)` is
//     `mul(mul(u_model, instance_model), vec4(...))` - the instance matrix is
//     applied after the object transform, never folded into it.
//   * `mat4(c0, c1, c2, c3)` in GLSL takes the attribute columns as COLUMNS;
//     the HLSL `float4x4(...)` constructor takes them as ROWS, so
//     `transpose(...)` is the same matrix (shaders/README.md trap 10).
//   * `mat3(u_model * instance_model)` is the upper-left 3x3 of the product,
//     spelled `(float3x3)mul(u_model, instance_model)`; the normal, tangent and
//     bitangent all go through that one basis, exactly like the base port.
//   * Attribute slots are explicit (trap 1): the base table is 0-5 and the
//     instance columns take 9..12, exactly what crate::gpu_mesh::
//     InstancedMeshBatch binds on its VAO. The instance columns advance once
//     per instance on the host.
//   * The cbuffer sits on register(b1), not b0: PbrFragmentParams already owns
//     binding point 0 in the linked forward-PBR program, and a GL uniform
//     block's binding point is program-global (see shipped.rs's
//     binding-separation pins).
//   * `normalize` is kept as-is; the original has no zero-length guard here.
//
// This is INTERFACE equivalence, not pixel equivalence: no GPU parity
// comparison is claimed for this shader.

cbuffer PbrInstancedVertexParams : register(b1)
{
    column_major float4x4 u_model;
    column_major float4x4 u_view;
    column_major float4x4 u_proj;
    float3 u_cam_pos;
};

struct VSInput
{
    [[vk::location(0)]] float3 in_position  : POSITION;
    [[vk::location(1)]] float3 in_normal    : NORMAL;
    [[vk::location(2)]] float4 in_color     : COLOR;
    [[vk::location(3)]] float2 in_uv0       : TEXCOORD0;
    [[vk::location(4)]] float4 in_tangent   : TANGENT;
    [[vk::location(5)]] float3 in_bitangent : BITANGENT;
    // One vec4 per instance-matrix column, at the locations
    // crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + column binds.
    [[vk::location(9)]]  float4 in_instance_col0 : INSTANCE0;
    [[vk::location(10)]] float4 in_instance_col1 : INSTANCE1;
    [[vk::location(11)]] float4 in_instance_col2 : INSTANCE2;
    [[vk::location(12)]] float4 in_instance_col3 : INSTANCE3;
};

// TEXCOORD0..6 in the original declaration order: the fragment half's inputs.
struct VSOutput
{
    float3 v_world_pos    : TEXCOORD0;
    float3 v_world_normal : TEXCOORD1;
    float2 v_uv           : TEXCOORD2;
    float4 v_color        : TEXCOORD3;
    float3 v_view_dir     : TEXCOORD4;
    float3 v_tangent      : TEXCOORD5;
    float3 v_bitangent    : TEXCOORD6;
    float4 position       : SV_Position;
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
    // GLSL: vec4 world_pos = u_model * instance_model * vec4(in_position, 1.0);
    float4 world_pos = mul(mul(u_model, instance_model), float4(input.in_position, 1.0));
    output.v_world_pos = world_pos.xyz;

    // GLSL: mat3 normal_matrix = mat3(u_model * instance_model);
    float3x3 normal_matrix = (float3x3)mul(u_model, instance_model);
    output.v_world_normal = normalize(mul(normal_matrix, input.in_normal));
    output.v_tangent = normalize(mul(normal_matrix, input.in_tangent.xyz));
    output.v_bitangent = normalize(mul(normal_matrix, input.in_bitangent));

    output.v_uv = input.in_uv0;
    output.v_color = input.in_color;
    output.v_view_dir = normalize(u_cam_pos - world_pos.xyz);

    output.position = mul(u_proj, mul(u_view, world_pos));
    return output;
}
