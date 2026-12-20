# Wave 27 - merge record

Base for this record: `99f44f0`, the HEAD at which the wave-27 triage read its
evidence (`docs/reviews/wave-27-triage.md`, committed `41298f9`). Record at
`7899178`: 29 commits after the base, net diff 29 files, +8,723/−556
(`git rev-list --count 99f44f0..7899178`; `git diff --shortstat
99f44f0..7899178`).

The tree is a live swarm checkout. HEAD has moved past `7899178` while this
record was written (wave-28 work), and the working tree carried other packages'
uncommitted edits at that moment (observed: `docs/ROADMAP.md`,
`docs/reviews/performance.md`, `docs/reviews/performance-reaudit.md`).
In-flight work is **not** counted as landed anywhere below; locators were
checked against `7899178` (`git grep ... 7899178 --`, or a file read while it
was unmodified in the tree) rather than trusted to the live tree.

This is the public record of the twenty-one packages W27-01..W27-21 that the
triage defined (`wave-27-triage.md:144-508`). It keeps the separation wave 23
established: **what a package claimed**, **what was actually measured**, and
**what was rejected or left open** are three different things, and none of them
stands in for another.

The wave's rule is unchanged: **a fix is not done until its pin has been seen
red without it**, and **"already fixed at HEAD" is only a closure when it names
the commit or the `file:line` that closed it**. There is no wave-27 results log
in the tree (`.swarm/wave23-results.md` is the wave-23 log and has no W27 row),
so no package claim can be quoted at all. What follows is reconstructed from
`git log` / `git show`, from the committed records and from the committed tests,
and nothing else is asserted. No red-first proof is claimed for any package,
because none is recorded in the tree; the one attempt visible in the range was
committed as a mutation instead of reverted - it is routed at the end.

All `file:line` citations are at `7899178` unless the text says otherwise.

---

## Method: what this record can and cannot see

- **Sources.** The triage (`99f44f0`, committed `41298f9`), `git log --numstat
  99f44f0..7899178`, the tree at `7899178`, and the wave-27 records committed in
  the range: `wave-27-gpu-gate.md`, `wave-27-verification.md`, the observed-run
  section of `qa-ycd-reaudit.md`, §8 of `gpu-gate-policy.md`, the addenda of
  `performance.md` / `performance-reaudit.md`, the notes in `render-parity.md`
  and `qa-taa.md`, the addendum of `wave-26-merges.md`, `README.md` and
  `docs/ROADMAP.md`.
- **Package attribution.** Each package's owned files are the triage §3 list
  (`wave-27-triage.md:144-508`). A commit is listed under a package when it
  touches one of those files *and* its content answers that package's scope.
  Commits that span several packages are listed once under each and collected
  in §"Shared commits and cross-scope seams"; git cannot split their hunks by
  package.
- **Verification.** Every test name below was read from its file at `7899178`
  with `git grep` and is cited with its line. The tree shows the test exists;
  it does not show it passed. The only committed runs in the range are the GPU
  gate record, the YCD library run and the streamer-latch verification, and
  they are cited only where they apply. A machine-local full-workspace log
  exists outside the tree and is discussed in §"The gates".
- **The triage is the only statement of intent.** Sizes, dependencies and DoD
  sentences below are the triage's plan, not merge evidence.
- **Commit range.** Only commits in `git log 99f44f0..7899178` are cited by
  hash; §"Commit index" lists all 29 with their package attribution. Fixing
  commits that predate the base are not repeated here: where a record quotes
  one, the record is the source, not this one.

---

## The closed audit

The audit of record is the triage, `docs/reviews/wave-27-triage.md` committed
as `41298f9`. It ranked twenty-one gaps (G1-G21) and defined twenty-one
packages in five batches, each with scope, owned files and a DoD. This record
closes it in the narrow sense that **all twenty-one are accounted for**: each
has at least one commit touching its scope and at least one pin or committed
record cited below. Every DoD sentence that is checkable from the tree is
checked below or explicitly marked as not reconstructable.

Two closures are deliberately **not** claimed:

- The triage's §1 list of what already landed (waves 19-26) is not re-opened
  here.
- The triage's twenty product decisions (§4) cannot be closed by an agent.
  They are listed at the end and remain the owner's.

---

## The twenty-one packages

Every package below has its title, the commits and files that landed it (from
`git show --numstat`), the pins the tree actually contains, and any documented
remainder. Sizes are the triage's planning estimates (S/M/L), not measurements.

### Batch 1 - records (W27-01 … W27-07)

