# Wave 25 triage - the next ranked backlog after the render, TAA and HLSL waves

**Package:** `wave25-triage`
**Date:** 2026-12-18
**Tree:** evidence was checked at HEAD `d827a7c`. The tree kept receiving
commits while this was written (the shader port set moved three times during
the reading: 17, then 18, then 19 checked-in goldens), so every line number is
an anchor at that HEAD, not a stable address. Work that landed after the anchor
is named as such where it changes a finding; in-flight work is **not** counted
as landed anywhere below.
**Scope:** this file only (`docs/reviews/wave-25-triage.md`).
**No build was run**, per the brief. Test figures are `#[test]` attribute
counts, never passing counts.

## 0. Method and evidence rules

- Read end to end: the last 80+ commits (`git log --oneline`), `docs/ROADMAP.md`
  (Done, the 2026-12-18 sync, the archived ranked audit), the wave-24 record
  (`docs/reviews/wave-24-merges.md`), the wave-24 triage
  (`docs/reviews/wave-24-triage.md`), the open notes in
  `docs/reviews/qa-taa.md` and `docs/reviews/render-parity.md`, the shader
  contracts (`shaders/README.md`, `docs/design/hlsl-shader-path.md`) and the
  current code at HEAD.
- Every claim about current behaviour carries `file:line` at `d827a7c` and
  names the symbol or test where one exists. Absence claims are stated with the
  grep that establishes them.
- At the anchor `d827a7c` the tree carries **4,144 `#[test]` attributes** and
  **18 `#[ignore]` attributes** (measured with `git grep -o '#[test]' HEAD`;
  the count is already 4,146 at `3e236b1`, the tip when this was finalised, so
  re-measure before quoting). The ROADMAP's last full gate is 4,070 passing at
  `582c4f3` (`docs/ROADMAP.md:540-546`); no gate was run for this report and
  the two numbers are not comparable - attributes are not passes.
- Tags: **[MISSING]** no subsystem, **[SHALLOW]** exists but narrower than the
  product needs, **[NOT WIRED]** the engine has it but the game does not use it,
  **[EXTERNAL]** blocked by data the clean-room posture cannot obtain,
  **[ROBUSTNESS]** correct for shipped input but a hostile or degenerate input
  is unpinned, **[DOC]** a record that no longer matches the tree.
- Standing rule respected throughout: **no frame-rate, parity or performance
  claim is made against GTA V (RAGE)**.

### 0.1 The central fact of this triage

Wave 24 and the wave-25 render series closed the large structural gaps in the
renderer: motion vectors, object/bone/instance history, posed shadow casters,
watertight rasterisation, and - by the end of the reading - an HLSL port for
every base shader literal but the two shadow fragments. What remains is no
longer "a missing system". It is
the **edges of the temporal chain** (overlays, frame-rate dependence,
tracked-but-stationary objects, ortho), the **fidelity bookkeeping of the HLSL
port set** (assembled variants, a hand-copied attribute table, stale records),
and a handful of **untraced QA rows**. The packages in §3 are ordered so the
cheap, load-bearing edits come before the one large TAA integration.

## 1. What just landed and must not be re-opened

Evidence is the commit plus the pin in the tree at `d827a7c`.

| Area | Landed | Pin / evidence |
|---|---|---|
| TAA motion vectors | `04d7c1b` (velocity attachment validated against previous position and depth) | `motion_vectors_agree_with_position_reprojection`, `crates/render/src/gpu_deferred.rs:6666` |
| TAA object / bone / instance history | `090cef4`, `a8afb4e`, `ebdaf14`, `e7e535a`, `287a334`, `1f00e81` | `object_history_is_additive_and_taa_accepts_tracked_motion` `:10838`; `previous_bone_palette_upload_is_padded_and_truncated` `:10903` |
| TAA exact cycle | `359166e` | `taa_cycle_converges_to_the_uniform_phase_mean` `:6779`; weight ramp `:6748` |
| TAA NaN / FXAA / lazy alloc | `488be06` | `non_finite_colors_never_survive_the_history` `:6717`; `taa_replaces_fxaa` `:7215` |
| Posed shadow casters | `145e069`, `28505c2`, `4fcc1d7`, `c70a330` | software `skinned_shadow_casters_rasterise_with_the_pose`; GPU `gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` `:8955`; unit pins `:10423`, `:10504` |
| Watertight rasterisation | `4030011`, `714f101` | shared-edge evaluation in both rasterizers |
| HLSL base ports | 18 goldens at `d827a7c` (`shaders/generated/`) | `embedded_goldens_match_their_pinned_digests`, `crates/shader/src/shipped.rs:251`; `every_checked_in_golden_is_registered` `:266` |
| Interface + body pins | `a95afe2` | `every_port_declares_the_interface_of_the_rust_constant_it_mirrors`, `crates/shader/tests/pipeline.rs:2198` |
| Two live HLSL arms | ground shadow wave 23, bloom downsample wave 25 | `HLSL_GROUND_SHADOW_ARM_ENABLED`, `crates/render/src/shader.rs:781`; `HLSL_DOWNSAMPLE_ARM_ENABLED` `:1035`; oracles in the design doc `docs/design/hlsl-shader-path.md:158-185` |

