# Wave 25 - merge record

Base for this record: `634835e`, the wave-25 triage (`docs/reviews/wave-25-triage.md`;
its evidence was checked at `d827a7c`, and it says the tree kept moving while it was
written). Record at `877ee6c`: 42 commits after the base, net diff 71 files,
+20,600/−953 (`git diff --shortstat 634835e..877ee6c`).

The tree is a live swarm checkout. It advanced from `cfa66d8` to `877ee6c` (which commits
the W25-19 GPU record) while this document was being written, and it carried uncommitted
work in `crates/render/src/gpu_deferred.rs` and `prologue/src/ui.rs`. In-flight work is
**not** counted as landed anywhere below; where it matters (W25-07) it is named as
uncommitted.

This is the public record of the nineteen packages W25-01..W25-19 that the triage
defined. It keeps the separation wave 23 established: **what a package claimed**, **what
was actually measured**, and **what was rejected or left open** are three different
things, and none of them stands in for another.

The wave's rule is unchanged: **a fix is not done until its pin has been seen red without
it**, and **"already fixed at HEAD" is only a closure when it names the commit or the
`file:line` that closed it**. There is no wave-25 results log in the tree
(`.swarm/wave23-results.md` is the wave-23 log and has no W25 row), so no package claim
can be quoted at all. What follows is reconstructed from `git log` / `git show` and from
the committed tests, and nothing else is asserted. No red-first proof is claimed for any
package, because none is recorded anywhere this record can read.

All `file:line` citations are at `877ee6c` unless the text says otherwise; the working
tree also carried an uncommitted addition to `gpu_deferred.rs` at the time of writing, so
lines after its insertion point may shift again. Line numbers move with every commit.

---

## Method: what this record can and cannot see

- **Sources.** The triage (`634835e`), `git log --oneline 634835e..HEAD`,
  `git show --stat` for each commit, the current tree, `docs/ROADMAP.md`, and the
  committed records (`docs/reviews/wave-25-gpu-gate.md`, `docs/reviews/qa-item21-reaudit.md`).
- **Package attribution.** Each package's owned files are the triage §3 list. A commit
  is listed under a package when it touches one of those files. Commits that span
  several packages are listed once under each and collected in §"Shared commits and
  cross-scope seams"; git cannot split their hunks by package.
- **Verification.** Every test name below was read from its file at `877ee6c` and is
  cited with its line. The tree shows the test exists; it does not show it passed. The
  only workspace-wide passing evidence is the gate recorded in
  `docs/ROADMAP.md:543-545` (4,260 passing, 0 failed), and this record does not
  re-measure it. Where a package's DoD asks for a GPU run, a measurement number or a
  red-first proof and none is committed, the entry says so.
- **The triage is the only statement of intent.** No W25 package report exists in the
  tree, so sizes, dependencies and DoD sentences are the triage's plan, not merge
  evidence.

---

## The closed audit

The audit of record for this wave is the triage itself, `docs/reviews/wave-25-triage.md`
committed as `634835e`. It ranked nineteen gaps and defined nineteen packages in four
batches with scope, owned files and a DoD each. This record
closes it in the narrow sense that **all nineteen are accounted for** below: every
package has at least one commit touching its owned files, or - for W25-19 - a committed
record, and every DoD sentence that is checkable from the tree is checked there or
explicitly marked as not reconstructable.

Two closures are deliberately **not** claimed:

- The triage's §1 list of what just landed (wave 24 and the wave-25 render series) is
  not re-opened here.
- The triage's eight product decisions (§4) cannot be closed by an agent. They are
  listed at the end and remain the owner's.

---

## The nineteen packages

Every package below has its title, the commits and files that landed it (from
`git show --stat`), the pins the tree actually contains, and any documented remainder.
Sizes are the triage's planning estimates (S/M/L), not measurements.

### Batch 1 - pins and records (W25-01 … W25-06)

