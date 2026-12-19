# Wave 26 - merge record

Base for this record: `114df66`, the wave-26 triage (`docs/reviews/wave-26-triage.md`;
its evidence was read at `7195a6d`). Record at `48d9149`: 43 commits after the base,
net diff 41 files, +16,905/−882 (`git diff --shortstat 114df66..48d9149`).

The tree is a live swarm checkout. HEAD moved from `1062c86` to `48d9149` while this
document was being written, and the working tree was clean at `48d9149`
(`git status --short` empty). In-flight work is **not** counted as landed anywhere
below.

This is the public record of the twenty packages W26-01..W26-20 that the triage
defined. It keeps the separation wave 23 established: **what a package claimed**,
**what was actually measured**, and **what was rejected or left open** are three
different things, and none of them stands in for another.

The wave's rule is unchanged: **a fix is not done until its pin has been seen red
without it**, and **"already fixed at HEAD" is only a closure when it names the
commit or the `file:line` that closed it**. There is no wave-26 results log in the
tree (`.swarm/wave23-results.md` is the wave-23 log and has no W26 row), so no
package claim can be quoted at all. What follows is reconstructed from `git log` /
`git show`, from the committed records and from the committed tests, and nothing
else is asserted. No red-first proof is claimed for any package, because none is
recorded anywhere this record can read.

All `file:line` citations are at `48d9149` unless the text says otherwise. Line
numbers move with every commit, and several documents cited below state their own
older HEAD; where they do, that HEAD is quoted with them.

---

## Method: what this record can and cannot see

- **Sources.** The triage (`114df66`), `git log --oneline 114df66..HEAD`,
  `git show --stat` for each commit, the current tree, `docs/ROADMAP.md`, and the
  wave-26 documents committed in the range (`qa-taa.md`, `render-parity.md`,
  `qa-audio-v2.md`, `qa-ycd-reaudit.md`, `gpu-gate-policy.md`,
  `performance-reaudit.md`, `wave-26-cpu-benchmark.md`).
- **Package attribution.** Each package's owned files are the triage §3 list. A
  commit is listed under a package when it touches one of those files *and* its
  content answers that package's scope. Commits that span several packages (or a
  package plus unowned work) are listed once under each and collected in
  §"Shared commits and cross-scope seams"; git cannot split their hunks by
  package.
- **Verification.** Every test name below was read from its file at `48d9149` and
  is cited with its line. The tree shows the test exists; it does not show it
  passed. Where a package's DoD asks for a GPU run, a measurement or a red-first
  proof and none is committed, the entry says so instead of guessing.
- **The triage is the only statement of intent.** Sizes, dependencies and DoD
  sentences below are the triage's plan, not merge evidence.

---

## The closed audit

The audit of record for this wave is the triage itself, `docs/reviews/wave-26-triage.md`
committed as `114df66`. It ranked twenty gaps (G1-G20) and defined twenty packages
in five batches plus one sequenced follow-up, each with scope, owned files and a
DoD. This record closes it in the narrow sense that **all twenty are accounted
for**: nineteen have at least one commit touching their scope and W26-14 closes
with the audit as its evidence. Every DoD sentence that is checkable from the
tree is checked below or explicitly marked as not reconstructable.

Two closures are deliberately **not** claimed:

- The triage's §1 list of what just landed (wave 24/25) is not re-opened here.
- The triage's eighteen product decisions (§4) cannot be closed by an agent. They
  are listed at the end and remain the owner's.

---

## The twenty packages

Every package below has its title, the commits and files that landed it (from
`git show --stat`), the pins the tree actually contains, and any documented
remainder. Sizes are the triage's planning estimates (S/M/L), not measurements.

### Batch 1 - records and audits (W26-01 … W26-07)

