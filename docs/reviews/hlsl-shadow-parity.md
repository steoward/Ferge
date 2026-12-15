# HLSL shadow path — independent parity review

Reviewed: 2026-12-15, branch `main` at `b3c1a09` plus the uncommitted HLSL lane
(`shaders/`, `docs/design/hlsl-shader-path.md`, `crates/shader/`).
Reviewer: `render-csm`. **Read-only**: nothing under `crates/shader/**` or
`shaders/**` was modified, and no file outside this one was touched for this
review. The measurements below were taken by running the documented pipeline into
`%TEMP%`, never into the tree.

Scope question I was asked: *does the HLSL-derived GLSL declare the same vertex
attributes, uniforms and output as the Rust constant it mirrors, and is the
golden regenerable?* Short answer: **the declarations match on all six ports, the
addressing does not, and the goldens are byte-exactly regenerable on this
machine — at the time of measurement that fact was not enforced by anything in the
tree; it is now, by the `crates/shader` regeneration test (§1).**

**Interface equivalence is not pixel equivalence.** Nothing in this review — not
the attribute match, not the varying-location match, not the byte-exact
regeneration — says the ported shader draws the same image. No GPU parity run
exists for any port in this tree. See §4.

**The ground-shadow derived arm is implemented, statically verified and NOT
enabled.** `crates/render/src/shader.rs` keeps it behind
`HLSL_GROUND_SHADOW_ARM_ENABLED = false`, so `select_ground_shadow_program`
returns `RustConstant` on every driver and a running renderer always compiles the
`#version 130` constants. Two prerequisites must both be met before that flag can
be flipped: (1) the two UBO bindings must not collide — found here as both blocks
declaring `layout(binding = 0)`, now fixed at the source with the fragment on
`register(b1)` and the golden regenerated; and (2) the engine needs a UBO upload
path — there is none anywhere in the tree (`glUniformBlockBinding`,
`glBindBufferBase` and `GL_UNIFORM_BUFFER` appear only in the GLSL parser, while
every upload goes through `glUniform*` guarded by `location >= 0`), so the derived
arm's block members could never receive values. Do not read this document as "the
port is live".

---

## 1. Regenerability: measured, not assumed

Toolchain present on this machine: `C:\VulkanSDK\1.4.357.0\Bin` (the pinned SDK
named in `shaders/README.md` §"The pipeline, with the exact commands"), on `PATH`
as `dxc`, `spirv-val`, `spirv-cross`, `glslangValidator`. I ran, for each of the
six ports:

```
dxc -T <vs_6_0|ps_6_0> -E <VSMain|PSMain> -spirv -fvk-use-gl-layout -O3 -Fo x.spv <hlsl>
spirv-val x.spv
spirv-cross x.spv --version 450 --output x.glsl
(CRLF -> LF, exactly the normalisation `shaders/README.md` §"Goldens are tool
output with newlines normalised to LF" describes)
glslangValidator -S <vert|frag> shaders/generated/<Name>.glsl
```

| Port | dxc | spirv-val | regen bytes | regen SHA-256 (16) | README table | glslangValidator |
| --- | --- | --- | --- | --- | --- | --- |
| `GroundShadowVertex` | 0 | 0 | 682 | `F1B7D6B441FF8A76` | `F1B7D6B441FF8A76` | 0 |
| `GroundShadowFragment` | 0 | 0 | 2263 | `84AECF395836E809` | `84AECF395836E809` | 0 |
| `SkyDomeVertex` | 0 | 0 | 531 | `6BD106A8C36E4C39` | `6BD106A8C36E4C39` | 0 |
| `SkyDomeFragment` | 0 | 0 | 3933 | `B5AE9254DA83D98C` | `B5AE9254DA83D98C` | 0 |
| `QuadVertex` | 0 | 0 | 239 | `93071B17CD0EEDEE` | `93071B17CD0EEDEE` | 0 |
| `DownsampleFragment` | 0 | 0 | 855 | `FE84FC38942318B7` | `FE84FC38942318B7` | 0 |

All six regenerate byte for byte, and all six are LF-only on disk (0 CR bytes —
I checked the bytes rather than trusting the diff driver). The SHA-256 table in
`shaders/README.md` §"Goldens are tool output with newlines normalised to LF" is
accurate, and so are the byte counts above it.

