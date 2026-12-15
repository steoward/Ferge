# Wave 19 — the HLSL authoring path

Base commit: `b3c1a09` (wave 18). Wave 19 added a second way to author shaders —
HLSL cross-compiled offline to GLSL — and, as in every wave before it, spent most
of its effort proving that the things it claims are true.

The wave's rule was narrower than wave 18's: **a port is not done when it
compiles, and not done when a reviewer says it looks right.** A port is done when
an *independent* process reproduces the goldens byte-for-byte, a second
independent process has compared it term-by-term against the Rust source, and the
documentation states exactly which kinds of equivalence have and have not been
established.

## Why a second authoring path at all

The engine's shaders are GLSL string constants in Rust (`crates/render/src/shader.rs`,
`gpu_deferred.rs`). That is honest and portable but bad for two things this
project actually needs: branch-heavy shading is harder to read in GLSL than in
HLSL, and there is no offline compilation step, so a broken shader is a runtime
failure rather than a build failure.

The HLSL path adds an offline step:

```
shaders/hlsl/<Name>.hlsl
        │  dxc -T vs_6_0|ps_6_0 -E VSMain|PSMain -spirv -fvk-use-gl-layout -O3
        ▼
    <Name>.spv ── spirv-val ──▶ (must be a valid module)
        │  spirv-cross --version 450
        ▼
shaders/generated/<Name>.glsl   (newlines normalised to LF; bytes pinned)
```

Six shaders were ported as the pilot, chosen to cover the failure modes rather
than to be easy: `GroundShadowVertex`, `GroundShadowFragment`, `SkyDomeVertex`,
`SkyDomeFragment`, `QuadVertex`, `DownsampleFragment`. Between them they exercise
a `cbuffer` with three matrices, explicit vertex attribute locations, a UV
varying, three uniform branch modes, `discard`, the `.xyww` far-plane trick, and
texture sampling.

## The six traps, all found by doing it

These are the wave's real output. Each was reproduced from real tool output and
each is written up with its evidence in `shaders/README.md`:

1. **HLSL has no attribute slots.** Without `[[vk::location(3)]]` on the UV input
   it lands at location 1 and the driver binds the wrong buffer. A compiled,
   valid, silently wrong shader.
2. **The generated matrix form looks transposed and is not.** `column_major`
   input lower to `layout(row_major)` plus `vec4 * mat4`, which is correct **only**
   while uploads stay `glUniformMatrix4fv(..., GL_FALSE, ...)` with the engine's
   column-major `Mat4`. The instinct to "fix" it inverts every transform.
3. **`cbuffer` becomes a UBO, so name-based upload breaks.** `u_model` lives in a
   block instance; `glGetUniformLocation(prog, "u_model")` returns `-1` and the
   pass renders black with no error anywhere.
4. **`max()` is lowered NaN-aware** (`mix(mix(max(...), isnan …))`) while GLSL
   `max` is not — a byte comparison of the two paths cannot catch the difference
   for a shader that ingests unchecked floats.
5. **A sampled texture is renamed.** `Texture2D` + `SamplerState` become one
   combined `sampler2D` named `SPIRV_Cross_Combined<texture><sampler>`, derived
   from *both* variable names, so the engine's sampler binding by `u_source`
   binds nothing.
6. **The cache key is byte-sensitive while the output is not.** Editing a comment
   re-translates — a new key, a fresh `dxc` run — and produces byte-identical
   GLSL. So a cache that keys on mtime or on a normalised source is wrong in the
   direction that hides mistakes: it keeps serving output that no longer has a
   source.

Traps 3 and 6 are the reason the wiring rule is deliberately conservative: **at
most one shipped pass per wave may use a ported shader, and only after the GPU
oracle has spoken** — and, as it turned out, only once a uniform-block upload
path exists at all, which it does not yet. See "the derived arm is not enabled"
below.

## What was proven about the pipeline itself