- **W27-01 `roadmap-anchors` (S).** Landed: `21cbd19` (`docs/ROADMAP.md`,
  +31/−19; the same commit also carries W27-04's policy addendum). Verified by
  the diff: "In flight at the 2026-12-20 sync" now names waves 24-26 complete
  with their merge records and wave 27 as the next backlog; the baseline
  heading is dated 2026-12-20; the anchors paragraph is re-measured at
  `41298f9` as 4,393 `#[test]` matches (4,389 attributes, four prose matches)
  and 20 `#[ignore]` attributes (22 raw matches, two prose) with the per-path
  split and the "attribute counts are not passing counts" caveat; the
  4,260-pass full-workspace baseline is kept as history and marked superseded
  by the green gate at `99f44f0` *as stated by the wave-27 brief*, explicitly
  "not re-run for this sync"; the older figures it replaced are listed as
  superseded, not dropped. Remainder: none. Snapshot note: at `7899178` the
  same greps give 4,438 `#[test]` matches and 24 raw `#[ignore` matches (22
  attributes + 2 prose), so the paragraph is again one wave behind - as every
  snapshot is.
- **W27-02 `readme-tests-anchor` (S).** Landed: `1855ee3` (`README.md`,
  +15/−2). Verified by the diff: a dated "HEAD attribute anchors, 2026-12-20"
  paragraph carries the same 4,393 matches / 4,389 attributes / 20 ignore
  attributes, the four-prose-match caveat and the per-path split, labelled
  "mechanical attribute counts, not passing counts: no run is claimed here";
  the 2026-12-14 run (2,840 passed, 8 ignored) and the 2026-12-15 worktree
  count (3,079 attributes, 9 ignored) are kept as history and marked
  superseded as current figures; the machine-local caveat, the `gta_extract`
  note and "run `cargo test --workspace` for your machine" survive.
  Remainder: none.
- **W27-03 `render-parity-record-2` (S).** Landed: `ed6ab7a`
  (`docs/reviews/render-parity.md`, +3/−3 - the three rows are edited in
  place, none deleted). Verified by the diff: each edited row carries
  "**2026-12-20 (W27-03, HEAD `41298f9`)**", and the locators inside the notes
  are the note's own citations at that HEAD. Re-checked at `7899178`: 2.4 and
  4.2 - the unchecked `glGen*` half is closed by `GlResources` registering
  through `Result<u32, GlNameError>` (`register`, `gpu_deferred.rs:7021`) and
  never storing a zero name, and the unconditional-`Drop` half by the
  context-gated owner-type Drops (`GlResources` `:7087`, `GpuDeferred`
  `:14737`, `GlProgram` `window.rs:3547`, `GlDisplayList` `:3792`); the one
  exception, `ListEndGuard` (`window.rs:3629`, its `Drop` `:3634-3642`), is
  stated rather than rounded up to fixed and routed to W27-13; the VAO
  compatibility-profile choice stays a documented choice and names owner
  decision #20. 5.3 - the skinned-caster pins exist at `deferred.rs:7739`,
  `gpu_deferred.rs:11636`, `:13239`, `:13320`; the material-parameter half
  stays open under owner decision #11 (`pbr_pipeline.rs:996`; contract table
  `deferred_material_inputs`, `deferred.rs:3370`). Remainder: the runtime `-1`
  uniform setter no-op and the VAO choice, both documented in the row.
- **W27-04 `gpu-gate-refresh` (S).** Landed: `21cbd19`
  (`docs/reviews/gpu-gate-policy.md`, +114, the §8 addendum). Verified by the
  record itself: at `99f44f0`/`41298f9`, **22 raw hits = 20 `#[ignore]`
  attributes + 2 doc-comment prose hits** (`:187-188`), per file; rows 1-17
  keep their identity with their moved locators listed (§8.3), rows 18-20 are
  the three added since the previous policy snapshot and each is explained by
  the commit that added it (§8.2); every row keeps file:line, test name,
  class/command, runnable-here, last recorded result and "in any gate: no";
  §8.5 re-checks that there is no CI configuration and that a plain
  `cargo test` runs none of them; §8.6 restates the policy question unchanged
  and answers none of its sub-questions. Remainder: none for the package; the policy question is
  still the owner's. Snapshot note: at `7899178` the set is 22 attributes
  (24 raw matches, 2 prose), so the enumeration is again one wave behind.
