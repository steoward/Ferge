# HLSL alongside Rust — the shader authoring path

Status: **wave 19, landed; wave 23, the ground-shadow arm enabled; wave 25,
the bloom-downsample arm enabled (2026-12-18); wave 27, the sky-dome arm
enabled (2026-12-20); the instanced-district PBR arm enabled (2026-12-20,
`ab592d1`).** At HEAD there are 25
checked-in goldens under `shaders/generated/` and 25 registered `ShippedGolden`
rows in `crates/shader/src/shipped.rs`, with four live arms in
`crates/render/src/shader.rs`: `HLSL_GROUND_SHADOW_ARM_ENABLED` (`:787`),
`HLSL_DOWNSAMPLE_ARM_ENABLED` (`:1041`), `HLSL_SKY_DOME_ARM_ENABLED` (`:1111`)
and `HLSL_PBR_INSTANCED_ARM_ENABLED` (`:1381`). Written
before the code and kept afterwards as the contract; where this document and
the tree disagree, the tree is what runs and the difference is a defect in this
document. The two clauses that did not describe the shipped state in wave 19
(derived arm not enabled, parity oracle never run) are now history: wave 23
wired the uniform-block upload into the pass, ran the GPU oracle and enabled
`HLSL_GROUND_SHADOW_ARM_ENABLED` for ground shadow.

## Why two paths instead of one

Every shader in this engine is currently a Rust string literal: `shader.rs`
holds six complete programs (`PBR_VERTEX_SHADER`, `PBR_FRAGMENT_SHADER`,
`SKY_DOME_*`, `GROUND_SHADOW_*`), and `gpu_deferred.rs`/`pbr_pipeline.rs`
assemble the deferred passes from fragments. That has one real advantage — the
shader is a Rust value, so it can be tested, counted and validated without a
GPU — and one real cost: GLSL's shading language is *not* what the rest of the
industry authors effects in, and there is no cross-compilation story if this
engine ever grows a second graphics backend.

HLSL is added **alongside**, never instead. Every Rust constant stays compiled
in: on a driver at or above the version floor four passes select their derived
pair - ground shadow (`HLSL_GROUND_SHADOW_ARM_ENABLED`, wave 23), the bloom
downsample (`HLSL_DOWNSAMPLE_ARM_ENABLED`, wave 25), the sky dome
(`HLSL_SKY_DOME_ARM_ENABLED`, wave 27) and the instanced district PBR
(`HLSL_PBR_INSTANCED_ARM_ENABLED`, 2026-12-20) - below it the Rust
constant is what runs, and the remaining passes still run their Rust constants.
Nothing may break on a machine with no shader toolchain installed — unless
`FERGE_REQUIRE_SHADER_TOOLCHAIN=1`, which exists so CI can turn a silent skip
into a failure.

## The pipeline

```
shaders/hlsl/<Name>.hlsl
        │  dxc -T vs_6_0|ps_6_0 -E VSMain|PSMain -spirv -fvk-use-gl-layout -O3
        ▼
   <temp>.spv  ── spirv-val ──▶ must exit 0
        │  spirv-cross --version 450
        ▼
shaders/generated/<Name>.glsl   (checked in, spirv-cross text with \r\n -> \n)
        │  glslangValidator
        ▼
   exit 0, and the interface is compared against the Rust constant it mirrors
```

Tool discovery, as implemented in `crates/shader/src/toolchain.rs`: an explicit
`FERGE_SHADER_TOOLCHAIN` directory wins, then `VULKAN_SDK`'s `Bin`, then every
version directory under `C:\VulkanSDK` in numeric order (so `1.4.10` outranks
`1.4.9`), then `PATH`. The tools are `dxc.exe`, `spirv-cross.exe`,
`glslangValidator.exe` and `spirv-val.exe`; this machine's pinned toolchain is
`C:\VulkanSDK\1.4.357.0\Bin`. A directory with only some of them is reported
with the names it does have, and a tool that disappears mid-chain is
`ToolchainAbsent`, not an I/O error.

## The guarantees, stated precisely

What a passing test suite means:

1. **The HLSL compiles** — `dxc` exits 0 for the declared stage and entry.
2. **The SPIR-V is valid** — `spirv-val` exits 0.
3. **The cross-compiled GLSL compiles** — `glslangValidator` exits 0.
4. **The golden is regenerable** — regenerating from the HLSL reproduces the
   checked-in `.glsl` after newline normalisation (`\r\n` → `\n`), or the
   difference is explained in the file's header. Normalisation is required, not
   cosmetic: `spirv-cross --output` writes CRLF on Windows and LF elsewhere, so
   the raw bytes are not portable while the normalised text is.
