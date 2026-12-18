# Wave 24 - merge record

Base for this record: `0b00a0f`, the wave-24 triage (`docs/reviews/wave-24-triage.md`;
its evidence was checked at `3369c08`, and it says the tree kept moving while it was
written). Record at `582c4f3`, clean tree, 85 commits after `0b00a0f`, net diff 100
files, +62,966/−6,062 (`git diff --shortstat 0b00a0f..HEAD`).

This is the public record of the thirty packages W24-01..W24-30 that the triage
defined. It keeps the separation wave 23 established: **what a package claimed**,
**what was actually measured**, and **what was rejected or left open** are three
different things, and none of them stands in for another.

The wave's rule is unchanged: **a fix is not done until its pin has been seen red
without it**, and **"already fixed at HEAD" is only a closure when it names the
commit or the `file:line` that closed it**. Wave 24 has no package reports in the
tree - `.swarm/wave23-results.md` is the wave-23 log and has no W24 row - so
"claimed" cannot be quoted at all. What follows is reconstructed from `git log` /
`git show` and from the committed tests, and nothing else is asserted. No
red-first proof is claimed for any package, because none is recorded anywhere this
record can read.

All `file:line` citations are at `582c4f3`; line numbers move with every commit.

---

## Method: what this record can and cannot see

- **Sources.** The triage (`0b00a0f`), `git log --oneline 0b00a0f..HEAD`,
  `git show --stat` for each commit, the current tree, and `docs/ROADMAP.md`.
- **Package attribution.** Each package's owned files are the triage §3 list. A
  commit is listed under a package when it touches one of those files. Commits
  that span several packages are listed once under each and collected in
  §"Shared commits and cross-scope seams"; git cannot split their hunks by
  package.
- **Verification.** Every test name below was read from its file at `582c4f3`
  and appears as passing in the 2026-12-18 workspace gate
  (`.swarm/final_gate_test2.log`), except where the text says ignored. The gate
  itself is the last section.
- **The results log is silent.** `.swarm/wave23-results.md` records wave-23
  packages only: no W24 row, no wave-24 counts, no merge states. So no
  per-package pass count, per-package clippy result or bite proof is quoted in
  this document - those would be invented. Where the tree still shows the pin,
  the entry says "verified in the tree"; where it does not, it says
  "landed; per-package verification not reconstructable from the tree".

---

## The closed audit

The audit of record for this wave is the triage itself, `docs/reviews/wave-24-triage.md`
committed as `0b00a0f`. It ranked fifteen gap areas from the product comparison and
defined the thirty packages with scope, owned files and a DoD each; it is the only
statement of intent for this wave that exists in the tree. This record closes it in
the narrow sense that **all thirty are accounted for** below: every package has at
least one commit touching its owned files, and every DoD sentence that is checkable
from the tree is checked there or explicitly marked as not reconstructable.

Two closures are deliberately **not** claimed:

- The triage did not re-open QA findings that waves 17-23 traced to a fix with a
  pin (its §5). The roadmap's item 21 still lists untraced QA rows
  (`docs/ROADMAP.md:1014-1016`), so those remain open after this wave.
- The archived ranked audit of the roadmap was closed by wave 23
  (`docs/ROADMAP.md:521-523`) and is not re-opened here.

One older audit scope limit does move. `docs/reviews/security-net.md:14` recorded
that "no production code composes a session over the transport yet"; `fae4f73`
adds `crates/net/src/session_transport.rs` and owns the header-key lifecycle, and
the prologue's authenticated netplay path is pinned
(`the_authenticated_pair_establishes_and_replicates`,
`prologue/src/netplay.rs:4048`). The other `security-net` findings keep their own
recorded status; this record does not re-audit them.

The triage's ten product decisions (§4) cannot be closed by an agent. No decision
on any of them is recorded in the tree; they are listed at the end and remain the
owner's.

---

## The thirty packages

Every package below has its title, the commits and files that landed it (from
`git show --stat`), the pins the tree actually contains, and any documented
remainder. Sizes are the triage's planning estimates (S/M/L), not measurements.

### Wave 1 - engine foundations (W24-01 … W24-07)