- **W26-01 `taa-record-closure` (S).** Landed: `53cab96`
  (`docs/reviews/qa-taa.md`, +56/−5). Verified by the diff: each of the three
  open notes now carries a **2026-12-19** note with `file:line` or commit. The
  numbers quoted in this entry are the note's own citations at its stated HEAD
  `114df66`; at `48d9149` they have moved (e.g. the pins below are now
  `gpu_deferred.rs:8281`, `:8329` and `:8715`).
  TAA-05: the overlay aliasing half is closed on the default path
  (`overlays_join_hdr`, `prologue/src/render.rs:2103`, called `:3152`;
  `finish_overlay_frame` `:3200`; commits `c7c6739` and `09eb228`; crawl pin
  `overlays_join_the_taa_history_instead_of_crawling`
  `crates/render/src/gpu_deferred.rs:9724` with `OVERLAY_CRAWL_BOUND = 2.5`
  `:9701` and the recorded post 4.9409 / HDR 1.2208 at
  `wave-25-gpu-gate.md:584`), leaving only G1 (moving overlays).
  TAA-07: the frame-rate-dependent weight half is closed
  (`taa_history_weight_at` `gpu_deferred.rs:6073`, used `:5096`,
  `set_taa_frame_time` `prologue/src/render.rs:2815`, pins
  `taa_history_decay_is_frame_rate_independent` `:7482` and
  `taa_decay_follows_simulated_time_not_presentation_rate` `render.rs:8272`),
  leaving the moving-camera EMA phase skew, bounded by
  `taa_ema_phase_weights_stay_near_the_uniform_cycle_average` `:7916`.
  TAA-08: by design, quoting the `create_taa_target` decision comment
  `:12905-12921` and `taa_half_history_stall_is_bounded` `:7530`. Remainder, as
  the note itself states it: TAA-05's moving-overlay half, TAA-07's EMA skew,
  and TAA-08's recorded decision (owner decision #17).
- **W26-02 `render-parity-record` (S).** Landed: `7a62f2c`
  (`docs/reviews/render-parity.md`, +12/−4). Verified by the diff: dated
  **2026-12-19 (W26-02, HEAD `114df66`)** notes on rows 2.4, 4.2, 5.1 and the
  5.3 note, each with a commit or pin. 2.4/4.2 stay partial: `glValidateProgram`
  and the resolved-name audit landed, while the VAO compatibility-profile choice
  and the `Drop` context assumption remain documented (the latter is addressed
  in code later, W26-18). 5.1 stays by design pending owner decision #11; the pin
  cited is `material_contract_reports_both_paths_for_a_greyscale_specular_map`
  (`crates/render/src/pbr_pipeline.rs:996`). 5.3 re-verifies the skinned-caster
  pins (`skinned_shadow_casters_rasterise_with_the_pose`
  `crates/render/src/deferred.rs:7171`,
  `gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser`
  `gpu_deferred.rs:11146`) and keeps the material-parameter part open. No row was
  deleted.
- **W26-03 `audio-record-closure` (S).** Landed: `c6a393d`
  (`docs/reviews/qa-audio-v2.md`, +50; the same commit's HLSL doc hunk is
  W26-05). Verified by the diff: AV2-2 is closed as already fixed by `d74fe2d`,
  with the exact acquisition sequence at `114df66` (snapshot locks
  `sounds`/`listener`/`groups` released before `voices.write()`,
  `crates/audio/src/audio_system.rs:340-362`; `mix_interleaved` holds `groups` →
  `voices` → `sounds`, `:1001-1004`), and the note records
  `cargo test -p ow-audio --lib -j 2` -> 199 passed. AV2-3 is closed with the
  guards in `doppler_pitch` (`crates/audio/src/mixer.rs:235-260`) and the pin
  `doppler_is_neutral_when_derived_values_overflow` (`mixer.rs:600`). AV2-4 is
  by design, quoting the `0.01..=8.0` range contract. Remainder: none; the
  note's "no test pins the acquisition order" was superseded by W26-16's pins.
- **W26-04 `ycd-reaudit` (M).** Landed: `b5272dc` (new
  `docs/reviews/qa-ycd-reaudit.md`, 223 lines). Verified by the report's own
  summary (`:40-43`): **6 findings traced - 6 CLOSED, 0 OPEN** for YCD-8..13,
  each with a named pin or code cite and a fixing commit. No test was executed:
  the pins are static evidence, and the report says so (`:31-38`), explaining
  that `cargo test -p ow-asset` would also run two tests that read the local GTA V
  install, which the package must not do. Remainder, stated by the report
  (`:37-38`): a future run should execute `cargo test -p ow-asset --lib -j 2`
  with those two skipped to turn the pins into observed passes. The converter
  lows: the ROADMAP row still carried the phrase when the audit was written
  (`:14-15`), and `6da5f90` closed it after the re-audit.
