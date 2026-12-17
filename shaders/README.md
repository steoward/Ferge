# `shaders/` — the HLSL authoring path

This directory holds shaders authored in **HLSL** and the GLSL that the
Shibboleth compiler toolchain generates from them. The engine's original
hand-written GLSL still lives in `crates/render/src/*.rs` and is what a driver
below GL 4.5 runs; the derived arm exists but is **not enabled**
(`HLSL_GROUND_SHADOW_ARM_ENABLED = false`, see
`docs/reviews/hlsl-shadow-parity.md` §0), so today every driver runs the
hand-written pair. This directory is nevertheless **not** optional at build
time: `crates/shader/src/shipped.rs` `include_str!`s all seven goldens, so
deleting one breaks `cargo build` rather than silently falling back.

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
| `SkyDomeFragment.glsl` | 3933 | `B5AE9254DA83D98C` |
| `QuadVertex.glsl` | 239 | `93071B17CD0EEDEE` |
| `DownsampleFragment.glsl` | 855 | `FE84FC38942318B7` |
| `TaaFragment.glsl` | 6983 | `1CA7733A230DC13F` |

## Seven traps this pipeline actually produced

These are not hypotheticals. Traps 1-4 appeared while porting the two
`GROUND_SHADOW_*` shaders, trap 5 while porting the first shader that samples a
texture (`DOWNSAMPLE_FRAGMENT`), trap 6 while auditing the cache, and trap 7
while porting the first multi-target, multi-sampler shader (`TAA_FRAGMENT`).
Each would have shipped a wrong, invisible or unreproducible shader, and each is
written up with the observation that produced it rather than from first
principles.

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
`vec4(_58.xyz, 1.0) * spvWorkaroundRowMajor(TaaParams.u_prev_view_proj)` in
`shaders/generated/TaaFragment.glsl`. `spvWorkaroundRowMajor` is a
spirv-cross-generated identity helper, not something the HLSL wrote; the
product is still the original column-major maths. Same rule: leave it alone.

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

With four samplers in one shader (`TaaFragment`) the same rename applies four
times, and the golden's declaration order is not the register order
(`u_position`, `u_current`, `u_prev_position`, `u_history` are registers t2, t0,
t3, t1): the order is SPIR-V id order, so the mapping table must be keyed by
variable name, never by position.

### 6. The cache key is byte-sensitive and the output is not

A comment or whitespace edit to an `.hlsl` source changes the translation cache
key (the key hashes the source bytes) but **does not** change the generated GLSL:
an independent regeneration from a comment-and-whitespace-mutated source produced
byte-identical goldens for **all six** shaders. The seventh port is covered by
the same property in `cache_key_is_source_sensitive_for_every_port`, which
performs the comment-only edit for every port in its table. So a comment edit
costs a recompile and never a golden diff, which is what keeps reviewer diffs
honest. Do not "optimise" this by hashing a normalised source — the cache would
then serve output for a source nobody has.

### 7. A multi-target fragment shader loses `gl_FragData`'s implicit index

`TAA_FRAGMENT` writes two attachments the GLSL 1.30 way:

```glsl
gl_FragData[0] = ...;  // resolved HDR colour
gl_FragData[1] = ...;  // world position for next frame's rejection test
```

The HLSL port returns a struct with `SV_Target0` and `SV_Target1`, and
spirv-cross lowers those to *named* outputs with explicit locations:

```glsl
layout(location = 0) out vec4 out_var_SV_Target0;
layout(location = 1) out vec4 out_var_SV_Target1;
```

`gl_FragData[i]` addressed attachment `i` implicitly; the generated GLSL has no
`gl_FragData` at all (it does not exist in core 4.50), so the attachment index
now lives only in the `layout(location = N)` qualifier. Two silent failure modes
follow: reordering the members of the return struct swaps the colour and
position targets, and a host that binds draw buffers by output *name* (or
assumes the first `out` declaration is attachment 0) binds nothing. The
interface check for such a port must compare locations, not names.

## What is *not* claimed here

Compiling, validating and interface-matching three times over does not prove the
image is right. Only a GPU comparison can, and no such comparison exists for
these shaders yet. See `docs/design/hlsl-shader-path.md` §"The guarantees,
stated precisely".