5. **The interface matches** — the HLSL-derived GLSL declares the same vertex
   attributes, uniforms and samplers as the Rust constant it mirrors, checked
   with the existing `GlslInterface`/`UniformAudit` machinery rather than a new
   parser.

   This check now covers **every ported stage**: the generic
   `every_port_declares_the_interface_of_the_rust_constant_it_mirrors` extracts
   the attribute/uniform/sampler/input/output/binding sets from each HLSL, each
   golden and the Rust constant (read from its source file, since `ow-shader`
   does not depend on `ow-render`), and eleven independent mutation proofs
   (a renamed uniform or a changed attribute location per port) each failed and
   named its port. The earlier ground-shadow-specific
   `hlsl_derived_ground_shadow_declares_the_same_interface` remains as the
   first instance. A port added later must be added to that pin; a new port
   that is not listed there is guarded only by its digest and regeneration.

   Also note what the machinery cannot see: `validate_program` audits
   `interface.uniforms` and ignores `uniform_blocks`, so on a derived program it
   would report every block member as set-but-not-declared. The derived pair is
   audited per stage with `validate_glsl` + `uniform_location_names` for exactly
   that reason, and `ow_shader::shipped::block_bindings` exists only to read
   `binding = N` out of the text, because `UniformBlock` carries no binding
   field. That scanner cannot answer whether two stages of one program collide on
   a binding point; `ground_shadow_stages_do_not_share_a_uniform_block_binding` does, by parsing both
   goldens.

What a passing test suite does **not** mean, and must never be claimed:

- **It is not pixel equivalence.** String, interface and structural equivalence
  can all hold while the image is wrong (a transposed matrix, a flipped Y, a
  depth-range convention). Only a GPU comparison can settle that. The nearest
  thing in this tree is `cargo run --bin benchmark`, which runs the
  lighting-parity scenes as part of its default set and reports a mean absolute
  error against the reference frame — it takes an optional scene-name filter as
  its only argument and has no `--gpu-parity` flag (an earlier draft of this
  document cited one, and it does not exist). Wave 23 ran it against the first
  derived shader: see the wiring rule below for the numbers.
- **It is not version-portability.** `spirv-cross --version 450` emits GLSL
  4.50; `shader.rs` declares `MIN_SUPPORTED_GLSL_VERSION = 130`. A golden that
  only compiles as 4.50 cannot replace a `#version 130` constant on a driver
  that only offers the floor, so the wiring decision (below) is per shader, not
  global.
- **It is not a licence claim.** The HLSL in this tree is written here, ported
  from this tree's own GLSL; `dxc` and `spirv-cross` are tools invoked at build
  or test time, not linked code, and no shader text is copied from another
  engine. `dxc` ships in the Vulkan SDK and Windows SDK; the pipeline therefore
  has an *optional tool dependency*, which is why absence must be a typed,
  tested state rather than an `unwrap`.

## Absence must fail closed

`ow-shader` returns a typed outcome, and the four failure kinds are distinct
because the operator response is different for each:

| Outcome | Meaning | What the engine must do |
| --- | --- | --- |
| `ToolchainAbsent` | `dxc`/`spirv-cross` not found | fall back to the Rust constant; never emit an empty string |
| `HlslRejected` | `dxc` refused the source (with its stderr) | that is a build-time defect; the golden must not be regenerated |
| `CrossCompileRejected` | `spirv-cross` refused the SPIR-V | as above |
| `InvalidSpirv` | `spirv-val` refused the module | as above |

An empty or partial shader string reaching `glShaderSource` is the failure mode
this table exists to prevent: GL would compile nothing, the program would fail to
link, and the pass would draw black — silently, on a machine that merely lacks a
tool.

## Caching

Translation is cached by a key derived from **everything that changes the
output**: the full HLSL source text, the stage, the entry point, the target GLSL
version, the dxc flags and the spirv-cross flags. A cache key missing any one of
those ships a stale shader after an edit, which is worse than no cache at all.
The key tuple is documented at its definition and asserted by a test that edits
only a comment (must not change the output) and then only a constant (must).

## Wiring rule

At most one shipped pass may be switched to HLSL-derived GLSL per wave, and not
before the GPU parity comparison has been run on it and recorded with a date, a
machine and a workload in that wave's record under `docs/reviews/`. The switch is
explicit and documented; the Rust constant stays compiled in so the fallback is
the same code path the engine shipped before.

The shipped state after wave 19: **nothing is switched.** Ground shadow has the
whole chain — version gate, table-driven names, both-stage interface pin, golden
regeneration, binding separation — and it is disabled anyway, because a `cbuffer`
needs a uniform-block upload path and the engine has none. Enabling it is a
deliberate edit of `HLSL_GROUND_SHADOW_ARM_ENABLED`, guarded by a pin that fails
the moment the constant is flipped without the rest. Two prerequisites must land
first: a UBO upload path, and a GPU parity number for the pass.

Wave 23 delivered both and took the switch, for ground shadow only:

- the std140 upload path lives in `gpu_deferred.rs` (`UniformBlock`,
  `GroundShadowBlocks`, block metadata pinned against the goldens), and the
  pass binds and uploads through it in `prologue/src/render.rs`;
- the parity oracle `hlsl_ground_shadow_arm_matches_the_rust_constant` measured
  MAE 0.00000 with identical coverage (vehicle 1946/1946 px, character
  495/495 px), and the pass-level oracle
  `hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` measured
  MAE 0.000000 with 10919/10919 px on a GL 4.6 Radeon RX 580;