The wave-24 record also closes the earlier `GpuMesh` default-attribute decision
(`docs/reviews/wave-24-merges.md` §W24-06). `AV2-2` (audio lock order) was
listed as surviving in `docs/reviews/wave-24-triage.md:821-836`. Its reported
regression - snapshots built while holding the `voices` write lock - is not
present at HEAD: `start_voice` takes its `sounds`/`listener`/`groups` reads
**before** `voices.write()` (`crates/audio/src/audio_system.rs:299-362`). The
stricter lock-order note against `mix_interleaved`
(`groups`->`voices`->`sounds`, `:995-1004`) is labelled [ANALYTICAL] in
`docs/reviews/qa-audio-v2.md:89-93` and was not re-proven here; the QA file has
no closure note, which is a documentation gap.

## 2. Remaining gaps, ranked

Ranking question: what most improves the product, or most protects it from a
silent wrong answer, per unit of effort. Each row names the packages in §3 that
address it. Severity is the triage's judgement, not a test result.

| # | Gap | Tag | Evidence at `d827a7c` | Why this rank | Packages |
|---|---|---|---|---|---|
| G1 | Mission/weapon QA rows are untraced | **?** | `docs/ROADMAP.md:1008-1017` names `qa-mission-weapons.md` F1/F3-F13, `qa-weapons.md` W06-W11, `qa-prologue-v2.md` F1-F6 as still untraced | Unknown severity is the honest hazard: an audit is cheap and may find a High | W25-06 |
| G2 | Blended overlays bypass TAA | SHALLOW | overlays drawn after the deferred frame returns, `prologue/src/render.rs:3105-3106`; FXAA is replaced by a copy when TAA is on, `crates/render/src/gpu_deferred.rs:4189-4204`; `docs/reviews/qa-taa.md:200-204` still open | The most visible TAA artefact left (water, snow, muzzle flashes crawl against a stable image); alignment half is already fixed (`overlay_projection_carries_the_taa_jitter`, `gpu_deferred.rs:6208`) | W25-07 |
| G3 | TAA weight is per frame, not per second | ROBUSTNESS | `TAA_HISTORY_WEIGHT` `gpu_deferred.rs:94`; `taa_history_weight(frame)` takes no time `:5702-5709`; recorded at `docs/reviews/qa-taa.md:240-268` | Every user on a non-60 Hz display gets a different ghost time constant; a small change with a measurable pin | W25-13 |
| G4 | The assembled variants the game runs have no HLSL port | SHALLOW | `geometry_fragment()` `gpu_deferred.rs:461`; `shadow_vertex_instanced()` `:635`; `cascade_lighting_fragment()` `:1062`; `instanced_pbr_vertex_source` `prologue/src/render.rs:3603` | The port set is the backend-portability story; the pinned literals are not always the linked programs | W25-12, W25-17 |
| G5 | A tracked object disables the exact cycle even when it did not move | SHALLOW | presence checks at `gpu_deferred.rs:2097,2111` vs the bitwise bone comparison `bone_palette_changed` `:11879-11888` | The better TAA path is off whenever any tracked actor exists; the bone path already proves equality can be cheap | W25-01 |
| G6 | Material semantics differ between forward and deferred | SHALLOW / by design | `docs/reviews/render-parity.md:26`; software surface binding reads `r`/`g` as roughness/metallic (`crates/render/src/deferred.rs:2755`), while the forward PBR fragment multiplies specular by the map's red channel (`crates/render/src/shader.rs:450`) | Same asset, two looks depending on which pass draws it | W25-14 |
| G7 | The attribute-binding table in the shader pin is a hand copy | ROBUSTNESS | `ATTRIBUTE_BINDINGS` `crates/shader/tests/pipeline.rs:628-640`, consumed `:2161`; the renderer's real table is `gpu_deferred.rs:2914-2923`; no test ties them (unlike `INJECTED_UNIFORMS`, checked at `pipeline.rs:2184`) | A renderer table edit silently makes the pin compare stale text | W25-02 |
| G8 | Half-encoded skin channels are decoded but untested | ROBUSTNESS | `Half2`/`Half4` decode `crates/asset/src/rage.rs:2209-2217`; the format-width test covers Short4/Float4 only `:3542-3591`; `half_to_f32` has four fixed-value asserts `crates/asset/src/rsc7.rs:1942-1947` | Skinning inputs from half data (weights, indices, NaN/subnormal) have no pin at the boundary | W25-03 |
| G9 | The two shadow fragment constants have no port | SHALLOW | `SHADOW_FRAGMENT` `gpu_deferred.rs:1149-1151`; `POINT_SHADOW_FRAGMENT` `:1156-1161`; linked at `:2953-2955` | Completes the shadow program and the "every shipped program" claim; small | W25-08 |
| G10 | Ortho tracked-motion validation degenerates | ROBUSTNESS | `clip.w`-based tests `gpu_deferred.rs:1449,1463`; `reproject_previous` rejects only `clip.w <= 0` `:5737`; `motion_vector_between` rejects only `w <= 1e-5` `:5792`; the only ortho test is the jitter pin `:6618` | Production only passes perspective (`Mat4::perspective`, `prologue/src/render.rs:2782`), so this is robustness, not a live artefact - but the CPU mirrors claim to be exact for both projections (`:5714-5715`) | W25-01 |
| G11 | The records no longer match the tree | DOC | `shaders/README.md:6-11` says every other pass runs the Rust constant (two arms are live, `shader.rs:781,1035`); `docs/ROADMAP.md:528` says eleven shaders (18 goldens); `render-parity.md:16` says FBO/viewport/program/texture-unit leaks remain (FrameState captures them at `gpu_deferred.rs:2599-2617` and restores at `:2677`, fixed by `365bd3c`); `render-parity.md:28` says skinned casters still use the bind pose, while the file's own note at `:129-140` says closed; `qa-taa.md:190-192` still claims emissive/particles inherit stale matrices, but `upload_scene_uniforms` runs before all overlays (`prologue/src/render.rs:3104`) | Stale records are how a fixed item gets re-fixed and an open one gets forgotten | W25-05, W25-09 |
| G12 | TAA history is RGBA16F with an EMA stall | ROBUSTNESS | `create_taa_target` stores the two-layer history as `GL_RGBA16F`, `gpu_deferred.rs:11656`; `docs/reviews/qa-taa.md:270-294` measured it as not the limiter but left the stall/saturation note open | Measured low, so ranked below the above; the sanitise half is already fixed (`TAA_MAX_HDR` `:98`, `sanitize3` in `TAA_FRAGMENT`) | W25-13 |
| G13 | Bone-weight policy differs across three skinning paths | ROBUSTNESS | forward clamps to `[0,1]` (`pbr_pipeline.rs:76-78`, used `:93-96`); deferred only floors at 0 (`gpu_deferred.rs:268-271`, documented `shaders/hlsl/GeometryVertex.hlsl:34-36`); software renormalises in `f64` (`deferred.rs:2900-2921`) | Equal for well-formed GTA weights, divergent for hostile or rounded ones; no cross-path pin | W25-18 |
| G14 | Uniform lookup can silently resolve to `-1` | ROBUSTNESS | `UniformLocation::resolve` `gpu_deferred.rs:2151-2153`; every setter no-ops on `-1` `:2155-2177`; recorded `render-parity.md:25` | Latent, not observed: the set audits (`crates/render/src/shader.rs:3176-3203`) catch typos for the listed programs, but a missing location has no runtime signal | W25-16 |
| G15 | No `glValidateProgram` | ROBUSTNESS | `GlProgram` `crates/platform/src/window.rs:3074-3097`; repo grep for `glValidateProgram` in code: zero hits (`render-parity.md:25`) | Low: validation is a diagnostic, not needed per frame | W25-04 |
| G16 | Animation F2 asset end-to-end needs an animation GLB | SHALLOW | `docs/ROADMAP.md:935-938` | One named fixture closes the documented F2 gap | W25-10 |
| G17 | Netplay is two-peer only and has no combat simulation | SHALLOW | `prologue/src/netplay.rs:91-97` | Real, but gated by the multiplayer-scope decision (§4.1) | W25-11 |
| G18 | The engine renderer has no view culling | SHALLOW | grep for `Frustum`/frustum over `crates/render/src/renderer.rs`: no hits; the Prologue has one (`prologue/src/render.rs:1661`, `intersects_sphere` `:1691`) | The game culls; the engine showcase does not | W25-15 |
| G19 | GPU oracle outputs are not in the tree | DOC | 18 `#[ignore]` attributes at HEAD, 10 of them "requires a GPU" in `gpu_deferred.rs`; arm oracles `:7712`, `:7991` | The numbers that justified two live arms exist only in a running session, not a committed record | W25-19 |

