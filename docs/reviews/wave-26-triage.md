# Wave 26 triage - the next ranked backlog after the TAA, HLSL and QA waves

**Package:** `wave26-triage`
**Date:** 2026-12-19
**Tree:** evidence was read at HEAD `7195a6d`. The tree is a live swarm
checkout: while this was written `prologue/src/render.rs` was dirty from
another package's in-flight work (`git status`: `M prologue/src/render.rs`;
`git diff --stat`: 172 insertions, 28 deletions), so its line numbers below are
**HEAD** numbers taken with `git grep … HEAD -- prologue/src/render.rs`, never
the working-tree ones. `crates/render/src/gpu_deferred.rs` was clean at the
reading; every line number is still an anchor at `7195a6d`, not a stable
address, because line numbers move with every commit.
**Scope:** this file only (`docs/reviews/wave-26-triage.md`).
**No build was run**, per the brief. Test figures are `#[test]` attribute
counts, never passing counts.

## 0. Method and evidence rules

- Read end to end: `git log --oneline -80`, `docs/ROADMAP.md`, the wave-24 and
  wave-25 merge records with their appended corrections
  (`docs/reviews/wave-24-merges.md`, `wave-25-merges.md`), the wave-25 triage
  (`wave-25-triage.md`), the GPU gate record and its correction
  (`wave-25-gpu-gate.md`), the GL-error diagnosis
  (`w25-gl-error-diagnosis.md`), the item-21 re-audit
  (`qa-item21-reaudit.md`), the open notes in `qa-taa.md`,
  `render-parity.md`, `qa-audio-v2.md`, `qa-ycd.md` and `performance.md`, the
  shader contracts (`shaders/README.md`, `docs/design/hlsl-shader-path.md`) and
  the current code at HEAD.
- Every claim about current behaviour carries `file:line` at `7195a6d` and
  names the symbol or test where one exists. Absence claims are stated with the
  grep that establishes them.
- Re-measured at HEAD (attributes only, not passes): **4,290 `#[test]`
  attributes** (`git grep -o '#\[test\]' HEAD -- '*.rs'`; `crates/` 2,744,
  `prologue/` 1,367, root `src/`+`tests/` 179) and **17 `#[ignore]` attributes**
  plus 2 prose mentions (`git grep -n '#\[ignore' HEAD -- '*.rs'` returns 19
  lines; `crates/shader/tests/pipeline.rs:7` and
  `prologue/tests/smoke_render.rs:4` are doc comments). The ROADMAP's last sync
  recorded 4,271 / 18 (`docs/ROADMAP.md:550-552`) and its last full gate was
  **4,260 passing** at an earlier HEAD (`:543-545`); all three figures are
  superseded anchors, and no gate was run for this report.
- Tags: **[MISSING]** no subsystem, **[SHALLOW]** exists but narrower than the
  product needs, **[NOT WIRED]** the engine has it but the game does not use it,
  **[EXTERNAL]** blocked by data the clean-room posture cannot obtain,
  **[ROBUSTNESS]** correct for shipped input but a hostile or degenerate input
  is unpinned, **[DOC]** a record that no longer matches the tree.
- Standing rule respected throughout: **no frame-rate, parity or performance
  claim is made against GTA V (RAGE)**.

## 1. What just landed and must not be re-opened

Evidence is the commit plus the pin in the tree at `7195a6d`. The wave-25
merge record (`wave-25-merges.md`) is the detailed source; this is the short
list that the packages below must not duplicate.

| Area | Landed | Pin / evidence at HEAD |
|---|---|---|
| Overlay HDR join + TAA display target | `09eb228`, `c7c6739` | `overlays_join_hdr` (`prologue/src/render.rs:2018`), pin `overlays_join_the_hdr_chain_only_when_taa_accumulates` (`:8212`); crawl pin `overlays_join_the_taa_history_instead_of_crawling` (`gpu_deferred.rs:9724`, bound `:9701`) with recorded post 4.9409 / HDR 1.2208 (`wave-25-gpu-gate.md:584`) |
| TAA frame-rate-independent weight | `e41eea9`, `8e48e37` | `taa_history_weight_at` (`gpu_deferred.rs:6073`), resolve use `:5096`, Prologue frame time `prologue/src/render.rs:2730`; pins `taa_history_decay_is_frame_rate_independent` (`gpu_deferred.rs:7482`), `taa_decay_follows_simulated_time_not_presentation_rate` (`prologue/src/render.rs:8272`) |
| TAA ortho-aware validation | `8d94c2f` | `orthographic_projection` (`gpu_deferred.rs:6127`), `view_depth` (`:6141`), `motion_history_accepts` (`:6256`), pin `ortho_motion_validation_rejects_a_behind_camera_point` (`:7161`) |
| TAA stationary tracked objects keep the cycle | `8d94c2f` | `frame_has_tracked_motion` (`gpu_deferred.rs:2195`), pin `stationary_tracked_object_keeps_the_cycle_mean` (`:7073`) |
| Half-float TAA history kept by decision | `e41eea9` | decision comment `create_taa_target` (`gpu_deferred.rs:12905-12921`), pin `taa_half_history_stall_is_bounded` (`:7530`) |
| Two HLSL arms live | wave 23/25 | `HLSL_GROUND_SHADOW_ARM_ENABLED` (`crates/render/src/shader.rs:781`), `HLSL_DOWNSAMPLE_ARM_ENABLED` (`:1035`); both GPU oracles now pass (`wave-25-gpu-gate.md:527-571`) |
| 25 HLSL goldens registered | waves 19-25 | 25 files in `shaders/generated/`, 25 `ShippedGolden` rows in `crates/shader/src/shipped.rs` |
| PMA/GL query bug | `a16390b`, `045150d` | `PfnGlGetUniformiv` is `fn(u32, i32, *mut i32)` (`crates/platform/src/window.rs:2549`), the caller passes the program (`:3238`), and the pin drains the queue (`:4345`) |