- **W26-05 `shader-docs-truth` (S).** Landed: `c6a393d`
  (`docs/design/hlsl-shader-path.md`, +7/−3). Verified by the diff: the status
  line now states the tree's inventory - 25 checked-in goldens, 25 registered
  `ShippedGolden` rows, both live arm names - and the "six ports" sentence is
  generalised. `shaders/README.md` already listed 25 at the triage, so no count
  edit was needed there; its later edit `9f09277` refreshes the `TaaFragment`
  digest and ortho note and belongs to the shader work, not this package. The
  ROADMAP count line was W26-07's file and was corrected there. No remainder.
- **W26-06 `gpu-gate-enumeration` (S).** Landed: `f22742b` (new
  `docs/reviews/gpu-gate-policy.md`, 175 lines). Verified by the record itself:
  at `114df66`, 19 raw grep hits = **17 `#[ignore]` attributes + 2 prose hits**,
  with counts per file (`:20-23`); the three-way disagreement (16 in the wave-25
  GPU record, 17 by grep, 18 in the ROADMAP anchor) is explained (`:30-40`);
  each of the 17 has a file:line, test name, class, last recorded result and
  "in any gate: no"; and the policy question is handed to the owner without a
  chosen answer (`:145-168`). Remainder: the set has moved since. A fresh
  `git grep -n '#\[ignore' HEAD -- '*.rs'` at `48d9149` finds 21 raw matches =
  **19 attributes + 2 prose**: `gpu_deferred.rs` 12 (one more than at `114df66`:
  `supersampled_target_resolves_to_the_output_with_a_box_filter` from
  `98df8bf`), `prologue/src/render.rs` 2, `smoke_render.rs` 2 (+1 prose),
  `rasterizer.rs` 1, `benchmark.rs` 1, `cloth.rs` 1 (a timing measurement from
  `a16fb3f`), `pipeline.rs` 1 (prose). The record is a snapshot, not the
  current list.
- **W26-07 `roadmap-stale-sweep` (S).** Landed: `3429932`
  (`docs/ROADMAP.md`, +44/−28) and `6da5f90` (`docs/ROADMAP.md`, +1/−1, after
  W26-04). Verified by the diff: the shader count goes 22 -> 25; the anchors
  become 4,291 `#[test]` matches (4,287 attributes) and 17 `#[ignore]` at
  `114df66`, still labelled "attributes are not passing counts"; the pause-menu
  row flow is closed with `navigation_walks_every_page_and_keeps_fit_or_refuse`
  (`7d008c0`); water F8 is closed (`MeshBatch` owns the buffers,
  `crates/render/src/gpu_mesh.rs:746`, and the water pass reuses `water_batch`,
  `prologue/src/render.rs:2016`, drawn `:3913-3914`); the idle clip is closed
  (`complete_ped_bank_synthesises_the_missing_idle_from_walk`,
  `prologue/src/assets.rs:3297`); item 21 points at the re-audit; and the
  CLI/smoke lows are closed (`inline_path`, `prologue/src/main.rs:169-174`,
  `next_value`, `:236-248`; `StatBounds`, `prologue/src/smoke.rs:87`). The YCD
  row was deliberately left to W26-04 and
  was closed by `6da5f90` once the audit returned 0 OPEN.

### Batch 2 - TAA edge, settings and the asset flake (W26-08 … W26-11)

- **W26-08 `taa-ortho-velocity` (S).** Landed: `a31afbb`
  (`crates/render/src/gpu_deferred.rs`, +76/−2). Verified in the tree: the
  `motion_vector_between` guard now rejects with
  `!clip_in_view(previous) || !clip_in_view(current)` instead of the bare `w`
  sign test (`gpu_deferred.rs:6394` onwards), its doc says "outside the clip volume
  (behind the camera or past the near/far range)". New pin
  `ortho_motion_vector_rejects_a_behind_camera_point` (`:8127`), which also
  demonstrates the defect it fixes by asserting the w-only rule accepted the
  point (constant `w = 1`, mirrored NDC still on screen). The pins the DoD
  requires to stay green exist: `motion_vectors_agree_with_position_reprojection`
  (`:8086`) and `ortho_motion_validation_rejects_a_behind_camera_point`
  (`:7786`). The DoD's "fails against the pre-fix code" is not recorded as a run;
  the test's own assertions are the only demonstration.