- **W24-01 `stream-world-api` (M).** Landed: `cf8901f` (`crates/world/src/streaming.rs`, `crates/world/src/lib.rs`: payload chunks, request queues, LOD selection,
  statistics); `14976e1` (`streaming.rs`: unregister exactly once, true
  removal; the same commit also touches `crates/world/src/terrain.rs`, outside this
  package's files); `2622fe5` (world `lib.rs`: documented root re-exports; its
  render half belongs to `ow-render`). Verified in the tree:
  `streams_payload_chunks_in_order_and_unloads_far_sectors_under_budget`
  (`crates/world/src/streaming.rs:1193`), `request_queue_is_fifo_and_drainable`
  (`:1297`), `per_chunk_lod_follows_the_camera_and_reports_changes` (`:1323`), and
  the two the DoD requires to stay green: `predictive_focus_point_leads_velocity`
  (`:846`), `memory_budget_evicts_beyond_limit` (`:855`). No remainder documented.
- **W24-02 `navmesh-bake` (M).** Landed: `c9b4dcb` (`crates/world/src/navigation.rs`: the bake from collider rectangles and a heightfield), `21cb325` (report only cells whose obstacle coverage actually changed), `004dbb3` (every obstacle mutator reports walkability crossings, not hit changes).
  Verified: `bake_wall_and_door_fixture` (`navigation.rs:2205`),
  `bake_narrow_gap_is_blocked_by_agent_radius` (`:2272`),
  `bake_incremental_door_update_touches_only_its_cells` (`:2539`),
  `bake_move_count_matches_walkability_ground_truth` (`:2841`); the existing A*
  `routes_around_a_wall` (`:1625`) still passes. No remainder documented.
- **W24-03 `population-graph` (M).** Landed: `2e10875`
  (`crates/world/src/population.rs`: authored road/sidewalk conversion and
  spawn/despawn callbacks), `ac9f74a` (one shared sidewalk-zone policy).
  Verified: `authored_crossroads_converts_to_road_network` (`population.rs:3547`),
  `crossroads_fixture_spawns_without_overlap_or_deadlock_and_round_trips_ambient_list`
  (`:4015`), `despawn_callbacks_report_every_removal` (`:4152`),
  `set_sidewalks_rejects_hostile_zones_like_conversion` (`:3734`). No remainder
  documented; the Prologue adoption is W24-14.
- **W24-04 `physics-joints` (M).** Landed: `e41eac4` (`crates/physics/src/joint.rs` new, `world.rs`, `lib.rs`: ball/hinge/fixed/distance constraints in
  the impulse solver plus a ragdoll builder). Verified:
  `hinged_pendulum_stays_on_its_arc` (`joint.rs:925`),
  `fixed_joint_keeps_relative_pose_of_two_dynamic_bodies` (`:989`),
  `five_capsule_ragdoll_settles_without_nan` (`:1033`),
  `joint_connected_bodies_do_not_collide` (`:1210`). Remainder: the game does not
  use the solver - the triage (§C5, §0.1) records that the Prologue consumes only
  `Heightfield` - so this is engine-side work; `Ragdoll` in `ow-gameplay` is still
  a character-state label, and the triage ranked the joints as feeding later
  ragdoll work.
- **W24-05 `audio-streaming` (M).** Landed: `d5a6aa3` (`crates/audio/src/stream.rs` new, `wav.rs`, `lib.rs`: pull-based streaming source, WAV streaming,
  decoder seam). Verified: `pulling_a_long_stream_keeps_resident_blocks_bounded`
  (`stream.rs:583`), `seek_discards_buffered_blocks_and_clamps_past_the_end`
  (`:614`), `looping_wraps_at_the_region_end_without_crossing_it` (`:640`),
  `a_long_wav_streams_with_bounded_resident_blocks` (`wav.rs:1001`),
  `streaming_matches_the_in_memory_decoder_for_every_supported_format` (`:942`).
  Remainder: the compressed codec is a seam only -
  `the_compressed_decoder_seam_reports_no_linked_codec` (`stream.rs:779`) shows no
  codec is linked; adding one is a dependency decision for the owner.
- **W24-06 `render-lod-batches` (M).** Landed: `f25bafc`
  (`crates/render/src/renderer.rs`, `gpu_mesh.rs`: LOD chains, stable
  object batches, instanced submission), `98fcbc2` (`gpu_mesh.rs`: binds the
  engine vertex layout by default and names the field-order alternative),
  `762729f` (`gpu_mesh.rs`: bounded GL error reporting from mesh uploads).
  Verified: `lod_switches_at_the_documented_thresholds` (`renderer.rs:1215`),
  `lod_selection_has_no_flicker_across_a_threshold` (`:1284`),
  `a_thousand_instances_of_one_mesh_submit_as_one_batch` (`:1390`),
  `batching_does_not_change_the_software_scene_pixels` (`:1554`),
  `instanced_batch_submits_a_thousand_instances_as_one_draw` (`gpu_mesh.rs:2291`),
  `default_layout_matches_bind_vertex_layout_exactly` (`:1595`). This also closes
  the wave-23 open decision that `GpuMesh`'s default attributes followed `Vertex`
  field order (`docs/reviews/wave-23-merges.md`, "Open items"): the default is now
  the engine layout and the field-order alternative is named.