| Property | How it was established |
| --- | --- |
| all six goldens are reproducible | an independent lane re-ran the documented pipeline twice per shader plus once from a comment/whitespace-mutated source; all three generations agreed byte-for-byte with the checked-in file |
| a comment edit cannot move a golden | the mutated-source run above (the *cache key* is byte-sensitive, the *output* is not) |
| the ports are faithful to the Rust constants | an independent reviewer compared all six pairs term by term; verdict FAITHFUL for all six, with constants checked at float32 exactness (`0.9982 → 0.998199999332427978515625`, `1.0/2.2 → 0.4545454680919647216796875`) |
| `.xyww` survives the round trip | `shaders/generated/SkyDomeVertex.glsl` contains `….xyww`; the port writes `float4(pos.xy, pos.w, pos.w)`, which is the same value in HLSL |
| reversed `smoothstep(0.38, 0.04, d)` is not rewritten by `dxc` | present verbatim in the golden, edges not reordered or clamped |
| the goldens are portable | they were being written CRLF on Windows because `spirv-cross` opens its output in text mode; the checked-in bytes are now LF-normalised and `.gitattributes` marks `shaders/hlsl/**` and `shaders/generated/**` as `-text` so a checkout cannot re-mangle them (verified: with the attribute the CRLF copy hashes to its own bytes, without it git cleans them to LF — so the attribute is doing the work, and it must be committed) |

The last row is the one that started as a dispute. A lane claimed the goldens were
fake because `spirv-cross` "writes LF"; the measurement said `bytes=703 CR=21` from
a fresh emit, identical to the checked-in file. The lane's diagnosis was wrong and
the defect underneath it was real: the bytes were platform-dependent, the digest
pins would have failed on an LF checkout, and the crate's own `#version 450` test
was red on a CRLF checkout. Fixed as portability, not as fabrication.

## The derived arm is not enabled

This is the wave's most important sentence and it is easy to lose: **the engine
runs the Rust constants, on every driver, including a GL 4.6 one.** The chain
exists — `HLSL_DERIVED_MIN_GL = (4, 5)`, a pure tested `ground_shadow_gate`, a
table-driven name set for both arms, a both-stage interface pin, six
regeneration pins — and the final link is deliberately open:
`pub const HLSL_GROUND_SHADOW_ARM_ENABLED: bool = false`, so
`select_ground_shadow_program` answers `RustConstant` unconditionally, and
`shipped_selection_stays_on_the_rust_constant_until_the_arm_is_enabled` fails
loudly the moment it answers anything else.

Two prerequisites, both found by doing the work rather than by design:

1. **The two stages collided on a uniform-block binding.** Both goldens declared
   `layout(binding = 0, std140)` — HLSL's `register(b0)` is per stage, GLSL's
   binding point is per *program* — which is a link error, not a subtle shading
   bug. Fixed at the source (the fragment HLSL uses `register(b1)`), regenerated,
   and pinned by `ground_shadow_stages_do_not_share_a_uniform_block_binding`.
2. **There is no uniform-block upload path at all.** The tree contains zero
   `glUniformBlockBinding`, zero `glBindBufferBase` and zero `GL_UNIFORM_BUFFER`
   outside the GLSL parser, while every upload is `glUniform*` behind a
   `location >= 0` guard. A `cbuffer` member has no location, so the derived arm
   would upload nothing and draw the shadow pass black — trap 3, in production.

Until both are closed and a parity number exists, `false` is the honest value.
An auditor's summary of the selector, which I am keeping verbatim because it is
the clearest statement of the position: "the code is correct precisely because it
refuses to run the new path."

## What the wave explicitly does *not* claim