- **W26-09 `overlay-policy-setting` (M).** Landed across three commits:
  `38444ba` (`crates/platform/src/settings.rs` +53,
  `prologue/src/menu.rs` +88/−9), `d68a912` (`prologue/src/app.rs`; the startup
  apply and apply-on-dirty wiring landed inside a cop-template commit), and
  `3ac5b54` (`prologue/src/render.rs`: the `OverlayPolicy` setter that requests
  one history drop). Verified in the tree: the INI key `overlay_in_hdr` with an
  on default (`settings.rs:35,48,369,522-524`), round-trip pin
  `overlay_hdr_policy_round_trips_through_ini_with_an_on_default`
  (`settings.rs:993`), menu row and pin `video_settings_page_toggles_overlay_hdr`
  (`menu.rs:3238`), setter `set_overlay_in_hdr` (`render.rs:3144`), one-reset pin
  `changing_the_overlay_policy_requests_exactly_one_history_drop`
  (`render.rs:8833`, which also asserts the single production
  `reset_taa_history()` call site), and app wiring (`app.rs:1801,1816,2138-2139`).
  No remainder documented.
- **W26-10 `async-streamer-determinism` (S).** Landed: `544c7a7`
  (`crates/asset/src/async_streamer.rs`, +160/−59). Verified in the tree: every
  wait is now a latch or condition with a shared 60 s watchdog
  (`WATCHDOG`, `async_streamer.rs:643`) that reports the observed state instead
  of a bare timeout, gate helpers replace the fixed 10 s/30 s waits, and
  `bounded_capacity_rejects_until_space_is_available` (`:1254`) still asserts
  the full-queue `SubmitError::Full`, the freed-capacity acceptance, the exact
  completion ids `[0, 1, 3]` with their payloads, and that no completion is left
  behind. Remainder: the DoD's mutation proof ("still fails when the capacity
  check is removed") and the repeated run under artificial CPU load are not
  recorded in the tree; only the code change is.
- **W26-11 `cpu-raster-benchmark-record` (S, desktop).** Landed: `2577a1c`
  (new `docs/reviews/wave-26-cpu-benchmark.md`, 60 lines). Verified by the
  record itself: command, date, HEAD at launch `f22742b`, Intel i7-9700K,
  rustc 1.100.1, and the verbatim output - `bench 640x480: 9216 tris/frame
  (2 passes), 27.71 ms/frame parallel` ... `104.24 ms/frame serial`,
  `1 passed; 0 failed`. Its own caveat says the host was shared with the rest of
  the swarm, so the timings are one sample, not a baseline. This is the one
  `#[ignore]` benchmark that `wave-25-gpu-gate.md:449` left unrun.

### Batch 3 - TAA integration, render scale and the YCD fixes (W26-12 … W26-15)

- **W26-12 `taa-instance-cycle` (M).** Landed: `56ce4e1`
  (`crates/render/src/gpu_deferred.rs`, `crates/render/src/gpu_mesh.rs`;
  +233/−16 across the two). Verified in the tree: `InstancedMeshBatch` exposes a
  read-only `instance_transforms` (`gpu_mesh.rs:1126`), and
  `frame_has_tracked_motion` compares the previous slice against it with
  `instance_transforms_changed` (`gpu_deferred.rs:14413`), which is bitwise per
  `matrix_changed` (`:14395`) - different bits, a length mismatch, a NaN against
  itself and `+0.0` vs `-0.0` are all motion. Pins:
  `stationary_instances_keep_the_cycle_mean` (`:7671`),
  `instance_transforms_mirror_the_uploaded_instance_buffer`
  (`gpu_mesh.rs:3012`), and the existing
  `previous_instances_are_additive_and_length_checked` (`:13014`). No remainder
  documented.