- **W24-07 `district-manifest` (M).** Landed: `4876f29`
  (`prologue/src/level_data.rs`, `level.rs`,
  `prologue/assets/schema/level.schema.json`: multi-sector district and
  v2 schema), `366371c` (camera/vehicle paths through revision 2, with new test lines
  and a v2 fixture), `bf66977` (`level_data.rs`: manifest asset paths
  contained in the generated root), `af67f96` (schema),
  `4b0ce8e` (level_data test skip policy), `6307f08` (schema interiors notes).
  Verified: `a_two_sector_district_fixture_loads` (`level_data.rs:1986`),
  `a_v2_manifest_without_sectors_is_rejected` (`:2229`),
  `revision_one_manifests_keep_their_historical_behaviour` (`:2379`),
  `manifest_glb_paths_are_contained_in_both_revisions` (`:2464`),
  `the_schema_documents_the_v2_district` (`:2591`),
  `the_checked_in_revision_two_fixture_loads` (`prologue/tests/level_tests.rs:824`).
  Remainder documented in the tree: converting the shipped `level.json` itself to
  revision 2 is still a separate decision (`docs/LEVEL_AUTHORING.md:273`).

### Wave 2 - game modules (W24-08 … W24-15)

- **W24-08 `navigator` (M).** Landed: `2e10875` (`prologue/src/navigator.rs` new), `718ead2` (door-sync count is diagnostic-only, rebake equivalence
  pin). Verified:
  `street_cop_paths_around_the_bank_wall_and_through_the_opened_vault_door`
  (`navigator.rs:681`), `stale_path_after_a_collider_change_is_never_followed`
  (`:851`), `overlapping_door_toggles_match_a_full_rebake` (`:803`). No remainder
  documented; its game consumer is W24-16.
- **W24-09 `world-stream` (M).** Landed: `b708ce0`
  (`prologue/src/world_stream.rs` new), `617164f` (conservative sector
  payload charging and the documented bound), `1e1786f` (reload unregisters
  resident sectors, queued requests survive). Verified:
  `tiny_budget_unloads_far_sectors_but_keeps_the_camera_sector`
  (`world_stream.rs:691`),
  `colliders_in_resident_sectors_are_queryable_and_unloaded_ones_are_not`
  (`:719`), `reloaded_stream_matches_a_fresh_one` (`:878`),
  `payload_charges_are_conservative_and_within_the_documented_bound` (`:955`).
  Cross-scope: collision queries are answered only from resident sectors by
  `63fa1e1` in `prologue/src/collision.rs`, a file this package does not own.
- **W24-10 `wanted` (M).** Landed: `83d5fda` (`prologue/src/wanted.rs` new), `5172d50` (a forced drop is reported as de-escalation and
  withdraws its waves), `bbf0cc5` (adopt the module and restore wanted
  saves). Verified: `crimes_escalate_through_the_star_thresholds`
  (`wanted.rs:939`), `escape_decays_the_level_after_the_evasion_delay` (`:1079`),
  `no_escalation_while_hidden` (`:1121`),
  `waves_spawn_and_despawn_in_deterministic_order` (`:1156`),
  `a_live_snapshot_round_trips_bit_exactly` (`:1384`). Remainder: the mission's
  scripted escalation still exists, but the module is now the authority adopted
  by the app (`free_roam_starts_with_the_live_wanted_and_ambient_systems`,
  `app.rs:6244`).
- **W24-11 `mission-lib` (M).** Landed: `9d8d33d` (`prologue/src/missions/mod.rs` new, `lib.rs`), `eaf6eac` (factories, run seek, objective
  metadata), `de19114` (hooks paired per attempt), `53adc16` (registry). Verified: `a_two_objective_mission_runs_to_completion`
  (`missions/mod.rs:1090`), `a_two_objective_mission_runs_to_failure` (`:1139`),
  `the_heist_definition_matches_the_hard_coded_stage_machine` (`:1611`),
  `the_heist_definition_tracks_a_full_run_to_a_pass` (`:1670`),
  `a_checkpoint_retry_pairs_enter_and_exit_per_attempt` (`:1191`). No remainder
  documented.