- **W25-01 `taa-motion-policy` (M).** Landed: `8d94c2f`
  (`crates/render/src/gpu_deferred.rs`, +478/−46). Verified in the tree:
  `stationary_tracked_object_keeps_the_cycle_mean` (`gpu_deferred.rs:7024`),
  `ortho_motion_validation_rejects_a_behind_camera_point` (`:7112`); the two the DoD
  requires to stay green exist: `frame_motion_requires_a_changed_pose` (`:6966`),
  `taa_jitter_shifts_the_projection_by_sub_pixel_amounts` (`:7248`). The ortho rule is
  documented in the shader source (`:1313-1323`) and carried by
  `orthographic_projection()` (`:1431`) and `view_depth` (`:1439`); `camera_cut` is at
  `:6334`. The DoD's "shown failing against the pre-fix code" is not recorded in the
  tree. No remainder documented.
- **W25-02 `shader-attribute-table-pin` (S).** Landed: `a31037c`
  (`crates/shader/tests/pipeline.rs`, +618/−4). Verified in the tree:
  `attribute_binding_tables_match_the_renderer` (`pipeline.rs:3616`),
  `attribute_binding_pin_rejects_a_swapped_bone_slot` (`:3635`),
  `an_unpinned_reordered_attribute_table_fails` (`:3683`). The pin parses the real
  `GlProgram::from_source_with_attribs(` call sites out of the renderer source instead
  of a hand copy. No remainder documented.
- **W25-03 `skin-half-decode` (M).** Landed: `efd19a7` (`crates/asset/src/rage.rs`
  +137, `crates/asset/src/rsc7.rs` +137). Verified in the tree:
  `half_channel_widths_and_truncation_are_pinned` (`rage.rs:3594`),
  `half_skin_channels_decode_like_float_channels` (`:3633`),
  `half_decoding_is_exact_for_all_65536_encodings` (`rsc7.rs:2020`),
  `half_channels_are_bounded_by_the_bytes_they_read` (`:2045`). No remainder documented.
- **W25-04 `gl-program-validation` (S).** Landed: `e8dc454`
  (`crates/platform/src/window.rs`, +325). Verified in the tree: the
  `glValidateProgram` loader (`window.rs:2685`), the log formatter (`:3135`), the
  outcome rule (`:3154`), and three unit pins:
  `test_program_validation_error_names_the_program_stages_and_log` (`:3931`),
  `test_program_validation_outcome_names_a_mismatched_stage_interface` (`:3959`),
  `test_gl_program_validation_separates_sampler_units_and_reports_conflicts` (`:4323`).
  The DoD's "GPU smoke renders unchanged on the desktop run" is not recorded in the
  tree. No remainder documented.
- **W25-05 `render-record-closure` (S).** Landed: `fddfd99`
  (`docs/reviews/qa-taa.md`, `docs/reviews/render-parity.md`; +14/−7). Verified by the
  diff: the `render-parity` 2.2 row is now "Fixed (2026-12-18)" citing `365bd3c`
  (`FrameState` + `RestoreGuard`), and the 5.3 row says the skinned-caster part is
  fixed citing `145e069`, `28505c2`, `4fcc1d7` and `c70a330`; the TAA-05 note now says
  the unjittered-projection and stale-matrix halves are fixed. Remainder, stated by
  the note itself: "overlays are still drawn after the post stack and get no temporal
  accumulation" - the aliasing half of TAA-05 stays open. A later docs commit,
  `335f4b6`, re-anchored the citations in `render-parity.md`; it is not part of this
  package.
- **W25-06 `mission-qa21-audit` (M).** Landed: `a2e25d7`
  (`docs/reviews/qa-item21-reaudit.md`, new, 322 lines). Verified by the report's own
  summary (`qa-item21-reaudit.md:29-31`): **24 findings traced - 24 CLOSED, 0 OPEN,
  0 BY DESIGN**, covering `qa-mission-weapons.md` F1/F3-F13, `qa-weapons.md` W06-W11
  and `qa-prologue-v2.md` F1-F6. The report states no test was executed: its pins are
  static evidence (test name present, blamed to the fixing commit), not observed
  pass/fail (`:23-27`). No source file changed. Remainder: fixing anything the audit
  found is a separate decision (triage §4 item 8); out of scope were F2, W01-W05 and
  the GPU smoke.