- **Interface equivalence is not pixel equivalence.** Six shaders have been shown
  to compile, to be valid SPIR-V, to cross-compile into GLSL that a validator
  accepts, and to be regenerable. None of that says the image is right. There is
  no GPU parity run for any ported shader: the oracle exists (`MAE 0.0001` over
  the benchmark's lighting-parity scenes) and has not been pointed at them.
- **`glslangValidator` is not the engine's driver.** It is a second opinion about
  GLSL 450 syntax. The engine creates its context through the legacy
  `opengl32.dll` + `PIXELFORMATDESCRIPTOR` path, which never *asks* for a version,
  so `#version 450` cannot be assumed to compile at runtime. That is why the
  selection logic is driver-gated on the reported `GL_VERSION` — and why the
  gate, not the goldens, is what the shipped code trusts.
- **The comparison to GTA V is architectural only.** GTA V (RAGE) was observed
  passively; nothing here is a frame-rate, parity or visual-quality claim.

## The pipeline crate

`crates/shader` (`ow-shader`) holds the translation, cache and golden machinery,
with no external dependencies: the tools are subprocesses. Its integrity was
audited read-only, before the wave's own fixes, and the audit found two real
defects that would have shipped a wrong or non-reproducible shader:

- the cache key covered source, stage, entry, GLSL version and flags but **no
  tool version**, so a Vulkan SDK bump would re-emit different GLSL under an
  identical key and the cache would silently win;
- a cache *hit* accepted any readable pair of files, so a truncated or
  zero-length `.glsl` returned success — the one place an empty shader string
  could be produced as a success value.

Both were fixed with pins, along with temp-file leakage on every failure path and
the absence pins that made "the toolchain is missing" testable at all (the
discovery path falls back to a hardcoded SDK root, so an empty `PATH` does not
simulate absence on a machine with the SDK installed).

## Toolchain drift, recorded because it changed the gate

Mid-wave the toolchain moved to **rustc 1.100.1 / clippy 0.1.100**, which turned
green code red:

- `Atomic::fetch_update` is deprecated in 1.100 (`crates/core/src/event.rs:54`,
  `crates/ecs/src/entity.rs:120`);
- a new `clippy::chunks_exact_to_as_chunks` lint fires on code that was clean at
  `b3c1a09`; the sweep converted **45 call sites across 17 files**. Eight
  `chunks_exact` calls remain, each of them on a runtime chunk width or an
  `rchunks_exact`, which `as_chunks::<N>` cannot express because `N` is a const
  generic and no stable `as_rchunks` exists;
- `clippy::manual_checked_ops` and `clippy::collapsible_match` fire in
  `crates/platform/src/pacing.rs` and `crates/net/src/session.rs`;
- three pre-existing `ow-physics` lints (`needless_range_loop`,
  `unnecessary_sort_by`) and one `float_literal_f32_fallback` set
  (`future_incompatible`) also surfaced;
- cargo now reports **21 unused declared dependencies** across ten crates,
  which were simply deleted after a per-crate usage grep confirmed every one had
  zero references. One of them was load-bearing in a different way: the showcase
  banner in `src/main.rs` printed "14-crate engine" while the workspace's
  library-crate count had grown to 15 when `crates/shader` landed (the workspace
  has 16 members; the banner counts the library crates, and
  `WORKSPACE_LIBRARY_CRATES` is what the test checks), and
  `banner_crate_count_matches_the_workspace` was **already red** before any wave
  19 edit touched that file — the constant was corrected, not the assertion.

All of it was fixed rather than allowed, split by file so no two lanes touched
one file. Two hundred lines of that work is the kind of change that is easy to
describe as "just lints"; the honest framing is that the tree was not buildable
under the new toolchain without it, and that a stale banner constant had been
sitting in a passing-looking test for one wave.

## What the independent audits changed

Three read-only lanes attacked the wave's claims. Each one changed something, and
the changes matter more than the confirmations.

**The regeneration test does not test what its name suggests.** A lane flipped one
operator in the HLSL (`max` → `min`, inverting the chassis contact-shadow
distance), regenerated, and watched every property still hold: `dxc` 0,
`spirv-val` 0, `spirv-cross` 0, `glslangValidator` 0, and the new golden matched
itself. The regeneration test compares freshly generated output against the
checked-in file, which can only fail when a golden is *stale* — never when a port
is *wrong*. It proves reproducibility. Fidelity is a different kind of evidence:
six term-by-term comparisons against the Rust constants, with constants checked at
float32 exactness. Both are in this document, and neither is allowed to stand in
for the other.

**The upload path was not wired for the switch the selector offered.** The
generated GLSL puts every ground-shadow uniform inside a UBO block instance, so
`glGetUniformLocation(prog, "u_model")` is `-1`; the renderer's upload site still
used bare names, so on a driver reporting ≥ 4.5 — where the selector would have
picked the derived source — the pass would have drawn with intensity 0 and mode
0, with no GL error and a green test suite. Found by driving the real API, not by
reading the diff. Fixed in two steps: the uploader is now table-driven per source
kind, with pins on both arms; and the selector's final link —
`HLSL_GROUND_SHADOW_ARM_ENABLED` — was set to `false`, because a `cbuffer` needs
a uniform-block upload path and the engine has none. So the wave did not merely
fix the black-frame bug, it removed the ability to reach it: the derived arm
cannot be selected at all until those prerequisites land.

**A pin with no teeth.** Removing the `lifetime.is_nan() || lifetime <= 0.0` early
return in `crates/render/src/particles.rs` left the suite green: the layer was
either redundant or unverified, and the wave does not get to keep guards that
cannot be shown to matter.

**Five pins were confirmed to have teeth by reverting their production half**,
with the failure text captured: the vehicle/character shadow-kind swap, the
vehicle grounding threshold, `OpenDoor`'s ray behaviour, the WAV block-align
variant, and the NaN particle lifetime. Several more were proven by mutation
during the independent audits — the shader-crate selector and cache pins, the
ground-shadow name tables, the uniform-block binding collision, and the
concurrent-translation intermediate-name race.

## Honesty about how the wave was staffed

`AGENTS.md` asks for at least 15 concurrent subagents. **The harness enforces a
hard cap of 8 active children, so 15 was never reachable in this session and was
never claimed.** The wave ran with eight children plus the Lead as their parent:
seven write lanes (`lead-render-platform`, `lead-simulation`,
`lead-assets-services`, `lead-frontend`, `render-soft`, `platform-math`,
`rea-evidence`) and one read-only reviewer (`render-csm`), with further read-only
subagents and workflow invocations started one at a time as slots freed. Where
this document says "an independent lane", it means a different agent with no
write access to the code it was checking — which is why the audits in this
wave were able to contradict the lanes that wrote the code, as they did twice.

The wave was also asked for a hundred-agent fan-out. It did not happen that way,
and this record does not pretend otherwise: the eight-child cap is a property of
the harness, the durable lanes were eight, and every additional read-only auditor
ran in a slot a lane had vacated. What the fan-out bought in the end was not
breadth of agents but breadth of *evidence* — defects found by auditors that no
writing lane had noticed, including the two that changed the wave's conclusion
(the missing uniform-block upload path and the two-stage binding collision) and
one that only appears under parallelism (the intermediate-file name race).

## What the gates said

Run by the Lead on the tree, and re-run at the end after the last lane stopped
writing — an earlier run was in the middle of a lane's mutation experiment and is
recorded below, which is why this section states the numbers it actually observed
rather than the numbers we wished the sequence had.

| gate | result |
| --- | --- |
| `cargo check --workspace --all-targets -j 2` | exit 0, **zero warnings** |
| `cargo clippy --workspace --all-targets -j 2 -- -D warnings` | exit 0, zero diagnostics |
| `cargo test --workspace --no-fail-fast -j 2` | exit 0 — 57 suites, **3072 passed, 0 failed, 8 ignored** |

The 8 ignored tests are all pre-existing and all accounted for: four GPU-path
ignores in `ow-render` (`gpu_deferred.rs:4838`, `:5118`, `:5375` and
`rasterizer.rs:3259`), two in `prologue/tests/smoke_render.rs` (`:48`, `:118` —
the ones that need a real desktop session), one long-running case in
`src/bin/benchmark.rs:1629`, and one doc-test in `prologue/src/ui.rs` marked
`ignore`. Seven `#[ignore]` attributes in total, identical to `b3c1a09`, and no
new one anywhere in the wave — which is why the shader crate's skips are printed
loudly instead (see the toolchain section).

Per-crate test counts that matter to the HLSL work, as the gate printed them:
`ow-shader` 20 (9 lib + 11 integration), `ow-render` 313 lib + 1 integration,
`ferge-prologue` 691 lib plus 9 + 18 + 21 + 3 + 3 integration. The prologue counts
grew during the wave's own audits (`level_tests` 18, `mission_tests` 21); the
earlier numbers in this document refer to the tree at the time they were
measured, which is why the table above is the authoritative one.

### The clippy gate is not cosmetic here

The workspace did not pass `-D warnings` when the wave started, and none of the
failures were in the new code. rustc 1.100.1 introduced three lints the tree had
never seen, and cargo began reporting unused declared dependencies. All of it was
fixed rather than allowed, and the fixes are spread across 15 files that this
wave otherwise had no reason to open. Two of them carried real defects:

- `banner_crate_count_matches_the_workspace` was **already failing** because the
  banner still said "14-crate engine" after `crates/shader` became the fifteenth
  member. The constant was corrected; nobody had run the workspace gate since the
  crate landed.
- `crates/platform` and eight other crates declared dependencies they never used.
  Removing them is safe precisely because it is mechanical: each removal was
  preceded by a grep over the whole crate, tests included, and `Cargo.lock`
  changed only in its per-package dependency lists.

### One measurement that only exists because a lane was writing while another read

A full-suite run mid-wave reported
`render::tests::ground_shadow_intensity_is_the_documented_strength` failing with
`left: 0.7 / right: 0.78`. That was not a defect in the tree: it was caught while
an agent held the constant at `0.70` to prove the pin bites, and it passed again
one build later. It is recorded here because it is the only direct observation of
a mutation from outside the lane that made it — and because a reader who finds
that line in a log deserves to know it was a deliberate experiment, not a
regression.
