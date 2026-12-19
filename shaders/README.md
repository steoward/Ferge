# `shaders/` — the HLSL authoring path

This directory holds shaders authored in **HLSL** and the GLSL that the
Shibboleth compiler toolchain generates from them. The engine's original
hand-written GLSL still lives in `crates/render/src/*.rs` and is the fallback
below the GL 4.5 floor; two passes run their derived pair - ground shadow
(`HLSL_GROUND_SHADOW_ARM_ENABLED = true`, wave 23) and the bloom downsample
(`HLSL_DOWNSAMPLE_ARM_ENABLED = true`, wave 25), see
`docs/design/hlsl-shader-path.md` §"Wiring rule" - and the remaining passes
still run the Rust constant. This directory is nevertheless **not** optional at
build time: `crates/shader/src/shipped.rs` `include_str!`s every golden it
pins, so deleting one breaks `cargo build` rather than silently falling back.

Design contract: [`docs/design/hlsl-shader-path.md`](../docs/design/hlsl-shader-path.md).

```
shaders/
  hlsl/<Name>.hlsl          hand-written HLSL, the source of truth for the port
  generated/<Name>.glsl      spirv-cross output, newlines normalised to LF, checked in
```

## The pipeline, with the exact commands

Pinned toolchain: Vulkan SDK 1.4.357.0 at `C:\VulkanSDK\1.4.357.0\Bin`.
`dxc`, `spirv-val`, `spirv-cross` and `glslangValidator` are all required for
regeneration; only `glslangValidator` is required to *verify* a checked-in
golden.

```powershell
$B = "C:\VulkanSDK\1.4.357.0\Bin"

# 1. HLSL -> SPIR-V
& "$B\dxc.exe" -T vs_6_0 -E VSMain -spirv -fvk-use-gl-layout -O3 `
    -Fo target\hlsl\GroundShadowVertex.spv shaders\hlsl\GroundShadowVertex.hlsl

# 2. Validate the module
& "$B\spirv-val.exe" target\hlsl\GroundShadowVertex.spv

# 3. SPIR-V -> GLSL 450, then normalise CRLF to LF (the LF bytes are what is checked in)
& "$B\spirv-cross.exe" target\hlsl\GroundShadowVertex.spv --version 450 `
    --output shaders\generated\GroundShadowVertex.glsl

# 4. Prove the generated GLSL actually compiles
& "$B\glslangValidator.exe" -S vert shaders\generated\GroundShadowVertex.glsl
```

For a fragment shader: `-T ps_6_0 -E PSMain` and `-S frag`.

`--version 450` is not adjustable per shader without re-checking the golden: the
engine declares `MIN_SUPPORTED_GLSL_VERSION = 130`, and a 4.50 golden cannot
stand in for a `#version 130` constant on a driver that only offers the floor.
That is a wiring decision per shader, not a default.

## Goldens are tool output with newlines normalised to LF

`generated/*.glsl` is what `spirv-cross` printed, with **one** transformation:
`\r\n` becomes `\n`. No banner, no reformatting, no hand edits. That is
deliberate — a header added here would have to be added identically by every
regeneration path, and the first mismatch would make every reviewer distrust the
diff.

The newline normalisation is not cosmetic. `spirv-cross` opens its `--output`
file in text mode, so on Windows it writes **CRLF** and on Linux it writes LF;
measured on this machine, a fresh emit of `GroundShadowVertex.glsl` was 703 bytes
with 21 CR characters. A checked-in golden that preserved those bytes would fail
regeneration on any other platform and churn the diff on every checkout with
`core.autocrlf`. A regeneration check must therefore normalise the tool output
before comparing, exactly as this directory is normalised.

Checked-in LF goldens (SHA-256, first 16 hex digits):