### 2.1 The unported HLSL inventory, stated exactly

The claim "every shipped program has an HLSL port" is a commit subject, not a
pin. At the anchor `d827a7c`, `crates/render` contains **21** program literals
beginning `#version`, and `shaders/hlsl/` contains **18** ports; `3e236b1`
landed the simple PBR vertex port afterwards (19). The verified residue:

- **No port at all (after `3e236b1`):** `SHADOW_FRAGMENT`
  (`gpu_deferred.rs:1149-1151`) and `POINT_SHADOW_FRAGMENT` (`:1156-1161`) - the
  two unported Rust constants the brief expects. The simple PBR vertex stage
  (`PBR_VERTEX_SHADER`, `crates/render/src/shader.rs:158`) was the third at the
  anchor and is now ported as `PbrSimpleVertex`.
- **Ported, but the shipped text is assembled on top of the ported literal:**
  `GEOMETRY_FRAGMENT` + injected detail/wrinkle declarations
  (`geometry_fragment()`, `:461`), `LIGHTING_FRAGMENT` + cascade replacement
  (`cascade_lighting_fragment()`, `:1062`), `SHADOW_VERTEX` + instance columns
  (`shadow_vertex_instanced()`, `:635`), and `PBR_VERTEX_SHADER` + instance
  columns (`instanced_pbr_vertex_source`, `prologue/src/render.rs:3603`).