- **W24-12 `vehicle-catalog` (M).** Landed: `cccc2d8` (`prologue/src/vehicles.rs`: archetype rows, wheel/mesh bindings, spawn markers), `2ea13bb` (wheels drawn at the exact chassis radius from a radius-keyed cache).
  Verified: `catalog_lists_every_archetype_once` (`vehicles.rs:3465`),
  `catalog_spawn_markers_cover_every_drivable_archetype` (`:3488`),
  `sedan_handling_row_maps_to_the_solver` (`:3586`),
  `van_handling_row_maps_to_the_solver` (`:3602`),
  `bike_handling_row_maps_to_the_solver` (`:3617`),
  `sedan_drives_brakes_and_turns` (`:3639`), `van_drives_brakes_and_turns`
  (`:3645`), `bike_drives_brakes_and_turns` (`:3651`), `train_stays_a_prop`
  (`:3522`). Documented limit in the tree: the bike is a pinned two-wheel
  approximation (`the_bike_is_a_pinned_two_wheel_approximation`, `:3735`).
- **W24-13 `clip-bank` (M).** Landed: `8f47af4` (`prologue/src/assets.rs`:
  documented ped clip bank per role, morph/viseme wiring), `2395519` (asset loader
  retains glTF morph-target names; `assets.rs`), `4b0ce8e` (assets test skip
  policy). Verified: `ped_bank_covers_every_machine_state_for_both_roles`
  (`assets.rs:3210`), `shipped_bank_resolves_every_machine_state_for_player_and_cop`
  (`:3583`), `complete_ped_bank_synthesises_the_missing_idle_from_walk`
  (`:3296`, the wave-23 idle-fallback pin),
  `morph_weight_channels_are_wired_as_morph_and_viseme_tracks` (`:3435`),
  `named_morph_targets_name_tracks_and_bind_visemes` (`:3459`). No remainder
  documented.
- **W24-14 `ambient-life` (M).** Landed: `2e10875` (`prologue/src/ambient.rs` new), `af67f96` (ambient smoke report), `de19114` (cap ambient
  lane subdivision), `bbf0cc5` (restore ambient saves). Verified:
  `a_minute_of_headless_simulation_keeps_the_crowd_alive_and_clean`
  (`ambient.rs:1487`), `everything_despawns_beyond_the_radius` (`:1571`),
  `gunfire_panics_pedestrians_and_stops_traffic` (`:1852`),
  `a_smoke_run_draws_pedestrians_and_traffic` (`:1676`). Cross-scope: the smoke
  report itself is in `prologue/src/smoke.rs` (`af67f96`), not this package's file.
- **W24-15 `weapon-catalog` (M).** Landed: `2e10875` (`prologue/src/weapons.rs`), `992c943` (one documented policy at every weapon boundary).
  Verified: `class_catalog_is_complete_indexed_and_finite` (`weapons.rs:4258`),
  `every_class_fires_with_its_fire_mode_and_ammo_policy` (`:4361`),
  `every_class_reloads_or_documents_a_no_reload` (`:4412`),
  `every_class_switches_in_the_loadout_and_keeps_its_state` (`:4454`),
  `blast_is_deterministic_and_respects_walls_falloff_and_bounds` (`:4723`); the
  mission's scripted weapon path still runs
  (`the_mission_ticks_every_inventory_weapon`, `mission.rs:5218`).

### Wave 3 - game modules II (W24-16 … W24-23)

- **W24-16 `actor-ai` (L).** Landed: `0bf379f` (`prologue/src/actors.rs`:
  navigated cops, wanted waves, gangs, civilians). Verified:
  `a_cop_routes_around_a_wall_to_the_player` (`actors.rs:3025`),
  `civilians_flee_gunfire_and_call_the_police` (`:3262`),
  `gangsters_fight_the_cops` (`:3310`),
  `wanted_waves_spawn_a_deterministic_cop_response` (`:3220`), plus the existing
  cover pin `cover_selection_prefers_the_better_collider` (`:2410`). No remainder
  documented.