Wave-24/25 also closed the `GpuMesh` default-attribute decision, the skinned
shadow-caster parity row, and item 21 (24/24 findings closed,
`qa-item21-reaudit.md:29-31`). None of these is re-opened below.

## 2. Remaining gaps, ranked

Ranking question: what most improves the product, or most protects it from a
silent wrong answer, per unit of effort. Each row names the packages in §3 that
address it. Severity is this triage's judgement, not a test result.

| # | Gap | Tag | Evidence at `7195a6d` | Why this rank | Packages |
|---|---|---|---|---|---|
| G1 | The overlay HDR join accumulates *moving* overlays too | SHALLOW | overlays blend into the lighting image (`prologue/src/render.rs:3067,3101-3115`) which the resolve then blends with history at `TAA_HISTORY_WEIGHT = 0.9` (`gpu_deferred.rs:95`); the resolve reads the scene's position/velocity (`TAA_FRAGMENT`, `:1401-1415`), so an overlay has no motion of its own; the committed crawl pin measures a **static** quad only (`:9724`) | A fast particle can leave a ~10-frame trail on a surface, and nothing measures it. The fix may be cheap (policy split) or expensive (overlay velocity) - measure first | W26-19, W26-20 |
| G2 | The overlay policy is not a product setting | NOT WIRED | `overlay_in_hdr` is a private field, default true (`prologue/src/render.rs:1916,2338`); no setter, and `git grep overlay -- crates/platform/src/settings.rs prologue/src/menu.rs` returns nothing, while `video.taa` itself is exposed (`settings.rs:28`, `menu.rs:1304`) | Users can turn TAA on but cannot choose how its overlays behave; flipping it also needs a history reset that is not implemented | W26-09 |
| G3 | `render_scale` is persisted, parsed and clamped but nothing consumes it | NOT WIRED | `VideoSettings::render_scale` (`crates/platform/src/settings.rs:26`), clamp `:307`, INI round-trip `:357,501-503`; `git grep render_scale HEAD -- '*.rs'` finds no renderer or app use (only settings and `tests/native_runtime_tests.rs:125`) | A video option that silently does nothing is worse than no option; wiring or deleting is a small, honest change | W26-13 |
| G4 | The TAA records contradict the tree | DOC | `qa-taa.md:210-211` says overlays still get no accumulation (they join HDR by default); `:274-275` says the moving-camera weight remains frame-rate dependent (the time-aware weight is wired, `gpu_deferred.rs:5096`); `:296-301` says the half-float note remains open (decision recorded, `:12905-12921`, pin `:7530`) | Stale records cause re-fixes and hide real residuals; cheap to correct precisely | W26-01 |
| G5 | The motion-vector CPU mirror still accepts behind-camera points under ortho | ROBUSTNESS | `motion_vector_between` rejects only `w <= 1e-5` (`gpu_deferred.rs:6213`) while its doc promises `None` when either point is behind the camera (`:6201`); under ortho `w` is constant 1. The validation half was fixed (`:7161`), the generation half was not | No live artefact (production passes perspective, `prologue/src/render.rs` camera path), but the mirror is used by the parity checks and claims to be exact | W26-08 |
| G6 | A supplied previous instance slice always drops the exact cycle, even when nothing moved | SHALLOW | instance transforms are presence-based by documentation (`gpu_deferred.rs:2190-2194`) and code (`:2216`); `InstancedMeshBatch` keeps only the GPU buffer (`crates/render/src/gpu_mesh.rs:841`) | Every tracked instanced batch loses the better accumulation path; the bone/model halves already prove bitwise comparison is cheap | W26-12 |
| G7 | The ortho TAA path has unit pins but no GPU parity scene | ROBUSTNESS | `qa-taa.md` §Verified 3 recorded that production only passed perspective, while the camera library does implement ortho (`crates/render/src/camera.rs:151`); the only ortho TAA coverage is unit-level (`gpu_deferred.rs:7161`) | If ortho is ever shipped (editor, minimap, cinematics), the resolve's depth rules are untested against the software mirror on a real frame | W26-15 |
| G8 | `.ycd` YCD-8-13 are still listed as open, but several are demonstrably fixed at HEAD | ? (untraced) | `docs/ROADMAP.md:1232`; at HEAD the RPF directory cycle is guarded (`crates/asset/src/rpf.rs:522-535`, test `:1834`), high pointer bits are rejected (`crates/asset/src/rage.rs:238`), the clip-name cap exists (`crates/asset/src/ycd.rs:113`), and duration edges return `Option` (`:223-229`) | Unknown severity is the honest hazard; a trace is cheap and may close the whole row | W26-04, W26-14 |
| G9 | The GPU `#[ignore]` set has no enumerated owner or policy | DOC | 17 attributes at HEAD (list in §3 W26-06); the only enumeration is `wave-25-gpu-gate.md` at `7437a73` (16), and the ROADMAP anchor says 18 (`:550-552`) | Three different counts for the same set; the owner's "is a GPU run part of done" decision needs one list to decide on | W26-06 |
| G10 | The shader docs and ROADMAP carry superseded port counts | DOC | `docs/ROADMAP.md:528-533` says 22 ported stages; `shaders/generated/` holds 25 and `shaders/README.md:70-98` lists 25 | Small, but it is the "portability story" document | W26-05, W26-07 |
| G11 | The performance snapshot is still queued as current | DOC | `performance.md` keeps "still open in part" rows (e.g. `:15,17,18,19`) and the ROADMAP still points at it (`docs/ROADMAP.md:259-261` per `doc-drift.md:15`) | Either a real perf backlog or dead rows; a re-audit tells which | W26-17 |
| G12 | The audio QA lock-order note has no closure | DOC / ROBUSTNESS | `qa-audio-v2.md:89-96` labels it [ANALYTICAL]; `start_voice` (`crates/audio/src/audio_system.rs:277`) now takes its snapshot reads before `voices.write()` - the code itself states the order at `:332-336` - but no dated note says so | Cheap to close or to confirm a real ordering inconsistency | W26-03, W26-16 |
| G13 | One workspace test is load-sensitive | ROBUSTNESS | `bounded_capacity_rejects_until_space_is_available` (`crates/asset/src/async_streamer.rs:1195`) waits with 10 s timeouts (`:1218-1222`); it failed once under load and passed 5/5 alone (`docs/ROADMAP.md:546-549`) | A flaky gate costs everyone trust in the gate | W26-10 |
| G14 | The CPU rasteriser benchmark has no committed record | DOC | `crates/render/src/rasterizer.rs:3494` is `#[ignore]`; `wave-25-gpu-gate.md:449` says it was not run | A number in a session only is not a record | W26-11 |
| G15 | GL object creation still stores zero names | ROBUSTNESS | `GlResources::texture/framebuffer/buffer` accept any `u32` (`gpu_deferred.rs:6502-6515`); `render-parity.md:25` records unchecked `glGen*` and the Drop context assumption | Latent and low: a failed generator becomes a silent no-op resource | W26-18 |
| G16 | The ten product decisions are unmade | owner | `wave-24-merges.md:459-484`; repeated in `wave-25-merges.md:405-429` | An agent cannot choose them; they gate most content work | §4 |
| G17 | Material semantics is undecided | owner | `render-parity.md:26`; forward gloss vs deferred roughness/metallic, pinned as two conventions | Decides whether one asset has one look | §4 |
| G18 | HLSL strategy is undecided | owner | `wave-25-merges.md:416-419` | Decides whether more ports are worth their regeneration cost | §4 |
| G19 | TAA budget/default is undecided | owner | TAA defaults off (`crates/platform/src/settings.rs:27-28,40`) | Decides whether G1/G2 are worth an L | §4 |
| G20 | GPU gate policy is undecided | owner | §4 of `wave-25-merges.md:420-421` | Decides whether ignored GPU runs are part of done | §4 |