- **Two vertex ports, two different constants:** `PbrVertex` mirrors
  `MODERN_PBR_VERTEX_SHADER` (`crates/render/src/pbr_pipeline.rs:12`), which the
  game does **not** compile, while the game compiles `PBR_VERTEX_SHADER`
  (`prologue/src/render.rs:2269`) - now also ported, but only after the anchor.
  The pin documents the pairing at `crates/shader/tests/pipeline.rs:677-680`.

## 3. Proposed packages

Nineteen packages in four parallel batches. Within one batch no two packages own
the same file, so the batch can run at once; a package may depend on one in an
earlier batch but never on one in its own. Sizes: **S** ≈ half a day, **M** ≈ a
day, **L** ≈ two days for one agent. `DoD` is what a reviewer can check, not what
the implementation hopes.

### Batch 1 - pins and records (6 packages, all independent)

#### W25-01 `taa-motion-policy` (M)
**Scope.** Give tracked model and instance transforms the same rule the bone
palette already has: compare against the current transform bitwise and only call
it motion when it differs, so a stationary tracked object keeps the exact-cycle
mean. Make the resolve's depth tests projection-aware - under an orthographic
projection `clip.w` is constant, so `abs(motion.z - clip.w)` and the
`previous_clip.w > 0.0` guard accept any surface and `reproject_previous`
never rejects a behind-camera point - by validating on `clip.z`/UV bounds or by
documenting and testing an explicit "ortho keeps the EMA with a stricter
position test" rule. Add a projection-type/row change to `camera_cut`.
**Files owned.** `crates/render/src/gpu_deferred.rs`.
**DoD.** New tests `stationary_tracked_object_keeps_the_cycle_mean` and
`ortho_motion_validation_rejects_a_behind_camera_point` (or the documented rule
they replace), each shown failing against the pre-fix code; the existing
`frame_motion_requires_a_changed_pose` (`:6522`) and `taa_jitter_shifts_the_projection_by_sub_pixel_amounts`
(`:6609`) stay green; `cargo test -p ow-render --lib -j 2` and clippy clean.
**Depends on.** -

#### W25-02 `shader-attribute-table-pin` (S)
**Scope.** Stop hand-copying the renderer's attribute table into the shader pin.
`ATTRIBUTE_BINDINGS` (`crates/shader/tests/pipeline.rs:628-640`) must be read
from the `GlProgram::from_source_with_attribs` calls in
`crates/render/src/gpu_deferred.rs` (the geometry table is `:2914-2923`; the
instanced and shadow tables follow), the same way `INJECTED_UNIFORMS` is checked
against `geometry_fragment()` (`pipeline.rs:2184`). Cover every program whose
table differs from declaration order, not only `GeometryVertex`.
**Files owned.** `crates/shader/tests/pipeline.rs`.
**DoD.** Swapping `in_bone_weights`/`in_bone_indices` (7 and 8) in the renderer
source makes the pin fail with the port named; a program added with a
non-declaration-order table but no pin entry fails too; the existing port suite
stays green (toolchain present).
**Depends on.** -