- **W24-17 `audio-director` (M).** Landed: `3832de3` (`prologue/src/audio.rs`: music/ambience director, streaming beds, stingers, subtitles). Verified:
  `music_state_transitions_crossfade_without_clicks` (`audio.rs:2981`),
  `a_dialogue_line_emits_a_subtitle_and_stops_at_its_end` (`:3131`),
  `the_radio_bed_still_plays_under_the_director` (`:3304`),
  `ambient_beds_follow_the_scene_without_clicks` (`:3339`),
  `a_long_wav_streams_with_bounded_residency` (`:3075`). No remainder documented.
- **W24-18 `hud-map` (M).** Landed: `2e10875` (`prologue/src/hud.rs`: the
  full map screen), `4133f9f` (content-mission marker). Verified:
  `map_screen_rect_and_layout_are_pinned_at_the_development_size` (`hud.rs:4183`),
  `map_markers_always_land_inside_the_map_rect` (`:4260`),
  `map_waypoint_round_trips_to_world_space` (`:4345`),
  `map_zoom_policy_is_one_rule` (`:4396`),
  `minimap_blips_clamp_to_the_rim_and_keep_their_bearing` (`:3884`). No remainder
  documented.
- **W24-19 `menu-flows` (M).** Landed: `d244b2a` (`prologue/src/menu.rs`:
  main menu, mission select, map, save slots, settings pages). Verified:
  `navigation_walks_every_page_and_keeps_fit_or_refuse` (`menu.rs:4364`),
  `main_menu_routes_every_entry` (`:4456`),
  `mission_select_starts_unlocked_missions_and_refuses_locked_or_empty` (`:4541`),
  `save_and_load_round_trip_through_the_menu` (`:4627`),
  `map_screen_sets_a_waypoint_and_sanitises_zoom_and_positions` (`:4568`),
  `pad_edges_navigate_like_the_keyboard` (`:4862`). No remainder documented.
- **W24-20 `render-scale` (M).** Landed: `07a726f` (`prologue/src/render.rs`:
  cull, LOD, stream, instance), `ef51d04` (stream requests drive static
  batches), `795fd7b` (`crates/render/src/gpu_deferred.rs`, `render.rs`:
  instanced G-buffer and shadow passes), `60866c2` (`render.rs`: water clock,
  TAA reset), `6307f08` (`render.rs`: stream draw bookkeeping). Verified:
  `district_crowd_submits_in_batches_not_per_object` (`render.rs:6581`),
  `district_culling_rejects_objects_behind_the_camera` (`:6660`),
  `district_reference_frame_at_1280x720_stays_within_tolerance` (`:6758`),
  `district_streaming_draws_only_resident_chunks` (`:6822`),
  `instanced_district_shader_consumes_the_instance_matrix` (`:7046`),
  `deferred_district_submits_one_instanced_draw_per_batch` (`:5743`). Measured,
  committed and **not re-run here**: `BENCHMARKS.md` §8 - 10,000 objects, 6/8
  chunks resident: 2,540 visible, 4,963 culled, 36 batches, 3,555 tris;
  per-object submission would be 2,540 draws / 30,480 tris at LOD 0. Scaling rows
  (1k/10k/50k objects) give 29/36/36 batches. Timings are best-of-3 on a shared
  host and move between runs; the counters are asserted.
- **W24-21 `netplay-client` (L).** Landed: `5c6a66b` (`prologue/src/netplay.rs`: input protocol, prediction, interpolation), `7814d42` (join
  connects to an empty world through a bounded probe), `af67f96` (`netplay.rs`: authenticated session path). Verified:
  `prediction_converges_to_the_host_authority_under_latency` (`netplay.rs:3676`),
  `the_join_replicates_the_hosts_player_cop_and_vehicle` (`:3715`),
  `remote_entities_interpolate_between_snapshots` (`:3741`),
  `a_dropped_input_packet_does_not_desync` (`:3555`),
  `the_authenticated_pair_establishes_and_replicates` (`:4048`),
  `a_forged_transport_header_is_rejected_before_netplay_state_changes` (`:4083`),
  `a_rehandshake_rotates_the_header_keys` (`:4145`). The integration targets
  `prologue/tests/netplay_session_tests.rs` (3 pass) and
  `prologue/tests/netplay_tests.rs` (3 pass) are in the gate. Cross-scope:
  `fae4f73` (session over the reliable channel, header-key lifecycle) is in
  `crates/net`, not this package's file.