**One row is now historical.** My measurement of `GroundShadowFragment` was taken
before that port was fixed: the vertex and fragment goldens both declared
`layout(binding = 0)` for their UBOs, so binding one block left the other without
a valid binding. The fragment HLSL now uses `register(b1)` and the golden was
regenerated with a new digest beginning `a17efad7…`; the `84AECF39…` row above is
the pre-fix file. The other five rows still stand.

**What this does not establish:** nothing in the tree regenerated a golden *at the
time I measured*. The measurement above is me, by hand. The design contract
(`docs/design/hlsl-shader-path.md` §"The guarantees, stated precisely", guarantee
4) lists "the golden is regenerable" among the guarantees of *a passing test
suite*, and at review time `crates/shader` did not compile (`cargo clippy -p
ferge-prologue --no-deps` stopped at `crates/shader/src/toolchain.rs:246` and
`:250`), so the comparison in its `tests/pipeline.rs` did not run. Guarantee 4 was
then a promise that happened to be true, not a check that would catch a
hand-edited golden. **That gap was closed during the wave**: the crate builds, and
`cargo test -p ow-shader` with `FERGE_REQUIRE_SHADER_TOOLCHAIN=1` (so a missing
toolchain fails instead of printing a skip) runs eleven integration tests,
including `goldens_regenerate_byte_for_byte`, green on the settled tree.

**When that changed:** later in the same wave `crates/shader` gained a
regeneration test and went green (`cargo test -p ow-shader -j 2` → 20 passed: 9 lib
+ 11 integration, the count at review time). From
that point guarantee 4 is enforced by the suite rather than by a reviewer's
diligence. The finding stands as written for the moment it describes; it is not
edited away, because "the promise was unenforced until wave N" is the useful
history for anyone reading the goldens later.

### A contradiction I measured, which is no longer in the tree

While reviewing I read the dxc invocation in `docs/design/hlsl-shader-path.md`
§"The pipeline" as `-fvk-use-dx-layout`, contradicting `shaders/README.md` §"The
pipeline, with the exact commands" and
`crates/shader/src/translate.rs:14` (`DXC_FLAGS`), which both say
`-fvk-use-gl-layout`. The design document's own rule — "where this document and
the tree disagree, the tree is what runs and the difference is a defect in this
document" — would have filed that as a defect in the document. (The rule was
written the other way round at the time I reviewed, which tells you how much the
contract was still moving: it now says the tree wins, because a document that
claims precedence over the code it describes is a document nobody can trust.)

The contradiction is **not present** in the current tree: the design doc reads
`-fvk-use-gl-layout` and agrees with the code. What I had was a copy that had
already been corrected earlier in the wave — the same error class as the CRLF
dispute, and the lesson is to measure the file in front of you.

The measurement is still worth keeping, because it says something the flags alone
do not: I regenerated `GroundShadowVertex`/`GroundShadowFragment` with **both**
`-fvk-use-dx-layout` and `-fvk-use-gl-layout` and the output is byte-identical
(`F1B7D6B441FF8A76` / `84AECF395836E809` either way). For this pair the layout
flag is not load-bearing, so if the flag ever does need changing the goldens will
not tell you — only the interface audit and a GPU run will. Do not read the
identity as permission to flip the flag: the other four ports were not measured
this way, and std140 packing is exactly where a layout flag earns its keep.

### The `shaders/README.md` defects this review earned