#### W25-03 `skin-half-decode` (M)
**Scope.** Pin the half-float skin inputs end to end in the RAGE reader. A
`BlendWeights` channel declared `Half4` and a `BlendIndices` channel declared
`Half4` must decode through `read_vertex_channel` (`rage.rs:2209-2217`) into the
same values as the equivalent float channel; include a subnormal, a NaN and an
Inf half, assert the values are preserved for the caller (the reader's
documented policy, `rage.rs:2251-2254`), and assert no channel reads into the
next vertex. Extend `half_to_f32`'s table (`rsc7.rs:1942-1947`) with the
subnormal/NaN/Inf encodings and a round-trip over all 65,536 values against
`from_half`.
**Files owned.** `crates/asset/src/rage.rs`, `crates/asset/src/rsc7.rs`.
**DoD.** The new Half4 skin fixture fails if `Half2`/`Half4` dispatch is removed
from `read_vertex_channel`; the exhaustive half round-trip passes;
`cargo test -p ow-asset -j 2` and clippy clean.
**Depends on.** -

#### W25-04 `gl-program-validation` (S)
**Scope.** Add a `glValidateProgram` step to `GlProgram` creation
(`crates/platform/src/window.rs:3087-3097`), debug-gated, whose failure message
carries the info log (and which program/stage pair failed). Keep it out of the
release hot path if the owner prefers; the default is `cfg!(debug_assertions)`.
**Files owned.** `crates/platform/src/window.rs`.
**DoD.** A unit test pins the log formatting helper; a deliberately mismatched
program (valid vertex, fragment reading an undeclared varying) reports a named
error instead of a silent `-1` uniform; the GPU smoke renders unchanged on the
desktop run.
**Depends on.** -

#### W25-05 `render-record-closure` (S)
**Scope.** Bring the render QA records to HEAD in the wave's own style: a dated
closure note for `render-parity.md` 2.2 (FrameState, `365bd3c`) and the
skinned-caster row (already closed in the note at `:129-140`, still open in the
table at `:28`), and a corrected TAA-05 note in `qa-taa.md` (the unjittered
projection and stale-matrix halves are fixed; the unaccumulated-overlay half
remains). No new claims without a commit or a `file:line`.
**Files owned.** `docs/reviews/render-parity.md`, `docs/reviews/qa-taa.md`.
**DoD.** Every edited row carries a date and a commit or a pin; grep finds no
remaining "still open" text for 2.2 or the skinned caster; no unverified claim
added.
**Depends on.** -

#### W25-06 `mission-qa21-audit` (M)
**Scope.** Trace the ROADMAP item-21 remainder at HEAD:
`qa-mission-weapons.md` F1/F3-F13, `qa-weapons.md` W06-W11 and
`qa-prologue-v2.md` F1-F6 (`docs/ROADMAP.md:1008-1017`). For each finding: open
/ already fixed (with commit) / by design (with the contract quoted), at current
`file:line`. No code changes in this package - the output is the trace.
**Files owned.** `docs/reviews/qa-item21-reaudit.md` (new).
**DoD.** Every listed finding has a verdict and evidence; a finding marked
fixed names the commit or pin; a "could not verify" is explicit rather than
silent; no test is claimed run that was not.
**Depends on.** -

### Batch 2 - TAA integration and the shadow program (5 packages)

#### W25-07 `taa-overlay-chain` (L; may be split by the Lead)
**Scope.** Give the blended overlays temporal treatment instead of drawing them
after the resolve (`prologue/src/render.rs:3105-3106`). First measure: a GPU test
that renders the water/particle/emissive overlays at two jitter phases and
reports the per-pixel crawl of the composite. Then implement one of the two
honest designs - inject overlays into the HDR chain before the TAA resolve (they
then accumulate, bloom and tone-map with the scene), or keep them post and run
FXAA over the composite only while an overlay is present (TAA still owns the
opaque image). Expose whatever minimal `GpuDeferred` API the chosen design needs.
**Files owned.** `prologue/src/render.rs`, `crates/render/src/gpu_deferred.rs`.
**DoD.** The measurement test reports a number before and after and the after
is bounded by a committed threshold (or the "accept" decision is written with
the number); the overlay depth/order contract (`draw_overlays`, `:3305`) is
unchanged; the TAA parity bound (`src/bin/benchmark.rs:1867-1876`) still passes
in the GPU run; `cargo test -p ferge-prologue -j 2` and clippy clean.
**Depends on.** -