- **W24-22 `mission-rewrite` (L).** Landed: `86bf540` (`prologue/src/mission.rs`, `mission_tests.rs`: the heist runs through a director and a second
  mission is registered), `b72d676`, `2a9c3ae` (shot statistics
  through the checkpoint), `1317aba` (content missions registered and
  restored by id and objective), `2243df1` (one documented mission-id rule).
  Verified: `the_live_director_registers_the_content_missions_at_start`
  (`mission.rs:5770`), `a_content_mission_started_by_id_owns_the_objective_line`
  (`:5801`), `a_content_mission_restores_by_id_and_objective_through_seek`
  (`:5840`), `a_heist_checkpoint_still_restores_its_stage_and_run` (`:6036`),
  `stage_indices_round_trip_through_the_save_encoding` (`:5900`). **Not claimed:**
  the 11-stage smoke in the real binary
  (`the_full_mission_passes_in_the_real_binary`, `prologue/tests/smoke_render.rs:117`)
  is `#[ignore]`d in the gate (requires a GPU and a desktop session), so its pass
  is not a result of this wave's gate.
- **W24-23 `district-content` (L).** Landed: `6d33dc7`
  (`prologue/tools/blender/build_district.py` new, `docs/LEVEL_AUTHORING.md` new); later doc edits in `b72d676` and
  `6307f08`. **Landed; per-package verification not reconstructable from the
  tree.** The generated district (`prologue/assets/generated/district/`) is
  gitignored (`.gitignore:14`), so it is a local artifact, not in the tree. The
  doc records a throwaway copy of two tests run during authoring
  (`docs/LEVEL_AUTHORING.md:257-259`): `cargo test -p ferge-prologue --test
  tmp_w24_23_district` → 2 passed, 2,807 walk samples from the bank to
  `z = -685`. The permanent pins it names belong to another file
  (`LEVEL_AUTHORING.md:247`); the traversal pin was later added elsewhere as
  `the_generated_district_is_walkable_along_its_graphs`
  (`prologue/tests/level_tests.rs:921`, `366371c`, hardened by `bb6d95f`), and it
  depends on the gitignored district (it fails with a named reason, or prints a
  skip under `FERGE_ALLOW_MISSING_ASSETS`, when the artifact is absent).

### Wave 4 - integration (W24-24 … W24-26)

- **W24-24 `app-wiring` (L).** Landed: `374792f` (`prologue/src/app.rs`, `prologue/src/main.rs`: one fixed system order, per-module flags, UI shell,
  authenticated netplay), `b72d676` (`app.rs`), `60866c2` (`app.rs`),
  `2a9c3ae` (`app.rs`), `4133f9f` (`app.rs`), `5f55b63` (`app.rs`:
  stream requests drained inside the stream system), `2243df1` (`app.rs`),
  `bbf0cc5` (`app.rs`: adopt the world modules). Verified:
  `the_system_order_is_the_documented_one` (`app.rs:6057`),
  `every_module_flag_defaults_on_and_filters_without_reordering` (`:6080`),
  `the_schedule_runner_visits_exactly_the_scheduled_systems` (`:6111`),
  `only_hud_and_netplay_run_while_paused` (`:6150`),
  `module_flags_default_on_and_can_be_bisected` (`main.rs:352`), and a flag-off
  world run `disabled_modules_are_absent_and_the_world_still_runs`
  (`free_roam.rs:1477`). **Not claimed:** the DoD's "full smoke run with all flags
  on and with each flag off" is not visible as one test in the tree; the
  full-mission smoke is the ignored GPU test above. Cross-scope: six of these
  commits also carry W24-22/W24-28/W24-10 hunks (see §"Shared commits").
- **W24-25 `ui-shell` (M).** Landed: `af67f96` (`prologue/src/ui.rs`: screen
  stack, focus, notifications, transitions), `7dea46c` (skip the 2D pass on
  a degenerate viewport). Verified:
  `screen_stack_pushes_and_pops_every_screen_and_keeps_focus` (`ui.rs:5165`),
  `shell_draws_hud_then_screen_then_notifications_then_transition` (`:5414`),
  `shell_map_screen_round_trips_a_waypoint_through_the_map_layout` (`:5455`),
  `pause_layout_at_1280x720_is_byte_identical` (`:7027`),
  `pause_menu_scrolls_instead_of_clipping_on_a_small_window` (`:7107`). No
  remainder documented.