### Batch 2 - TAA integration and the shadow program (W25-07 … W25-11)

- **W25-07 `taa-overlay-chain` (L; may be split by the Lead).** Landed: `09eb228`
  ("render/prologue: partial work from cancelled packages, verified green before save":
  `crates/render/src/gpu_deferred.rs`, `prologue/src/render.rs` and
  `prologue/src/app.rs`; +1,095/−113 across the three).
  The render half is this package: `overlay_in_hdr` (default true, honoured only while
  TAA is on, `prologue/src/render.rs:1916`), the HDR overlay framebuffer sharing the
  G-buffer depth, `render_instanced_for_overlays_with_history_into_hdr`,
  `bind_overlay_target` and `finish_overlay_frame` (`gpu_deferred.rs:3745`,
  `:3763`, `:3782`). The `app.rs` hunk is map/menu work, not this package.
  **Two attempts, one commit.** `09eb228` is the only commit in the range that adds
  this code: `git log -S` for `overlay_in_hdr`, `bind_overlay_target` and
  `finish_overlay_frame` returns only it (the saved first-attempt patch is the local
  `.swarm/partial-2026-12-19.patch`, whose `gpu_deferred.rs` blobs are exactly
  `09eb228^`..`09eb228`). The second attempt is **not in any commit**: the ignored
  measurement pin `overlays_join_the_taa_history_instead_of_crawling` with
  `OVERLAY_CRAWL_BOUND: f64 = 2.0`, plus debug GL-error drains in
  `finish_overlay_frame`, exists at the time of writing only as uncommitted changes in
  `crates/render/src/gpu_deferred.rs` (`git log -S OVERLAY_CRAWL_BOUND --all` and
  `-G overlays_join_the_taa_history --all` return nothing). **The overlay remainder is
  therefore not closed at this HEAD**: the implementation is committed, the measured
  pin is not, and no crawl number is committed. The GPU record agrees at `7437a73`:
  "W25-07 is partial: the overlay-crawl measurement pin is absent"
  (`docs/reviews/wave-25-gpu-gate.md:464`). The DoD's "overlay depth/order contract
  unchanged" and "TAA parity bound still passes in the GPU run" cannot be checked
  here, and per-package verification of the measurement is not reconstructable from
  the tree.
- **W25-08 `hlsl-shadow-program` (M).** Landed: `c112576` (depth-only shadow fragment:
  `shaders/hlsl/ShadowFragment.hlsl`, `shaders/generated/ShadowFragment.glsl`,
  `crates/shader/src/shipped.rs`, `crates/shader/tests/pipeline.rs`,
  `shaders/README.md`; +87/−10) and `0c72381` (point/cube shadow fragment:
  `shaders/hlsl/PointShadowFragment.hlsl`, `shaders/generated/PointShadowFragment.glsl`,
  `shipped.rs`, `pipeline.rs`, `README.md`; +65). Verified in the tree: both goldens are
  registered (`SHADOW_FRAGMENT_GLSL`, `POINT_SHADOW_FRAGMENT_GLSL` and their
  `ShippedGolden` rows in `shipped.rs`) and covered by
  `embedded_goldens_match_their_pinned_digests` (`shipped.rs:337`) and
  `every_checked_in_golden_is_registered` (`:352`); `ShadowFragment` is listed as a
  depth-only fragment in the interface pin (`pipeline.rs:780`,
  `every_port_declares_the_interface_of_the_rust_constant_it_mirrors` at `:3030`).
  The DoD's "shadow GPU pin stays green" is an ignored GPU test; no per-package run is
  recorded in the tree.