- **W26-13 `render-scale-wiring` (M).** Landed after the triage in three
  commits: `4b3c86b` (`prologue/src/app.rs` +11, `prologue/src/menu.rs` +94,
  `prologue/src/render.rs` +524/−39), `98df8bf` (the supersampling follow-up:
  `crates/render/src/gpu_deferred.rs` +282/−6, an output size distinct from the
  target, box-resolved), and `1062c86` (`prologue/src/render.rs` +133/−78,
  scales above 1.0 through the output-size resolve). Verified in the tree:
  `render_scale` now has real consumers - `set_render_scale`
  (`prologue/src/render.rs:2981`), `render_scale` (`:3016`), the deferred
  viewport at `window x scale` `:3269-3275`, the menu row (`menu.rs:1343-1355`)
  and the app wiring (`app.rs:1800,1819-1820,2143-2145`). Pins:
  `render_scale_halves_the_targets_and_is_the_identity_at_one`
  (`render.rs:7100`, 0.5 halves the targets, 1.0 adds no presenter pass),
  `render_scale_policy_clamps_and_falls_back` (`:7121`),
  `effective_render_target_follows_the_scale_and_presents_only_below_native`
  (`:7143`), `stepped_render_scale_snaps_to_the_menu_grid` (`:7167`),
  `output_resolve_is_the_identity_at_the_target_size`
  (`gpu_deferred.rs:13732`), the ignored GPU
  `supersampled_target_resolves_to_the_output_with_a_box_filter` (`:13751`) and
  `video_settings_page_edits_render_scale` (`menu.rs:3285`). The settings field
  itself predates the package (`settings.rs:26,315,365,514`). No remainder
  documented; the box-filter pin needs a GPU and is Lead-run.
- **W26-14 `ycd-fixes` (M, conditional).** No work. `git log
  114df66..HEAD -- crates/asset/src/ycd.rs crates/asset/src/rpf.rs
  crates/asset/src/rage.rs` is empty: the audit
  found 0 OPEN, so the package closes as "no work" with `qa-ycd-reaudit.md` as
  evidence - the outcome the triage calls valid (`wave-26-triage.md:336-337`).
- **W26-15 `taa-ortho-parity-scene` (M, GPU).** Landed: `366b848`
  (`src/bin/benchmark.rs`, +634/−2). Verified in the tree: scene 8,
  `parity_scene_ortho_taa` (`benchmark.rs:6135`), is added to
  `focused_parity_scenes`; the scene asserts the resolve's own classifier agrees
  it is ortho, drives TAA and restores it off, and carries a mutation control
  whose message fails the run when the pre-fix `w`-only rule's MAE stays under
  the bound. The unit control
  `ortho_legacy_w_only_rule_accepts_a_behind_camera_surface` (`:7682`) pins the
  predicate. Remainder: the ignored GPU run (`gpu_deferred_parity`,
  `benchmark.rs:4075`) is Lead-run; no output from it is committed in this wave.

### Batch 4 - audio ordering, performance record, GL names (W26-16 … W26-18)

- **W26-16 `audio-lock-order` (S, conditional).** Landed: `587286e`
  (`crates/audio/src/audio_system.rs`, +160). Verified in the tree: the module
  header documents one lock order - shared snapshot locks before the voice lock,
  leaf counters only while `voices` is held - and two pins enforce it:
  `start_voice_never_holds_the_voice_lock_while_snapshotting` (`:2225`) and
  `lock_acquisition_order_is_pinned` (`:2269`, which parses the real function
  bodies). W26-03 had already closed the inconsistency as fixed by `d74fe2d`,
  so the package documented and pinned the order instead of reordering code; the
  existing audio suite is the guard that the stealing heuristic did not change.
  No remainder.
- **W26-17 `performance-snapshot-refresh` (M).** Landed: `99316fe` (new
  `docs/reviews/performance-reaudit.md`, 291 lines). Verified by its summary
  (`:52-54`): **10 open rows re-audited - 1 FIXED, 9 STILL OPEN (in part), 0
  SUPERSEDED, 0 NOT REPRODUCIBLE**. No benchmark was run; the one test it did
  run is quoted - `cargo test -p ow-physics -j 2
  broadphase_steady_state_does_not_reallocate` -> 1 passed, 0 failed, 152
  filtered out (`:40-45`). Each still-open row names its remaining code and a
  routing note (e.g. row 2, `deferred.rs` scoped spawns, has no wave-26 owner,
  `:92-93`). The FIXED row is 25 (BMP export), closed on `888917f` with a pin.
  Remainder: the nine open rows are routed, not fixed.