| Golden | bytes | SHA-256 prefix |
| --- | --- | --- |
| `GroundShadowVertex.glsl` | 682 | `F1B7D6B441FF8A76` |
| `GroundShadowFragment.glsl` | 2263 | `A17EFAD730DB0196` |
| `SkyDomeVertex.glsl` | 531 | `6BD106A8C36E4C39` |
| `SkyDomeFragment.glsl` | 3933 | `BD2704C25B30AA61` |
| `QuadVertex.glsl` | 239 | `93071B17CD0EEDEE` |
| `DownsampleFragment.glsl` | 855 | `FE84FC38942318B7` |
| `TaaFragment.glsl` | 14987 | `567BD0B1261F7DDA` |
| `LightingFragment.glsl` | 25210 | `9A9195D12CE88562` |
| `CascadeLightingFragment.glsl` | 26107 | `EFC4D4D939A6F2CD` |
| `PbrVertex.glsl` | 7009 | `0EC0BAE362E76356` |
| `ModernPbrFragment.glsl` | 31017 | `AF4F61E7C615318E` |
| `FxaaFragment.glsl` | 2054 | `9DE40BA495E1092B` |
| `PbrFragment.glsl` | 15560 | `EB43639E817886E4` |
| `PbrSimpleVertex.glsl` | 1738 | `903E71F4B845F24C` |
| `PostFragment.glsl` | 827 | `43FF2561D7ACA280` |
| `GeometryVertex.glsl` | 11235 | `91A5B8B912295FED` |
| `GeometryVertexInstanced.glsl` | 12758 | `BC0671A32341EBF8` |
| `GeometryFragment.glsl` | 8509 | `AF47E39825EE8AC8` |
| `BrightFragment.glsl` | 591 | `4DA75DF47F287AEE` |
| `CopyFragment.glsl` | 290 | `A211E84A72B73415` |
| `ShadowFragment.glsl` | 31 | `606DC2B80C957590` |
| `ShadowVertex.glsl` | 423 | `62F5C5F544BD0192` |
| `ShadowVertexInstanced.glsl` | 706 | `79EC0C00661AC81D` |
| `PointShadowFragment.glsl` | 134 | `8067B96769059A58` |
| `PbrInstancedVertex.glsl` | 1910 | `1FD3EBB2AD7B35B9` |

The TAA port tracks the signed clamp: its position attachment goes through `sanitize_position3` (-60000..60000, sign preserved), while only the HDR colour history stays clamped to 0..60000. It also mirrors the ortho-aware motion validation: `clip_in_view` replaces the bare `w` sign test, `orthographic_projection` reads the previous projection's last row (its xyz part is zero exactly when `clip.w` is position-independent), and the depth tolerances go through `view_depth`, which under an orthographic projection recovers the distance past the near plane from `clip.z` and the recoverable scale `|row2.xyz|` (`(clip.z + 1) / |row2.xyz|`) instead of the projection's depth column: exact from the matrix, positive in front of the camera, and missing only the near-plane offset a combined view-projection cannot recover. GLSL indexes a matrix by column and HLSL by row: the classifier is the last row in both languages (GLSL `[0].w, [1].w, [2].w`, HLSL `[3].xyz`), while `view_depth`'s row 2 is GLSL `[0].z, [1].z, [2].z` and HLSL `[2].xyz`.

The shadow vertex port now covers both texts: `ShadowVertex` pins the base `SHADOW_VERTEX` literal, and `ShadowVertexInstanced` pins the assembled variant `shadow_vertex_instanced()` derives from it. The G-buffer vertex stage (`GeometryVertex`/`GeometryVertexInstanced`) and the lighting pass (`LightingFragment`/`CascadeLightingFragment`) have the same pairing.

`ShadowFragment` is the depth-only half of the shadow program: its body is empty, so the HLSL declares nothing and the interface pin compares three empty interfaces (no uniforms, samplers, varyings or render targets). `DEPTH_ONLY_FRAGMENTS` in `crates/shader/tests/pipeline.rs` records that it has no render target, which is the one shape the usual scalar-return check cannot express.

`PointShadowFragment` is the other shadow fragment and the opposite shape: it has one colour target (`SV_Target`, lowered to `out_var_SV_Target`) and mirrors the rasterised depth into it, so it goes through the ordinary scalar-return check and is deliberately *not* in `DEPTH_ONLY_FRAGMENTS`. Its only input is the builtin `SV_Position` - `gl_FragCoord` in the GLSL original - which the pin skips as a non-varying (trap 7); `vec4(gl_FragCoord.zzz, 1.0)` in the golden is the port of `vec4(gl_FragCoord.z, gl_FragCoord.z, gl_FragCoord.z, 1.0)` with the repeated components folded into a swizzle.