- **W25-09 `shader-docs-truth` (S).** Landed: `fba9bb6` (`docs/ROADMAP.md`,
  `docs/design/hlsl-shader-path.md`, `shaders/README.md`; +48/−14). Verified by grep at
  HEAD: `shaders/README.md:6-8` now says "two passes run their derived pair - ground
  shadow ... and the bloom downsample", `docs/ROADMAP.md:528-533` gives 22 ported
  shader stages and both live arms, and the anchor `docs/ROADMAP.md:6` resolves to a
  real `## Blocked or out of scope` heading (`:1338`). No remainder documented. Later
  edits to the same files came from `8b644e9` (README), `335f4b6` and `fe13fc2`
  (ROADMAP); they are not this package.
- **W25-10 `animation-glb-e2e` (M).** Landed: `d447815` (`prologue/src/skinned.rs`
  +191/−3, new tracked fixture `prologue/tests/fixtures/animation.glb`, 2,012 bytes -
  a tracked path, not the gitignored `prologue/assets/`). Verified in the tree:
  `tracked_animation_fixture_matches_its_builder` (`skinned.rs:4856`),
  `tracked_animation_glb_drives_the_animator_and_the_skinned_path` (`:4888`). No
  remainder documented.
- **W25-11 `netplay-combat-slice` (L).** Landed: `2dedbe8`
  (`prologue/src/netplay.rs`, +823/−35). Verified in the tree, seven pins
  (`netplay.rs:4089-4341`): `a_join_fire_is_applied_on_the_host_and_replicated_back`
  (`:4089`), `a_duplicated_input_packet_fires_once` (`:4151`),
  `a_dropped_input_packet_does_not_desync_the_weapon` (`:4174`),
  `a_forged_hit_report_from_the_join_is_ignored` (`:4223`),
  `combat_states_are_bounded_and_reject_garbage` (`:4262`),
  `combat_authority_cannot_ack_input_the_join_never_recorded` (`:4316`),
  `combat_converges_under_a_lossy_link` (`:4341`). Cross-scope: `8ae431f`
  ("run co-op host and join in the netplay driver") wires it in `prologue/src/app.rs`
  (+551/−86), a file this package does not own. Remainder: multiplayer scope is still
  the owner's product decision (triage §4 item 1 carries the wave-24 decisions
  forward).

### Batch 3 - the remaining render ports and parity rules (W25-12 … W25-16)

- **W25-12 `hlsl-cascade-lighting` (L).** Landed: `137c77a` (12 files, +2,808/−224):
  `crates/shader/src/golden.rs`, `crates/shader/src/shipped.rs`,
  `crates/shader/tests/pipeline.rs`, `shaders/README.md`, new
  `shaders/generated/CascadeLightingFragment.glsl`,
  `GeometryVertexInstanced.glsl`, `ShadowVertexInstanced.glsl`, refreshed
  `TaaFragment.glsl`, and the matching `shaders/hlsl/` sources
  (`CascadeLightingFragment.hlsl`, `GeometryVertexInstanced.hlsl`,
  `ShadowVertexInstanced.hlsl`, `TaaFragment.hlsl`). The landed names differ from the
  plan (`CascadeLightingFragment`, not `LightingFragmentCascade`) and the commit carries
  more than the planned port: the two assembled instanced variants and a TAA refresh
  besides the cascade lighting variant. Verified in the tree:
  `assembled_sources_resolve_to_the_variants_not_their_base_literals`
  (`pipeline.rs:3714`) plus the registered-golden and digest pins. No remainder
  documented.
- **W25-13 `taa-history-precision` (M).** Landed: `e41eea9`
  (`crates/render/src/gpu_deferred.rs`, +226/−9) and `8e48e37`
  (`prologue/src/render.rs`, +109/−1). The per-frame entry point is kept
  (`taa_history_weight(frame)`, `gpu_deferred.rs:6007`) and the time-aware one added
  (`taa_history_weight_at(frame, frame_time)`, `:6024`). Verified in the tree:
  `taa_history_decay_is_frame_rate_independent` (`:7433`),
  `taa_half_history_stall_is_bounded` (`:7481`); the two the DoD requires to stay green
  exist: `taa_history_weight_ramps_to_the_cap` (`:7387`),
  `taa_cycle_converges_to_the_uniform_phase_mean` (`:7549`); and the Prologue side
  `taa_decay_follows_simulated_time_not_presentation_rate`
  (`prologue/src/render.rs:8159`). Cross-scope: `8e48e37` edits
  `prologue/src/render.rs`, which the triage assigns to W25-07. No remainder
  documented.