- **W27-05 `performance-records-refresh` (S).** Landed: `2bac2e7`
  (`docs/reviews/performance.md` +6/−4, `docs/reviews/performance-reaudit.md`
  +32). Verified by the diff: the snapshot banner marks rows 5, 8, 10 and the
  BMP also-ran fixed on 2026-12-20 with a commit and a `file:line` pin each,
  and a dated refresh paragraph says no benchmark was run and timing stays
  unmeasurable; the re-audit addendum (`:295` at `7899178`) reads "**10 rows
  re-audited - 4 FIXED (5, 8, 10, 25), 6 STILL OPEN (in part) (2, 6, 9, 22,
  23, 24)**", keeps every row, and lists the six open rows with current line
  numbers. Remainder: none for the package. Post-record drift: the code for
  rows 2, 6, 9, 22 and 24 landed later in this same wave (W27-11/16/08/10/09),
  so the re-audit's "STILL OPEN" table (`performance-reaudit.md:313-320` at
  `7899178`) no longer matches the tree; row 23 is still genuinely open.
- **W27-06 `taa-record-refresh` (S).** Landed: `ee3102c`
  (`docs/reviews/qa-taa.md`, +37). Verified by the diff: three dated
  2026-12-20 notes. TAA-07 records the moving-camera measurement - a
  phase-normalised running mean was measured worse than the EMA on the moving
  parity scene (MAE 0.0199 vs 0.0136, p95 0.1191 vs 0.0861) - as doc-comment
  numbers, not a logged run, so the EMA stays and the skew stays bounded by
  `taa_ema_phase_weights_stay_near_the_uniform_cycle_average` (now
  `gpu_deferred.rs:9032`). TAA-05 names the moving-overlay policy and its bounds as
  a doc-comment claim, not a run: the probe is `#[ignore]`d and W27-18 is the
  run. TAA-08 records the older note's dead range (`:12905-12921` at its
  HEAD) and the surviving decision text (`:14532-14548`, specifically
  `:14544-14546`, as the note cites it) plus the function's real line.
  Remainder: none; the verdicts are unchanged.
- **W27-07 `wave-26-addendum` (S).** Landed: `c0e5e8a`
  (`docs/reviews/wave-26-merges.md`, +55; the addendum starts at `:471` at
  `7899178`). Verified by the diff: it records the three routed follow-ups now
  closed - context-gated Drops, ortho `view_depth` reconstruction, and
  nearest-first light selection shipped with owner confirmation still pending
  - the `ListEndGuard` exception, and the GPU halves still unrun at that time,
  each with the `file:line` evidence the triage cites; it appends and does not
  rewrite the historical entries; it claims no GPU result. Remainder: none.
  Post-record drift: its "the GPU halves remain unrun" section is superseded
  by the wave-27 GPU run record and by W27-19's bound tie; the addendum was
  deliberately not rewritten.

### Batch 2 - code (W27-08 … W27-13)