## 3. Proposed packages

Twenty packages in five parallel batches plus one sequenced follow-up. Within
one batch no two packages own the same file, so the batch can run at once; a
package may depend on one in an earlier batch but never on one in its own. Sizes: **S** ≈ half a day, **M** ≈ a
day, **L** ≈ two days for one agent. `DoD` is what a reviewer can check, not
what the implementation hopes.

### Batch 1 - records and audits (7 packages, all independent)

#### W26-01 `taa-record-closure` (S)
**Scope.** Bring the three open TAA notes to HEAD with dated evidence, in the
file's own style. TAA-05 (`docs/reviews/qa-taa.md:210-211`): the overlay half is
now implemented by default - `overlays_join_hdr`
(`prologue/src/render.rs:2018`) and the crawl record
(`wave-25-gpu-gate.md:584`) - and the remaining caveat is G1, not "no
accumulation". TAA-07 (`:274-275`): the settled weight is time-aware
(`gpu_deferred.rs:6073`, used `:5096`), so restate what remains (the EMA's phase
weights while the camera moves, `taa_ema_phase_weights_stay_near_the_uniform_cycle_average`,
`:7916`). TAA-08 (`:296-301`): by design, with the decision comment
(`:12905-12921`) and `taa_half_history_stall_is_bounded` (`:7530`).
**Files owned.** `docs/reviews/qa-taa.md`.
**DoD.** Every edited note carries a date and a `file:line` or commit; no note
is marked closed without one; `grep` finds no remaining "still open" for a half
the tree now handles, and each remaining line names exactly what is left.
**Depends on.** -