- **W24-26 `save-progression` (M).** Landed: `1773fad`
  (`crates/gameplay/src/save.rs`: v2 payload with progression fields and a
  pinned v1 migration). Verified:
  `a_v1_save_migrates_every_v2_field_to_its_default` (`save.rs:1303`),
  `a_v2_round_trip_preserves_every_field` (`:1350`),
  `the_v2_payload_layout_is_pinned` (`:1376`),
  `a_corrupted_v2_checksum_is_rejected` (`:1390`),
  `truncation_at_every_offset_is_a_typed_error` (`:1052`). Cross-scope: the
  Prologue side of the same payload (checkpoint and shot statistics) is W24-22 /
  W24-24 (`2a9c3ae`, `2243df1`).

### Wave 5 - product content (W24-27 … W24-30)

- **W24-27 `mission-content` (M).** Landed: `53adc16`
  (`prologue/src/missions/chase.rs`, `stealth.rs`, `common.rs`,
  `mod.rs`), on the library commits shared with W24-11 (`9d8d33d`,
  `eaf6eac`, `de19114`). Verified: `the_chase_completes_in_a_scripted_run`
  (`chase.rs:350`), `the_chase_fails_when_the_target_escapes` (`:434`),
  `the_chase_fails_when_the_suv_is_wrecked` (`:445`),
  `the_stealth_mission_completes_in_a_scripted_run` (`stealth.rs:313`),
  `the_ambush_fails_when_the_player_is_killed` (`:426`),
  `the_content_registry_exposes_both_missions_by_id` (`missions/mod.rs:1806`).
  No remainder documented.
- **W24-28 `free-roam` (M).** Landed: `eeb4bf6` (`prologue/src/free_roam.rs` new, `lib.rs`), `2243df1`, `bbf0cc5`. Verified:
  `a_fresh_world_starts_in_free_roam_without_a_mission` (`free_roam.rs:1062`),
  `smoke_run_free_roam_crime_escape_vehicle_and_mission` (`:1077`),
  `waypoints_round_trip_through_the_save_payload` (`:1279`),
  `the_world_state_round_trips_through_a_save_payload` (`:1544`). No remainder
  documented.
- **W24-29 `side-activities` (S).** Landed: `585b2fe`
  (`prologue/src/activities/mod.rs` new, `lib.rs`). Verified:
  `the_street_race_starts_completes_rewards_and_repeats` (`activities/mod.rs:679`),
  `the_courier_run_starts_completes_rewards_and_repeats` (`:737`),
  `an_abandoned_activity_pays_nothing_and_can_be_started_again` (`:899`),
  `a_reward_that_overflows_saturates_at_the_cash_ceiling` (`:866`). No remainder
  documented.
- **W24-30 `interiors-and-doors` (M).** Landed: `c71f69e`
  (`prologue/src/interiors.rs` new, `prologue/src/level_data.rs`), the
  shared `level_data` commits `4876f29`, `366371c` and `bf66977` (W24-07), and the
  test-policy commits `bb6d95f` (`interiors.rs`, `level_tests.rs`) and
  `4b0ce8e`. Verified: `entering_each_interior_swaps_the_streamed_sectors`
  (`interiors.rs:581`), `a_door_opening_updates_the_nav_grid` (`:724`),
  `a_smoke_run_walks_into_the_shop_and_back_out` (`:777`); end to end in the app:
  `entering_an_interior_swaps_the_streamed_sectors` (`app.rs:6383`),
  `opening_an_interior_door_updates_the_nav_grid` (`app.rs:6479`); manifest
  validation: `a_district_with_interiors_loads_them_with_resolved_doors`
  (`level_data.rs:2669`), `a_door_naming_a_non_door_collider_is_rejected`
  (`:2786`). Remainder: how much interior content gets authored is the owner's
  map-source decision (triage §4.1), not a package task.

---

## Shared commits and cross-scope seams

Git cannot split a commit by package. These commits touch the owned files of more
than one package, so the per-package entries above cite them once each and the
hunk-level split is the Lead's batch, not something this record can measure:

| Commit | Packages whose files it touches |
| --- | --- |
| `2e10875` | W24-03, W24-08, W24-14, W24-15, W24-18 |
| `af67f96` | W24-07, W24-14, W24-21, W24-25 |
| `de19114` | W24-11, W24-14, W24-27 |
| `b72d676` | W24-22, W24-23, W24-24 |
| `4133f9f` | W24-18, W24-24 |
| `2a9c3ae` | W24-22, W24-24 |
| `60866c2` | W24-20, W24-24 |
| `2243df1` | W24-22, W24-24, W24-28 |
| `bbf0cc5` | W24-10, W24-14, W24-24, W24-28 |
| `53adc16` | W24-11, W24-27 |
| `eaf6eac` | W24-11, W24-27 |
| `9d8d33d` | W24-11, W24-27 |
| `4876f29`, `366371c`, `bf66977`, `c71f69e` | W24-07, W24-30 |
| `4b0ce8e` | W24-07, W24-13, W24-30 |
| `6307f08` | W24-07, W24-20 |