- **W26-18 `gl-object-lifecycle` (M).** Landed: `bbe8dca`
  (`crates/platform/src/window.rs`, `crates/render/src/gpu_deferred.rs`;
  +455/−86 across the two) and its follow-up `48d9149` (`window.rs`,
  `gpu_deferred.rs`; +188/−12) gating the last two `Drop`s. Verified in the
  tree: `GlNameError`/`GlObjectKind` with `GlResources::register/texture/
  framebuffer/buffer` returning `Result` and never storing a zero name
  (`gpu_deferred.rs:6813-6836`), exactly-once release through a deleter trait,
  and a documented context contract on the owner types with context-gated
  `Drop` (`gpu_deferred.rs:2975,5687,6790`; `window.rs:3145,3574`). Pins:
  `gl_resources_rejects_zero_names_and_names_the_resource` (`:6920`),
  `gl_resources_deletes_each_owned_name_exactly_once` (`:6948`),
  `test_display_list_release_is_context_gated_and_exactly_once`
  (`window.rs:5423`) and `test_display_list_drop_deletes_with_a_current_context`
  (`:5467`). Remainder: the render-parity 4.2 note (dated at `114df66`) still
  says `Drop` assumes a context; `48d9149` is the later fix.

### Batch 5 and the sequenced follow-up (W26-19, W26-20)

- **W26-19 `overlay-motion-measurement` (M, GPU).** Landed: `6cfe353`
  (`crates/render/src/gpu_deferred.rs`, +231/−2). Verified in the tree: the
  committed probe `overlays_join_the_taa_history_instead_of_crawling`
  (`:10568`) now also sweeps the quad two texels per frame and tracks the
  residual at vacated pixels, with committed bounds
  `OVERLAY_MOTION_THRESHOLD = 6` (`:10506`), `OVERLAY_MOTION_PEAK_BOUND = 18`
  (`:10515`) and `OVERLAY_MOTION_PERSISTENCE_BOUND = 4` (`:10523`). The doc
  comment records the RX 580 numbers that justify them (post peak 0 / HDR 36;
  HDR persistence 1 / post 0) and asserts both directions - HDR above the peak
  bound, post under it as the negative control. Those numbers are the comment's
  claim, not a logged run: the test is `#[ignore]`d and no output is committed.
- **W26-20 `overlay-motion-policy` (L, conditional on W26-19).** Landed:
  `3ac5b54` (`crates/render/src/gpu_deferred.rs`,
  `prologue/src/render.rs`; +118/−5 total). Verified in the tree: the
  policy is recorded as **keep the HDR join** - the moving ghost clears in one
  frame against the four-frame bound, so the triage's option (a) split chain,
  (b) reduced history weight and (c) velocity attachment are named and rejected
  with their costs (`gpu_deferred.rs:10555-10566`). `OverlayPolicy` carries the
  in-HDR flag and a reset counter, and `set_overlay_in_hdr` (`render.rs:3144`)
  drops history exactly once per change; pin
  `changing_the_overlay_policy_requests_exactly_one_history_drop`
  (`render.rs:8833`). This is the triage's allowed "closes with the measurement
  as evidence" outcome. Remainder: the policy rests on the committed doc-comment
  measurement, not on a committed run; the static crawl bound stays its own.

---

## Shared commits and cross-scope seams

Git cannot split a commit by package. These commits carry work of more than one
package (or of a package plus unowned work), so the entries above cite them once
each:

| Commit | Packages / areas whose files it touches |
| --- | --- |
| `c6a393d` | W26-03 (`qa-audio-v2.md`) and W26-05 (`hlsl-shader-path.md`) |
| `d68a912` | W26-09's `app.rs` wiring, inside an unrelated cop-template commit |
| `3ac5b54` | W26-20 (the policy note and join) and W26-09 (the setter/one-reset rule in `render.rs`) |
| `3429932`, `6da5f90` | W26-07's ROADMAP; the second closes the YCD row only after W26-04 |
| `98df8bf`, `1062c86` | W26-13's supersampling follow-up, in `gpu_deferred.rs`/`render.rs` (files other W26 packages also own) |
| `48d9149` | W26-18's context-gated `Drop` follow-up |
| `a020be9`, `9f09277` | ortho TAA classification in `gpu_deferred.rs` / the HLSL port - no W26 package owns it (see below) |

Other cross-scope seams recorded in the entries above: W26-13 writes into
`gpu_deferred.rs` (owned by W26-08/12/18/19/20 in other batches); W26-09's
`render.rs` work is in W26-20's file; W26-04's ROADMAP row was closed by W26-07's
follow-up commit.

## Wave work outside the twenty packages

The tree also received commits in this range that no W26 package owns. They are
not recorded as packages here - no triage row, no DoD, no verdict in this
record - but they are part of what landed:

- Render: `c37b22b` (light builder model check), `ee56901` (capped light
  selection and shadow owners), `d2a7768` (four cascade-fit defects), `0d46083`
  (texture mip math and VRAM accounting), `a020be9` (ortho projection
  classification in the TAA shader) and `9f09277` (its HLSL mirror).
- Other subsystems: `447a36c`/`a36792c` (prologue level), `282efca` (weather
  model), `55461bb` (master bus sweep), `33e8b2c` (streaming source/WAV sweeps),
  `1f89831` (mesh expand), `6b0f304` (gun/humanoid templates), `19fac8c` (smoke
  free roam), `79ca64f` (streaming allocation), `494ab9b` (collider grid span),
  `49afb34` (vehicle model check), `dfd64fb` (smart streamer model check),
  `41a9eb6` (vehicle solver), `a16fb3f` (cloth 8-lane scan).
- `a020be9`/`9f09277` are the ortho TAA follow-up in a W26-owned file: the
  classifier now reads the matrix's last row instead of its translation column,
  with pins `projection_kind_reads_the_last_row_not_the_translation_column`
  (`gpu_deferred.rs:7898`) and
  `ortho_far_100_resolve_rejects_history_from_behind_the_camera` (`:7948`).
  They are not W26-08: that package owns the generation side
  (`motion_vector_between`), which `a31afbb` fixed.

---

## What is rejected or not claimed

- **No per-package counts.** There is no wave-26 results log, so any "N pass"
  figure for a package would be invented. None is given.
- **No red-first proofs.** The DoDs ask for pins shown failing against pre-fix
  code; no package left such a proof in the tree, so none is claimed.
- **No GPU results per package.** W26-15, W26-19 and W26-20 have GPU halves
  whose numbers are the committed doc comment's claims, not logged runs; the
  ignored output-resolve test of W26-13 is likewise unrun here.
- **W26-06 is a policy record, not a gate.** It proves no ignored test passes at
  any HEAD, and the owner's policy question is still unanswered.
- **The triage's package sizes and dependency graph are planning estimates, not
  merge evidence.** The git history lands several packages in shared commits
  (table above), so the dispatch graph is not the merge graph.
- **No GTA V comparison is made anywhere**, consistent with the triage's §5 and
  the project's standing rule.

---

## The full-workspace gate

From `docs/ROADMAP.md:544-546` (the recorded session baseline; not re-measured
by me):

- `cargo test --workspace --no-fail-fast -j 2` -> **4,260 passing, 0 failed
  across 60 test targets**.
- `cargo clippy --workspace --all-targets -j 2 -- -D warnings` -> **clean**.

HEAD has moved past that run (`48d9149` now), so this is the recorded number,
not a fresh measurement. The ROADMAP also records an earlier run in the same
period that failed only
`async_streamer::tests::bounded_capacity_rejects_until_space_is_available`, a
load-sensitive timeout that passed 5/5 alone and did not reproduce
(`docs/ROADMAP.md:547-550`).

One later full run exists only as a local log
(`.swarm/gate_full_after_supersample.log`, not in the tree): it failed only the
two `ferge` doctests, both with `error[E0460]: found possibly newer version of
crate ow_render which ferge depends on` - a stale-artifact mismatch, not a test
failure. The Lead reports that the doctest passed alone on a rerun; I did not
re-run it, and the passing rerun is not in the tree. The mechanical anchors at
`114df66` are 4,291 `#[test]` matches (4,287 attributes) and 17 `#[ignore]`
attributes (`docs/ROADMAP.md:551-556`) - attributes, never passes.

---

## Routed follow-ups and product decisions still owned by the owner

Follow-ups the Lead must route (none is a W26 closure):

- **Context-gated `Drop`s** - the last two were gated by `48d9149` after
  W26-18's commit, so at this HEAD every GL `Drop` in `gpu_deferred.rs` and
  `window.rs` checks `gl::context_is_current`; the render-parity note that says
  otherwise is dated at `114df66`.
- **Ortho `view_depth` reconstruction** - the resolve recovers view depth under
  ortho from `clip.z` through the projection's depth column
  (`gpu_deferred.rs:1450`, CPU mirror `:6332`); the classification
  half was fixed outside any W26 package (`a020be9`, `9f09277`), and work on the
  reconstruction itself remains routed.