- **W27-08 `epa-scratch` (M).** Landed: `602dc0e` (`crates/physics/src/gjk.rs`,
  +373/−23) and `3f118ba` (`gjk.rs` +32/−50, plus the shared physics test
  allocator `crates/physics/src/lib.rs` +61 - the same commit is W27-09's).
  Verified in the tree: the expansion scratch is owned and reused across
  `expand` calls (`gjk.rs:682` comment; cleared and refilled, `:812`), and the
  pins exist: `expand_matches_the_reference_stitching_on_a_corpus` (`:2327`)
  drives the scratch expand and a reference in lock-step over a random shape
  corpus asserting bit-identical vertices/faces, and
  `steady_state_expand_reuses_scratch_without_allocating` (`:2366`) uses the
  shared per-thread counting allocator to assert zero steady-state
  allocations. Remainder: no run output is committed; the DoD's "fails before
  the fix" is not recorded as a run - the test's doc comment claims the pre-fix
  behaviour, but no red-first log exists in the tree.
- **W27-09 `cloth-collider-index` (M).** Landed: `f1b187a`
  (`crates/physics/src/cloth.rs`, +523/−4) and `3f118ba` (the cloth part of the
  shared allocator cleanup). Verified in the tree: `ColliderGrid` (`:144`) is
  built from the expanded collider AABBs and consulted by `collide` (`:469`),
  with `scan_colliders_indexed` (`:978`) as the indexed path and the exact lane
  scan as the fallback when the grid is disabled or cannot cover the query.
  Pins: `collider_index_reduces_candidate_tests_on_a_wide_sparse_set`
  (`:1883`, a test-only candidate-test counter on a wide sparse set), the
  existing `lane_mask_scan_preserves_the_exact_collision_result` (`:1848`),
  and the ignored timing test `collider_index_before_after` (`:1811`), which
  is row 2 of the GPU gate record and passed there. Remainder: the measured
  speed-up exists only as that ignored test's output in the GPU record; no
  unit-test output is committed.
- **W27-10 `streamer-reuse` (S).** Landed: `40ee216`
  (`prologue/src/assets.rs`, +328/−58) and `ba38d22` (assets part, +101/−20).
  Verified in the tree: one process-wide `ReadPool` behind `shared_read_pool`
  (`assets.rs:1957-1959`) serves `read_many` (`:1931`); pins
  `read_many_reuses_the_process_wide_streamer` (`:3229`, also asserts pointer
  identity of the pool across calls), `outstanding_read_many_calls_route_completions_to_their_owner`
  (`:3263`), `shutdown_drains_queued_pool_reads` (`:3368`) and, from
  `ba38d22`, `a_done_caller_returns_while_another_read_is_pending` (`:3338`);
  the two pre-existing DoD pins still exist:
  `read_many_delivers_every_file_exactly_once_in_submission_order` (`:2541`)
  and `read_many_blocks_on_completions_for_a_single_worker_burst` (`:3196`).
  Remainder: no per-crate run output is committed.
- **W27-11 `deferred-cpu-cost` (L).** Landed: `bdfda42`
  (`crates/render/src/deferred.rs`, +661/−221) and `c6172b0` (deferred part,
  +230/−8). Verified in the tree: a persistent band pool (`POOL`
  `deferred.rs:709`, `POOL.get_or_init(|| BandPool::new(worker_bands()))`
  `:710`) now backs `parallel_bands` (`:955`), so a frame reuses workers
  instead of spawning scoped threads; the shadow projection is computed once
  per triangle; the cube faces rasterise as bands. Pins:
  `one_frame_reuses_the_band_pool_instead_of_spawning_threads` (`:9867`),
  `parallel_bands_reuses_pool_workers_and_keeps_the_split` (`:9930`),
  `shadow_bands_share_one_projection_per_triangle` (`:9968`) and, from
  `c6172b0`, `shadow_projection_scratch_reuses_its_allocation_across_passes`
  (`:10057`). Remainder: no red-first log is committed for the spawn counter,
  and no timing is claimed (the triage's performance target is still owner
  decision #9).
- **W27-12 `cash-spend-path` (M).** Landed: `823c413`
  (`prologue/src/app.rs`, +686/−31; the same commit is W27-17's and W27-21's).
  Verified in the tree: `bribe_on_press` (`app.rs:1074`) is edge-detected and
  calls the wanted authority's `try_bribe` (`:1084`), deducting exactly the
  returned cost. Pins: `bribe_clears_the_level_and_deducts_exactly_the_cost`
  (`:7125`), `a_short_wallet_refuses_the_bribe_and_changes_nothing` (`:7150`),
  `hostile_money_cannot_overpay_or_wrap_the_wallet` (`:7169`),
  `one_bribe_key_press_pays_once` (`:7205`) and
  `a_bribe_round_trips_through_a_save` (`:7236`). Remainder: no per-crate run
  output is committed.
- **W27-13 `list-end-guard` (S).** Landed: `6d41206`
  (`crates/platform/src/window.rs`, +83/−5). Verified in the tree: the guard is
  now generic over a `ListEndDriver` (`window.rs` trait), the production
  driver is `CurrentGlListEnd`, and `Drop` ends the list only
  `if gl::context_is_current()`, with the type's context contract documented;
  the pin `test_list_end_guard_is_context_gated_and_exactly_once` (`:5503`)
  counts ends through a test-only driver: zero without a context, exactly one
  with one. Remainder: the with-context half of the pin needs a hidden window
  and returns early when no GPU/desktop session exists, so on a headless host
  the pin only proves the without-context half.

### Batch 3 - records and app items (W27-14 … W27-17)

- **W27-14 `roadmap-current-work` (M).** Landed: `4064142`
  (`docs/ROADMAP.md`, +44/−28). Verified by the diff: the current-work rows 7,
  17, 22, 23, 24 and 27 now carry a real remainder or "None" with a commit or
  `file:line` each (e.g. row 7's odometer `f32`-to-`f64` conversion note at
  `vehicles.rs:415`; row 17 closed with the F2 end-to-end GLB pin at
  `skinned.rs:4888`); the netplay paragraphs are corrected to the
  authenticated session (`NetplaySession::new_authenticated`, `app.rs:418`)
  and the app-level host/join driver (`app.rs:364`), with the remaining limits
  stated as limits (two peers, no server loop or matchmaking, no NAT
  traversal); the scope line that said netplay stayed plain is corrected.
  Remainder: none.
- **W27-15 `cpu-verification-runs` (S).** Landed: `cab4651`
  (`docs/reviews/qa-ycd-reaudit.md` +25, `docs/reviews/wave-27-verification.md`
  +126). Verified by the records: the YCD library run is recorded with its
  exact command (the two GTA-reading tests skipped), HEAD `2bac2e7`, date,
  toolchain and verbatim summary `test result: ok. 483 passed; 0 failed; 0
  ignored; 0 measured; 2 filtered out`, and the statement that no GTA V asset
  was read; `wave-27-verification.md` records the W26-10 mutation proof - the
  bounded-queue guard removed, `bounded_capacity_rejects_until_space_is_available`
  (`async_streamer.rs:1254`) FAILED with its verbatim output and exit 101, the
  guard restored verbatim, the blob hash equal to HEAD and `git diff` empty -
  and ten sequential runs of the same test, all passing, with run 01's output
  quoted. Remainder: none; this is the one package whose DoD is observed
  results rather than static evidence.
- **W27-16 `vertex-layout-rebind` (M).** Landed: `5af194f`
  (`crates/render/src/gpu_deferred.rs`, +239/−42) and `c6172b0` (the
  gpu_deferred part, +94/−20). Verified in the tree: `VertexLayoutKey`
  (`gpu_deferred.rs:15573`) and `vertex_layout_needs_rebind` (`:15581`) drive
  the per-object binding cache, skipping the attribute/instance pointer calls
  when the same buffers are already bound. Pins:
  `vertex_layout_cache_skips_repeats_and_rewrites_changes` (`:13983`),
  `vertex_layout_decision_matches_every_key_field` (`:14078`) and, from
  `c6172b0`, `draw_object_arrays_reuses_the_layout_across_objects_sharing_a_vertex_slice`
  (`:14045`); the existing `vertex_array_state_restores_the_bound_vao`
  (`:13879`) still exists. The compatibility-profile contract is unchanged and
  the VAO-per-mesh question is still owner decision #20. Remainder: no
  per-crate run output is committed; the GPU smoke half is covered by the GPU
  gate record's smoke and parity rows, which passed.
- **W27-17 `autosave-checkpoints` (S).** Landed: `823c413` (shared with
  W27-12/21) and `ba38d22` (app part, +110/−1). Verified in the tree:
  `autosave_if_due` (`app.rs:3848`) is called from the frame update (`:2324`),
  writes a dedicated autosave slot, refuses on the fail screen and flashes the
  save. Pins: `a_checkpoint_autosaves_once_with_the_manual_payload` (`:7965`),
  `the_fail_screen_never_autosaves_and_the_pass_screen_writes_once` (`:8019`),
  `the_autosave_slot_is_dedicated_and_keeps_manual_saves` (`:8066`) and, from
  `ba38d22`, `a_nan_checkpoint_field_is_not_a_new_capture` (`:7930`, the
  bit-wise checkpoint comparison). Remainder: no per-crate run output is
  committed.

### Batch 4 - the GPU run (W27-18)

- **W27-18 `gpu-gate-run` (L, GPU, Lead-run).** Landed: `cdb7f29`
  (`docs/reviews/wave-27-gpu-gate.md`, +628) and `fbbf488` (its +24 sky-dome
  addendum; the same commit is W27-20's). Verified by the record itself: it
  was run on the owner's desktop on 2026-12-20 (Radeon RX 580, driver
  `31.0.21924.61`, GL 4.6 compatibility profile), one ignored test at a time
  with `--ignored --exact <name> --nocapture`, and has **21 rows** (`:38-611`)
  for the 21 `#[ignore]` attributes present at the run's final HEAD `bdfda42`
  (the count grew mid-run when the cloth index test landed, so it is row 2).
  Each row has its command, the HEAD current when it ran, and verbatim output;
  the summary (`:623-628`) states every row passed and no failure needed
  routing. Two blocked attempts caused by other packages' in-progress edits
  are listed (`:613-621`) and are explicitly not rows; a successful retry is
  row 17. The sky-dome pass oracle - the 22nd attribute, added after the run -
  is recorded separately in the addendum (`:630-652`) with its command,
  environment, verbatim output, full-frame coverage, non-vacuous wrong-mode and
  narrow-projection controls, and the honest note that the first oracle run
  failed on a real std140 layout error which the packer now matches.
  Remainder: none for the run; the gate policy it feeds is still the owner's.

### Batch 5 - consumers of the run (W27-19 … W27-21)

- **W27-19 `overlay-motion-bound` (S).** Landed: `ef2ea92`
  (`crates/render/src/gpu_deferred.rs`, +132/−21). Verified in the tree: the
  three moving-overlay constants' doc comments now cite the committed record
  (`OVERLAY_MOTION_THRESHOLD`, `OVERLAY_MOTION_PEAK_BOUND`,
  `OVERLAY_MOTION_PERSISTENCE_BOUND`), the policy paragraph cites it and
  labels the alternatives "a judgement, not a measurement", and the new
  unit pin `moving_overlay_bounds_match_the_committed_gpu_gate_record`
  (`:11431`) `include_str!`s `docs/reviews/wave-27-gpu-gate.md`, parses the
  overlay row, and asserts the recorded bounds equal the constants, the peak
  bound sits between the post control and the HDR ghost, the post arm never
  enters the resolve, the HDR linger is within its bound, the residual by age
  explains the threshold, and every constant's doc plus the policy paragraph
  names the record. Remainder: the policy alternatives stay a judgement; the
  ignored probe itself was not re-run by this package.
- **W27-20 `hlsl-next-arm` (M).** Landed: `de4f136`
  (`crates/render/src/shader.rs` +701/−2, `prologue/src/render.rs`
  +395/−17) and `fbbf488` (the record addendum). Verified in the tree:
  `HLSL_SKY_DOME_ARM_ENABLED = true` (`shader.rs:1111`) with the gate
  `sky_dome_gate` (`:1118`) applied by `select_sky_dome_program` (`:1130`);
  the three arms are now `:787`, `:1041` and `:1111`; unit pins exist for the
  driver gate (`:5022`), the shipped selector (`:5048`), the uniform set
  (`:5113`), the HLSL interface (`:5132`), the block table (`:5245`), the
  std140 packing (`:5312`) and the source table (`:5391`), plus the
  prologue-side uniform-name pin (`render.rs:6925`) and the ignored pass
  oracle `hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass`
  (`:7263`, ignored at `:7262`). The oracle's output is the GPU record
  addendum, and the arm was flipped only after it passed. Remainder: owner
  decision #12 (HLSL strategy) still has no recorded answer in the tree, so
  the next arm remains gated; this record does not answer it.
- **W27-21 `inventory-screen` (M).** Landed: `4a824a2`
  (`prologue/src/menu.rs`, +601/−16) and `823c413` (the app-side status
  wiring). Verified in the tree: `FrontScreen::Inventory` maps to
  `MenuScreen::Inventory` (`menu.rs:1680`) and `open_inventory` (`:1727`)
  enters it from the pause list. Pins:
  `inventory_opens_from_the_pause_list_and_shows_live_values` (`:6253`),
  `inventory_refuses_at_a_narrow_viewport_instead_of_clipping` (`:6335`) and
  `inventory_hostile_values_follow_the_documented_policy` (`:6380`); the app
  projection is `inventory_status` (`app.rs:4423`) with its pin
  `inventory_status_projects_the_live_mission_values` (`:10182`). Remainder:
  no per-crate run output is committed.

---

## Shared commits and cross-scope seams

Git cannot split a commit by package. These commits carry work of more than
one package (or of a package plus unowned work), so the entries above cite
them once each. All of them are in the range.

| Commit | Packages / areas whose files it touches |
| --- | --- |
| `21cbd19` | W27-01 (`docs/ROADMAP.md`) and W27-04 (`docs/reviews/gpu-gate-policy.md`) |
| `823c413` | W27-12, W27-17 and W27-21 - all three own `prologue/src/app.rs` |
| `602dc0e`, `3f118ba` | W27-08 (`gjk.rs`); `3f118ba` also W27-09 (`cloth.rs`) and the unowned shared physics test allocator (`lib.rs`) |
| `bdfda42`, `c6172b0` | W27-11 (`deferred.rs`); `c6172b0` also W27-16 (`gpu_deferred.rs`) |
| `40ee216`, `ba38d22` | W27-10 (`assets.rs`); `ba38d22` also W27-17 (`app.rs`) and an unowned map-screen pin (`hud.rs`) |
| `cdb7f29`, `fbbf488` | W27-18 (the GPU record); `fbbf488` is also the oracle record for W27-20 |
| `4a824a2` | W27-21 (`menu.rs`) |

The three files the triage warned about are exactly the seams:

- **`prologue/src/app.rs`** is owned by W27-12, W27-17 and W27-21, and all
  three landed in `823c413` (plus `ba38d22` for W27-17 and `4a824a2` for
  W27-21's menu side). The triage's dependency chain W27-12 -> W27-17 ->
  W27-21 collapsed into one commit, so the merge graph is not the dispatch
  graph.
- **`crates/render/src/gpu_deferred.rs`** is owned by W27-16 (`5af194f`,
  `c6172b0`) and W27-19 (`ef2ea92`), and W27-18's record runs its ignored tests
  (`taa_resolves_jittered_frames`, the overlay probe, the HLSL arm pins).
- **`prologue/src/render.rs`** is owned only by W27-20 (`de4f136`), but its
  ignored tests are also W27-18's rows, and the sky-dome oracle that justifies
  the arm is the record addendum `fbbf488`.

Two more seams: `docs/ROADMAP.md` is shared by W27-01 (`21cbd19`) and W27-14
(`4064142`, the later one, as the dependency order required), and `gjk.rs` /
`cloth.rs` share `3f118ba`'s test allocator.

## Wave work outside the packages

The tree also received commits in this range that no W27 package owns. They
are not recorded as packages here - no triage row, no DoD, no verdict in this
record - but they are part of what landed:

- `dc56a2e` - net packet planner model check (`crates/net/src/replication.rs`
  +670/−1) with pins `planner_matches_the_reference_model_over_random_scenarios`
  (`:807`), `planner_model_holds_for_hostile_non_finite_states` (`:869`) and
  `planner_model_pins_the_encoder_cap_boundary` (`:950`).
- `9c03b7a` - render root exports (`crates/render/src/lib.rs` +28/−8):
  `ObjectHistory`, `SkinnedObject` and `skin_vertex` are re-exported, and the
  public-surface test gains type and behaviour assertions for them.
- `8df5a9d` - documents the cross-thread join caveat on
  `ThreadPool::drop` (`crates/platform/src/thread.rs` +7, doc only).
- `a188d20` - the benchmark's shadow-owner line now names submitted indices
  rather than shader slots (`src/bin/benchmark.rs` +3/−1, message only).
- `7899178` - ECS world model check (`crates/ecs/src/world.rs` +1071/−1) with
  pins `model_check_drives_the_world_against_a_reference_model` (`:1399`) and
  `model_check_hostile_id_and_generation_caps` (`:1714`).
- `ba38d22`'s `prologue/src/hud.rs` hunk (+3/−3) - see the routed follow-up
  below: it is a committed "TEMPORARY VERIFICATION ONLY" mutation of the
  map-screen viewport guard, not a package change.

---

## What is rejected or not claimed

- **No per-package counts.** There is no wave-27 results log in the tree, so
  any "N pass" figure attributed to a package would be invented. None is
  given. The machine-local `.swarm` logs are not in the tree and are not per
  package.
- **No red-first proofs.** The DoDs ask, for several code packages, for a pin
  shown failing against pre-fix code; no package left such a proof in the
  tree. The one attempt visible in the range (the map-screen guard) was
  committed as a mutation and its test passed anyway - it is routed, not
  claimed as a proof.
- **No per-package GPU numbers.** Every GPU result is in
  `docs/reviews/wave-27-gpu-gate.md`; this record points at it and repeats no
  per-package number from it. The policy record's numbers are quoted from
  their records, not re-derived.
- **No per-package crate-test results.** `cargo test -p <crate>` output for
  the packages' unit pins is not committed anywhere in the tree. The pins
  exist and are inside the workspace suite the local log covered, but this
  record does not attribute a pass to any of them.
- **The triage's sizes and dependency graph are planning estimates, not
  merge evidence.** The history lands several packages in shared commits
  (table above), so the dispatch graph is not the merge graph.
- **The records that were refreshed are snapshots.** The ROADMAP, README and
  GPU-policy anchors written at `41298f9` (4,393 matches / 20 ignore
  attributes) no longer match `7899178` (4,438 matches / 22 attributes).
  They were correct at their HEAD; they are not re-asserted here.
- **No GTA V comparison is made anywhere**, consistent with the triage's §5
  and the project's standing rule.

---

## The gates

**The ignored-GPU set.** At `7899178` there are 24 raw `#[ignore` matches =
22 attributes + 2 prose (`crates/shader/tests/pipeline.rs:7`,
`prologue/tests/smoke_render.rs:4`), by file: `gpu_deferred.rs` 12,
`prologue/src/render.rs` 4, `smoke_render.rs` 2, `cloth.rs` 2,
`rasterizer.rs` 1, `benchmark.rs` 1. None is in an automated gate: there is
no CI configuration in the tree, and a plain `cargo test` runs none of them -
`gpu-gate-policy.md` §8.5 re-checks this at `41298f9`, and nothing in the
range adds a workflow. What changed is that the wave-27 GPU run record now
captures every one of them (21 rows plus the sky-dome addendum), each with
verbatim output, and all passed. The policy question - are they part of
"done", and must their numbers be committed - is still unanswered
(`gpu-gate-policy.md:276-282`, owner decision #14).

**The workspace gate.** The only committed statement is `docs/ROADMAP.md`'s:
the recorded baseline is 4,260 passing / 0 failed across 60 targets with clean
workspace clippy, kept as history and marked superseded by the green gate at
`99f44f0` (workspace tests exit 0, workspace clippy exit 0) *as stated by the
wave-27 brief* - the ROADMAP says explicitly that it was not re-run for the
sync. No full-workspace gate result at `7899178` is committed in the tree.
Machine-local logs outside the tree exist: `gate_7899178.log` has 60
`test result: ok` lines (summed: 4,420 passed, 0 failed, 23 ignored - 22
ignored attributes plus one ignored doctest) and `clippy_7899178.log` ends
with `Finished` and no error or warning line. They are labelled local because
they are: not committed, not reproducible from the tree, and not re-run by
this record. The only runs *in the tree* are the GPU gate record, the YCD
library run (`483 passed; 0 failed; 2 filtered out`) and the streamer-latch
verification (mutation FAILED, then 10/10 pass).

---

## Routed follow-ups and product decisions still owned by the owner

Follow-ups the Lead must route (none is a W27 closure):

| Follow-up | State at `7899178` | Evidence |
| --- | --- | --- |
| Map-screen viewport guard committed removed | **OPEN - bug** | `hud.rs` `draw_map_screen` carries "TEMPORARY VERIFICATION ONLY ... Reverted immediately after the run" but the guard is still gone at `7899178`, and `app::tests::a_degenerate_viewport_draws_no_map` reports `... ok` in the local gate log - so the test does not prove the guard, and its "Safe: a degenerate viewport returns before any GL call" comment is false at this HEAD. Restore the guard or make the pin discriminate, then revert the mutation. |
| GPU gate policy | OPEN, owner #14 | `gpu-gate-policy.md:276-282`; still no CI in the tree |
| Nearest-first light selection confirmation | OPEN, owner #19 | `wave-27-triage.md:537`; the tree ships it, no decision is recorded |
| HLSL strategy / next arm | OPEN, owner #12 | `wave-27-triage.md:530`; three arms are live, the next needs the decision |
| VAO / core profile | OPEN, owner #20 | `wave-27-triage.md:538` |
| TAA budget and default; half-float history | OPEN, owners #13, #17 | `wave-27-triage.md:531,535` |
| Performance target | OPEN, owner #9 | `wave-27-triage.md:527` |
| Performance row 23 (particle build / skinning allocate per call) | OPEN | `performance-reaudit.md:313-320` (row 23) |
| Performance records for rows 2, 6, 9, 22, 24 | OPEN - record drift | `performance-reaudit.md:313-320` still says "STILL OPEN" though the code landed in this wave (`deferred.rs:9930`, `gpu_deferred.rs:13983`, `gjk.rs:2366`, `assets.rs:3229`, `cloth.rs:1883`) |
| ROADMAP / README / GPU-policy anchors | OPEN - record drift | they say 4,393 matches / 20 attributes at `41298f9`; `7899178` is 4,438 / 22 |

The twenty decisions in the triage §4 are not technical tasks, and no decision
on any of them is recorded in the tree. They remain the owner's, from
`docs/reviews/wave-27-triage.md:517-538`: map source, content scale,
multiplayer scope, art direction, platform targets, audio/localisation,
tone/rating, scripting strategy, performance target, legal posture, material
semantics, HLSL strategy, TAA budget/default, GPU gate policy, skinning weight
policy, software deferred path status, half-float TAA history, how much
untraced QA to fund, nearest-first light selection (#19, new since wave 26 -
the tree ships it without a recorded decision) and VAO/core profile (#20, new
since wave 26).

---

## Commit index

All 29 commits in `git log 99f44f0..7899178`, oldest first, with the package(s)
each is attributed to above:

| Commit | Package / area |
| --- | --- |
| `41298f9` | wave-27 triage (not a package) |
| `1855ee3` | W27-02 |
| `c0e5e8a` | W27-07 |
| `ee3102c` | W27-06 |
| `21cbd19` | W27-01, W27-04 |
| `2bac2e7` | W27-05 |
| `6d41206` | W27-13 |
| `4064142` | W27-14 |
| `f1b187a` | W27-09 |
| `ed6ab7a` | W27-03 |
| `cab4651` | W27-15 |
| `dc56a2e` | unowned (net model check) |
| `5af194f` | W27-16 |
| `bdfda42` | W27-11 |
| `cdb7f29` | W27-18 |
| `602dc0e` | W27-08 |
| `823c413` | W27-12, W27-17, W27-21 |
| `40ee216` | W27-10 |
| `4a824a2` | W27-21 |
| `3f118ba` | W27-08, W27-09 (+ shared test allocator) |
| `ef2ea92` | W27-19 |
| `de4f136` | W27-20 |
| `fbbf488` | W27-18, W27-20 |
| `ba38d22` | W27-10, W27-17 (+ unowned map pin) |
| `9c03b7a` | unowned (render root exports) |
| `c6172b0` | W27-11, W27-16 |
| `8df5a9d` | unowned (thread join doc) |
| `a188d20` | unowned (bench label) |
| `7899178` | unowned (ECS model check) |