An assembled port is not pinned against its base literal: `ASSEMBLED_SOURCES` in `crates/shader/tests/pipeline.rs` names each generator and its base, and the pin re-evaluates the generator's `.replace` chain from the `gpu_deferred.rs` source text - literals, `format!` templates and local `const`/`let` bindings, applied in order - before comparing. A generator edit the evaluator cannot resolve fails the pin instead of comparing stale text. For `CascadeLightingFragment` the uniform order is part of the comparison: the injected declarations sit before `u_light_view_proj` in the assembled source, so the six `u_cascade_*` members lead the HLSL cbuffer, and the array sampler is a `Texture2DArray` (trap 13).

The simple forward PBR vertex port completes the `PBR_VERTEX_SHADER` + `PBR_FRAGMENT_SHADER` pair: its seven TEXCOORD outputs are `PbrFragment`'s seven inputs, checked by location and type (`simple_pbr_stages_link_by_location_and_type`). Its cbuffer sits on binding 1 rather than 0 because the fragment half was ported first and owns point 0; the two stages of one program must not share a binding point.

`PbrInstancedVertex` is the assembled district variant of that same vertex stage: `instanced_pbr_vertex_source()` in `prologue/src/render.rs` derives it from `PBR_VERTEX_SHADER` by replacing three anchors (the `u_model` declaration, the world-position multiply and the normal matrix), so the pin re-evaluates the function and compares against the assembled text. The base literal is imported from ow-render in that file, so `ASSEMBLED_SOURCES` names `crates/render/src/shader.rs` as the file that defines it, and the four instance-matrix columns are attributes 9..12 - what `crate::gpu_mesh::InstancedMeshBatch` binds - on top of the base table 0..5.

## Fifteen traps this pipeline actually produced

These are not hypotheticals. Traps 1-4 appeared while porting the two
`GROUND_SHADOW_*` shaders, trap 5 while porting the first shader that samples a
texture (`DOWNSAMPLE_FRAGMENT`), trap 6 while auditing the cache, trap 7 while
porting the first multi-target, multi-sampler shader (`TAA_FRAGMENT`), trap 8
while porting `LIGHTING_FRAGMENT` - the first shader with a cube sampler,
uniform arrays indexed at runtime, and a component-wise vector ternary - trap 9
while porting the first skinned vertex shader (`PbrVertex`: a bone matrix
palette indexed by converted float attributes and two `mat4 -> mat3` casts),
trap 10 while porting `PBR_FRAGMENT`, the first port that builds a matrix from
three vectors and multiplies it by one, traps 11-12 while porting the
deferred G-buffer geometry pair (`GEOMETRY_VERTEX` + `GEOMETRY_FRAGMENT`): the
first texture fetched by integer coordinate, and the first port whose Rust
constant is assembled from a base literal plus injected declarations, trap 13
while refreshing the TAA port against a newer Rust source: the first array
texture, which the interface pin mis-typed by prefix, and trap 14 while porting
the modern PBR fragment stage: the first texture that is both sampled and
size-queried, which lowers to two combined samplers, and trap 15 while porting the assembled cascade lighting variant: the first declared-but-unused sampler, which dxc eliminates. Each would have
shipped a wrong, invisible or unreproducible shader, and each is written up
with the observation that produced it rather than from first principles.

### 1. HLSL has no attribute slots — `[[vk::location(n)]]` is mandatory

The vertex shader's GLSL binds `in_uv0` at **location 3**. Declaring the HLSL
inputs in order and letting `dxc` assign locations produced `location 1`, which
would feed the UV buffer into the wrong attribute and leave location 3 unbound.
The fix is explicit:

```hlsl
[[vk::location(0)]] float3 in_position : POSITION;
[[vk::location(3)]] float2 in_uv0      : TEXCOORD0;
```

`spirv-cross` has no location-remapping flag, so this annotation is the only
control point.

`GEOMETRY_VERTEX` adds the second half of the trap: the slot numbers come from
the host's `glBindAttribLocation` table, not from the GLSL declaration order.
Its Rust constant declares `in_bone_weights`/`in_bone_indices` sixth and
seventh, but the renderer binds them at locations 7 and 8 (6 and 9-12 belong to
other streams). The HLSL annotates the slots the host binds, and the interface
pin carries the real table (`ATTRIBUTE_BINDINGS` in
`crates/shader/tests/pipeline.rs`) instead of inferring locations from
declaration order - an inference that was correct for every earlier port and
would have silently mislabelled this one.

