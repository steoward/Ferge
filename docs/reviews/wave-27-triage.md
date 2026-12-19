# Wave 27 triage - the next ranked backlog after the wave-24/25/26 sweeps

**Package:** `wave27-triage`
**Date:** 2026-12-20
**Tree:** evidence was read at HEAD `99f44f0` ("prologue/render: harden the
supersampling path and its pins"), working tree clean (`git status --short`
empty). Every line number below is a HEAD anchor at that commit, not a stable
address: line numbers move with every commit, so each claim also names its
symbol or test where one exists.
**Scope:** this file only (`docs/reviews/wave-27-triage.md`).
**No build was run**, per the brief. The brief states the workspace gate is
green at `99f44f0` (`cargo test --workspace` exit 0, workspace clippy exit 0);
that statement is repeated as given, never as a measurement of this report.
Test figures below are `#[test]`/`#[ignore]` attribute counts, never passing
counts.

## 0. Method and evidence rules

- Read end to end: `git log --oneline -80`, `docs/ROADMAP.md`, the three
  wave-26 records (`docs/reviews/wave-26-triage.md`, `wave-26-merges.md`,
  `wave-26-cpu-benchmark.md`), the wave-24/25 triage and merge records, the
  GPU gate record and its correction (`docs/reviews/wave-25-gpu-gate.md`), the
  GPU policy record (`gpu-gate-policy.md`), the performance re-audit
  (`performance-reaudit.md`) and snapshot (`performance.md`), the render
  parity record (`render-parity.md`), the TAA review (`qa-taa.md`), the YCD
  re-audit (`qa-ycd-reaudit.md`), `README.md`, the shader inventory
  (`shaders/generated/`, `crates/shader/src/shipped.rs`) and the current code.
- Every claim about current behaviour was re-grepped at `99f44f0` before it
  was written. Absence claims name the grep that establishes them.
- Re-measured at HEAD (attributes only, not passes): **4,393 `#[test]`
  matches** (`git grep -o '#\[test\]' HEAD -- '*.rs'`; `crates/` 2,807,
  `prologue/` 1,406, root `src/`+`tests/` 180; four matches are prose, e.g.
  `crates/net/tests/session_fuzz.rs:6`, so 4,389 attributes) and **22 raw
  `#[ignore` matches = 20 attributes + 2 prose** (`gpu_deferred.rs` 12,
  `prologue/src/render.rs` 3, `smoke_render.rs` 2, `rasterizer.rs` 1,
  `benchmark.rs` 1, `cloth.rs` 1; prose at `crates/shader/tests/pipeline.rs:7`
  and `prologue/tests/smoke_render.rs:4`).
- Tags: **[MISSING]** no subsystem, **[SHALLOW]** exists but narrower than the
  product needs, **[NOT WIRED]** the engine has it but the game does not use
  it, **[EXTERNAL]** blocked by data the clean-room posture cannot obtain,
  **[ROBUSTNESS]** correct for shipped input but a hostile or degenerate input
  is unpinned, **[DOC]** a record that no longer matches the tree,
  **[owner]** a product decision an agent cannot make.
- Standing rule respected throughout: **no frame-rate, parity or performance
  claim is made against GTA V (RAGE)**.

## 1. What just landed and must not be re-opened

Evidence is the commit plus the pin in the tree at `99f44f0`. The merge
records are the detailed sources; this is the short list the packages below
must not duplicate.

| Area | Landed | Pin / evidence at HEAD |
|---|---|---|
| Supersampling path (render scale > 1.0, presenter fallback, forward refusal, odd-window rounding, depth blit) | `4b3c86b`, `98df8bf`, `1062c86`, `99f44f0` | `set_render_scale` (`prologue/src/render.rs:3102`), `present_output` (`:2336`), `render_scale_supported` (`:2415`); pins `render_scale_halves_the_targets_and_is_the_identity_at_one` (`:7300`), `render_scale_policy_clamps_and_falls_back` (`:7321`), `effective_render_target_follows_the_scale_and_presents_only_below_native` (`:7343`), `presenter_failure_falls_back_to_the_full_window_output` (`:7382`), `present_target_rejects_zero_names_before_the_status` (`:7400`), `forward_path_refuses_supersampling_so_the_menu_shows_the_effective_scale` (`:7464`); `output_resolve_is_the_identity_at_the_target_size` (`gpu_deferred.rs:14080`) |
| Ortho view-depth reconstruction (CPU mirror and HLSL port) | `45f72cd`, `b24408e` | `view_depth` (`gpu_deferred.rs:6471`), `view_depth_in_projection` (`:6489`); pin `ortho_view_depth_is_exact_up_to_the_near_plane` (`:8180`), `view_depth_in_projection_is_the_true_camera_distance` (`:8245`) |
| Moving-camera TAA phase skew measured, EMA kept | `64ba77a` | `# Moving-camera weighting` (`gpu_deferred.rs:1417-1432`); `parity_scene_moving_taa` (`src/bin/benchmark.rs:6610`); pin `taa_ema_phase_weights_stay_near_the_uniform_cycle_average` (`gpu_deferred.rs:9003`) |
| Nearest-first light selection is the shipped contract | `292a2be`, `64ba77a` | `SelectionPolicy` doc "Only [`Self::NearestFirst`] is the shipped contract" (`deferred.rs:5934`), `sort_lights_nearest_first` (`:2555`), `capped_lights` (`:2578`); GPU pin `nearest_first_order_keeps_the_nearest_lights_and_their_owner` (`gpu_deferred.rs:9297`) |
| Engine-renderer view culling | `e495e6a` | `Frustum` (`crates/render/src/renderer.rs:27`), `set_culling_enabled` (`:1199`), `cull_stats` (`:1209`), pin `frustum_keeps_intersecting_spheres_and_rejects_misses` (`:2911`) |
| HUD text batching | `d0ca3d6` | `text` submits one `GL_QUADS` draw per run (`prologue/src/hud.rs:253-261`); pin `batching_turns_one_draw_per_glyph_into_one_per_run` (`:3734`) |
| Streaming steady state allocates nothing | `79ca64f` | Pin `steady_state_updates_do_not_allocate` (`crates/world/src/streaming.rs:1652`); reused scratch `:321-327,611-628` |
| Fallback gun / humanoid meshes cached | `6b0f304` | `gun_mesh` `OnceLock` (`prologue/src/actors.rs:638-642`), fallback cache (`:683-688`) |
| 25 HLSL ports, 25 goldens, 25 registered rows, 2 live arms | waves 19-26 | 25 files in `shaders/generated/`, 25 `ShippedGolden` rows (`crates/shader/src/shipped.rs:178-323`), 25 `shaders/hlsl/*.hlsl`; `HLSL_GROUND_SHADOW_ARM_ENABLED` (`crates/render/src/shader.rs:781`), `HLSL_DOWNSAMPLE_ARM_ENABLED` (`:1035`) |
| Netplay authenticated and wired | `af67f96`, `8ae431f`, `2dedbe8` | `NetplaySession::new_authenticated` (`prologue/src/app.rs:415`), host/join driver (`:363-500`), `--netplay` config (`:1846`); `NetplayDriver::pair_authenticated` pin `the_authenticated_netplay_driver_replicates_the_host_world` (`:8385`) |
| GL object names and most Drops | `bbe8dca`, `48d9149` | `GlNameError`/`GlResources::register` (`gpu_deferred.rs:6899-7015`), context-gated `GlResources::drop` (`:7058-7062`), `GpuDeferred::drop` (`:14464-14471`), `GlProgram::drop` (`window.rs:3547-3562`), `GlDisplayList::drop` (`:3758-3764`) |