- the negative control (blocks unbound, named `glUniform` uploads as before)
  drew 0 px with MAE 0.50793, which is the evidence that the upload path, not
  luck, is what made parity.
- The prologue smoke render passes with the arm live (1280x720, 97.0 %
  non-background, 1646 distinct colours).

This is pixel equivalence for this pass on this driver, and still not a claim
about other drivers: below the version floor the Rust constant runs, and
`FERGE_REQUIRE_SHADER_TOOLCHAIN=1` still turns a missing toolchain into a
failure rather than a skip.

Wave 25 took the second switch, for the bloom downsample (quad vertex +
downsample fragment: one `vec2` and one sampler, unconditional and
branch-free). The oracle `hlsl_downsample_arm_matches_the_rust_constant`
measured MAE 0.000000 with 0 differing pixels of 1024, and the negative control
with the block unbound measured MAE 43.830078 with 1024/1024 differing - so the
uniform-block upload, not luck, is what made parity. It remains one pass per
wave, each with its own oracle.

Wave 27 took the third switch, for the sky dome, after its pass-level oracle
recorded a zero-difference result with moving controls in
`docs/reviews/wave-27-gpu-gate.md` (`:630-652`, added 2026-12-20 at `de4f136`).
The arm is `HLSL_SKY_DOME_ARM_ENABLED`; the record is the source for the
numbers and this document does not restate them.

The fourth switch, the instanced district PBR, landed 2026-12-20 at `ab592d1`
with no wave-numbered record: `HLSL_PBR_INSTANCED_ARM_ENABLED`
(`crates/render/src/shader.rs:1381`) is `true`, and the pass-level oracle
`render::tests::hlsl_pbr_instanced_arm_matches_the_rust_constant_through_the_pass`
(`prologue/src/render.rs:7849`) measured, on the same GL 4.6 Radeon RX 580, a
256x256 probe of four material batches and 16 instances: **MAE 0.274121, worst
channel delta 2 (8-bit), coverage 16376/16376 px, 0 missing, 0 extra**. This arm
is interface-equivalent but **not pixel-exact** - the residual is the two
compilers' FMA and `pow` rounding, not a layout difference - so it must never be
rounded up to "zero difference". Its negative control, the same derived program
with its blocks unbound, drew **0 px at MAE 104.983777** over the Rust-covered
pixels: the upload path is what made parity. At HEAD the run is recorded in the
constant's own doc comment (`crates/render/src/shader.rs:1365-1381`) and in the
oracle; no entry under `docs/reviews/` carries it yet.

### The four live arms at HEAD

| Arm | Constant (`crates/render/src/shader.rs`) | Oracle | Measured | Negative control |
| --- | --- | --- | --- | --- |
| ground shadow | `HLSL_GROUND_SHADOW_ARM_ENABLED:787` | `gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant`; `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` | MAE 0.00000, identical coverage (vehicle 1946/1946 px, character 495/495 px); pass-level MAE 0.000000, 10919/10919 px | blocks unbound: 0 px, MAE 0.50793 |
| bloom downsample | `HLSL_DOWNSAMPLE_ARM_ENABLED:1041` | `gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant` | MAE 0.000000, 0/1024 differing pixels | block unbound: MAE 43.830078, 1024/1024 differing |
| sky dome | `HLSL_SKY_DOME_ARM_ENABLED:1111` | `render::tests::hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass` | MAE 0.000000, 0/65536 differing pixels in each of the three environment modes, full coverage both arms | wrong environment: MAE 102.357691 / 18.252843; narrow projection: MAE 19.509374 / 15.291122 |
| instanced district PBR | `HLSL_PBR_INSTANCED_ARM_ENABLED:1381` | `render::tests::hlsl_pbr_instanced_arm_matches_the_rust_constant_through_the_pass` | **MAE 0.274121, worst channel delta 2**, coverage 16376/16376 px, 0 missing, 0 extra | blocks unbound: 0 px, MAE 104.983777 |

Three of the four are exact (MAE 0.000000); the fourth is not: it is
interface-equivalent and within 2/255 per 8-bit channel (MAE 0.274121), and it
stays described that way until a run measures zero.

## Anti-drift

Two sources of truth for one shader is a maintenance liability, and the honest
mitigation is a test, not a promise:

- the interface comparison above (attribute/uniform/sampler sets must be equal),
- a golden that must be regenerable,
- a digest pin per golden, so a silently regenerated file cannot pass, and
- the wave record naming which passes are live — wave 19's record says ground shadow
  is ported and *not* enabled, and names the two prerequisites that would change
  that.

A per-shader owner in `docs/ROADMAP.md` was in the original draft of this
section; it was never written and is not claimed here. What replaces it is the
wave record's list of the ports and their state, which a reviewer updates in
the same commit that adds a port — weaker than an owner, but real.

If the two paths ever diverge in a way the interface test cannot see, the answer
is to delete the Rust constant for that shader — not to keep both and hope.