### 2. The generated matrix form looks transposed and is not

`column_major` matrices plus `mul(M, v)` produce perfectly ordinary maths — but
the *GLSL* that comes back out is

```glsl
layout(row_major) mat4 u_model;
...
gl_Position = ((vec4(pos,1.0) * u_model) * u_view) * u_proj;
```

i.e. a row-major qualifier and the vertex on the **left**. That is the correct
lowering of `u_proj * u_view * u_model * vec4(pos,1.0)` when the same
column-major bytes are uploaded, and it stays correct **only** as long as the
engine keeps calling `glUniformMatrix4fv(..., GL_FALSE, ...)` with its
column-major `Mat4`. Any future "cleanup" that swaps the multiplication order,
drops `row_major`, or flips the upload transpose inverts every transform in the
scene. Leave it alone; this paragraph is the reason.

The fragment-stage port of the TAA resolve shows the same lowering with an extra
artifact: `layout(row_major) mat4 u_prev_view_proj;` plus
`vec4(_69.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj)` in
`shaders/generated/TaaFragment.glsl`. `spvWorkaroundRowMajor` is a
spirv-cross-generated identity helper, not something the HLSL wrote; the
product is still the original column-major maths. Same rule: leave it alone.

The lighting port adds dynamic indexing to the same lowering: the six cube-face
matrices are a `column_major` array inside the block and the face is chosen at
runtime, so spirv-cross wraps the *indexed element*:

```glsl
vec4 _492 = vec4(_445, 1.0) * spvWorkaroundRowMajor(LightingParams.u_point_shadow_faces[_485]);
```

The helper is still the identity, but the composition is the contract: the
index (`cube_face_index(direction)`, inlined by the optimiser) selects the
matrix and the row-major rewrite then applies to that element. Dropping the
helper, or "simplifying" it to a plain array read, changes the multiplication
order for every face.

### 3. Uniforms arrive inside a uniform block, so name-based upload breaks

`cbuffer` becomes a UBO, and the generated GLSL addresses members through a
block instance:

```glsl
} GroundShadowFrame;

... GroundShadowFrame.u_model ...
```

`glGetUniformLocation(program, "u_model")` returns `-1` for that program, so a
renderer that uploads by the original name silently writes nothing and the pass
renders black with no error. There is no flag that avoids this: a ported shader
needs an upload path that uses the block-qualified name
(`GroundShadowFrame.u_model`). `--glsl-emit-ubo-as-plain-uniforms` is **not** a
workaround — it still emits `uniform struct { ... } GroundShadowFrame;` and the
members stay qualified, so a plain-name lookup still returns `-1`.

The block instance name comes from the HLSL `cbuffer` name, so **renaming a
cbuffer is a breaking change for the upload path**. This is why each port's
golden is checked in and diffed.

The block has **two** names, and they are not interchangeable: the block type is
`type_<Cbuffer>` and the instance is `<Cbuffer>`. The lighting golden declares

```glsl
layout(binding = 0, std140) uniform type_LightingParams
{
    ...
} LightingParams;
```

so `glGetUniformBlockIndex(program, "LightingParams")` returns
`GL_INVALID_INDEX`; the name to query is `type_LightingParams` (exactly what
`GROUND_SHADOW_FRAME_BLOCK.block_name` stores for ground shadow), while member
lookups use the instance name (`LightingParams.u_eye`). One name addresses the
block, the other addresses its members.

### 4. `max()` is lowered NaN-aware, which GLSL `max()` is not

`max(abs(uv) - box_size, 0.0)` came back as

```glsl
length(mix(mix(max(_86, vec2(0.0)), vec2(0.0), isnan(_86)), _86, isnan(vec2(0.0))))
```

`dxc`/`spirv-cross` preserve HLSL's NaN-aware `max`, where GLSL leaves
`max(NaN, y)` implementation-defined. For this shader it cannot matter (the UV
varying is finite by construction from the vertex stage), but the same lowering
in a shader that reads a texture or a buffer of unchecked floats would turn a
NaN input into a *different* NaN-free result than the Rust path, so a
byte-comparison of the two paths would not catch it. Check the lowering before
claiming parity on any shader that ingests untrusted floats.