Wave 24 also built the game modules that make the Prologue a free-roam game
rather than one mission: `FreeRoam`, `SideActivities`, `Wanted` (waves, search,
evasion, bribe), `Navigator`, `AmbientLife`, the missions registry with two
missions, a UI shell and save/progression (`docs/reviews/wave-24-merges.md`).
None of that is re-opened below; the one thing wave 27 asks of it is a spend
path (§2).

## 2. Remaining gaps, ranked

### 2.1 Technical work

Ranking question: what most improves the product, or most protects it from a
silent wrong answer, per unit of effort. Severity is this triage's judgement,
not a test result.

| # | Gap | Tag | Evidence at `99f44f0` | Why this rank | Packages |
|---|---|---|---|---|---|
| G1 | The ignored GPU set has no current record and no policy | ROBUSTNESS / DOC | 20 `#[ignore]` attributes now (12 in `gpu_deferred.rs`, 3 in `prologue/src/render.rs`, 2 smoke, 1 benchmark, 1 rasterizer, 1 cloth); the policy record enumerates 17 at `114df66` (`gpu-gate-policy.md:20-23`); the last full GPU capture is at `7437a73` (`wave-25-gpu-gate.md:3`), with two repaired oracles re-captured at `7195a6d` (`:527-571`); 9 focused parity scenes exist (`benchmark.rs:6842-6852`) and the entry point is ignored (`:4075`) | The shipped path is GPU deferred, and every GPU-path change since that capture (supersampling, ortho depth, nearest-first lights, moving TAA) is unverified on hardware. It protects against silent wrong answers more than any other item; it is also the one an agent cannot run | W27-04, W27-18 |
| G2 | Software deferred spawns scoped threads per pass and re-traverses the scene per shadow band; point cube faces are serial | SHALLOW | `parallel_bands` spawns one scoped thread per band on every call (`deferred.rs:679-697`), consulted at 13 per-frame sites (`:2166` and the list in `performance-reaudit.md:83-85`); each shadow band re-runs `for_each_shadow_object` (`:1576-1600`); six cube faces rasterise one after another (`:1648-1650`) | Per-frame CPU cost on the default software reference path, with a bit-identical result available; no owner decision blocks it | W27-11 |
| G3 | Vertex layout is re-pointed per object (8 attributes + 4 instance columns) | SHALLOW | `bind_vertex_layout` called per draw (`gpu_deferred.rs:4723-4736`), body re-enables and re-points 12 arrays (`:15223-15285`); the compatibility-profile choice is documented (`:17-35`) | Real GL-call overhead per object; a VAO-per-mesh answer touches the documented profile choice, so the package must keep the shipped behaviour bit-identical and the choice explicit | W27-16 |
| G4 | EPA allocates per expansion and is quadratic in its boundary scan | SHALLOW | `kept`/`removed` `Vec`s and a `boundary` `Vec` inside `Polytope::expand` (`gjk.rs:795-821`), with `removed.iter().any` (`:817`) and `boundary.contains` (`:820`) | Narrowphase cost on a hot path; mechanical and pinnable with a counting allocator | W27-08 |
| G5 | Cloth collision is still every collider per particle inside one union box | SHALLOW | one union AABB for the whole collider set (`cloth.rs:386-421`); the lane-mask scan still walks every group for an in-union particle (`:570-608`) | The lane scan already gave 1.3x (`cloth.rs:32`); a per-collider index is the next step, but it is the least urgent of the physics items | W27-09 |
| G6 | `read_many` creates an `AsyncStreamer` (and its workers) per call | SHALLOW | `AsyncStreamer::new(workers)` inside `read_many_with_workers` (`prologue/src/assets.rs:1948`), workers spawn eagerly (`crates/asset/src/async_streamer.rs:395-439`) | Load-time only (`assets.rs:1206,1717`), so low priority, but it is a real per-call thread cost | W27-10 |
| G7 | Cash is earned and saved but has no spend path; the wanted bribe is implemented but unwired | NOT WIRED | `try_bribe` (`wanted.rs:601`), exposed through `FreeRoam::wanted_mut` whose doc says "for draining its events or paying a bribe" (`free_roam.rs:549-552`), and **no** `try_bribe` call site in `app.rs`; cash is added on activity pass (`app.rs:2394-2396`) and written to saves (`:4920`) | The economy loop is half-built: rewards exist, sinks do not, and the bribe is the sink already written and tested (`bribe_clears_instantly_and_charges_per_star`, `wanted.rs:1136`) | W27-12 |
| G8 | No autosave | MISSING | saving is F5 only (`app.rs:3614-3618` -> `quick_save` `:3664`); `git grep -in 'autosave\|auto_save\|auto-save' HEAD -- '*.rs'` returns nothing | A crash loses the run; the save payload and writer already exist (`save_from_mission`, `:4890`), so the work is small | W27-17 |
| G9 | No inventory/status screen | SHALLOW | front screens are `MainMenu`, `MissionSelect`, `Map`, `Slots` only (`menu.rs:650-657`); the pause list has no inventory page; weapon slots and the catalog exist in gameplay | A player-facing gap, but it is a UI design item rather than a defect | W27-21 |
| G10 | Records disagree with the tree | DOC | ROADMAP anchors 4,291/17 at `114df66` (`docs/ROADMAP.md:551-556`) vs 4,393/20 now; "In flight at the 2026-12-18 sync" still calls wave 24 the next backlog (`:515-539`); "no production code composes a session ... netplay remains plain" (`:36-37`) vs `app.rs:415`; "nothing in-tree constructs a `NetplaySession` outside its tests" (`:1323-1325`) vs `app.rs:415`; animation F2 "needs an animation GLB" (`:947`) vs the tracked fixture and end-to-end pin (`skinned.rs:4836,4888`); README Test figures are dated 2026-12-14/15 (`README.md:168-199`); render-parity 2.4/4.2 still say unchecked `glGen*` and unconditional Drop GL calls (`render-parity.md:18,25`) vs `gpu_deferred.rs:6899-7015,14464-14471`; performance.md's banner still marks rows 5/8/10/25 open (`performance.md:14,17,19,25`) though `6b0f304`, `d0ca3d6` and `79ca64f` fixed them | Stale records cause a fixed item to be re-fixed and an open one to be forgotten; every correction is cheap and checkable | W27-01, W27-02, W27-03, W27-05, W27-06, W27-07, W27-14 |
| G11 | The YCD pins are static evidence, not an observed run | ROBUSTNESS | The re-audit says so itself (`qa-ycd-reaudit.md:31-38`) and names the two GTA-reading tests to skip: `parses_local_vehicle_clip_dictionaries` (`ycd.rs:2113`), `test_local_gta5_rpf_inspection_if_available` (`rpf.rs:1724`) | Six closed findings rest on named pins that no run has executed; a filtered run turns them into observed passes without touching GTA V | W27-15 |
| G12 | W26-10's mutation proof and load run were never recorded | DOC | `wave-26-merges.md:209-219` states the code change is in the tree but the proof is not | The gate's trust is the point; a recorded mutation is cheap | W27-15 |
| G13 | `ListEndGuard::drop` calls `glEndList` with no context check | ROBUSTNESS | `window.rs:3602-3607`; every other GL Drop is gated (`gpu_deferred.rs:7058-7062,14464-14471`; `window.rs:3547-3562,3758-3764`), which contradicts `wave-26-merges.md:445-448` ("every GL `Drop` ... checks `gl::context_is_current`") | Narrow (the guard is constructed during list compilation, so a context normally exists), but it is the last ungated GL call in a Drop and the record claims otherwise | W27-13 |
| G14 | Netplay is two peers only: no server loop, matchmaking or NAT traversal | SHALLOW / owner | module limits (`netplay.rs:113-127`), ROADMAP rows (`docs/ROADMAP.md:1237-1240`); the app now wires host/join (`app.rs:363-500`) | Real, but gated by the multiplayer-scope decision (#3) | §4 |
| G15 | Client identity (#8) is designed, not implemented | MISSING / owner | `docs/ROADMAP.md:1344-1352`: v5 CONFIRM-attested identity only when a product feature and key custody exist | Blocked on product and key custody | §4 |
| G16 | No localisation layer | MISSING / owner | `git grep -in 'localis\|localiz\|i18n\|gettext' HEAD -- prologue/src crates/platform/src` finds only mesh-localisation helpers (`actors.rs:2056`), never a string layer | Owner decision #6; a layer without the decision would be wasted | §4 |
| G17 | TAA defaults, overlay policy, half-float history | owner | TAA off (`settings.rs:47`), overlay-in-HDR on (`:48`), the half-float decision comment (`gpu_deferred.rs:14544-14546`) | Policy, not a defect | §4 |
| G18 | VAO / core-profile adoption | owner | compatibility profile documented (`gpu_deferred.rs:17-35`) | Decides whether G3 can be solved the cheap way | §4 |
| G19 | HLSL strategy: 25 ports, 2 live arms | owner | `shader.rs:781,1035` | Decides whether more arms are worth their GPU oracles | §4 |
| G20 | GPU gate policy | owner | `gpu-gate-policy.md:149-169` | Decides whether G1 is a gate or an extra | §4 |
| G21 | No performance target (resolution, hardware floor, frame budget) | owner | no target recorded; the only machine numbers are historical (`BENCHMARKS.md`) | Decides how much of G2/G3/G4/G5 matters | §4 |

### 2.2 Owner decisions

G14-G21 are not technical tasks. They are collected with their current state
in §4; no package below claims to answer one. Two decisions changed state
since wave 26: nearest-first light selection is now the shipped contract
(`deferred.rs:5934`) without a recorded owner decision, and netplay is now
authenticated and wired (`app.rs:415`), which narrows #3 to server/matchmaking/
NAT scope rather than "is there a slice".

### 2.3 Routed follow-ups and wave-26 residual notes, checked

From `wave-26-merges.md` §"Routed follow-ups" (`:443-459`):

| Routed item | State at `99f44f0` | Evidence |
|---|---|---|
| Context-gated `Drop`s | CLOSED | `48d9149`; `gpu_deferred.rs:7058-7062,14464-14471`; `window.rs:3547-3562,3758-3764` - except `ListEndGuard` (G13) |
| Ortho `view_depth` reconstruction | CLOSED | `45f72cd`, `b24408e`; `gpu_deferred.rs:6471-6495`, pins `:8180,8245` |
| Nearest-first light culling (owner question) | IMPLEMENTED, owner confirmation pending | `deferred.rs:5934`; `gpu_deferred.rs:9297` |

Residual notes from the wave-26 review that no package closed, each with its
disposition:

| Note | Where | Disposition |
|---|---|---|
| GPU gate snapshot is stale (17 in the policy record, 19 at the merge record, 20 now) | `wave-26-merges.md:149-163` | W27-04 |
| W26-10 mutation proof and load run unrecorded | `:209-219` | W27-15 |
| W26-15 GPU scene unrun; W26-19/20 numbers are doc-comment claims; W26-13 box-filter pin unrun | `:260-264,270-279,319-344,401-404` | W27-18 |
| Moving-overlay policy rests on the doc comment | `gpu_deferred.rs:10903-10915` | W27-18 |
| W26-06 policy question unanswered | `gpu-gate-policy.md:149-169` | §4 #14 |
| W26-17's nine open performance rows | `performance-reaudit.md:52-67` | W27-05 (records), W27-08/09/11/16 (code) |
| TAA-05 moving overlay and TAA-07 EMA skew remainders | `qa-taa.md:214-226,293-309` | W27-06 (records), §4 #13/#17 |
| render-parity 4.2 `Drop` note dated at `114df66` | `wave-26-merges.md:316-317` | W27-03 |

No other follow-up from the wave-24/25 records was found open: the wave-25
gaps that remained (animation GLB, netplay combat, view culling) are closed at
HEAD (`skinned.rs:4888`; `app.rs:363-500`; `renderer.rs:1199-1238`), or
narrowed to an owner decision.

## 3. Proposed packages

Twenty-one packages in five parallel batches. Within one batch no two
packages own the same file, so the batch can run at once; a package may depend
on one in an earlier batch but never on one in its own. Sizes: **S** ~ half a
day, **M** ~ a day, **L** ~ two days for one agent. `DoD` is what a reviewer
can check, not what the implementation hopes.

### Batch 1 - records (7 packages, all independent)

#### W27-01 `roadmap-anchors` (S)
**Scope.** Re-sync the mechanical and historical sections of
`docs/ROADMAP.md` to `99f44f0`: the anchors at `:551-556` (4,291 matches / 17
ignored at `114df66`) become 4,393 matches (4,389 attributes) and 20 ignored
attributes, still labelled "attributes are not passing counts"; the full-gate
paragraph at `:544-550` keeps its recorded 4,260-pass baseline but says it is
superseded by the green gate at `99f44f0` (the brief's result, not this
package's); the "In flight at the 2026-12-18 sync" block at `:515-539` and the
"Session baseline (2026-12-18)" heading at `:540` are rewritten as a dated
2026-12-20 sync that names waves 24-26 as complete with their records. No
Done row is deleted.
**Files owned.** `docs/ROADMAP.md`.
**DoD.** Every changed number is reproducible by the exact grep quoted beside
it; no superseded figure is silently dropped - each is replaced or marked
superseded like the paragraph already does; the file still says attributes
are not passes; no row outside the named sections changes.
**Depends on.** -

#### W27-02 `readme-tests-anchor` (S)
**Scope.** The README **Tests** section (`README.md:168-199`) still leads with
the 2026-12-14 run (2,840 passed, 8 ignored) and a 2026-12-15 worktree count
(3,079 attributes, 9 ignored). Add a dated 2026-12-20 paragraph with the HEAD
anchors (4,393 `#[test]` matches = 4,389 attributes; 20 `#[ignore]`
attributes), keep the machine-local caveat and the `gta_extract` note, and
mark the older figures superseded instead of replacing the history.
**Files owned.** `README.md`.
**DoD.** The counts match §0's greps exactly; no pass count is claimed that
was not run; the "run `cargo test --workspace` for your machine" sentence
survives.
**Depends on.** -

#### W27-03 `render-parity-record-2` (S)
**Scope.** Bring the remaining partial rows of `docs/reviews/render-parity.md`
to HEAD with dated notes. 2.4 (`:18`) and 4.2 (`:25`): unchecked `glGen*` and
the unconditional `Drop` are now closed in the places the note names -
`GlResources::register/texture/framebuffer/buffer` return `Result` and never
store zero (`gpu_deferred.rs:6899-7015`), `GlResources::drop` is context-gated
(`:7058-7062`), as are `GpuDeferred` (`:14464-14471`), `GlProgram`
(`window.rs:3547-3562`) and `GlDisplayList` (`:3758-3764`) - with the one
exception `ListEndGuard` (`window.rs:3602-3607`, routed to W27-13). Keep the
VAO compatibility-profile choice as a documented choice and name the owner
row (decision #20). 5.3: the material-parameter half remains by owner
decision #11; the skinned-caster pins stay cited.
**Files owned.** `docs/reviews/render-parity.md`.
**DoD.** Every edited row carries a date and a `file:line` or commit; the
remaining text is exactly what is still true; the `ListEndGuard` exception is
stated rather than rounding the row up to "fixed"; no row is deleted.
**Depends on.** -

#### W27-04 `gpu-gate-refresh` (S)
**Scope.** Re-enumerate the ignored set at `99f44f0` in
`docs/reviews/gpu-gate-policy.md`, whose table is a snapshot at `114df66`
(17 attributes, `:20-23`). The set is now 20 attributes: the three added since
are the supersampled output-resolve pin (`supersampled_target_resolves_to_the_output_with_a_box_filter`,
`gpu_deferred.rs:14131`, from `98df8bf`), the presenter-failure pin
(`presenter_failure_covers_the_window_and_forward_path_refuses_supersampling`,
`prologue/src/render.rs:7116`, from `99f44f0`) and the cloth timing
measurement (`collider_scan_before_after`, `cloth.rs:1338`, from `a16fb3f`).
Each row keeps file:line, test name, class, last recorded result (or "not
run"), and "in any gate: no". The policy question is restated unchanged.
**Files owned.** `docs/reviews/gpu-gate-policy.md`.
**DoD.** The list matches `git grep -n '#\[ignore' HEAD -- '*.rs'` exactly
(prose hits called out); the 17 -> 20 delta is explained by commit; no
ignored test is claimed to pass at any HEAD.
**Depends on.** -

#### W27-05 `performance-records-refresh` (S)
**Scope.** Update the two performance records to HEAD. `performance.md`'s
superseded-snapshot banner (`:8-25`) still marks rows 5, 8, 10 and 25 open;
row 5 is fixed (`gun_mesh` and the fallback humanoid are cached,
`actors.rs:638-642,683-688`, `6b0f304`), row 8 is fixed (`hud.rs:253-261`,
pin `:3734`, `d0ca3d6`), row 10 is fixed (`streaming.rs:321-327,611-628`,
pin `:1652`, `79ca64f`) and row 25 was already recorded fixed by the re-audit
(`performance-reaudit.md:67,260-266`). `performance-reaudit.md` keeps "STILL
OPEN (in part)" for those rows (`:52-67`); add a dated addendum with the new
verdicts and leave rows 2, 6, 9, 22, 23 and 24 open with their current line
numbers (24 got the lane-mask scan, `cloth.rs:570-608`, `a16fb3f`, but still
has no per-collider index).
**Files owned.** `docs/reviews/performance.md`,
`docs/reviews/performance-reaudit.md`.
**DoD.** Each changed verdict cites a commit and a `file:line` pin; no row is
deleted; "unmeasurable timing" stays stated; no benchmark is claimed.
**Depends on.** -

#### W27-06 `taa-record-refresh` (S)
**Scope.** Bring `docs/reviews/qa-taa.md` to HEAD. TAA-07 (`:293-309`): add
the moving-camera measurement from `64ba77a` - a phase-normalised running mean
was implemented and measured worse than the EMA on the moving parity scene
(MAE 0.0199 vs 0.0136, p95 0.1191 vs 0.0861), recorded in the
`# Moving-camera weighting` doc comment (`gpu_deferred.rs:1417-1432`), so the
EMA stays and the skew remains bounded by
`taa_ema_phase_weights_stay_near_the_uniform_cycle_average` (`:9003`).
TAA-05 (`:214-226`): name the moving-overlay policy and its doc-comment
numbers (`gpu_deferred.rs:10903-10915`) as a claim, not a logged run (W27-18
runs it). TAA-08 (`:338-352`): the cited decision comment moved -
`:12905-12921` is dead; the surviving text is at `gpu_deferred.rs:14544-14546`.
**Files owned.** `docs/reviews/qa-taa.md`.
**DoD.** Every edited note carries a date and a live `file:line`; no dead cite
remains; a doc-comment number is labelled as such.
**Depends on.** -

#### W27-07 `wave-26-addendum` (S)
**Scope.** Append a dated addendum to `docs/reviews/wave-26-merges.md` in the
style of the wave-24/25 corrections: the three routed follow-ups now closed
(context-gated Drops by `48d9149`, ortho view-depth by `45f72cd`/`b24408e`,
nearest-first shipped by `292a2be`/`64ba77a` with owner confirmation still
pending), the `ListEndGuard` exception to the "every GL Drop" sentence
(`window.rs:3602-3607`), and the fact that the GPU halves remain unrun (W27-18
is the run).
**Files owned.** `docs/reviews/wave-26-merges.md`.
**DoD.** The addendum quotes the same `file:line` evidence this report cites;
it does not rewrite the historical entries; it does not claim a GPU result.
**Depends on.** -

### Batch 2 - code (6 packages)

#### W27-08 `epa-scratch` (M)
**Scope.** Stop `Polytope::expand` (`crates/physics/src/gjk.rs:795-821`)
allocating two face `Vec`s and a boundary `Vec` per expansion, and remove the
O(n²) scans (`removed.iter().any` `:817`, `boundary.contains` `:820`). Reuse
scratch face storage owned by the polytope (or caller-provided scratch) and
mark boundary edges by index/slot instead of linear search, keeping the face
winding and the exact contact result.
**Files owned.** `crates/physics/src/gjk.rs`.
**DoD.** The existing GJK/EPA contact tests are unchanged and green; a new
pin uses a counting allocator (the pattern of
`steady_state_updates_do_not_allocate`, `crates/world/src/streaming.rs:1652`)
to show zero allocations in a steady-state expand and fails before the fix;
contact points/witnesses are bit-identical on a corpus of shapes;
`cargo test -p ow-physics -j 2` and clippy clean.
**Depends on.** -

#### W27-09 `cloth-collider-index` (M)
**Scope.** Replace the single union AABB
(`crates/physics/src/cloth.rs:386-421`) plus full lane-group scan
(`:570-608`) with a per-collider index - a uniform grid or a sorted sweep over
the expanded AABBs - so a particle tests only nearby colliders; keep the lane
mask as the inner kernel and keep the correction order exactly the same.
**Files owned.** `crates/physics/src/cloth.rs`.
**DoD.** `lane_mask_scan_preserves_the_exact_collision_result` (`:1354`)
stays green; a new pin counts candidate collider tests on a wide, sparse set
and shows a large reduction (a test-only counter is enough); the ignored
timing test stays ignored and no timing is asserted; `cargo test -p
ow-physics -j 2` and clippy clean.
**Depends on.** -

#### W27-10 `streamer-reuse` (S)
**Scope.** Stop creating an `AsyncStreamer` (and its worker threads) per
`read_many` call (`prologue/src/assets.rs:1948`; workers spawn eagerly,
`crates/asset/src/async_streamer.rs:395-439`). Reuse one process-wide streamer
for load-time reads, or, if a per-call lifetime is required for shutdown,
document why beside the call and keep the shutdown explicit.
**Files owned.** `prologue/src/assets.rs`.
**DoD.** `read_many_delivers_every_file_exactly_once_in_submission_order`
(`:2365`) and `read_many_blocks_on_completions_for_a_single_worker_burst`
(`:3020`) stay green; a pin shows the second call spawns no new workers (a
test counter) or the code states the per-call reason with a test of the
shutdown; `cargo test -p ferge-prologue -j 2` and clippy clean.
**Depends on.** -

#### W27-11 `deferred-cpu-cost` (L)
**Scope.** Cut the per-frame CPU cost of the software deferred path without
changing a pixel. (a) `parallel_bands` (`crates/render/src/deferred.rs:679-697`)
spawns fresh scoped threads on every call from 13 per-frame sites; introduce a
persistent band pool (or at least one scope per frame that runs all bands) and
keep the band split and work order. (b) Each shadow band re-traverses the
whole scene and re-projects every triangle (`:1576-1600`); project/bin the
shadow casters once per map and let bands consume the shared list. (c) The six
point-cube faces are serial (`:1648-1650`); rasterise them as bands of one
pass.
**Files owned.** `crates/render/src/deferred.rs`.
**DoD.** Every existing shadow/lighting parity test is bit-identical; a new
pin counts thread spawns for one frame (test-only counter) and fails before
the change; no threshold is relaxed; `cargo test -p ow-render --lib -j 2` and
clippy clean.
**Depends on.** -

#### W27-12 `cash-spend-path` (M)
**Scope.** Close the economy loop at the one sink already written: wire
`Wanted::try_bribe` (`wanted.rs:601`) into the free-roam app loop. The app
already holds the wanted authority (`app.rs:2276-2277`) and the cash
(`:2394-2396,4920`); add a bribe action (key or menu row), refuse when cash is
short, deduct exactly the returned cost, clear the wanted level, flash the
result, and leave the existing HUD readout correct. Optionally reuse the same
path for a shop purchase only if a shop UI exists - it does not, so this
package stops at the bribe.
**Files owned.** `prologue/src/app.rs`.
**DoD.** A pin with a wanted level and cash proves: the bribe clears and
deducts exactly `bribe_cost`; insufficient cash changes nothing; one key press
pays once (edge-detected); `cargo test -p ferge-prologue -j 2` and clippy
clean.
**Depends on.** -

#### W27-13 `list-end-guard` (S)
**Scope.** `ListEndGuard::drop` (`crates/platform/src/window.rs:3602-3607`)
calls `glEndList` unconditionally, unlike every other GL Drop. Either gate it
on `gl::context_is_current()` with the same "the list dies with its context"
comment the neighbours use (`:3547-3562,3758-3764`), or prove and document
that the guard can only exist while a context is current. Add a unit pin in
the style of the display-list tests (`:5423,5467`) with the test-only deleter.
**Files owned.** `crates/platform/src/window.rs`.
**DoD.** No unconditional GL call remains in a Drop (grep shows the reason
for any exception); the pin fails if the gate is removed; `cargo test -p
ow-platform -j 2` and clippy clean.
**Depends on.** -

### Batch 3 - one more record pass and two app items (4 packages)

#### W27-14 `roadmap-current-work` (M)
**Scope.** Re-audit every row of "Current work against GTA V (RAGE)"
(`docs/ROADMAP.md:563-585`) and the netplay paragraphs at HEAD, closing each
row that a later wave already fixed: item 7's remaining scope is only the host
API note (an `f32` assigned to the public `f64` odometer must convert), since
the shared wheel mesh and the odometer type are already in the row's own text
and in `vehicles.rs`; item 17's animator/state-machine
findings are traced closed (`qa-state-machine.md`, wave 18) and F2's GLB check
now exists (`skinned.rs:4836,4888`, pin
`tracked_animation_glb_drives_the_animator_and_the_skinned_path`); item 22's
platform/physics remainders were traced resolved in wave 17 (item 22 text); item
23's detail/wrinkle authoring landed (`GltfMaterialExtras`, wave 17); item 24's
LOS/integration cases were traced in wave 17; item 27's converter lows are
closed (`qa-ycd-reaudit.md`). The netplay paragraph (`:1228-1240`) and the
wave-18 residual at `:1323-1325` must be corrected: the app now constructs an
authenticated `NetplaySession` (`app.rs:415`), runs a co-op host/join driver
(`:363-500`) and ships authoritative co-op combat (`2dedbe8`); what remains is
two peers, no server loop/matchmaking, no NAT traversal (`netplay.rs:113-127`).
The scope line at `:36-37` ("netplay remains plain") is corrected the same
way. Rows still genuinely open keep only their real remainder.
**Files owned.** `docs/ROADMAP.md`.
**DoD.** Every edited row cites a commit or `file:line`; no row is deleted,
only corrected; every "Remaining" sentence is either still true or replaced;
the multiplayer limits are stated as limits, not defects.
**Depends on.** W27-01 (same file).

#### W27-15 `cpu-verification-runs` (S)
**Scope.** Turn two sets of static evidence into observed results and record
them. (a) Run `cargo test -p ow-asset --lib -j 2 -- --skip
parses_local_vehicle_clip_dictionaries --skip
test_local_gta5_rpf_inspection_if_available` (the two tests that read the
local GTA V install, named at `qa-ycd-reaudit.md:33-38`) and append the exact
command, HEAD, date and summary to `docs/reviews/qa-ycd-reaudit.md`. (b) For
W26-10, record the mutation proof (remove the capacity check and show
`bounded_capacity_rejects_until_space_is_available` fails) and repeated runs
of the latch-based test, in a new `docs/reviews/wave-27-verification.md`.
**Files owned.** `docs/reviews/qa-ycd-reaudit.md`,
`docs/reviews/wave-27-verification.md` (new).
**DoD.** Both records quote verbatim output and the HEAD they ran at; no GTA V
asset is read; the mutation is reverted before the record is written; a
failure is recorded as a failure with the reason, not hidden.
**Depends on.** -

#### W27-16 `vertex-layout-rebind` (M)
**Scope.** Reduce the per-object GL work in `draw_object_arrays`
(`crates/render/src/gpu_deferred.rs:4723-4736`): cache the last vertex-layout
binding (array-buffer id + instance-buffer id) and skip the 8
`glVertexAttribPointer` calls and instance columns (`:15223-15285`) when the
same buffers are already bound; keep the client-array path and the
compatibility-profile contract (`:17-35`) exactly as documented. If a VAO
per mesh is the right long-term answer, record that as the owner question
(decision #20) rather than switching profile silently.
**Files owned.** `crates/render/src/gpu_deferred.rs`.
**DoD.** A unit pin on the cache decision (pure helper) shows a repeat binding
issues zero pointer calls and a changed buffer issues all of them; the
existing `vertex_array_state_restores_the_bound_vao` (`:13733`) stays green;
the GPU smoke still renders (Lead); `cargo test -p ow-render --lib -j 2` and
clippy clean.
**Depends on.** -

#### W27-17 `autosave-checkpoints` (S)
**Scope.** Save automatically at the points the mission already treats as
safe: a checkpoint capture and a mission end (pass or fail is a policy - the
fail screen is refused by `quick_save_allowed`, `app.rs:4613`). Reuse
`save_from_mission`/`quick_save`'s writer (`:3664,4890`) into a dedicated
autosave slot so a manual F5 cannot be overwritten, and flash the save.
**Files owned.** `prologue/src/app.rs`.
**DoD.** A pin drives a checkpoint and shows exactly one autosave write to the
autosave slot with the same payload the manual save would produce; no write on
the fail screen or before the first checkpoint; `cargo test -p ferge-prologue
-j 2` and clippy clean.
**Depends on.** W27-12 (same file).

### Batch 4 - the GPU run (1 package, Lead-run)

#### W27-18 `gpu-gate-run` (L, GPU, Lead-run)
**Scope.** Run every one of the 20 ignored tests on the owner's desktop - one at
a time, as `gpu-gate-policy.md:145-147` requires - and commit `docs/reviews/
wave-27-gpu-gate.md` with the command, date, GPU/driver, HEAD, and the
verbatim output of each. This includes the two live HLSL arms
(`gpu_deferred.rs:9707,9986`; `prologue/src/render.rs:6893`), the 9 focused
parity scenes through `gpu_deferred_parity` (`benchmark.rs:4075`), the TAA
ortho and moving scenes (`:6135,6610`), the overlay crawl/motion probe
(`gpu_deferred.rs:10916`), the supersampled box-filter resolve (`:14131`) and
the presenter-failure pin (`prologue/src/render.rs:7116`). A failure is
recorded as a failure with its routed package; nothing is fixed here.
**Files owned.** `docs/reviews/wave-27-gpu-gate.md` (new).
**DoD.** Every `#[ignore]` attribute at the run's HEAD has a row: command,
result, and verbatim output or "not run and why"; no number is copied from a
doc comment; the smoke pair's long run is recorded with its duration; the
record states which tests were run on which day.
**Depends on.** W27-04.

### Batch 5 - consumers of the run (3 packages)

#### W27-19 `overlay-motion-bound` (S)
**Scope.** Replace the doc-comment numbers behind the moving-overlay policy
(`gpu_deferred.rs:10903-10915`, bounds `:10854,10863,10871`) with the numbers
W27-18 actually measured: if they agree, cite the record; if they differ,
re-justify or correct each bound and update the policy paragraph. The static
crawl bound (`OVERLAY_CRAWL_BOUND`, `:10848`) stays its own measurement.
**Files owned.** `crates/render/src/gpu_deferred.rs`.
**DoD.** Every number in the policy paragraph is either from the committed run
or labelled as a claim; the probe still asserts both directions (HDR within
the bounds, post as the negative control); the test stays `#[ignore]`d and no
gate is weakened.
**Depends on.** W27-18, W27-16 (same file).

#### W27-20 `hlsl-next-arm` (M)
**Scope.** Switch exactly one more shipped pass to its HLSL program, following
the ROADMAP rule "at most one shipped pass per wave, only after the GPU oracle
speaks" (`docs/ROADMAP.md:130-140`). Choose the pass whose oracle passed in
W27-18 and whose golden exists (`shaders/generated/`, `crates/shader/src/
shipped.rs:178-323`); flip its `*_ARM_ENABLED` constant beside
`shader.rs:781,1035`, keep the Rust constant as the pre-GL-4.5 fallback, and
record the oracle's MAE/coverage from the run. Conditional on owner decision
#12 (HLSL strategy).
**Files owned.** `crates/render/src/shader.rs`, `prologue/src/render.rs`.
**DoD.** Exactly one arm flips; its GPU oracle output from W27-18 is quoted and
passes; the other arm's constant is unchanged; `cargo test -p ow-render --lib
-j 2`, `cargo test -p ferge-prologue -j 2` and clippy clean.
**Depends on.** W27-18, owner #12.

#### W27-21 `inventory-screen` (M)
**Scope.** Add a read-only inventory/status front screen to the pause menu
(the front screens are `MainMenu`, `MissionSelect`, `Map`, `Slots` only,
`menu.rs:650-657`): weapon slots with ammo, cash, wanted level and the active
activity. It reads the live state the app already passes to the HUD
(`app.rs:3295,3351`) - no new gameplay state, no new assets - and follows the
house rule that a page fits or refuses (`navigation_walks_every_page_and_keeps_
fit_or_refuse`, `menu.rs`, `7d008c0`).
**Files owned.** `prologue/src/menu.rs`, `prologue/src/app.rs`.
**DoD.** A pin opens the screen from the pause list and asserts the rows come
from the live values; a narrow viewport refuses instead of clipping; closing
returns to the pause list; `cargo test -p ferge-prologue -j 2` and clippy
clean.
**Depends on.** W27-17 (same `app.rs`).

### Batch summary

| Batch | Packages | Parallel because |
|---|---|---|
| 1 | W27-01 ... W27-07 | seven different documents |
| 2 | W27-08 ... W27-13 | `gjk.rs`, `cloth.rs`, `assets.rs`, `deferred.rs`, `app.rs`, `window.rs` are disjoint |
| 3 | W27-14 ... W27-17 | `ROADMAP.md` (after W27-01), the two new/edited records, `gpu_deferred.rs`, `app.rs` (after W27-12) are disjoint |
| 4 | W27-18 | the GPU run is one package and needs the desktop |
| 5 | W27-19 ... W27-21 | `gpu_deferred.rs` (after W27-16), `shader.rs`+`render.rs`, `menu.rs`+`app.rs` (after W27-17) are disjoint |

## 4. Product decisions for the owner

These are not technical tasks; an agent cannot choose them. Rows 1-18 are the
wave-26 list (`wave-26-triage.md` §4, itself the wave-24 ten plus the wave-25
eight); none has a recorded decision. The "state" column is re-verified at
`99f44f0`, and rows 19-20 are new since then.

| # | Decision | Current state in the tree | Packages it gates |
|---|---|---|---|
| 1 | Map source - import/assemble GTA V's world or author an original city | unchanged; legal and distribution consequences | content packages |
| 2 | Content scale - campaign length, mission count, district count, activities | two missions (`CHASE_MISSION_ID`, `STEALTH_MISSION_ID`, `missions/mod.rs:940-941`), two activity kinds (`activities/mod.rs:276-285`) | all content |
| 3 | Multiplayer scope - core or side feature; authority/identity/anti-cheat; server loop, matchmaking, NAT | authenticated two-peer host/join is wired (`app.rs:363-500`); no server loop, matchmaking or NAT traversal (`netplay.rs:113-127`) | netplay packages |
| 4 | Art direction - photoreal, stylised or import-heavy | procedural placeholders today | art/content |
| 5 | Platform targets - Windows-x64 + OpenGL is the only working combination | unchanged | platform work |
| 6 | Audio and localisation - original vs licensed music, voice, English vs Arabic text | no localisation layer (grep in §2 G16) | localisation |
| 7 | Tone and rating | unchanged | content |
| 8 | Scripting strategy - the synthetic VM or real `.ysc` | real YSC blocked by packed binaries (`docs/ROADMAP.md` Blocked) | VM work |
| 9 | Performance target - resolution, hardware floor, frame budget | no target recorded | W27-11, W27-16, W27-08 |
| 10 | Legal posture - read user-owned GTA files at runtime or wholly original assets | unchanged | distribution |
| 11 | Material semantics - gloss mask (forward) or packed roughness/metallic (deferred), one rule or two documented paths | two conventions pinned (`render-parity.md:26`; W25-14) | W27-03 |
| 12 | HLSL strategy - portability program or authoring experiment | 25 ports, 25 goldens, 25 registered rows, 2 live arms (`shader.rs:781,1035`) | W27-20 |
| 13 | TAA budget and default - shipping feature, quality toggle or test instrument | off by default (`settings.rs:47`), overlay-in-HDR on (`:48`) | W27-06, W27-19 |
| 14 | GPU gate policy - are ignored GPU tests part of done, and must their numbers be committed | 20 attributes, no policy (`gpu-gate-policy.md:149-169`) | W27-04, W27-18 |
| 15 | Skinning weight policy - renormalise on the GPU or stop in software | renormalised everywhere (W25-18), pending confirmation | - |
| 16 | Software deferred path status - supported reference or headless fallback | parity work still treats it as a reference | W27-11 |
| 17 | Half-float TAA history - keep RGBA16F (recorded) or overrule for RGBA32F | decision comment `gpu_deferred.rs:14544-14546` | W27-06 |
| 18 | How much untraced QA to fund | YCD is closed, performance is re-audited; this triage proposes more records/runs | W27-14, W27-15 |
| 19 | **Nearest-first light selection** - confirm the shipped contract or reverse it | the tree now ships `SelectionPolicy::NearestFirst` (`deferred.rs:5934`, GPU pin `gpu_deferred.rs:9297`) with no recorded decision; wave 26 still listed it as an owner question (`wave-26-merges.md:449-453`) | W27-11 (parity), W27-18 (scene) |
| 20 | **VAO / core profile** - stay on the documented compatibility profile or adopt VAO-per-mesh | documented choice (`gpu_deferred.rs:17-35`); the per-object layout cost is G3 | W27-03, W27-16 |

## 5. What this triage deliberately does not do

- It does not claim GTA V parity for any row and gives no frame-rate,
  performance or visual-parity comparison against it.
- It does not re-open work a wave-24/25/26 package landed with a pin (§1); it
  names the pin instead.
- It does not treat commit subjects as evidence: the 25-port claim is checked
  against the 25 goldens, the 25 `shipped.rs` rows and the 25 HLSL files, not
  the message.
- It does not run the workspace suite, any GPU `#[ignore]` test or any
  benchmark. Every number quoted from a record is labelled with the HEAD it
  was recorded at.
- It does not decide any owner question; §4 lists the twenty with the
  packages each gates.
- It does not count the brief's green gate as its own measurement; it is
  restated as given.