#### W26-02 `render-parity-record` (S)
**Scope.** Update the still-partial rows of `docs/reviews/render-parity.md` to
HEAD with dated evidence: 2.4 (`:18`) - the `glValidateProgram` half landed
(`crates/platform/src/window.rs`, W25-04) and silent `-1` uniforms now have an
audit (`crates/render/src/shader.rs`, W25-16), leaving the documented VAO
compatibility-profile choice and the Drop context assumption; 4.2 (`:25`) - the
same two halves; 5.1 (`:26`) - the two conventions are pinned
(`material_contract_reports_both_paths_for_a_greyscale_specular_map`,
`crates/render/src/pbr_pipeline.rs`), the product choice is §4; 5.3 (`:28`) -
the material-parameter part remains. No new claims without a commit or pin.
**Files owned.** `docs/reviews/render-parity.md`.
**DoD.** Every edited row carries a date and a commit or pin; the remaining
text is exactly what is still true; no row is deleted.
**Depends on.** -

#### W26-03 `audio-record-closure` (S)
**Scope.** Re-read the three open audio notes at HEAD and close them with
evidence or restate them exactly. AV2-2 (`docs/reviews/qa-audio-v2.md:89-96`):
read `mix_interleaved` and the steal path's lock order
(`crates/audio/src/audio_system.rs`) and record the actual order at HEAD; do not
repeat the [ANALYTICAL] label as a measurement. AV2-3 (`:103-124`): the derived
values are now guarded (`crates/audio/src/mixer.rs:235-260`), so close it with
that cite and a hostile-input check. AV2-4 (`:126-140`): by design; quote the
range contract.
**Files owned.** `docs/reviews/qa-audio-v2.md`.
**DoD.** Each of AV2-2/3/4 has a dated verdict (closed / by design / open) with a
`file:line`; AV2-2's verdict names the exact lock sequence seen, not a guess.
**Depends on.** -

#### W26-04 `ycd-reaudit` (M)
**Scope.** Trace `docs/reviews/qa-ycd.md` YCD-8-13 at HEAD, the way
`qa-item21-reaudit.md` traced item 21. For each finding: open / already fixed
(with commit) / by design (with the contract quoted), at current `file:line`.
The row's premise is that several are already fixed - e.g. the RPF directory
cycle (`crates/asset/src/rpf.rs:522-535`, test `:1834`), high pointer bits
(`crates/asset/src/rage.rs:238`), the clip-name cap (`crates/asset/src/ycd.rs:113`)
and duration edges (`:223-229`) - so the audit must re-derive each verdict from
code, not from the old review. Also name the "converter lows" the ROADMAP
`docs/ROADMAP.md:1232` mentions; `wave-23-merges.md:161-162,430` says the
converter crate was clean after wave 23, so either find the remaining item or
record that the phrase is stale.
**Files owned.** `docs/reviews/qa-ycd-reaudit.md` (new).
**DoD.** Every YCD-8-13 finding has a verdict and evidence; a "could not verify"
is explicit; no test is claimed run that was not; each OPEN finding names the
package that would fix it (W26-14 or a routed one).
**Depends on.** -

#### W26-05 `shader-docs-truth` (S)
**Scope.** Make the shader records state the tree's current inventory. At HEAD
there are 25 checked-in goldens (`shaders/generated/*.glsl`) and 25 registered
`ShippedGolden` rows (`crates/shader/src/shipped.rs`), with two live arms
(`crates/render/src/shader.rs:781,1035`). `shaders/README.md:70-98` already lists
25; the design doc's status line (`docs/design/hlsl-shader-path.md:3-8`) needs
the same. The ROADMAP count line (`docs/ROADMAP.md:528-533`, currently 22) is
W26-07's file and is listed there as a cross-scope item.
**Files owned.** `shaders/README.md`,
`docs/design/hlsl-shader-path.md`.
**DoD.** `grep` finds no port count that disagrees with
`(Get-ChildItem shaders/generated/*.glsl).Count` or with the registered rows;
both arm names still match `shader.rs`; no unverified parity claim is added.
**Depends on.** -