The TAA resolve hit the same lowering twice more: `min(lo, neighbor)` /
`max(hi, neighbor)` came back as the `mix(mix(..., isnan(...)), ...)` form, and
so did `max(0.05, 0.02 * clip.w)` in `TaaFragment.glsl`. Neither can change this
image - the neighbourhood values are sanitised to finite numbers before the
min/max, and the tolerance is only evaluated when `clip.w > 0.0` - but the
lowering is visible in the golden, so the reader knows it was checked rather
than missed.

`LIGHTING_FRAGMENT` is the shader that finally exercises the open question
above: it feeds texture samples and uniform values into `max()`, and every one
comes back NaN-aware, e.g. `max(dot(n, l), 0.0)` becomes

```glsl
float _342 = isnan(0.0) ? _341 : (isnan(_341) ? 0.0 : max(_341, 0.0));
```

and `max(vec3(1.0 - roughness), f0)` becomes

```glsl
mix(mix(max(_876, _872), _872, isnan(_876)), _876, isnan(_872))
```

A NaN in a shadow texel or a light uniform therefore takes a different branch
than the Rust GLSL's implementation-defined `max`. This port is
interface-equivalent, not NaN-equivalent; the note is the evidence that the
question was checked rather than missed.

`FXAA_FRAGMENT` puts the chain in a *branch condition*: `hi - lo > 0.12` becomes
`((isnan(_79) ? _78 : (isnan(_78) ? _79 : max(_78, _79))) - (... min ...)) > 0.119999997317790985107421875`
in `shaders/generated/FxaaFragment.glsl`. It cannot change this image - the
source is the tone-mapped RGBA8 target, so every texel is finite - but the
threshold literal is also expanded, and grepping the golden for `0.12` finds
nothing: a constant edit must be made in the `.hlsl`, never patched into the
golden.

### 5. A sampled texture is renamed into a combined sampler

The first sight is easy to miss. `Texture2D u_source : register(t0)` plus
`SamplerState u_source_sampler : register(s0)`, sampled with
`u_source.Sample(u_source_sampler, uv)`, comes back out of `spirv-cross` as:

```glsl
uniform sampler2D SPIRV_Cross_Combinedu_sourceu_source_sampler;
...
texture(SPIRV_Cross_Combinedu_sourceu_source_sampler, uv)
```

SPIR-V keeps texture and sampler separate; GLSL has only the combined object, so
`spirv-cross` fabricates a name by concatenating both. Consequences, all of them
silent:

- `glGetUniformLocation(prog, "u_source")` is `-1`, and the engine's sampler
  binding (`u_source` → texture unit) therefore binds nothing;
- the generated name changes if **either** the texture or the sampler variable
  is renamed, so it is not a stable contract to hard-code.

A ported sampling shader needs an explicit name mapping from the HLSL variables
to the generated combined name, derived from the golden rather than guessed.

With five samplers in one shader (`TaaFragment`) the same rename applies five
times, and the golden's declaration order is not the register order
(`u_position`, `u_velocity`, `u_current`, `u_prev_position`, `u_history` are
registers t2, t4, t0, t3, t1): the order is SPIR-V id order, so the mapping
table must be keyed by variable name, never by position. The history texture is
a `Texture2DArray`, so its combined object is a `sampler2DArray` - the
concatenated name is built exactly like the 2D ones, only the GLSL type
differs.

`LIGHTING_FRAGMENT` is the same trap in its second shape - a cube sampler - and
with six of them:

```glsl
uniform samplerCube SPIRV_Cross_Combinedu_point_shadow_cubeu_point_shadow_cube_sampler;
```

`TextureCube<float4> u_point_shadow_cube : register(t5)` plus its
`SamplerState` become one `samplerCube` named by concatenation exactly like the
2D pairs, and the six declarations again come out in SPIR-V id order rather
than register order (`u_position` t2 first, then `u_albedo` t0, `u_normal` t1,
`u_shadow_map` t3, the cube t5, `u_spot_shadow_map` t4). A table keyed by
position is wrong on the first entry; the texture names survive only as
substrings of the combined name.

### 6. The cache key is byte-sensitive and the output is not