- **W25-14 `parity-material-rule` (M).** Landed: `cf13259`
  (`crates/render/src/deferred.rs` +78, `crates/render/src/pbr_pipeline.rs` +200,
  `docs/reviews/render-parity.md` +10/−1). Verified in the tree:
  `material_contract_reports_both_paths_for_a_greyscale_specular_map`
  (`pbr_pipeline.rs:996`), `flat_material_resolves_identically_in_both_paths` (`:1074`).
  Remainder: the two conventions are documented and pinned, but which one is the
  product's material semantics is the owner's decision (triage §4 item 2); the
  `render-parity` 5.1 row stays partial.
- **W25-15 `engine-render-cull` (M).** Landed: `e495e6a`
  (`crates/render/src/renderer.rs` +524/−5, `crates/render/src/lib.rs` +12/−4).
  Verified in
  the tree, six pins (`renderer.rs:2911-3105`):
  `frustum_keeps_intersecting_spheres_and_rejects_misses` (`:2911`),
  `frustum_from_an_untrusted_matrix_rejects_nothing` (`:2943`),
  `culling_submits_visible_objects_and_rejects_the_rest` (`:2971`),
  `culling_never_drops_an_object_with_an_untrusted_bound` (`:3020`),
  `object_batches_submit_only_objects_inside_the_view` (`:3075`),
  `culling_changes_no_software_pixel` (`:3105`). Cross-scope: `efd6ddf` reuses the
  engine frustum in the Prologue (`prologue/src/render.rs`, +131/−67;
  `district_reference_frame_is_unchanged_by_the_frustum_refactor` at `:8727`,
  `district_hostile_bounds_stay_visible_through_the_engine_frustum` at `:8766`), and
  `90afb79` culls the software deferred geometry submission without changing the
  shadow enumeration (`crates/render/src/deferred.rs`,
  `crates/render/src/pass.rs`; `geometry_culls_once_per_object_and_draws_only_the_visible_set`
  at `deferred.rs:7266`,
  `shadow_rendering_enumerates_every_caster_whatever_the_caller_set` at `:7379`).
  Neither file is owned by this package. No remainder documented.
- **W25-16 `uniform-location-report` (S).** Landed: `14bef00`
  (`crates/render/src/shader.rs`, +617). Verified in the tree, five pins
  (`shader.rs:4833-5126`): `gpu_deferred_resolved_names_match_declared_interfaces`
  (`:4833`), `a_mutated_resolve_name_fails_the_audit_with_program_and_name`
  (`:5026`), `a_removed_declaration_fails_the_audit_with_program_and_name` (`:5066`),
  `a_missing_uniform_is_reported_once_per_name_not_per_frame` (`:5095`),
  `the_process_wide_missing_uniform_registry_drains_and_dedups` (`:5126`). No
  remainder documented.

### Batch 4 - forward-port fidelity (W25-17 … W25-19)

- **W25-17 `hlsl-instanced-pbr-vertex` (M).** Landed: `cfa66d8`
  (`crates/shader/src/shipped.rs` +13, `crates/shader/tests/pipeline.rs` +109/−11,
  `shaders/README.md` +3, new `shaders/generated/PbrInstancedVertex.glsl` (46 lines)
  and `shaders/hlsl/PbrInstancedVertex.hlsl` (105 lines)). Verified in the tree: the
  golden is registered as a `PortPin` whose `rust_constant` is
  `instanced_pbr_vertex_source` and whose generator is read from
  `prologue/src/render.rs`, so a renamed anchor fails the pin; it is covered by the
  existing digest, registration and interface pins (`shipped.rs:337`, `:352`,
  `pipeline.rs:3030`). No remainder documented.