All three were found here and have since been fixed in `shaders/README.md`
(the Lead's file), so this section records them rather than requesting them:

1. **Trap 3 offered a non-fix.** It gave two remedies for the UBO rename: address
   members by the block-qualified name, **or** `spirv-cross
   --glsl-emit-ubo-as-plain-uniforms`. But the same section said, two sentences
   later, that the flag "still yields `uniform struct { ... } GroundShadowFrame;`
   and thus still qualifies members" — so `glGetUniformLocation(program,
   "u_model")` still returns `-1`. The second bullet breaks identically, just
   spelled differently, and anyone who tried it would conclude the flag was
   broken rather than the bullet. The workaround is gone; the block-qualified
   name is now the only answer given, which is the correct one.
2. **The heading count was wrong.** "Four traps" over five sections, and the
   lead-in claimed every trap came from the `GROUND_SHADOW_*` ports, which is not
   true of the downsample port's trap. Now six traps with honest provenance.
3. **The `SkyDomeVertex.hlsl` header gave the wrong reason for a right answer** —
   see §3.1.

---

## 2. Interface parity, port by port

"Same" means: same attribute locations, same uniform base names, same varying
payload, same fragment output. The Rust side is `crates/render/src/shader.rs` and
`crates/render/src/gpu_deferred.rs`; the HLSL-derived side is
`shaders/generated/*.glsl`.

| Port | Attributes | Uniforms | Varyings | Output |
| --- | --- | --- | --- | --- |
| `GroundShadowVertex` | `vec3` @0, `vec2` @3 — same | `u_model`, `u_view`, `u_proj` — same names, now UBO `GroundShadowFrame` @binding 0 | `vec2` — renamed `v_local_uv` → `out_var_TEXCOORD0` | `gl_Position = u_proj*u_view*u_model*vec4(p,1)` — same value |
| `GroundShadowFragment` | — | `u_shadow_intensity` (float), `u_shadow_type` (int) — same names, UBO `GroundShadowParams` | `vec2` in @0 | `vec4(0.015,0.015,0.02,alpha)` — same |
| `SkyDomeVertex` | `vec3` @0 — same | `u_view_no_trans`, `u_proj` — UBO `SkyFrame` | `vec3` — renamed, `.xyww` preserved | same |
| `SkyDomeFragment` | — | `u_sun_dir`, `u_sun_color`, `u_env_mode` — UBO `SkyParams` (+ pad) | `vec3` in @0 | same |
| `QuadVertex` | `vec2` @0 — same | none | `vec2` — renamed | same |
| `DownsampleFragment` | — | `u_texel` — UBO `DownsampleParams` (+ pad); sampler **renamed** (below) | `vec2` in @0 | same |

So the answer to "does it declare the same vertex attributes, uniforms and write
the same output" is **yes for locations, names and values**, with three
systematic, toolchain-imposed differences:

1. **Every uniform moved into a `std140` UBO** whose instance name is the HLSL
   `cbuffer` name. `glGetUniformLocation(prog, "u_model")` returns `-1`;
   `"GroundShadowFrame.u_model"` works. The engine uploads by plain name
   (`crates/platform/src/window.rs:3143-3167`, which silently no-ops on a negative
   location), so substituting a golden today renders the pass black with no GL
   error. This is `shaders/README.md` trap 3, and it is real: I confirmed the block
   in every golden.
2. **Every varying is renamed** `v_*` → `out_var_TEXCOORD0` / `in_var_TEXCOORD0`.
   Harmless at link time (both are location 0 and GL links by location), but it
   breaks the engine's *own* validator: `validate_program`
   (`crates/render/src/shader.rs:1472-1514`) matches varyings **by name** and would
   return `UnmatchedVarying` for this pair. A false alarm, but one that will be
   "fixed" by somebody by renaming a golden unless it is anticipated.
3. **Sampled textures become combined samplers under a fabricated name**
   (`DownsampleFragment.glsl:9`:
   `SPIRV_Cross_Combinedu_sourceu_source_sampler`). Trap 5 documents this; I
   confirmed the name and that it changes if either HLSL variable is renamed.

Two smaller ones worth knowing: the goldens carry deliberate padding members
(`_sky_pad0`, `_downsample_pad0`) that the `UniformAudit` will report as
*declared but never set*, and the uniform audit itself cannot see UBO members at
all — `split_statements` (`shader.rs:1764-1795`) clears its buffer at `}`, so a
`uniform type_X { ... } X;` block contributes nothing to `declared`, and every
name the Rust side sets lands in `set_not_declared`. Predicted, not observed: I
did not feed the goldens through `validate_program`, because making that test
green is not a reviewer's edit. Record it as the shape of the first failure the
port will hit, and do **not** respond to it by editing a golden.

> **Follow-up (R20): the blind spot above is closed, and the prediction was
> measured before it was fixed.** The audit was extended rather than loosened.
> `GlslInterface::uniform_location_names` (declared-*anywhere*: loose names plus
> `<Instance>.member`) and `GlslInterface::uniforms` (declared-*loose*) are now
> two named predicates, and the new `audit_program_uniforms` audits against the
> first; `validate_program` uses it, so a `cbuffer`-bearing program is no longer
> audited against an empty declared set. A bare upload whose only declaration is
> a block member is reported in its own bucket,
> `UniformAudit::bare_block_member_uploads`, as a `(bare, addressable)` pair —
> it is neither a typo (the text does contain the name) nor harmless (the write
> resolves to location `-1` and the pass keeps the block's defaults). The
> varying check is untouched: it still matches by name, and a pin asserts that a
> fragment input named after a block member is still `UnmatchedVarying`. Two
> pins ground this in the shipped goldens: as measured, the derived pair under the
> Rust arm's bare names reports all five members unaddressable, and one dropped
> upload is still caught as `declared_not_set`.

**Version floor.** Every golden is `#version 450` with UBOs; the engine declares
`MIN_SUPPORTED_GLSL_VERSION = 130`. A 450 golden cannot stand in for a `#version
130` constant on a driver that only offers the floor, so the per-shader wiring
rule in the design doc is right and a global switch is not available.

---

## 3. The two constructs a reviewer wants to "fix", and must not

### 3.1 `pos.xyww` — the far-plane trick is correct as written

Rust: `shader.rs:528-529`

```glsl
vec4 pos = u_proj * u_view_no_trans * vec4(in_position, 1.0);
gl_Position = pos.xyww;
```

Golden `SkyDomeVertex.glsl:17`:

```glsl
gl_Position = vec4((((vec4(in_var_POSITION, 1.0) * u_view_no_trans) * u_proj)).xyww);
```

Same value. Why it is right: with `w := z_clip`, the perspective divide gives
`z_ndc = z_clip / z_clip = 1`, so every dome vertex lands exactly on the far
plane whatever its radius. Combined with `glDepthMask(0)` in the pass that draws
it (`prologue/src/render.rs`, `draw_sky` — depth writes are off for the whole
dome, test state untouched), the dome can never occlude or be depth-rejected by
scene geometry, and the dome geometry needs no clamping.

The HLSL source writes it as `float4(pos.xy, pos.w, pos.w)`
(`shaders/hlsl/SkyDomeVertex.hlsl:44`). That is the same vector, and `dxc` passes
`SV_Position` through as clip space, which is why the golden still reads
`.xyww`.

**The comment in that file was wrong, and has been fixed.** It used to say "in
HLSL the fourth component of SV_Position is the *reciprocal* clip W" — which is
the *pixel-shader input* convention, not the vertex-shader output. The
transcription is correct for the ordinary reason (clip space in, clip space out),
not the reciprocal reason, and a reader who believes the reciprocal story is one
step from "restoring" the missing divide and parking the dome in the middle of the
depth range, where scene geometry pokes through it. The header now states the
far-plane reason and warns against "correcting" the code; the fix was to the
comment, and under no circumstances to the code.

### 3.2 The row-major matrix lowering is correct, and the qualifier is load-bearing

Rust (`shader.rs:639`) computes `u_proj * u_view * u_model * v` and uploads
with `glUniformMatrix4fv(loc, 1, GL_FALSE, m)` (`window.rs:3155`) from a
column-major `Mat4`.

Golden (`GroundShadowVertex.glsl:1-20`) declares
`layout(binding = 0, std140) uniform type_GroundShadowFrame { layout(row_major)
mat4 u_model; ... }` and computes
`((vec4(p,1) * u_model) * u_view) * u_proj`.

Both differences are consequences of the same upload, and the algebra closes:

- with `GL_FALSE`, GL reads the 16 floats column-major, so the uniform's logical
  value is `A` while the member is declared `row_major`, so the value the shader
  fetches is `Aᵀ`;
- `v_row · Aᵀ` is the transpose of `A · v_col`, i.e. the same 4-vector;
- chaining gives `(M_proj · M_view · M_model · v)ᵀ`, whose row is exactly the clip
  vector the Rust path computes.

So `layout(row_major)` on the fetch, the transpose-free `spvWorkaroundRowMajor`
(an identity function at `GroundShadowVertex.glsl:14`, present so the compiler
cannot fold the fetch into a plain-matrix one), and the vertex on the **left**
are all load-bearing. Flipping the upload to `GL_TRUE`, dropping `row_major`, or
"tidying" the multiplication order inverts every transform in the scene — and it
would still compile, validate and interface-match. This is the single most
dangerous edit in the lane and it is invisible to every check that exists. The
README's trap 2 says this; my review confirms the reasoning and adds that the
identity workaround function is part of the correctness, not noise.

Related, and worth stating because it is the one NaN hazard in the pair: trap 4's
NaN-aware `max` lowering (`GroundShadowFragment.glsl:21-22`) is confined to the
vehicle branch, whose only input is the varying written at
`GroundShadowVertex.glsl:18` from `in_var_TEXCOORD0 * 2 - 1`. The prologue feeds
exact 0/1 UVs (`MeshBuf::quad_uv`, `Vec2::ZERO`/`Vec2::ONE`), so the input is
finite by construction and the `isnan` mixture cannot change the image. Trap 4's
"cannot matter here" is correct; it would stop being correct the moment a
shadow quad carried a non-finite UV, which is why the prologue rejects non-finite
casters before submission (`render::shadow_caster_is_drawable`).

---

## 4. Verdict

- **Attributes, uniforms, varyings, outputs: parity holds** on all six ports, at
  the level of locations, names and computed values.
- **Addressing does not survive substitution**: uniforms are block-qualified,
  varyings are renamed, samplers are recombined under a generated name. A drop-in
  swap of a golden for its Rust constant renders black and silently, and trips
  the engine's own validator with two misleading errors first.
- **The validator's UBO blind spot is closed (R20)**: `validate_program` now
  audits block members through `audit_program_uniforms`, with declared-loose and
  declared-anywhere kept as separate predicates and a bare upload of a block
  member reported as its own failure kind. It still does not *link* the derived
  pair — the varying match is by name and stays that strict — so a ported pair is
  audited per stage. See the follow-up note in §2.
- **Regenerability is real**: all six goldens reproduce byte for byte with the
  pinned SDK, LF-normalised as documented. It was unenforced at the time of
  measurement (no test in the tree ran that comparison) and was enforced later in
  the wave by the `crates/shader` regeneration test.
- **Three documentation defects** are listed in §1 — the trap-3 non-fix, the trap
  count and provenance, and the sky-dome header's wrong reason. All three were
  fixed in the source documents during the wave; none of them required touching a
  golden. The dxc layout-flag disagreement I first read in the design doc was not
  in the tree; §1 records the measurement that came out of it.
- **The addressing trap is now closed in the renderer, not just documented.** The
  finding that matters most is that a correct golden dropped in unchanged renders
  black — mode 0, intensity 0, no GL error — because every ground-shadow uniform
  is addressed as `GroundShadowFrame.u_model`, not `u_model`. `prologue/src/render.rs`
  now takes its upload names from the same `ShaderSourceKind` that selected the
  shader text, and
  `shadow_upload_names_match_the_declared_glsl_for_each_source` parses the
  declared names out of each source pair and asserts the uploader sets exactly
  those. A golden that renames a `cbuffer` now fails a test instead of blanking
  the shadows.
- **The arm is not live.** `HLSL_GROUND_SHADOW_ARM_ENABLED = false` keeps the
  shipped selector on `RustConstant` for every driver; the derived arm becomes
  selectable only after a UBO upload path exists (`glUniformBlockBinding` /
  `glBindBufferBase`, absent from the tree) and a GPU parity run shows the port
  draws the same image. §0 names both prerequisites; the renderer's own pins hold
  the shipped path on the bare names either way.
- **Nothing here says the image is right.** Interface equivalence is not pixel
  equivalence: string, interface and regeneration parity can all hold over a
  transposed matrix, a flipped depth convention or a wrong blend state. No GPU
  parity run exists for **any** ported shader in this tree — not for the two
  ground-shadow ports, not for the sky dome, not for the quad or downsample
  ports. Until the benchmark's lighting-parity scenes have been run against a
  derived shader and the number recorded in `BENCHMARKS.md`, the only honest
  claim is "the GLSL is the HLSL", never "the shadow looks the same". (The
  binary is `cargo run --bin benchmark`; it takes an optional scene-name filter
  as its only argument and has no dedicated parity flag.)