A comment or whitespace edit to an `.hlsl` source changes the translation cache
key (the key hashes the source bytes) but **does not** change the generated GLSL:
an independent regeneration from a comment-and-whitespace-mutated source produced
byte-identical goldens for **all six** shaders. The TAA port is covered by the
same property in `cache_key_is_source_sensitive_for_every_port`, which
performs the comment-only edit for every port in its table. So a comment edit
costs a recompile and never a golden diff, which is what keeps reviewer diffs
honest. Do not "optimise" this by hashing a normalised source — the cache would
then serve output for a source nobody has.

### 7. A multi-target fragment shader loses `gl_FragData`'s implicit index

`TAA_FRAGMENT` writes three attachments the GLSL 1.30 way:

```glsl
gl_FragData[0] = ...;  // resolved HDR colour
gl_FragData[1] = ...;  // world position for next frame's rejection test
gl_FragData[2] = ...;  // cycle state: running mean in RGB, count in alpha
```

The HLSL port returns a struct with `SV_Target0`, `SV_Target1` and
`SV_Target2`, and spirv-cross lowers those to *named* outputs with explicit
locations:

```glsl
layout(location = 0) out vec4 out_var_SV_Target0;
layout(location = 1) out vec4 out_var_SV_Target1;
layout(location = 2) out vec4 out_var_SV_Target2;
```

`gl_FragData[i]` addressed attachment `i` implicitly; the generated GLSL has no
`gl_FragData` at all (it does not exist in core 4.50), so the attachment index
now lives only in the `layout(location = N)` qualifier. Two silent failure modes
follow: reordering the members of the return struct swaps the colour and
position targets, and a host that binds draw buffers by output *name* (or
assumes the first `out` declaration is attachment 0) binds nothing. The
interface check for such a port must compare locations, not names. The input
side follows the same rule: `in vec2 v_uv` becomes
`layout(location = 0) in vec2 in_var_TEXCOORD0`, so the vertex stage's varying
must be matched by location too - the name is discarded by the lowering.

`GEOMETRY_FRAGMENT` is the four-target version of the same shape: it writes
`gl_FragData[0..3]` and its HLSL returns `SV_Target0..3`, lowered to
`layout(location = 0..3) out vec4 out_var_SV_TargetN`. It also reads
`gl_FragCoord` (for the motion vector), which in HLSL is the `SV_Position`
input - a builtin, lowered back to `gl_FragCoord`, not a varying, so it is not
part of the location contract and the interface pin skips `SV_*` inputs.

### 8. A vector ternary becomes `mix` with a `bvec` selector

HLSL's component-wise ternary on vectors,

```hlsl
float3 helper = abs(direction.y) > 0.99 ? float3(0.0, 0.0, 1.0) : float3(0.0, 1.0, 0.0);
```

comes back as

```glsl
vec3 _506 = cross(mix(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0), bvec3(abs(_458.y) > 0.9900000095367431640625)), _458);
```

`mix(genType, genType, genBType)` is a component-wise *select* (the boolean
overload), not a lerp. The two read almost the same and are not:
`mix(a, b, float(cond))` with a bool converted to `0.0`/`1.0` interpolates every
component, while the `bvec3` form picks whole components from either operand.
Any rewrite that "simplifies" the selector to a float changes the shader. The
`bvec3` overload is also 4.50-only, one more reason this golden cannot stand in
for a `#version 130` constant on a driver at the version floor.

### 9. A skinned vertex port lowers the matrix array, the weighted sum and the `mat4 -> mat3` cast separately

`PbrVertex` is the first port with a bone palette: `column_major float4x4 u_bones[128]` in the cbuffer, indexed by a bone index computed from a `float4` attribute. Four rewrites of one expression are visible in `shaders/generated/PbrVertex.glsl`, and each one matters on its own:

- the dynamic index selects a matrix *element* and the row-major workaround wraps that element, not the array: `spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_84)])` (the lighting port showed the same for six cube-face matrices; here the index comes from an attribute, not a helper).
- the clamp-then-convert order survives the round trip. The source's `(x > 0.0) ? min(x, 127.0) : 0.0` becomes the NaN-aware min chain inside the ternary (`_84`), and only then `int(_84)`. Declaring the indices as `uint4`/`int4` attributes would move the conversion to the input load, where a negative or NaN index takes a different path - the golden is the evidence that the conversion stayed in the shader.
- the weight and the matrix product are lowered separately, in source operand order: the clamp is its own NaN-aware min chain (`_118 = isnan(1.0) ? in_var_BLENDWEIGHT.x : (isnan(in_var_BLENDWEIGHT.x) ? 1.0 : min(in_var_BLENDWEIGHT.x, 1.0));`, the same lowering `bone_index` gets), then `mat4 _119 = spvWorkaroundRowMajor(PbrVertexParams.u_bones[int(_84)]) * _118;`. The weighted matrix sum is exploded per column: `vec4 _171 = ((_119[0] + _129[0]) + _151[0]) + _169[0];`. The 4th column is summed separately and the position transform rebuilds the matrix from all four: `_190 = _72 * mat4(_171, _173, _175, ((_119[3] + _129[3]) + _151[3]) + _169[3]);`. The clamp is the Rust `bone_weight` rule ported to HLSL: a raw `in_var_BLENDWEIGHT.x` would let a NaN or infinite weight poison every skinned vertex.
- `mat3(m)` casts keep only the upper-left 3x3. `mat3(skin_mat)` is `mat3(_171.xyz, _173.xyz, _175.xyz)` - the translation column is dropped for the normal basis but kept for the position above - and `mat3(u_model)` is `mat3(spvWorkaroundRowMajor(PbrVertexParams.u_model)[0].xyz, ...)` with the workaround applied to the source matrix once per column before the cast. A rewrite that transposes the 3x3, reuses it for the position, or drops the workaround still compiles, validates and rotates every normal wrongly.

### 10. A GLSL matrix built from vectors is the transpose of the HLSL constructor

`mat3(T, B, N)` in GLSL takes the three vectors as **columns**; `float3x3(T, B, N)` in HLSL takes them as **rows**. The two matrices are transposes, and nothing in the type system notices: `mul(float3x3(T, B, N), sampled)` compiles, validates and returns `dot(T, sampled), dot(B, sampled), dot(N, sampled)` - the normal projected onto the frame axes instead of transformed by them. Every normal-mapped surface would shade wrong, silently.

The port writes the vector on the left, `mul(sampled, float3x3(T, B, N))`, which is the same `T * x + B * y + N * z`. `spirv-cross` then rewrites the vector-times-matrix product back into the familiar GLSL form, so `shaders/generated/PbrFragment.glsl` reads

```glsl
vec3 _263 = mat3(_249, _261, _225) * ((_234.xyz * 2.0) - vec3(1.0));
```

- exactly the original shape, with the constructor's operands in HLSL row order but printed as GLSL columns. Do not "fix" the HLSL to match the golden's visual order: the golden is already the transpose rewrite, and swapping the `mul` operands swaps it back.

### 11. A texture fetched by integer coordinate gets spirv-cross's dummy sampler

`texelFetch`/`Load` takes an integer texel coordinate and needs no sampler.
The geometry vertex stage's bone palette is exactly that
(`u_bone_texture.Load(int3(column, bone, 0))`), so its HLSL declares a
`Texture2D` with no `SamplerState` - and a sampler declared but unused is
dropped by dxc anyway. GLSL 4.50 has no separate texture object, so
`spirv-cross` still has to build a combined object and invents a sampler name
for it:

```glsl
uniform sampler2D SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler;
...
texelFetch(SPIRV_Cross_Combinedu_bone_textureSPIRV_Cross_DummySampler, ivec2(0, _91), 0)
```

The name ends in `SPIRV_Cross_DummySampler`, not in any sampler the HLSL
declared (there is none), so a name mapping derived from the HLSL
texture/sampler pairs alone misses it. The engine binds textures by unit, so
the palette still reaches the shader on the same unit; what breaks is any code
that resolves `u_bone_texture` by name. The interface pin synthesises the dummy
combined name for an unpaired texture, and
`combined_sampler_names_are_reconstructed_from_the_hlsl` checks the golden's
declaration against that synthesis.

### 12. A port's Rust constant can be assembled before it is compiled

`GEOMETRY_FRAGMENT` is not the program the renderer compiles:
`geometry_fragment()` in `gpu_deferred.rs` inserts the detail/wrinkle
declarations after `u_surface_map`, and the base literal alone references six
undeclared uniforms - it does not compile on its own. A port that mirrors only
the literal is truncated (no detail, no wrinkle), while a port of the assembled
program cannot be compared with the literal by name.