#### W26-06 `gpu-gate-enumeration` (S)
**Scope.** One committed enumeration of the GPU/desktop `#[ignore]` set at HEAD,
why each exists, what proves it today, and the owner's policy question. The 17
attributes are: `gpu_deferred.rs:8560,8839,9060,9723,10002,10105,10502,11165,11356,11433,11458`;
`prologue/src/render.rs:6200,6358`; `prologue/tests/smoke_render.rs:48,118`;
`src/bin/benchmark.rs:4074`; `crates/render/src/rasterizer.rs:3494` (the
benchmark, not a GPU test). Cross-check each against
`docs/reviews/wave-25-gpu-gate.md` (which captures the run at `7437a73` and
re-captured the two repaired oracles at `7195a6d`) and note that its line
numbers are at an older HEAD. Do not run them; this is a record.
**Files owned.** `docs/reviews/gpu-gate-policy.md` (new).
**DoD.** The list matches `git grep -n '#\[ignore' HEAD -- '*.rs'` exactly
(prose hits called out); each row has file:line, command, last recorded result
or "not run", and whether it is in any gate; the policy question is handed to
the owner without a chosen answer.
**Depends on.** -

#### W26-07 `roadmap-stale-sweep` (S)
**Scope.** Close or correct the ROADMAP rows this reading proved stale, each
with the closing commit or pin: the pause-menu row flow (`docs/ROADMAP.md:690`,
`:1325-1328` - the compact layout now scrolls a whole-item window,
`prologue/src/menu.rs:5046-5114`, pin `navigation_walks_every_page_and_keeps_fit_or_refuse`
`:5119`, commit `7d008c0`); the idle-clip note (`:939` - the bank synthesises
the idle from walk, `complete_ped_bank_synthesises_the_missing_idle_from_walk`,
`prologue/src/assets.rs:3297`); water F8 (`:894` - `MeshBatch` now owns the GPU
buffers, `crates/render/src/gpu_mesh.rs:746`, used `prologue/src/render.rs` HEAD
`:1930,3365-3366`); CLI/smoke lows (`:1228-1231` - inline empty values are
rejected and single-dash values refused, `prologue/src/main.rs:231-248`, and
smoke statistics have documented ranges, `prologue/src/smoke.rs:57-83`); item
21 (`:1018-1020` - `qa-item21-reaudit.md`); the shader count (`:528-533` - 25
goldens); and the mechanical anchors (`:550-552` - 4,290 `#[test]` / 17 real
`#[ignore]` at `7195a6d`, attributes not passes). The YCD row (`:1232`) waits
for W26-04.
**Files owned.** `docs/ROADMAP.md`.
**DoD.** Every changed row cites its closing commit or `file:line`; no row is
deleted, only corrected; the anchor paragraph keeps saying attributes are not
passes; the YCD row is left for W26-04 unless it lands first.
**Depends on.** -

### Batch 2 - TAA edge, settings and the asset flake (4 packages)