#### W25-08 `hlsl-shadow-program` (M)
**Scope.** Port the two remaining base fragment literals - `SHADOW_FRAGMENT`
(`gpu_deferred.rs:1149`) and `POINT_SHADOW_FRAGMENT` (`:1156`) - as one shadow
program set, and register both goldens next to `ShadowVertex.glsl`. The pair
must be listed in `PORT_INTERFACE_PINS` and the shipped-golden table, with the
same digest and interface pins as every other port.
**Files owned.** `shaders/hlsl/ShadowFragment.hlsl` (new),
`shaders/hlsl/PointShadowFragment.hlsl` (new),
`shaders/generated/ShadowFragment.glsl` (new),
`shaders/generated/PointShadowFragment.glsl` (new),
`crates/shader/src/shipped.rs`.
**DoD.** Both goldens regenerate from the HLSL with the documented toolchain and
compile with `glslangValidator`; `cargo test -p ow-shader` green with the
toolchain present; the shadow program still links and the shadow GPU pin stays
green.
**Depends on.** -

#### W25-09 `shader-docs-truth` (S)
**Scope.** Make the three shader records say what the tree says:
`shaders/README.md` must state that **two** passes run their derived pair
(ground shadow, bloom downsample), not one; `docs/ROADMAP.md:528` must give the
current port count (count `shaders/generated/*.glsl`; 19 at `3e236b1`) instead
of eleven and name both live arms;
the design doc's status line gets the same date. Also restore the
`## Blocked or out of scope` heading that `docs/ROADMAP.md:6` links to but the
file does not contain (the blocked items are described piecemeal today).
**Files owned.** `shaders/README.md`, `docs/design/hlsl-shader-path.md`,
`docs/ROADMAP.md`.
**DoD.** `grep` finds no "every other pass" claim and no "eleven shaders"; the
ROADMAP anchor at `:6` resolves to a real heading; the arm names match
`crates/render/src/shader.rs:781,1035`.
**Depends on.** -

#### W25-10 `animation-glb-e2e` (M)
**Scope.** Close animation F2 end to end: a small animation GLB fixture in a
tracked path (not `prologue/assets/`, which is gitignored for GLB at
`.gitignore:14,44`), loaded through the asset loader, driven through
`PedAnimator` and drawn by the skinned path, asserting a named bone actually
moves. `prologue/src/skinned.rs` already builds a synthetic GLB in tests
(`animation_glb_fixture`); this package makes it a real asset-file route.
**Files owned.** `prologue/src/skinned.rs`,
`prologue/tests/fixtures/animation.glb` (new).
**DoD.** The test fails with a named reason when the fixture is absent (no
silent skip), and fails if the clip is not applied to the bone; `cargo test -p
ferge-prologue -j 2` and clippy clean.
**Depends on.** -

#### W25-11 `netplay-combat-slice` (L)
**Scope.** Give the co-op slice its smallest real combat loop: the join's
`fire` input is applied on the host through the weapon system exactly once per
sequence, the authoritative result (shot event, hit, ammo) is replicated back,
and the join's prediction is rebased like its movement. Keep the hostile-input
policy (`prologue/src/netplay.rs:65-84`) and never trust a join's hit report.
**Files owned.** `prologue/src/netplay.rs`.
**DoD.** A scripted two-peer test fires from the join and observes one host-side
shot and one replicated outcome; a duplicated input packet applies once; a
dropped one does not desync; a forged hit report is ignored; existing netplay
pins stay green; clippy clean.
**Depends on.** -

### Batch 3 - the remaining render ports and parity rules (5 packages)

#### W25-12 `hlsl-cascade-lighting` (L)
**Scope.** Port the **assembled** cascade lighting program, not just the base
literal. Mirror the three replacements `cascade_lighting_fragment()`
(`gpu_deferred.rs:1062-1121`) performs, check in a golden for the assembled
source, register it, and extend the pin so the HLSL covers the generated
`u_cascade_*` declarations and the shadow-factor body. The base `LightingFragment`
port stays the anchor; the assembly is the shipped program whenever cascades are
submitted.
**Files owned.** `shaders/hlsl/LightingFragmentCascade.hlsl` (new),
`shaders/generated/LightingFragmentCascade.glsl` (new),
`crates/shader/tests/pipeline.rs`, `crates/shader/src/shipped.rs`.
**DoD.** A test compares the golden against the exact output of
`cascade_lighting_fragment()` (both sides regenerated from source, so a
replacement edit fails); `cargo test -p ow-shader` green with the toolchain;
`cargo test -p ow-render --lib` stays green.
**Depends on.** -