The pin states the injected names (`INJECTED_UNIFORMS` in
`crates/shader/tests/pipeline.rs`), filters them out of the HLSL side before
comparing it with the literal, and separately checks the list against the
assembly function's body. Adding, dropping or renaming a declaration in
`geometry_fragment()` without updating the port fails that check instead of
leaving the pin comparing stale text.

### 13. A texture type matched by prefix turns `Texture2DArray` into `Texture2D`

The TAA refresh added the first array texture: `u_history` is a
`Texture2DArray<float4>`, sampled with a `float3` (uv plus layer) and lowered to
`uniform sampler2DArray SPIRV_Cross_Combinedu_historyu_history_sampler;` with
`texture(..., vec3(uv, layer))` reads for layer 0 (previous colour) and layer 1
(cycle mean + count). The interface pin's HLSL parser dispatched on
`line.starts_with("Texture2D")`, and `Texture2DArray` starts with exactly those
characters, so it pinned the history sampler as `sampler2D`. The pin failed
with:

```
TaaFragment: every Rust sampler must be a declared HLSL texture of the same type
  left:  [("u_current", "sampler2D"), ("u_history", "sampler2D"), ...]        (HLSL side)
  right: [("u_current", "sampler2D"), ("u_history", "sampler2DArray"), ...]   (Rust constant side)
```

This is silent in the most dangerous way: the *combined name* is identical for
both types (`SPIRV_Cross_Combinedu_historyu_history_sampler`), because it is
only the concatenation of the source variable names. A pin that compared names
alone would stay green, while a host that binds a `sampler2D` where the GLSL
declares `sampler2DArray` gets `GL_INVALID_OPERATION` at draw time (the two
types are not interchangeable in a program's uniform table). The fix checks
`Texture2DArray` before `Texture2D`; the lesson is that a prefix is not a type.

### 14. One texture can lower to TWO combined samplers

`ModernPbrFragment` is the first port that both samples a texture and queries
its size. GLSL `textureSize(u_shadow_map, 0)` is an image query with no sampler
operand, and its HLSL spelling `u_shadow_map.GetDimensions(width, height)` has
none either - but SPIR-V still keeps image and sampler separate, so
`spirv-cross` has to build a combined GLSL object for the query too and names
it after its dummy sampler, *in addition to* the ordinary combined object the
`Sample` call already produced:

```glsl
uniform sampler2D SPIRV_Cross_Combinedu_shadow_mapSPIRV_Cross_DummySampler;
uniform sampler2D SPIRV_Cross_Combinedu_shadow_mapu_shadow_map_sampler;
```

Trap 11 read "dummy sampler" as "texture with no `SamplerState`"; here the
texture has one and still gets a dummy object, because the *operation*, not the
texture, is what needs no sampler. The interface pin now scans the HLSL for
`.GetDimensions(`/`.Load(` uses and expects the dummy object on top of the real
pair; a pin that assumed one combined name per texture fails on this golden.
The reverse direction is worth knowing too: the HLSL never says `textureSize`,
yet the golden does - `GetDimensions` is lowered back to it, mip argument `0`
included.

### 15. A declared texture can vanish from the compiled interface

The assembled cascade variant keeps the base's `uniform sampler2D u_shadow_map;`
declaration - the assembly only swaps the shadow function that used it - so the
HLSL faithfully declares `Texture2D u_shadow_map` with its `SamplerState`. dxc
then eliminates the unused pair: the golden declares only the six combined
samplers that are actually read, including `sampler2DArray
SPIRV_Cross_Combinedu_cascade_shadow_mapu_cascade_shadow_map_sampler`. A pin
that derives the expected combined names from declarations alone therefore
expects one name the compiler cannot emit; `expected_combined_samplers` counts
identifier occurrences and drops a texture whose only mention is its
declaration. The declaration is still compared HLSL-vs-Rust (both source texts
declare it, and the Rust sampler set maps onto the HLSL textures one-to-one),
so the port stays faithful to the assembled source while the golden models
what the compiler produces.

## What is *not* claimed here

Compiling, validating and interface-matching three times over does not prove the
image is right. Only a GPU comparison can, and no such comparison exists for
these shaders yet. See `docs/design/hlsl-shader-path.md` §"The guarantees,
stated precisely".