- **Nearest-first light culling** - an owner question, not an agent's: the
  shipped contract is submission-order, and `SelectionPolicy::NearestFirst` is
  currently a deliberately rejected mutant
  (`selection_model_rejects_wrong_tie_rules_and_owner_indices`,
  `crates/render/src/deferred.rs:6371`). Whether the product wants nearest-first
  is a policy choice.

The eighteen decisions in the triage §4 are not technical tasks, and no decision
on any of them is recorded in the tree. They remain the owner's, from
`docs/reviews/wave-26-triage.md:457-483`: map source, content scale, multiplayer
scope, art direction, platform targets, audio/localisation, tone/rating,
scripting strategy, performance target, legal posture, material semantics, HLSL
strategy, TAA budget/default, GPU gate policy, skinning weight policy, software
deferred path status, half-float TAA history, and how much untraced QA to fund.

---

## Addendum - 2026-12-20 (HEAD `41298f9`)

The historical entries above are kept as written. This addendum records what
moved since `48d9149`; every locator below was re-grepped at `41298f9`, and no
GPU result is claimed.

### Routed follow-ups - three now closed

- **Context-gated `Drop`s - closed by `48d9149`** ("render/platform: gate the
  last two Drops on a current GL context"). At this HEAD the owner types gate on
  `gl::context_is_current()`: `GlResources::drop`
  (`gpu_deferred.rs:7058-7062`), `GpuDeferred::drop` (`:14464-14471`),
  `GlProgram::drop` (`window.rs:3547-3562`) and `GlDisplayList::drop`
  (`:3758-3764`). The one exception is the scope guard `ListEndGuard`
  (`window.rs:3599`), whose `Drop` (`:3602-3607`) calls `glEndList` (`:3605`)
  unconditionally. The sentence at `:445-448` that "every GL `Drop` ... in
  `gpu_deferred.rs` and `window.rs` checks `gl::context_is_current`" therefore
  holds for the owner types but not for it; routed as W27-13
  (`docs/reviews/wave-27-triage.md`).
- **Ortho `view_depth` reconstruction - closed by `45f72cd`** ("render:
  reconstruct ortho view depth from the clip and the projection scale") **and
  `b24408e`** (the TAA HLSL port). `view_depth` (`gpu_deferred.rs:6471`)
  reconstructs ortho depth from the clip and the projection scale,
  `view_depth_in_projection` (`:6489`) returns the true camera distance, and
  the pins `ortho_view_depth_is_exact_up_to_the_near_plane` (`:8180`) and
  `view_depth_in_projection_is_the_true_camera_distance` (`:8245`) exist in
  the tree. The "work on the reconstruction itself remains routed" sentence at
  `:449-453` is superseded.
- **Nearest-first light culling - implemented by `292a2be`/`64ba77a`; owner
  confirmation still pending.** `SelectionPolicy`'s doc now reads "Only
  [`Self::NearestFirst`] is the shipped contract" (`deferred.rs:5934`), with
  `sort_lights_nearest_first` (`:2555`) and `capped_lights` (`:2578`); the GPU
  pin is `nearest_first_order_keeps_the_nearest_lights_and_their_owner`
  (`gpu_deferred.rs:9297`). The statement at `:454-459` that submission order
  ships and `NearestFirst` is a rejected mutant is history at `48d9149`. Owner
  decision #19 (`docs/reviews/wave-27-triage.md:537`) still asks for
  confirmation; this addendum does not answer it.

### The GPU halves remain unrun

No GPU result is claimed. At `41298f9` there are still 20 `#[ignore]`
attributes (22 raw `git grep '#\[ignore' HEAD -- '*.rs'` matches; two are prose,
`crates/shader/tests/pipeline.rs:7` and `prologue/tests/smoke_render.rs:4`).
They include the supersampled output-resolve pin
(`gpu_deferred.rs:14131`, ignored at `:14130`), the presenter-failure pin
(`prologue/src/render.rs:7117`, ignored at `:7116`), the parity entry point
`gpu_deferred_parity` (`src/bin/benchmark.rs:4076`, ignored at `:4075`) with
its focused scenes (`:6842-6852`; ortho `:6135`, moving `:6610`), and the
overlay probe (`gpu_deferred.rs:10916`, ignored at `:10915`). The record's "No
GPU results per package" (`:401-404`) still holds; W27-18 in
`docs/reviews/wave-27-triage.md` is the run, and until its record is committed
every GPU number in this record stays a doc-comment claim.