- **W25-18 `skin-weight-policy` (M).** Landed: `b811110`
  (`crates/render/src/gpu_deferred.rs` +161/−10,
  `crates/render/src/pbr_pipeline.rs` +156/−11) and `8b644e9` (the HLSL mirror: `crates/shader/src/shipped.rs`,
  `shaders/README.md`, `shaders/hlsl/` and `shaders/generated/` for
  `GeometryVertex`, `GeometryVertexInstanced`, `PbrVertex`; +445/−294). The policy is
  now one renormalised convex combination on every path (the commit subject says "one
  renormalised skin-weight policy on every path"; `gpu_deferred.rs:269`,
  `pbr_pipeline.rs:100`). Verified in the tree:
  `skin_weight_policy_agrees_with_the_software_path_on_hostile_input`
  (`gpu_deferred.rs:11273` and `pbr_pipeline.rs:729` - the same pin on both sides).
  Cross-scope: `8b644e9` edits shader files outside this package's owned list.
  Remainder: the policy choice itself (renormalise everywhere vs stop in software) is
  the owner's decision (triage §4 item 6); the tree now implements renormalise everywhere.
- **W25-19 `gpu-gate-record` (S).** Landed: `877ee6c` (new
  `docs/reviews/wave-25-gpu-gate.md`, 464 lines). Verified by the record itself, which
  names HEAD `7437a73`, an ATI RX 580 / GL 4.6 / driver `31.0.21924.61` desktop and
  quotes verbatim output. It enumerates **16 `#[ignore]` attributes** (`:14`, with two
  further grep hits being doc-comment prose) and captures 15 of them: **13 passed,
  2 FAILED**. The failures are `hlsl_downsample_arm_matches_the_rust_constant`
  (`gpu_deferred.rs:8975` as the record names it) and
  `hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass`
  (`prologue/src/render.rs:6335` as the record names it); both are `GL_INVALID_VALUE`
  drains after numerically exact parity probes (downsample: MAE 0.000000, 0/1024
  differing pixels; ground shadow through the pass: MAE 0.000000, 10919/10919
  coverage), and both are routed to the Lead (`:429-439`). Not run (`:449`): the CPU rasteriser benchmark, and the W25-07
  overlay-crawl measurement ("no such test exists at HEAD" at capture time). Dependency
  state (`:461-464`): W25-01 and W25-13 done, W25-07 partial. The record also shows
  the ROADMAP's mechanical anchor of 18 `#[ignore]` attributes
  (`docs/ROADMAP.md:550-552`) differs from the GPU record's more specific enumeration
  of 16 attributes plus 2 prose hits; they are anchors at different HEADs, and
  neither is a passing count.

---

## Shared commits and cross-scope seams

Git cannot split a commit by package. These commits carry work of more than one package
(or of a package plus unowned work), so the entries above cite them once each:

| Commit | Packages / areas whose files it touches |
| --- | --- |
| `09eb228` | W25-07 (`gpu_deferred.rs`, `render.rs`) and the map/menu work in `app.rs` (no W25 package) |
| `8b644e9` | W25-18 (the weight policy), plus `shipped.rs` (W25-08/W25-12/W25-17) and `shaders/README.md` (W25-09) |
| `137c77a` | W25-12, plus a `TaaFragment` refresh no package owns |
| `c112576`, `0c72381`, `cfa66d8` | W25-08/W25-17, and `pipeline.rs`/`shipped.rs` shared with W25-02/W25-12 |
| `8e48e37` | W25-13, in `prologue/src/render.rs` (W25-07's file) |
| `efd6ddf` | W25-15's Prologue adoption, in `prologue/src/render.rs` |
| `90afb79` | software-path culling in `deferred.rs` (W25-14's file) and `pass.rs` |
| `fddfd99`, `335f4b6` | W25-05's `render-parity.md` (the second is a later citation sweep) |
| `fba9bb6`, `8b644e9`, `335f4b6`, `fe13fc2` | W25-09's shader docs / ROADMAP |

Other cross-scope seams recorded in the entries above: `8ae431f` (`app.rs`) wires
W25-11 into the game; `8e48e37` puts W25-13's frame-time plumbing in W25-07's file;
`8b644e9` mirrors W25-18's policy into shader files outside its list; and
`efd6ddf`/`90afb79` are W25-15-adjacent culling work in files it does not own.

## Wave work outside the nineteen packages

The tree also received commits in this range that no W25 package owns. They are not
recorded as packages here - they have no triage row, no DoD and no verdict in this
record - but they are part of what landed:

- QA sweeps with fixes and pins: `cff6e43` (camera), `6b232f2` (prologue snow/FX),
  `592c7a9` and `7eb73ab` (world streaming/weather), `5586600` (core event bus),
  `c551412` (platform), `c2a450e` and `c445b4f` (audio), `bae0139` (net), `ea03726`
  (prologue weapon events), `2c2ebdd` (prologue audio director), `9c469d8` (world A*),
  `05f00ed` (asset streamer), `7d008c0` (prologue menu) and `7437a73` (world
  population).
- `8ae431f` (co-op host/join driver, `app.rs`) - the game wiring of W25-11.
- `90afb79` and `efd6ddf` - culling follow-ups around W25-15 (seams table).
- Docs: `335f4b6` (citation anchoring and parity/netplay claim corrections),
  `fe13fc2` (the resumed workspace gate and anchor recount), `877ee6c` (the W25-19
  record).
- `3e236b1` (the simple PBR vertex port) is before the triage commit and is named by
  the triage itself (§2.1); it is not a W25 package.

---

## What is rejected or not claimed

- **No per-package counts.** There is no wave-25 results log, so any "N pass" figure
  for a package would be invented. None is given. The counts this record quotes are the
  workspace gate and the GPU record's own captured results (W25-19).
- **No red-first proofs.** The DoDs ask for pins shown failing against pre-fix code;
  no package left such a proof in the tree or in a committed record, so none is
  claimed.
- **No GPU results per package.** The only GPU evidence is the W25-19 record, and it
  reports two failures, not a clean run: the downsample arm and the ground-shadow
  arm through the pass both end in `GL_INVALID_VALUE` drains after exact parity
  numbers. The other arm oracles (skinned shadow, cascade layers, point shadow, TAA
  parity, benchmark parity) passed in that record; none of them is re-run here.
- **W25-07 is not closed.** One committed attempt (the HDR overlay chain), no
  committed measurement pin, no crawl number. The second attempt is uncommitted
  working-tree work at this HEAD.
- **The triage's package sizes and dependency graph are planning estimates, not
  merge evidence.** The git history lands several packages in shared commits (table
  above), so the dispatch graph is not the merge graph.
- **No GTA V comparison is made anywhere**, consistent with the triage's §5 and the
  project's standing rule.

---

## The full-workspace gate

From `docs/ROADMAP.md:543-545` (the 2026-12-18 session baseline; `fe13fc2` is the
commit that records this run):

- `cargo test --workspace --no-fail-fast -j 2` -> **4,260 passing, 0 failed across 60
  test targets**.
- `cargo clippy --workspace --all-targets -j 2 -- -D warnings` -> **clean**.

HEAD has moved past the recorded run (`877ee6c` now), so **this is the recorded number
and not re-measured by me**. The ROADMAP also records an earlier run in the same period
that failed only
`async_streamer::tests::bounded_capacity_rejects_until_space_is_available`, a
load-sensitive timeout that passed 5/5 alone and did not reproduce
(`docs/ROADMAP.md:546-549`); the resumed gate above is the result quoted, and no other
workspace-wide result is claimed by this record. The raw log is local
(`.swarm/gate_resume.log`), not in the tree.

---

## Product decisions still owned by the owner

The eight decisions in the triage §4 are not technical tasks, and no decision on any of
them is recorded in the tree. They remain the owner's:

1. **The ten wave-24 decisions still stand** - map source, content scale, multiplayer
   scope, art direction, platform targets, audio/localisation, tone/rating, scripting
   strategy, performance target and legal posture; no decision on any of them is
   recorded (`docs/reviews/wave-24-merges.md:459-484`).
2. **Material semantics** - is the "specular" map a gloss mask (forward's reading) or a
   packed roughness/metallic surface map (deferred's reading)? One meaning, or two
   documented paths? This decides W25-14's direction.
3. **TAA budget and default** - TAA is off by default for parity. Is it a shipping
   feature (then overlay accumulation is worth an L), a quality toggle, or a test
   instrument only?
4. **HLSL strategy** - a portability program (then keep porting the assembled live
   variants) or an authoring experiment (then declare the port set "base literals
   only" and correct the claims)? This decides whether W25-12/W25-17-style ports are
   worth their regeneration cost.
5. **GPU gate policy** - are the ignored GPU tests part of "done" on the owner's
   desktop, and must their numbers be committed (W25-19)? Two of them currently fail.
6. **Skinning weight policy** - renormalise on the GPU like the software path, or
   stop renormalising in software like the GPU? The tree now implements renormalise
   everywhere (W25-18), but the choice is still the owner's.
7. **Software deferred path status** - is it a supported reference (then parity work
   keeps priority) or a fallback kept for headless tests (then GPU-only features like
   TAA need only be documented there)?
8. **How much untraced QA to fund** - W25-06 audited item 21 and found all 24 findings
   closed, but fixing what an audit finds is a separate decision.

---

## Correction - 2026-12-19 (HEAD `045150d`)

The historical entries above are kept as written. Two packages have moved since this record was committed (`7526a12`).

### W25-07 `taa-overlay-chain` - complete

`c7c6739` ("render: accumulate overlays in HDR and display the resolved TAA layer as 2D") commits the second attempt that the W25-07 entry (`:148-160`) and the closing note (`:370-372`) describe as uncommitted working-tree work.

- **Overlay HDR join.** `overlays_join_hdr(taa, overlay_in_hdr)` is `taa && overlay_in_hdr` (`prologue/src/render.rs:2018`, called at `:3067`); the unit pin is `overlays_join_the_hdr_chain_only_when_taa_accumulates` (`:8127`).
- **Measurement pin committed.** `overlays_join_the_taa_history_instead_of_crawling` (`crates/render/src/gpu_deferred.rs:9724`, `#[ignore = "requires a GPU and a desktop session"]`) with `OVERLAY_CRAWL_BOUND: f64 = 2.5` (`:9701`; the uncommitted patch cited above had 2.0). Its doc comment states the measured arms on the RX 580: post 4.94, HDR 1.22 (`:9696-9701`).
- **Display regression fixed in the same commit.** The resolved TAA history is a 2D array layer while the bright, post, FXAA and copy samplers are `sampler2D`; binding the layer was a GL error, so `GL_INVALID_OPERATION` fired on every TAA frame, every following post draw was dropped, and the composite stayed constant black - which the crawl bound alone would accept as "no crawl". `TaaTargets` now carries a plain 2D `display` target (`gpu_deferred.rs:2681-2691`) and the resolve blits layer 0 into it (`:5099-5117`). The pin asserts the composite carries the overlay and that the GL queue is clean (`:9990-9992`).

W25-07 is complete as a package: the implementation and its measurement pin are committed. No committed run of the pin exists, so its crawl numbers are the doc comment's claim, not a logged run; I did not run it.

### W25-04 `gl-program-validation` - follow-up fix

The program-validation commit `e8dc454` also introduced a two-argument `glGetUniformiv` shim in `separate_sampler_units`, so every program with a sampler raised `GL_INVALID_VALUE` during creation. `a16390b` diagnosed it (`docs/reviews/w25-gl-error-diagnosis.md`) and `045150d` fixed it: `PfnGlGetUniformiv` is now `fn(u32, i32, *mut i32)` (`crates/platform/src/window.rs:2549`), the only caller passes the program (`:3238`), and `test_gl_program_validation_separates_sampler_units_and_reports_conflicts` (`:4323`) now drains the queue (`:4345`). This bug is the actual cause of the two GPU-oracle failures in W25-19's record; the correction appended to `docs/reviews/wave-25-gpu-gate.md` attributes them and records both oracles passing.