#### W25-13 `taa-history-precision` (M)
**Scope.** Address the two measured TAA residuals together: (a) make the EMA
weight frame-rate independent - carry the frame `dt` (or fixed-step count) into
`taa_history_weight` so the ghost time constant is the same at 20/60/144 fps,
with the current 0.9-at-60Hz behaviour as the reference; (b) the RGBA16F history
stall (`create_taa_target`, `:11656`) - either store the resolved colour layer in
RGBA32F (cycle state may stay half) or add a dither/quantisation model test that
bounds the stall and document the decision. Do not change the exact-cycle path's
convergence.
**Files owned.** `crates/render/src/gpu_deferred.rs`.
**DoD.** A replay test at three frame rates shows the same decay within a
committed tolerance (fails at the fixed per-frame weight); a slow-lighting ramp
test bounds the half-float stall or shows it gone; `taa_history_weight_ramps_to_the_cap`
(`:6748`) and `taa_cycle_converges_to_the_uniform_phase_mean` (`:6779`) stay
green; clippy clean.
**Depends on.** -

#### W25-14 `parity-material-rule` (M)
**Scope.** Settle the forward/deferred material contract without changing the
look by accident: write one table of what each path does with a material's
albedo, normal, specular/surface, detail and wrinkle inputs, add a test that
feeds the same `Material` through both and reports the actual shading inputs,
and pin the current documented difference (`render-parity.md:26`) or implement a
single rule if the owner decides one. Chassis geometry and flat materials must
stay pixel-identical.
**Files owned.** `crates/render/src/deferred.rs`,
`crates/render/src/pbr_pipeline.rs`, `docs/reviews/render-parity.md`.
**DoD.** The test reports both paths' roughness/metallic/colour inputs for a
material with a greyscale specular map (the case that flips gloss into metal);
the table is in the doc comment; the existing deferred and PBR suites stay
green; clippy clean.
**Depends on.** -