Other cross-scope seams recorded in the entries above:

- `prologue/src/collision.rs` (`63fa1e1`, resident-sector collision queries) is
  consumed by W24-09 but owned elsewhere.
- `crates/net/src/session_transport.rs` (`fae4f73`) is consumed by W24-21 but
  owned elsewhere.
- `prologue/src/smoke.rs` (`af67f96`, ambient report) is W24-14's smoke evidence
  but not its file.
- `prologue/src/skinned.rs` (`ff6e11e`, GLB bind matrices through the skeleton's
  rigid path) has no W24 package row; it is wave work that no package in the
  triage owns.

---

## What is rejected or not claimed

- **No per-package counts.** `.swarm/wave23-results.md` has no W24 rows, so any
  "N pass" figure for a wave-24 package would be invented. None is given. The
  only count this record quotes is the workspace gate.
- **W24-23's DoD is not a merged verification.** Its permanent pin was outside
  its file scope; the only run is the throwaway documented in the authoring doc,
  and the generated district is not committed.
- **The 11-stage full-mission smoke is ignored** in the workspace gate (GPU and
  desktop session required). Its pass is not claimed.
- **No GPU parity result** is claimed for the wave: the two `smoke_render.rs`
  tests and `gpu_deferred_parity` in `src/bin/benchmark.rs` are ignored in the
  gate.
- **The triage's package sizes and dependency graph are planning estimates, not
  merge evidence.** The git history lands many packages in shared commits (table
  above), so the dispatch graph is not the merge graph.
- **No GTA V comparison is made anywhere**, consistent with the triage's §5 and
  the project's standing rule.

---

## Product decisions still owned by the owner

The ten decisions in the triage §4 are not technical tasks, and no decision on any
of them is recorded in the tree. They remain the owner's:

1. **Map source** - import and assemble GTA V's world, or author an original
   city. It decides whether W24-07/23/30 mean "extend the district" or "port a
   map", with legal and distribution consequences.
2. **Content scale** - campaign length, mission count, district count,
   activities.
3. **Multiplayer scope** - core product or side feature; if core, the
   server/authority/identity model and anti-cheat become a program and W24-21 is
   only a slice.
4. **Art direction** - procedural placeholders and a synthesised radio today;
   photoreal, stylised or asset-import-heavy changes every content package.
5. **Platform targets** - Windows-x64 + OpenGL is the only working combination;
   consoles and Linux/macOS are business and backend decisions.
6. **Audio and localisation** - original vs licensed music, voice acting,
   English-only vs Arabic in-game text (there is no localisation layer today).
7. **Tone and rating** - GTA-like mature content or a different tone.
8. **Scripting strategy** - keep the first-party synthetic VM or pursue real
   `.ysc` compatibility (blocked by the packed reference binaries).
9. **Performance target** - the project's own resolution, hardware floor and
   frame budget, since no comparison with GTA V is claimed.
10. **Legal posture** - read user-owned GTA files at runtime, or move to wholly
    original assets; this affects what the game can be distributed as.

---

## The full-workspace gate

At HEAD `582c4f3`:

- `cargo test --workspace --no-fail-fast -j 2` -> **4,008 passing, 0 failed,
  across 60 test targets** (15 ignored).
- `cargo clippy --workspace --all-targets -j 2 -- -D warnings` -> **clean**.

The summary is committed in `docs/ROADMAP.md:540-546` (`582c4f3`); the raw logs
are local (`.swarm/final_gate_test2.log`, `.swarm/final_gate_clippy.log`). The
first run of the same command (`.swarm/final_gate_test.log`) had 4,007 passing and
one failure, `async_streamer::tests::bounded_capacity_rejects_until_space_is_available`
(`crates/asset/src/async_streamer.rs:1218`, "accepted read"); the ROADMAP records
it as a load-sensitive timeout that passes 5/5 alone and did not reproduce. The
second run is the result quoted above, and no other workspace-wide result is
claimed by this record.