#### W26-08 `taa-ortho-velocity` (S)
**Scope.** Finish the ortho motion work on the generation side.
`motion_vector_between` (`crates/render/src/gpu_deferred.rs:6202-6225`) rejects
only `previous.w <= 1e-5 || current.w <= 1e-5` (`:6213`), but under an
orthographic projection `w` is a constant 1, so a point behind the camera still
produces a vector - contradicting its own doc (`:6201`, "Returns None when
either projection puts its point behind its camera") and the resolve's
clip-volume rule (`TAA_FRAGMENT`, `:1422-1424`). Use `clip_in_view` on both
clips (it already handles `z` bounds), keep the perspective path's results
unchanged, and add the ortho pin next to the existing perspective one
(`:7384`).
**Files owned.** `crates/render/src/gpu_deferred.rs`.
**DoD.** A new test (e.g. `ortho_motion_vector_rejects_a_behind_camera_point`)
fails against the pre-fix code with `Some(..)` and passes after; the existing
perspective pin `:7384` and the ortho validation pin `:7161` stay green;
`cargo test -p ow-render --lib -j 2` and `cargo clippy -p ow-render
--all-targets -j 2 -- -D warnings` clean.
**Depends on.** -

#### W26-09 `overlay-policy-setting` (M)
**Scope.** Turn the private `overlay_in_hdr` switch
(`prologue/src/render.rs:1916`, default `:2338`, rule `:2018-2019`) into a
persisted product setting beside `video.taa` (`crates/platform/src/settings.rs:28`,
menu row `prologue/src/menu.rs:1304`): an INI key with a documented default,
a video-page row, apply-on-dirty wiring in `prologue/src/app.rs`
(the TAA update path is the model, `:2063-2077`), and a `set_overlay_in_hdr`
setter that resets TAA history once when the value changes (the history holds
overlay colours from the other chain; `reset_taa_history`,
`gpu_deferred.rs:3571`). Priority is gated by §4's TAA-budget decision, but the
work is well-defined either way.
**Files owned.** `crates/platform/src/settings.rs`, `prologue/src/menu.rs`,
`prologue/src/app.rs`, `prologue/src/render.rs`.
**DoD.** The setting round-trips through the INI and clamps like its neighbours;
toggling it changes `overlays_join_hdr` and calls `reset_taa_history` exactly
once; the default reproduces today's image; pins for the round-trip, the menu
row and the one-reset rule; `cargo test -p ferge-prologue -j 2` and clippy
clean.
**Depends on.** -

#### W26-10 `async-streamer-determinism` (S)
**Scope.** Remove the load sensitivity from
`bounded_capacity_rejects_until_space_is_available`
(`crates/asset/src/async_streamer.rs:1195`), which waits with 10 s wall-clock
timeouts (`:1218-1222`) and failed once under load without a defect
(`docs/ROADMAP.md:546-549`). Wait on the condition the test actually needs
(capacity freed / completion published) with a watchdog that names the state
on failure, instead of treating a slow machine as a failure. Do not delete an
assert or weaken what the test proves.
**Files owned.** `crates/asset/src/async_streamer.rs`.
**DoD.** The test still fails when the capacity check is removed (state the
mutation used) and passes repeatedly under artificial CPU load; no assertion is
deleted; `cargo test -p ow-asset -j 2` and clippy clean.
**Depends on.** -

#### W26-11 `cpu-raster-benchmark-record` (S, desktop)
**Scope.** Run the ignored CPU rasteriser benchmark
(`crates/render/src/rasterizer.rs:3494`) on the owner's desktop and commit one
record with the command, date, CPU, and the verbatim output. This is the only
benchmark in the `#[ignore]` set that `wave-25-gpu-gate.md:449` left unrun. Do
not turn it into a gate or compare it to anything external.
**Files owned.** `docs/reviews/wave-26-cpu-benchmark.md` (new).
**DoD.** The record quotes real captured lines (no number copied from another
document) and names the HEAD it ran at; if the machine cannot run it, the record
says "not run and why" instead.
**Depends on.** The owner's desktop (Lead-run).

### Batch 3 - TAA integration, render scale and the YCD fixes (4 packages)

#### W26-12 `taa-instance-cycle` (M)
**Scope.** Give instance transforms the comparison model and bone transforms
already have. `frame_has_tracked_motion` treats any supplied previous instance
slice as motion (`gpu_deferred.rs:2216`) because `InstancedMeshBatch` exposes
no CPU copy (`:2190-2194`; `crates/render/src/gpu_mesh.rs:841`). Add a
read-only accessor for the batch's current instance matrices and compare them
bitwise with the previous slice (the `matrix_changed` policy), so a stationary
instanced batch keeps the exact-cycle mean; a genuinely moved one still drops
it.
**Files owned.** `crates/render/src/gpu_deferred.rs`,
`crates/render/src/gpu_mesh.rs`.
**DoD.** A new pin (e.g. `stationary_instances_keep_the_cycle_mean`) passes with
an equal previous slice and fails when one matrix changes; a signed-zero or NaN
matrix counts as motion like `:7097-7108`; the existing
`previous_instances_are_additive_and_length_checked` (`:11974`) stays green;
`cargo test -p ow-render --lib -j 2` and clippy clean.
**Depends on.** -

#### W26-13 `render-scale-wiring` (M)
**Scope.** Make `render_scale` real or remove it.
`VideoSettings::render_scale` is parsed, clamped to `0.25..=2.0` and persisted
(`crates/platform/src/settings.rs:26,307,357,501-503`) but `git grep
render_scale HEAD -- '*.rs'` finds no consumer outside settings and one
integration test. Preferred: wire it - the deferred targets and the Prologue
viewport render at `window × scale` and the presenter upscales - with a menu row
beside TAA and a pin that `0.5` halves the targets while `1.0` is
pixel-identical to today. Alternative, if the owner prefers: delete the field
and its INI key with a one-line migration note.
**Files owned.** `prologue/src/render.rs`, `prologue/src/app.rs`,
`prologue/src/menu.rs`.
**DoD.** Either a test shows the scaled target size and the unchanged reference
image at 1.0, or the field is gone from `VideoSettings` and the INI schema with
no reader left; no dead setting remains; `cargo test -p ferge-prologue -j 2`
and clippy clean.
**Depends on.** -

#### W26-14 `ycd-fixes` (M, conditional)
**Scope.** Fix every finding W26-04 leaves OPEN, at its root cause, with a
failing-first pin, in `crates/asset`'s YCD/RPF/RAGE paths. A finding W26-04 closes
gets no code change. If W26-04 finds nothing open, this package closes as "no
work" with the audit as evidence - that is a valid outcome.
**Files owned.** `crates/asset/src/ycd.rs`, `crates/asset/src/rpf.rs`,
`crates/asset/src/rage.rs`.
**DoD.** Each fix names the OPEN finding and its pin, demonstrated failing
before; `cargo test -p ow-asset -j 2` and clippy clean; no gate weakened.
**Depends on.** W26-04.

#### W26-15 `taa-ortho-parity-scene` (M, GPU)
**Scope.** Add one focused orthographic scene to the GPU parity harness
(`focused_parity_scenes`, `src/bin/benchmark.rs`) so the resolve's ortho depth
rules are checked against the software mirror on a real frame, not only by unit
pins (`gpu_deferred.rs:7161`). Keep the unchanged MAE bound and include the
in-scene mutation control the harness uses elsewhere (the pre-fix `w`-only rule
must diverge, or the scene proves nothing).
**Files owned.** `src/bin/benchmark.rs`.
**DoD.** The ignored GPU run prints the scene's MAE/p95/coverage lines within the
existing bound, and the mutation control prints a divergence above it; the
normal (non-GPU) suite still compiles and passes; the Lead runs the ignored
test and pastes the output into the record.
**Depends on.** W26-08.

### Batch 4 - audio ordering, performance record, GL names (3 packages)

#### W26-16 `audio-lock-order` (S, conditional)
**Scope.** If W26-03 confirms the lock-order inconsistency at HEAD, make the
steal path acquire locks in the same order as `mix_interleaved`
(`crates/audio/src/audio_system.rs`: `mix_interleaved` takes
`listener/groups` then `voices.write()` then `sounds`, `:995-1004`, while
`start_voice` now takes `sounds/listener/groups` before `voices.write()`,
`:332-362`), or document why the second acquisition is a shared read and cannot
deadlock under the shipped lock type. A code reorder must not change the
stealing heuristic's result on the existing pins. If W26-03 closes it as a
non-issue, this package records that and stops.
**Files owned.** `crates/audio/src/audio_system.rs`.
**DoD.** One documented order at HEAD; the existing audio suite stays green
(`cargo test -p ow-audio -j 2`); if code moved, a test pins the steal choice
unchanged; clippy clean.
**Depends on.** W26-03.

#### W26-17 `performance-snapshot-refresh` (M)
**Scope.** Re-audit the "still open in part" rows of
`docs/reviews/performance.md` (`:11,14,15,17,18,19,23` and the rest) at HEAD:
for each, a verdict (fixed / still open / superseded / not reproducible) with a
`file:line` or commit. This is a trace like `qa-item21-reaudit.md`, not a
benchmark: no number is claimed without a recorded run. It also updates the
ROADMAP pointer only if W26-07 has not already touched that line (cross-scope
note, not a second owner).
**Files owned.** `docs/reviews/performance-reaudit.md` (new).
**DoD.** Every row has a verdict and evidence; "still open" rows name the code
and the package that would fix them (routed, not invented); no perf claim is
made against GTA V.
**Depends on.** -

#### W26-18 `gl-object-lifecycle` (M)
**Scope.** Stop storing zero GL names. `GlResources::texture/framebuffer/buffer`
(`gpu_deferred.rs:6502-6515`) accept whatever `glGen*` returned, and
`render-parity.md:25` records that most generators are unchecked and that
`Drop` assumes a current context. Fix the creation helpers to return a named
error on zero, document the Drop context contract, and pin the helper's
formatting/decision with a unit test (no GL context needed). If the same defect
exists in `crates/platform/src/window.rs`'s program path, fix it there too -
that file is also owned here.
**Files owned.** `crates/render/src/gpu_deferred.rs`,
`crates/platform/src/window.rs`.
**DoD.** A zero name is reported, not stored; the error names the resource; the
Drop contract is documented on the owner type; the existing GPU smoke still
renders on the desktop run (Lead); `cargo test -p ow-render --lib -j 2`,
`cargo test -p ow-platform -j 2` and clippy clean.
**Depends on.** -

### Batch 5 - overlay motion measurement (1 package)

#### W26-19 `overlay-motion-measurement` (M, GPU)
**Scope.** Extend the committed overlay probe
(`overlays_join_the_taa_history_instead_of_crawling`, `gpu_deferred.rs:9724`)
with a **moving** overlay: the same textured quad, translated a fixed number of
texels per frame, measuring (a) peak residual at the vacated pixels and (b)
frames until the residual falls under a threshold, for the post and HDR arms.
The structural reason to expect a difference is already in the code: overlays
blend into the lighting image (`prologue/src/render.rs:3067,3101-3115`) while
the resolve's history acceptance uses the scene's position/velocity
(`TAA_FRAGMENT`, `gpu_deferred.rs:1401-1415`), so an overlay has no motion of
its own and is blended at up to `0.9` (`:95`). Commit the bound with the
measurement, like `OVERLAY_CRAWL_BOUND` (`:9701`).
**Files owned.** `crates/render/src/gpu_deferred.rs`.
**DoD.** The pin prints both arms' peak and persistence numbers; the bound is
justified by the printed numbers (the static probe's style); the negative
control (post arm) still fails the bound; the Lead runs the ignored test and
pastes the output into a record.
**Depends on.** -

### After batch 5 - sequenced follow-up (1 package)

#### W26-20 `overlay-motion-policy` (L, conditional on W26-19)
**Scope.** If W26-19 shows the HDR arm lingers beyond the agreed bound, give
moving overlays a policy instead of pretending they are static scene: the
cheapest honest options, in order of cost, are (a) split the overlays -
water/ground-shadow/emissive join the HDR chain, short-lived particles draw
after the resolve; (b) scale the overlay pixels' history weight down; (c) carry
an overlay velocity attachment. The package implements the cheapest option that
meets the measured bound and keeps the static-overlay crawl improvement. If
W26-19 shows no problem, it closes with the measurement as evidence.
**Files owned.** `crates/render/src/gpu_deferred.rs`, `prologue/src/render.rs`.
**DoD.** The moving-overlay persistence is under the committed bound and the
static crawl stays under its own; the overlay depth/order contract
(`draw_overlays`) is unchanged; `cargo test -p ferge-prologue -j 2` and clippy
clean; the GPU parity bound still passes in the Lead's run.
**Depends on.** W26-19.

### Batch summary

| Batch | Packages | Parallel because |
|---|---|---|
| 1 | W26-01 … W26-07 | seven different documents (one new audit, one new gate list) |
| 2 | W26-08 … W26-11 | `gpu_deferred.rs` (one owner), settings+menu+app+render (one owner), `async_streamer.rs`, the new benchmark record are disjoint |
| 3 | W26-12 … W26-15 | `gpu_deferred.rs`+`gpu_mesh.rs`, `render.rs`+`app.rs`+`menu.rs`, `ycd.rs`+`rpf.rs`+`rage.rs`, `benchmark.rs` are disjoint |
| 4 | W26-16 … W26-18 | `audio_system.rs`, the new perf audit, `gpu_deferred.rs`+`window.rs` are disjoint |
| 5 | W26-19 | the measurement pin owns `gpu_deferred.rs` in this batch |
| after 5 | W26-20 | consumes W26-19's numbers, and both own `gpu_deferred.rs`, so it cannot run beside it |

## 4. Product decisions for the owner

These are not technical tasks; an agent cannot choose them. The first ten are
the wave-24 list, still unmade (`docs/reviews/wave-24-merges.md:459-484`); the
rest were raised in wave 25 (`wave-25-merges.md:405-429`) and none has a
recorded decision.

| # | Decision | Current state in the tree | Packages it gates |
|---|---|---|---|
| 1 | Map source - import/assemble GTA V's world or author an original city | unchanged; legal and distribution consequences | content packages |
| 2 | **Content scale** - campaign length, mission count, district count, activities | unchanged; interior authoring is the latest example (`wave-24-merges.md:395-396`) | all content |
| 3 | Multiplayer scope - core or side feature; authority/identity/anti-cheat | a two-peer authenticated slice exists (`prologue/src/netplay.rs`), no server loop or matchmaking | netplay packages |
| 4 | Art direction - photoreal, stylised or import-heavy | procedural placeholders today | art/content |
| 5 | Platform targets - Windows-x64 + OpenGL is the only working combination | unchanged | platform work |
| 6 | Audio and localisation - original vs licensed music, voice, English vs Arabic text | no localisation layer today | audio/UI |
| 7 | Tone and rating | unchanged | content |
| 8 | Scripting strategy - the synthetic VM or real `.ysc` | real YSC blocked by packed reference binaries (`docs/ROADMAP.md:1352-1358`) | VM work |
| 9 | Performance target - resolution, hardware floor, frame budget | no target recorded | W26-11, W26-13, W26-17 |
| 10 | Legal posture - read user-owned GTA files at runtime or wholly original assets | unchanged | distribution |
| 11 | **Material semantics** - gloss mask (forward) or packed roughness/metallic (deferred), one rule or two documented paths | two conventions pinned (`render-parity.md:26`; W25-14) | W26-02 |
| 12 | **HLSL strategy** - portability program or authoring experiment | 25 ports, two live arms; every shipped program's base is ported | W26-05 |
| 13 | **TAA budget and default** - shipping feature, quality toggle or test instrument | off by default (`crates/platform/src/settings.rs:27-28,40`) | W26-09, W26-19, W26-20 |
| 14 | **GPU gate policy** - are ignored GPU tests part of done, and must their numbers be committed | the record exists but the policy does not | W26-06, W26-15 |
| 15 | **Skinning weight policy** - renormalise on the GPU or stop in software | the tree now renormalises everywhere (W25-18), pending confirmation | - |
| 16 | **Software deferred path status** - supported reference or headless fallback | parity work keeps treating it as a reference | W26-15 |
| 17 | **Half-float TAA history** - keep RGBA16F (recorded decision) or overrule for RGBA32F | decision comment `gpu_deferred.rs:12905-12921` | W26-01 |
| 18 | **How much untraced QA to fund** | item 21 is closed; YCD and performance are proposed here | W26-04, W26-17 |

## 5. What this triage deliberately does not do

- It does not claim GTA V parity for any row and gives no frame-rate,
  performance or visual-parity comparison against it.
- It does not re-open work that a wave-24/25 package landed with a pin (§1); it
  names the pin instead.
- It does not treat commit subjects as evidence: "every shipped program has an
  HLSL port" is checked against the 25 goldens and 25 registered rows, not the
  message.
- It does not count in-flight work. `prologue/src/render.rs` was dirty while
  this was written; nothing in that diff is counted as landed.
- It does not run the workspace suite or any GPU `#[ignore]` test. The desktop
  numbers quoted above come from the tree's records, not from this report.
- It does not decide any owner question; §4 lists them with the packages each
  one gates.