#### W25-15 `engine-render-cull` (M)
**Scope.** Give the engine renderer the view culling the game already has:
a reusable `Frustum` in `ow-render` (the Prologue's version is
`prologue/src/render.rs:1661` and is private), per-object bounding-sphere
rejection in the `renderer.rs` submission path, and counters a test can read.
Never cull on untrusted bounds - a non-finite bound must not empty the scene
(the Prologue's documented rule).
**Files owned.** `crates/render/src/renderer.rs`, `crates/render/src/lib.rs`.
**DoD.** A test with objects in front of and behind the camera asserts the
behind ones are not submitted and the visible ones are; a hostile bound is
conservative (visible); the software scene is pixel-identical with culling on
and off.
**Depends on.** -

#### W25-16 `uniform-location-report` (S)
**Scope.** Make a missing uniform location observable instead of a silent
no-op: `UniformLocation::resolve` (`gpu_deferred.rs:2151-2153`) records the
name and reports it once (debug build or a counter read by tests), and a
headless audit compares every resolved name with the program's declared
interface so a typo or a removed declaration fails a test rather than drawing
nothing. Keep the setters' `>= 0` guards.
**Files owned.** `crates/render/src/shader.rs`.
**DoD.** A mutated resolve name (`u_light_dir` -> `u_light_dri`) fails the audit
with the program and name; the runtime report is emitted once per name, not per
frame; clippy clean.
**Depends on.** -

### Batch 4 - forward-port fidelity (3 packages)

#### W25-17 `hlsl-instanced-pbr-vertex` (M)
**Scope.** Port the assembled instanced forward-PBR vertex variant
(`instanced_pbr_vertex_source`, `prologue/src/render.rs:3603-3630`), whose three
anchors add the instance matrix columns and rewrite the world/normal/clip
expressions. The base `PBR_VERTEX_SHADER` port is separate (landed at `3e236b1`
after the anchor); this one must pin the assembled text, and the pin must read
the anchors from the assembly function so a renamed anchor fails.
**Files owned.** `shaders/hlsl/PbrInstancedVertex.hlsl` (new),
`shaders/generated/PbrInstancedVertex.glsl` (new),
`crates/shader/src/shipped.rs`, `crates/shader/tests/pipeline.rs`.
**DoD.** The golden equals the assembled GLSL by regeneration; the interface pin
carries the instance attribute locations (`INSTANCE_ATTRIBUTE_BASE..+4`); the
existing instanced district render pins stay green.
**Depends on.** -

#### W25-18 `skin-weight-policy` (M)
**Scope.** One documented weight policy for every skinning path: the forward
PBR clamp (`pbr_pipeline.rs:76-78`), the deferred G-buffer floor
(`gpu_deferred.rs:268-271`, the HLSL note `GeometryVertex.hlsl:34-36`) and the
software `f64` renormalisation (`deferred.rs:2900-2921`). Either renormalise on
the GPU too or stop renormalising in software; whichever the owner chooses, the
three implementations must agree on a pinned hostile-input case and the
well-formed case must not change pixels.
**Files owned.** `crates/render/src/gpu_deferred.rs`,
`crates/render/src/pbr_pipeline.rs`.
**DoD.** A cross-path test with unnormalised weights (sum 1.5, one NaN, one
negative) yields the same weighted result in software and the mirrored GPU
formula; the existing skinning pins stay green; clippy clean.
**Depends on.** -

#### W25-19 `gpu-gate-record` (S)
**Scope.** Commit the evidence the ignored GPU tests produce on the owner's
desktop: one record with the command, date, GPU/driver, and the MAE/IoU/counter
lines for the TAA parity and motion checks, the two live-arm oracles, the
skinned shadow IoU, and `gpu_deferred_parity`. No claim without a captured line;
this is a record, not a new gate.
**Files owned.** `docs/reviews/wave-25-gpu-gate.md` (new).
**DoD.** Every ignored GPU test that can run on the desktop has a captured
result or an explicit "not run and why"; the file names the HEAD it ran at; no
number is copied from another document.
**Depends on.** W25-01, W25-07, W25-13.

### Batch summary

| Batch | Packages | Parallel because |
|---|---|---|
| 1 | W25-01 … W25-06 | `gpu_deferred.rs`, `pipeline.rs`, `rage.rs`+`rsc7.rs`, `window.rs`, the two render records, the new QA report are disjoint |
| 2 | W25-07 … W25-11 | `render.rs`+`gpu_deferred.rs` (one owner), `shaders/**`+`shipped.rs`, shader docs, `skinned.rs`+fixture, `netplay.rs` are disjoint |
| 3 | W25-12 … W25-16 | `pipeline.rs`+`shipped.rs`, `gpu_deferred.rs`, `deferred.rs`+`pbr_pipeline.rs`+`render-parity.md`, `renderer.rs`+`lib.rs`, `shader.rs` are disjoint |
| 4 | W25-17 … W25-19 | `shaders/**`+`shipped.rs`+`pipeline.rs`, `gpu_deferred.rs`+`pbr_pipeline.rs`, the new GPU record are disjoint |

## 4. Product decisions for the owner

These are not technical tasks; an agent cannot choose them.

1. **The ten wave-24 decisions still stand.** Map source (import GTA V's world
   or author an original city), content scale, multiplayer scope, art direction,
   platform targets, audio/localisation, tone/rating, scripting strategy,
   performance target and legal posture are unchanged and no decision on any of
   them is recorded in the tree (`docs/reviews/wave-24-triage.md` §4, repeated
   in `docs/reviews/wave-24-merges.md:459-484`).
2. **Material semantics.** Is the "specular" map a gloss mask (forward's
   reading) or a packed roughness/metallic surface map (deferred's reading)?
   One meaning, or two documented paths? This decides W25-14's direction.
3. **TAA budget and default.** TAA is off by default for parity
   (`gpu_deferred.rs:3347-3350`). Is it a shipping feature (then overlay
   accumulation is worth an L), a quality toggle (then document the limits), or
   a test instrument only?
4. **HLSL strategy.** Is the HLSL path a portability program (then keep porting
   the assembled live variants, W25-12/W25-17) or an authoring experiment
   (then declare the port set "base literals only" and correct the claims)? This
   decides whether the remaining ports are worth their regeneration cost.
5. **GPU gate policy.** Are the 18 ignored GPU tests part of "done" on the
   owner's desktop, and must their numbers be committed (W25-19)? Today the
   arm oracles that justified two live switches are not in any committed gate.
6. **Skinning weight policy.** Renormalise on the GPU like the software path,
   or stop renormalising in software like the GPU? W25-18 implements either,
   but the choice changes a shipped image for hostile data.
7. **Software deferred path status.** Is it a supported reference (then parity
   work like W25-14 keeps priority) or a fallback kept for headless tests (then
   GPU-only features like TAA need only be documented there)?
8. **How much untraced QA to fund.** W25-06 audits item 21, but fixing what it
   finds is a separate decision.

## 5. What this triage deliberately does not do

- It does not claim GTA V parity for any row and gives no frame-rate,
  performance or visual-parity comparison against it.
- It does not re-open work that a wave-24 package or a wave-25 render commit
  landed with a pin (§1); it names the pin instead.
- It does not treat commit subjects as evidence. "Every shipped program has an
  HLSL port" is checked against the literal inventory (§2.1), which is why the
  assembled variants are listed as open.
- It does not count in-flight work. The tree moved during the reading (a dozen
  commits, and the shader port set grew from 17 to 19 goldens) and carried at
  least one untracked port at a time; a finding may be stale by the time it is
  read, which is why every claim carries its HEAD anchor.
- It does not run the workspace suite or any GPU `#[ignore]` test. The
  desktop GPU evidence quoted anywhere above comes from the tree's records, not
  from this report.
