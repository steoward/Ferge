# Wave 27 GPU gate run (W27-18)

Recorded 2026-12-20 on the owner's desktop. This is the run W27-18 asked for: every
`#[ignore]` test at the run's HEAD, one at a time, with its real output.

## Run conditions

- **Date:** 2026-12-20, rows between 00:29 and 01:03 local time (+04:00).
- **GPU / driver:** Radeon RX 580 Series, driver `31.0.21924.61` (`Win32_VideoController`).
  OpenGL `4.6.0 Compatibility Profile Context 26.1.1.251211`, as the tests print it.
- **HEAD moved during the run** because the Lead commits other packages concurrently:
  `ee3102c` (00:28) -> `2bac2e7` (00:30) -> `6d41206` (00:32) -> `cab4651` (00:43)
  -> `5af194f` (00:51) -> `bdfda42` (01:01). Each row states the HEAD current when it
  ran. From 00:31:16 on, HEAD is written into the raw log header; the four runs before
  that (doc rows 3-6) have no header and their HEAD is reconstructed from the log file
  timestamp against the commit times.
- **Shared tree:** the working tree was shared with the other wave-27 packages, so their
  uncommitted work existed at some moments (for example `crates/platform/src/window.rs`
  early, `prologue/src/app.rs` and `crates/render/src/gpu_deferred.rs` mid-run). Two
  attempts were blocked by transient compile errors in those files and retried later;
  they are listed under "Blocked attempts" and only the successful retry is a row.
- **One at a time:** as `docs/reviews/gpu-gate-policy.md:145-147` requires, every row was
  invoked separately and sequentially, with `--ignored --exact <name> --nocapture`.
- **Attribution:** every number below is from this run's captured output. None was
  copied from a doc comment.
- **Raw logs:** `C:\Users\MOBPC\AppData\Local\Temp\opencode\w27gpu\` on the desktop. The
  blocks below are copied from them verbatim, starting at the test harness line (cargo
  build lines are not part of a test's output).

## Enumeration

At the final HEAD `bdfda42`, `git grep -n '#[ignore' HEAD -- '*.rs'` returns 23 matching
lines: 21 `#[ignore]` attributes plus 2 prose mentions (`crates/shader/tests/pipeline.rs:7`,
`prologue/tests/smoke_render.rs:4`). At the start of the run (`ee3102c`) there were 20
attributes; `cloth::tests::collider_index_before_after` was added by `f1b187a` while the
run was in progress, so it is row 2 below.

## Rows

### 1. `cloth::tests::collider_scan_before_after` - ow-physics lib

- **Command:** `cargo test -p ow-physics --lib --release -j 2 -- --ignored --exact cloth::tests::collider_scan_before_after --nocapture`
- **HEAD / date:** `6d41206` / 2026-12-20 00:34:55
- **Result:** pass

```text
running 1 test
  (8 colliders: 17/1024 particles touching a collider)
cloth (8 colliders): update 2713660 -> 3505998 ns (0.77x); collide 6823 -> 7080 ns (0.96x)
  (64 colliders: 42/1024 particles touching a collider)
cloth (64 colliders): update 3541166 -> 3251852 ns (1.09x); collide 47867 -> 50677 ns (0.94x)
test cloth::tests::collider_scan_before_after ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 155 filtered out; finished in 5.65s
```

### 2. `cloth::tests::collider_index_before_after` - ow-physics lib

- **Command:** `cargo test -p ow-physics --lib --release -j 2 -- --ignored --exact cloth::tests::collider_index_before_after --nocapture`
- **HEAD / date:** `bdfda42` / 2026-12-20 01:02:37
- **Result:** pass

```text
running 1 test
collider index: 75922 -> 33944 ns per collide (2.24x)
test cloth::tests::collider_index_before_after ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 159 filtered out; finished in 0.69s
```

### 3. `gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant --nocapture`
- **HEAD / date:** `ee3102c` / 2026-12-20 00:29:55
- **Result:** pass

```text
running 1 test
  [vehicle] ground-shadow parity (derived UBO vs Rust glUniform): MAE 0.00000 | p95 0.00000 | interior MAE 0.00000 | edge MAE 0.00000 (1037 px) | coverage rust 1946 px, hlsl 1946 px, missing 0, extra 0
  [character] ground-shadow parity (derived UBO vs Rust glUniform): MAE 0.00000 | p95 0.00000 | interior MAE 0.00000 | edge MAE 0.00000 (430 px) | coverage rust 495 px, hlsl 495 px, missing 0, extra 0
  [qualified glUniform, blocks unbound] ground-shadow parity: MAE 0.50793 | p95 0.95686 | coverage rust 1946 px, hlsl 0 px
  [qualified glUniform, blocks unbound] locations: model -1 view -1 proj -1 intensity -1 type -1
test gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.22s
```

### 4. `gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:30:14
- **Result:** pass

```text
running 1 test
  GL version: 4.6.0 Compatibility Profile Context 26.1.1.251211
  downsample parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 1024
  [blocks unbound] downsample vs Rust: MAE 43.830078 | differing pixels 1024 / 1024
test gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.20s
```

### 5. `gpu_deferred::tests::taa_resolves_jittered_frames` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::taa_resolves_jittered_frames --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:30:25
- **Result:** pass

```text
running 1 test
  [TAA] motion vectors: 4096 covered px agree with the camera reprojection (largest 0.419 px)
  [TAA] signed-position pin (59, 11): world (-4.0056,2.9349,-2.0000) stored (-4.0056,2.9349,-2.0000) | phase change 0.2607 | blend 0.1830
  [TAA] per-pixel error vs cycle average: max 0.116013 | p95 0.001194
  [TAA] cycle state at the last frame: 3758 px at full count of 3987 accumulated px
  [TAA] max error over full-count px: 0.001377
  [TAA] restart at frame 17: |mean - sample| before 0.2871 -> after 0.000000
  [TAA] four frames after the restart: count 4 | GPU vs CPU mirror 0.000342
test gpu_deferred::tests::taa_resolves_jittered_frames ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 2.95s
```

### 6. `gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:30:46
- **Result:** pass

```text
running 1 test
  [overlay crawl] 1681 px footprint: post mean 4.9409 max 92 || HDR mean 1.2208 max 40 (byte diff/frame, settled cycle)
  [overlay crawl] resolved centre: post Vec4 { x: 0.37109375, y: 0.3774414, z: 0.39013672, w: 1.0 } | HDR Vec4 { x: 0.1541748, y: 0.7548828, z: 0.23791504, w: 0.83984375 } | difference 0.3774
  [overlay crawl] HDR composite centre: (102, 174, 120)
  [overlay motion] 2 texels/frame, 24 moving + 24 parked frames, threshold 6: post peak 0 persistence 0 (0 never) || HDR peak 36 persistence 1 (0 never) (byte diff vs overlay-free background; sensitivity bound 18, persistence bound 4)
  [overlay motion] HDR max residual by frames since vacation: [36, 1]
test gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.62s
```

### 7. `gpu_deferred::tests::lighting_samples_the_point_shadow_cube` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::lighting_samples_the_point_shadow_cube --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:31:16
- **Result:** pass

```text
running 1 test
test gpu_deferred::tests::lighting_samples_the_point_shadow_cube ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.25s
```

### 8. `gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:31:27
- **Result:** pass

```text
running 1 test
[skinned shadow] gpu/software IoU 1.0000, depth max 0.000000 mean 0.00000001 over 309286 texels; bind-pose fit IoU 0.6728, bind-pose draw IoU 0.5942; posed extremity Vec3 { x: -3.4092412, y: 7.1720576, z: 0.0 } 3.172 outside the bind box, bind-pose fit loses 4/5 extremity samples
test gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.53s
```

### 9. `gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:31:34
- **Result:** pass

```text
running 1 test
[cascade] occluder depth | layer 0 0.7518 (floor 0.7518) | layer 1 0.3621 (floor 0.3810, expected 0.3621)
[cascade] far receiver 1.1155 -> 0.2009 | near receiver 1.0959 -> 1.0959
test gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 1.28s
```

### 10. `gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:31:40
- **Result:** pass

```text
running 1 test
test gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.23s
```

### 11. `gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:31:46
- **Result:** pass

```text
running 1 test
test gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.24s
```

### 12. `gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:31:54
- **Result:** pass

```text
running 1 test
test gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.24s
```

### 13. `gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:31:59
- **Result:** pass

```text
running 1 test
test gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.22s
```

### 14. `gpu_deferred::tests::supersampled_target_resolves_to_the_output_with_a_box_filter` - ow-render lib

- **Command:** `cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::supersampled_target_resolves_to_the_output_with_a_box_filter --nocapture`
- **HEAD / date:** `2bac2e7` / 2026-12-20 00:32:07
- **Result:** pass

```text
running 1 test
[SUPERSAMPLE] 2560x1440 -> 1280x720: max box error 1, nearest mean 31.75
test gpu_deferred::tests::supersampled_target_resolves_to_the_output_with_a_box_filter ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 0.88s
```

### 15. `rasterizer::tests::bench_rasterizer_640x480` - ow-render lib (release)

- **Command:** `cargo test -p ow-render --lib --release -j 2 -- --ignored --exact rasterizer::tests::bench_rasterizer_640x480 --nocapture`
- **HEAD / date:** `2bac2e7` at start (`6d41206` landed at 00:32:15 during the run) / 2026-12-20 00:32:14
- **Result:** pass

```text
running 1 test
bench 640x480: 9216 tris/frame (2 passes), 20.00 ms/frame parallel, 614400 fragments, 307200 passed
bench 640x480: 93.50 ms/frame serial
test rasterizer::tests::bench_rasterizer_640x480 ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 540 filtered out; finished in 1.37s
```

### 16. `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` - ferge-prologue lib

- **Command:** `cargo test -p ferge-prologue --lib -j 2 -- --ignored --exact render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass --nocapture`
- **HEAD / date:** `6d41206` / 2026-12-20 00:33:42
- **Result:** pass

```text
running 1 test
  GL version: 4.6.0 Compatibility Profile Context 26.1.1.251211
  ground-shadow pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | coverage rust 10919 px, hlsl 10919 px, missing 0, extra 0
test render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1319 filtered out; finished in 0.31s
```

### 17. `render::tests::deferred_district_submits_one_instanced_draw_per_batch` - ferge-prologue lib

- **Command:** `cargo test -p ferge-prologue --lib -j 2 -- --ignored --exact render::tests::deferred_district_submits_one_instanced_draw_per_batch --nocapture`
- **HEAD / date:** `cab4651` / 2026-12-20 00:47:46 (successful retry; see Blocked attempts)
- **Result:** pass

```text
running 1 test
test render::tests::deferred_district_submits_one_instanced_draw_per_batch ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1333 filtered out; finished in 0.28s
```

### 18. `render::tests::presenter_failure_covers_the_window_and_forward_path_refuses_supersampling` - ferge-prologue lib

- **Command:** `cargo test -p ferge-prologue --lib -j 2 -- --ignored --exact render::tests::presenter_failure_covers_the_window_and_forward_path_refuses_supersampling --nocapture`
- **HEAD / date:** `cab4651` / 2026-12-20 00:48:14
- **Result:** pass

```text
running 1 test
[RENDER] render scale 2.00 refused on the forward path, keeping 1.00: supersampling needs the GPU deferred composite
test render::tests::presenter_failure_covers_the_window_and_forward_path_refuses_supersampling ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1333 filtered out; finished in 0.32s
```

### 19. `the_game_renders_a_frame_with_geometry_in_it` - ferge-prologue smoke_render

- **Command:** `cargo test -p ferge-prologue --test smoke_render -j 2 -- --ignored --exact the_game_renders_a_frame_with_geometry_in_it --nocapture`
- **HEAD / date:** `cab4651` / 2026-12-20 00:48:30
- **Result:** pass - 56.78 s

```text
running 1 test
Ferge - Prologue 0.1.0 (Ludendorff 2004)
Controls: WASD move | mouse look | RMB aim | LMB fire | E interact/enter |
          F enter/exit vehicle | R reload (and retry on the fail screen) |
          Shift sprint | Space jump / handbrake | Esc pause menu
[GPU] ATI Technologies Inc. | Radeon RX 580 Series | OpenGL 4.6.0 Compatibility Profile Context 26.1.1.251211
[LEVEL] Loaded Blender-authored level from assets
[LEVEL] source: blender | batches: 8 | colliders: 71 | markers: 24 | triangles: 19106
[ASSETS] models: 12 real / 5 procedural | textures: 3 real / 0 procedural | skinned: 6
[ASSETS] GTA ped: 11 components, 31287 vertices, 227 bones
[ASSETS] model search path:
[ASSETS]   assets\generated
[ASSETS]   assets\local\models
[ASSETS]   ../game/assets\models
[AUDIO] audio: 10 of 10 sounds loaded from assets\audio (64 voices mixed)
[MISSION] stage -> ColdOpen
[SHOT] saved C:\Users\MOBPC\AppData\Local\Temp\ferge_prologue_render.bmp (1280x720)

[ASSETS] policeold1: replaced 2 non-finite UV components with zero (assets\local\models\policeold1.bin)

screenshot: 1280x720, 97.0% non-background, 1974 distinct colours
test the_game_renders_a_frame_with_geometry_in_it ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 56.78s
```

### 20. `the_full_mission_passes_in_the_real_binary` - ferge-prologue smoke_render

- **Command:** `cargo test -p ferge-prologue --test smoke_render -j 2 -- --ignored --exact the_full_mission_passes_in_the_real_binary --nocapture`
- **HEAD / date:** `cab4651` at start (`5af194f` landed at 00:51:16 during the run) / 2026-12-20 00:50:00
- **Result:** pass - 702.40 s; 3600 frames, wall 698.52 s

```text
running 1 test
test the_full_mission_passes_in_the_real_binary has been running for over 60 seconds
Ferge - Prologue 0.1.0 (Ludendorff 2004)
Controls: WASD move | mouse look | RMB aim | LMB fire | E interact/enter |
          F enter/exit vehicle | R reload (and retry on the fail screen) |
          Shift sprint | Space jump / handbrake | Esc pause menu
[GPU] ATI Technologies Inc. | Radeon RX 580 Series | OpenGL 4.6.0 Compatibility Profile Context 26.1.1.251211
[LEVEL] Loaded Blender-authored level from assets
[LEVEL] source: blender | batches: 8 | colliders: 71 | markers: 24 | triangles: 19106
[ASSETS] models: 12 real / 5 procedural | textures: 3 real / 0 procedural | skinned: 6
[ASSETS] GTA ped: 11 components, 31287 vertices, 227 bones
[ASSETS] model search path:
[ASSETS]   assets\generated
[ASSETS]   assets\local\models
[ASSETS]   ../game/assets\models
[AUDIO] audio: 10 of 10 sounds loaded from assets\audio (64 voices mixed)
[MISSION] stage -> ColdOpen
[MISSION] stage -> FollowTrevor
[MISSION] stage -> HostageControl
[MISSION] stage -> PlantC4
[MISSION] stage -> BlowVault
[MISSION] stage -> CollectCash
[MISSION] stage -> PoliceArrival
[MISSION] script beat ended (wanted 4)
[MISSION] stage -> StreetShootout
[MISSION] stage -> Getaway
[MISSION] stage -> TrainCrossing
[MISSION] stage -> Passed
[SMOKE] frames=3600 wall=698.52s sim=55.9s stage=Some(Passed) cash=$179000 kills=8 acc=96% peds=12 vehicles=4 world=Some(FreeRoam) wanted_peak=1 activities=0 interiors=0
[SMOKE] stages: [ColdOpen, FollowTrevor, HostageControl, PlantC4, BlowVault, CollectCash, PoliceArrival, StreetShootout, Getaway, TrainCrossing, Passed]
[SMOKE] PASS

test the_full_mission_passes_in_the_real_binary ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 702.40s
```

### 21. `gpu_deferred_parity` - ferge benchmark bin

- **Command:** `cargo test -p ferge --bin benchmark -j 2 -- --ignored --exact gpu_deferred_parity --nocapture`
- **HEAD / date:** `6d41206` / 2026-12-20 00:35:40
- **Result:** pass - 168.16 s

```text
running 1 test

============================================================
  BENCHMARK: Deferred Render Pipeline - GPU (ow-render / OpenGL)
============================================================
  640x480 deferred (81 objects):   29.76 ms/frame |       34 FPS
  640x480 x4 cascades       :   54.26 ms/frame | +24.50 ms vs single map (separate metric)
  centre pixel RGBA           : [164, 162, 165, 255]
  lighting parity (GPU vs software): MAE 0.0001 over 104402 covered pixels | p95 0.0004 p99 0.0005
  coverage: software 104402 px | gpu 104402 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  max diff 0.4908 at (283, 264): software (0.5866,0.5016,0.4929) gpu (0.0958,0.1088,0.1346)
  gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.9000148, y: 0.5, z: 2.7707114, w: 1.0 } depth=0.9907
  gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.9, y: 0.49993667, z: 2.770575, w: 1.0 }
  interior MAE 0.0001 (72266 px) | edge MAE 0.0001 (31837 px) | interior max diff 0.0010 at (428, 238)
  diff histogram: <0.02 104101 | <0.05 0 | <0.1 0 | <0.2 0 | >=0.2 2
  surface-identity excluded: 9 px (corner: G-buffer normal dot < 0.9, positions agree)
  geometry mismatch (sampled grid): 0/418 pixels differ by >0.1 m

  -- TAA-enabled parity variant --
  [TAA] first enabled frame vs lighting: max diff 0.000000
  [TAA] moving-camera history blend vs single frame: max diff 0.384277
  [TAA] static-camera convergence: mean diff 0.003545 | max diff 1.000000
  [TAA] settled vs single jittered frame: max diff 0.380859
  [TAA] reset_taa_history frame vs lighting: max diff 0.000000
  [TAA] camera-cut frame vs lighting: max diff 0.000000
  [TAA] non-finite pixels in every resolved readback: 0
  [TAA] supersampled reference: uniform mean of 16 jitter phases | last phase 15 matches the GPU's last frame
  [TAA] against the old point-sampled reference: MAE 0.0088
  [TAA resolved (supersampled reference)] lighting parity (GPU vs software): MAE 0.0013 over 91117 covered pixels | p95 0.0059 p99 0.0186
  [TAA resolved (supersampled reference)] coverage: software 91117 px | gpu 91117 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [TAA resolved (supersampled reference)] max diff 0.4173 at (284, 257): software (0.5212,0.4616,0.4646) gpu (0.1039,0.1181,0.1456)
  [TAA resolved (supersampled reference)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.90000004, y: 0.47521695, z: 2.3156605, w: 1.0 } depth=0.9911
  [TAA resolved (supersampled reference)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.9, y: 0.4751476, z: 2.3155296, w: 1.0 }
  [TAA resolved (supersampled reference)] interior MAE 0.0009 (69386 px) | edge MAE 0.0028 (21445 px) | interior max diff 0.0202 at (161, 274)
  [TAA resolved (supersampled reference)] diff histogram: <0.02 90358 | <0.05 297 | <0.1 123 | <0.2 46 | >=0.2 7
  [TAA resolved (supersampled reference)] surface-identity excluded: 0 px (corner: G-buffer normal dot < 0.9, positions agree)
  [TAA resolved (supersampled reference)] geometry mismatch (sampled grid): 0/418 pixels differ by >0.1 m
  [TAA] temporal exclusion: 13243 of 104074 covered px (12.7%) excluded (coverage < 1 across the cycle or position jump > 0.1 m)
  [TAA] asserted bounds: MAE 0.0013 < 0.02 | p95 0.0059 < 0.08 | edge MAE 0.0028 < 0.03 | interior MAE 0.0009 < 0.005 | interior max 0.0202 < 0.15
  [TAA] failures() checks: none
  [TAA] vs supersampled over 104364 covered px: TAA MAE 0.0050 | single jittered frame MAE 0.0087 | ratio 1.73x
  [TAA] history blend rate: negative coords 19506/68302 = 0.286 | positive 10946/36062 = 0.304

  -- TAA resolve diagnostic (CPU replay of the real GPU buffers) --
  [TAA diag] replay vs GPU history: mean 0.001180 max 0.415894 (resolve half must reproduce the GPU)
  [TAA diag] single jittered frame MAE 0.0087 | uniform 16-phase GPU mean MAE 0.0001 | actual TAA MAE 0.0050
  [TAA diag] single frame split by temporal exclusion: stable 0.0044 (91117 px) | excluded-by-identity 0.0379 (13247 px) | smooth 0.0010 (95934 px) | lighting-edge 0.0958 (8430 px)
  [TAA diag] resolve (velocity+clamp+reject, GPU) MAE 0.0046 (interior 0.0006 edge 0.0194 stable 0.0010 excluded 0.0292 smooth 0.0009 lighting-edge 0.0468) | vs single better 37371 worse 14386 | sampled  97.9% rejected   2.1% | clamp  10.1% D 0.00880 | half D 0.000009 | v-rejected   0.0%
  [TAA diag] old resolve (position+clamp+reject)  MAE 0.0124 (interior 0.0059 edge 0.0362 stable 0.0086 excluded 0.0382 smooth 0.0075 lighting-edge 0.0676) | vs single better 14419 worse 47257 | sampled  97.9% rejected   2.1% | clamp  31.5% D 0.01227 | half D 0.000010 | v-rejected   0.0%
  [TAA diag] clamp only                           MAE 0.0118 (interior 0.0062 edge 0.0330 stable 0.0095 excluded 0.0281 smooth 0.0087 lighting-edge 0.0475) | vs single better 14633 worse 49253 | sampled 100.0% rejected   0.0% | clamp  30.8% D 0.01420 | half D 0.000011 | v-rejected   0.0%
  [TAA diag] ema (no clamp/reject)                MAE 0.0446 (interior 0.0382 edge 0.0681 stable 0.0415 excluded 0.0656 smooth 0.0434 lighting-edge 0.0581) | vs single better 6026 worse 96031 | sampled 100.0% rejected   0.0% | clamp   0.0% D 0.00000 | half D 0.000012 | v-rejected   0.0%
  [TAA diag] velocity reproject, clamp only       MAE 0.0118 (interior 0.0062 edge 0.0330 stable 0.0095 excluded 0.0281 smooth 0.0087 lighting-edge 0.0475) | vs single better 14636 worse 49251 | sampled 100.0% rejected   0.0% | clamp  30.8% D 0.01419 | half D 0.000011 | v-rejected   0.0%
  [TAA diag] velocity+clamp+reject, catmull-rom   MAE 0.0230 (interior 0.0113 edge 0.0663 stable 0.0169 excluded 0.0653 smooth 0.0147 lighting-edge 0.1175) | vs single better 10526 worse 53455 | sampled  97.9% rejected   2.1% | clamp  80.1% D 0.02573 | half D 0.000010 | v-rejected   0.0%
  [TAA diag] cycle, reject, no clamp              MAE 0.0046 (interior 0.0006 edge 0.0194 stable 0.0010 excluded 0.0292 smooth 0.0009 lighting-edge 0.0468) | vs single better 37363 worse 15233 | sampled  97.9% rejected   2.1% | clamp   0.0% D 0.00000 | half D 0.000010 | v-rejected   0.0%
  [TAA diag] single jittered frame MAE 0.0087
  [TAA diag] single-frame MAE per phase: min 0.0066 mean 0.0080 max 0.0098 | phase 15 0.0087
  [TAA diag] position distance at reprojected pixels: p50 0.0159 p90 0.0447 p99 0.4736 max 3.3061 m | 7323 invalid previous (0.44% of 1672865)
  [TAA diag] phase weights: 0.0322..0.1116 (3.47x) | mean jitter weighted (-0.028,-0.028) vs uniform (-0.029,-0.037) -> 0.009 px bias

  -- object motion vectors --
  [object motion] previous transform: 50176 covered px agree with the CPU reprojection (largest 0.002 px)
  [object motion] no previous transform: largest camera-only vector 0.0022 px (static camera)
  [object motion] TAA kept history on 3731/110026 moving-object px (worst clamp escape 0.00000)
  [object motion] without the previous transform TAA blended 0 of the same px (0 px hold a running mean)
  [object motion] after the object leaves: 0/110026 ghosted px (worst 0.00000)
  [object motion] vs supersampled over 110224 px: TAA MAE 0.0008 | single jittered frame MAE 0.0004 | same-phase single MAE 0.0002

  -- bone motion vectors --
  [bone motion] previous palette: 51846 covered px agree with the CPU skinning (largest 0.002 px)
  [bone motion] TAA kept history on 4655/64211 animated px (0 px hold a running mean)
  [bone motion] without the previous palette TAA blended 0 of the same px (0 px hold a running mean)
  [bone motion] pose snapped back: 56612 vacated px, 0 ghosted
  [bone motion] vs supersampled over 63856 px: TAA MAE 0.0012 | single jittered frame MAE 0.0009 | untracked TAA MAE 0.0009
  [bone motion] after the snap-back and 32 rest frames over 42642 px: TAA MAE 0.0002 | single jittered frame MAE 0.0005
  [bone motion] claimed previous pose that never happened: 0 of 43264 px blended
  [bone motion] unchanged pose: 43056/43264 covered px hold a cycle mean (42642 at full count) | plain static object 43056 | MAE over 42642 px: TAA 0.0002 vs plain 0.0002 vs one jittered frame 0.0002

  -- instanced motion vectors --
  [instanced motion] previous transforms: 65542 covered px agree with the CPU reprojection (largest 0.003 px, 0 unattributed)
  [instanced motion] no previous slice: largest camera-only vector 0.0026 px (static camera)
  [instanced motion] TAA kept history on 8165/74569 moving-instance px
  [instanced motion] mismatched previous slice: TAA blended 0 of the same px (0 px hold a running mean)
  [instanced motion] claimed previous pose that never happened: 0 of 74569 px blended
test gpu_deferred_parity has been running for over 60 seconds
  [instanced motion] vs supersampled over 85863 px: TAA MAE 0.0018 | single jittered frame MAE 0.0015 | mismatched-slice TAA MAE 0.0014
  cube depth at Vec3 { x: 2.8, y: 0.5, z: 0.0 }: gpu 0.9790 software Some(0.978903) (face 5, px 136, py 21)
  [cube probe] face 0: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 1: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 2: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 3: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 4: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 5: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [textured + normal map] lighting parity (GPU vs software): MAE 0.0000 over 265920 covered pixels | p95 0.0001 p99 0.0001
  [textured + normal map] coverage: software 265920 px | gpu 265920 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [textured + normal map] max diff 0.0001 at (43, 468): software (0.0288,0.0422,0.0631) gpu (0.0288,0.0422,0.0630)
  [textured + normal map] gbuffer software albedo=Vec4 { x: 0.21951973, y: 0.32503697, z: 0.45907992, w: 0.5 } normal=Vec4 { x: 0.26174906, y: -0.16203508, z: 0.9514368, w: 0.0 } world=Vec4 { x: 3.9909341, y: -3.2981129, z: 0.0, w: 1.0 } depth=0.9838
  [textured + normal map] gbuffer gpu      albedo=Vec4 { x: 0.21960784, y: 0.3254902, z: 0.45882353, w: 0.5019608 } normal=Vec4 { x: 0.26171875, y: -0.1619873, z: 0.9511719, w: 0.0 } world=Vec4 { x: 3.9909225, y: -3.2981043, z: 0.0, w: 1.0 }
  [textured + normal map] interior MAE 0.0000 (261800 px) | edge MAE 0.0000 (1904 px) | interior max diff 0.0001 at (347, 6)
  [textured + normal map] diff histogram: <0.02 263704 | <0.05 0 | <0.1 0 | <0.2 0 | >=0.2 0
  [textured + normal map] surface-identity excluded: 0 px (corner: G-buffer normal dot < 0.9, positions agree)
  [textured + normal map] geometry mismatch (sampled grid): 0/986 pixels differ by >0.1 m
  [non-uniform scale] lighting parity (GPU vs software): MAE 0.0001 over 34718 covered pixels | p95 0.0003 p99 0.0017
  [non-uniform scale] coverage: software 34718 px | gpu 34718 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [non-uniform scale] max diff 0.0031 at (315, 220): software (0.5994,0.6131,0.6394) gpu (0.5967,0.6104,0.6362)
  [non-uniform scale] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.45 } normal=Vec4 { x: 0.2435776, y: 0.55902946, z: 0.79256296, w: 0.1 } world=Vec4 { x: 0.06757837, y: 0.63737833, z: 1.8103204, w: 1.0 } depth=0.9845
  [non-uniform scale] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.4509804 } normal=Vec4 { x: 0.24353027, y: 0.55859375, z: 0.79248047, w: 0.099975586 } world=Vec4 { x: 0.06757617, y: 0.63739604, z: 1.8103073, w: 1.0 }
  [non-uniform scale] interior MAE 0.0001 (25441 px) | edge MAE 0.0001 (9277 px) | interior max diff 0.0030 at (316, 218)
  [non-uniform scale] diff histogram: <0.02 34718 | <0.05 0 | <0.1 0 | <0.2 0 | >=0.2 0
  [non-uniform scale] surface-identity excluded: 0 px (corner: G-buffer normal dot < 0.9, positions agree)
  [non-uniform scale] geometry mismatch (sampled grid): 0/136 pixels differ by >0.1 m
  [concave SSAO corner] software SSAO darkening: mean 0.0003 | max 0.1435
  [concave SSAO corner] lighting parity (GPU vs software): MAE 0.0001 over 254577 covered pixels | p95 0.0005 p99 0.0006
  [concave SSAO corner] coverage: software 254577 px | gpu 254577 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [concave SSAO corner] max diff 0.3021 at (499, 89): software (0.1852,0.1778,0.1767) gpu (0.4229,0.4417,0.4788)
  [concave SSAO corner] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.4999998, y: 2.4999886, z: 1.7532299, w: 1.0 } depth=0.9857
  [concave SSAO corner] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.5000143, y: 2.5, z: 1.7532582, w: 1.0 }
  [concave SSAO corner] interior MAE 0.0001 (242912 px) | edge MAE 0.0002 (8829 px) | interior max diff 0.0693 at (233, 384)
  [concave SSAO corner] diff histogram: <0.02 251735 | <0.05 4 | <0.1 1 | <0.2 1 | >=0.2 0
  [concave SSAO corner] surface-identity excluded: 4 px (corner: G-buffer normal dot < 0.9, positions agree)
  [concave SSAO corner] geometry mismatch (sampled grid): 0/932 pixels differ by >0.1 m
  [second casting light] shadow owners: point 1, spot 1 (index 0 has cast_shadows=false)
  [second casting light] lighting parity (GPU vs software): MAE 0.0002 over 193866 covered pixels | p95 0.0004 p99 0.0006
  [second casting light] coverage: software 193866 px | gpu 193866 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [second casting light] max diff 0.3245 at (384, 208): software (0.4914,0.4035,0.4195) gpu (0.1670,0.2328,0.2983)
  [second casting light] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.485271, y: -1.2, z: -4.3590803, w: 1.0 } depth=0.9943
  [second casting light] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } world=Vec4 { x: -1.7999941, y: 0.7851414, z: -0.39999998, w: 1.0 }
  [second casting light] interior MAE 0.0001 (187553 px) | edge MAE 0.0002 (4145 px) | interior max diff 0.0713 at (341, 318)
  [second casting light] diff histogram: <0.02 191693 | <0.05 1 | <0.1 3 | <0.2 0 | >=0.2 1
  [second casting light] surface-identity excluded: 10 px (corner: G-buffer normal dot < 0.9, positions agree)
  [second casting light] geometry mismatch (sampled grid): 0/701 pixels differ by >0.1 m
  [fog control (density 0)] lighting parity (GPU vs software): MAE 0.0002 over 119877 covered pixels | p95 0.0005 p99 0.0005
  [fog control (density 0)] coverage: software 119878 px | gpu 119878 px | missing on gpu 1 | extra on gpu 1 | alpha mismatches 0
  [fog control (density 0)] max diff 0.3418 at (621, 384): software (0.1152,0.1319,0.1670) gpu (0.4570,0.4563,0.4648)
  [fog control (density 0)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog control (density 0)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog control (density 0)] interior MAE 0.0001 (17127 px) | edge MAE 0.0002 (101120 px) | interior max diff 0.0002 at (399, 277)
  [fog control (density 0)] diff histogram: <0.02 118244 | <0.05 1 | <0.1 1 | <0.2 0 | >=0.2 1
  [fog control (density 0)] surface-identity excluded: 16 px (corner: G-buffer normal dot < 0.9, positions agree)
  [fog control (density 0)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [fog (density 0.006, software fog)] lighting parity (GPU vs software): MAE 0.0003 over 119877 covered pixels | p95 0.0005 p99 0.0006
  [fog (density 0.006, software fog)] coverage: software 119878 px | gpu 119878 px | missing on gpu 1 | extra on gpu 1 | alpha mismatches 0
  [fog (density 0.006, software fog)] max diff 0.3208 at (621, 384): software (0.1550,0.1732,0.2110) gpu (0.4758,0.4773,0.4902)
  [fog (density 0.006, software fog)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog (density 0.006, software fog)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog (density 0.006, software fog)] interior MAE 0.0001 (17127 px) | edge MAE 0.0002 (101120 px) | interior max diff 0.0002 at (222, 312)
  [fog (density 0.006, software fog)] diff histogram: <0.02 118244 | <0.05 1 | <0.1 1 | <0.2 0 | >=0.2 1
  [fog (density 0.006, software fog)] surface-identity excluded: 16 px (corner: G-buffer normal dot < 0.9, positions agree)
  [fog (density 0.006, software fog)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [fog (density 0.006, CPU fog reference)] lighting parity (GPU vs software): MAE 0.0003 over 119877 covered pixels | p95 0.0005 p99 0.0006
  [fog (density 0.006, CPU fog reference)] coverage: software 119878 px | gpu 119878 px | missing on gpu 1 | extra on gpu 1 | alpha mismatches 0
  [fog (density 0.006, CPU fog reference)] max diff 0.3208 at (621, 384): software (0.1550,0.1732,0.2110) gpu (0.4758,0.4773,0.4902)
  [fog (density 0.006, CPU fog reference)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog (density 0.006, CPU fog reference)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog (density 0.006, CPU fog reference)] interior MAE 0.0001 (17127 px) | edge MAE 0.0002 (101120 px) | interior max diff 0.0002 at (222, 312)
  [fog (density 0.006, CPU fog reference)] diff histogram: <0.02 118244 | <0.05 1 | <0.1 1 | <0.2 0 | >=0.2 1
  [fog (density 0.006, CPU fog reference)] surface-identity excluded: 16 px (corner: G-buffer normal dot < 0.9, positions agree)
  [fog (density 0.006, CPU fog reference)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [skinned geometry] lighting parity (GPU vs software): MAE 0.0001 over 63140 covered pixels | p95 0.0009 p99 0.0011
  [skinned geometry] coverage: software 63140 px | gpu 63140 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [skinned geometry] max diff 0.1965 at (233, 106): software (0.1429,0.1661,0.2122) gpu (0.3394,0.3611,0.4038)
  [skinned geometry] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 0.0, z: -1.0, w: 0.0 } world=Vec4 { x: 2.220708, y: 2.945994, z: -2.2, w: 1.0 } depth=0.9911
  [skinned geometry] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: -0.34277344, y: 0.93896484, z: 0.0, w: 0.0 } world=Vec4 { x: 1.3483142, y: 2.770795, z: 2.199792, w: 1.0 }
  [skinned geometry] interior MAE 0.0001 (58866 px) | edge MAE 0.0004 (4274 px) | interior max diff 0.0008 at (291, 374)
  [skinned geometry] diff histogram: <0.02 63139 | <0.05 0 | <0.1 0 | <0.2 1 | >=0.2 0
  [skinned geometry] surface-identity excluded: 0 px (corner: G-buffer normal dot < 0.9, positions agree)
  [skinned geometry] geometry mismatch (sampled grid): 0/246 pixels differ by >0.1 m
  [cascaded shadows (4 cascades)] lighting parity (GPU vs software): MAE 0.0002 over 165763 covered pixels | p95 0.0005 p99 0.0006
  [cascaded shadows (4 cascades)] coverage: software 165763 px | gpu 165763 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [cascaded shadows (4 cascades)] max diff 0.2639 at (499, 216): software (0.1338,0.1549,0.1974) gpu (0.3977,0.4155,0.4507)
  [cascaded shadows (4 cascades)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -30.0, y: -1.2224141, z: -55.307117, w: 1.0 } depth=0.9990
  [cascaded shadows (4 cascades)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -29.890732, y: -1.2, z: -55.054413, w: 1.0 }
  [cascaded shadows (4 cascades)] interior MAE 0.0002 (158992 px) | edge MAE 0.0011 (4549 px) | interior max diff 0.0319 at (361, 386)
  [cascaded shadows (4 cascades)] diff histogram: <0.02 163517 | <0.05 2 | <0.1 0 | <0.2 15 | >=0.2 7
  [cascaded shadows (4 cascades)] surface-identity excluded: 12 px (corner: G-buffer normal dot < 0.9, positions agree)
  [cascaded shadows (4 cascades)] geometry mismatch (sampled grid): 0/601 pixels differ by >0.1 m
  [cascaded shadows] software cascade count: 4 | pixels differing from the single-map render: 1118
  [cascaded shadows (control: 1 map)] lighting parity (GPU vs software): MAE 0.0007 over 165763 covered pixels | p95 0.0005 p99 0.0006
  [cascaded shadows (control: 1 map)] coverage: software 165763 px | gpu 165763 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [cascaded shadows (control: 1 map)] max diff 0.2857 at (341, 217): software (0.1093,0.1267,0.1612) gpu (0.3950,0.4124,0.4468)
  [cascaded shadows (control: 1 map)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -3.487675, y: -1.2, z: -53.246307, w: 1.0 } depth=0.9990
  [cascaded shadows (control: 1 map)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -3.4875183, y: -1.2, z: -53.243343, w: 1.0 }
  [cascaded shadows (control: 1 map)] interior MAE 0.0007 (158992 px) | edge MAE 0.0017 (4549 px) | interior max diff 0.2856 at (341, 217)
  [cascaded shadows (control: 1 map)] diff histogram: <0.02 162401 | <0.05 450 | <0.1 520 | <0.2 137 | >=0.2 33
  [cascaded shadows (control: 1 map)] surface-identity excluded: 12 px (corner: G-buffer normal dot < 0.9, positions agree)
  [cascaded shadows (control: 1 map)] interior max pixel (341, 217): software normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } depth=0.999016 | gpu normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } depth=0.999017 (from world Vec4 { x: -3.4875183, y: -1.2, z: -53.243343, w: 1.0 })
  [cascaded shadows (control: 1 map)] geometry mismatch (sampled grid): 0/601 pixels differ by >0.1 m
  [cascaded shadows] single-map control diverged as required: the scene is cascade-sensitive
  [ortho TAA] behind-camera covered px: 307200 | fixed motion_vector_between Some: 0 | pre-fix w-only Some: 307200
  [ortho TAA] behind-camera px: shipped resolve leaked history at 0 | pre-fix resolve rule would have kept it at 268800 | pixels without a stored vector 0
  [ortho TAA] mutation control (pre-fix w-only rule): 268800 px re-accepted history | MAE vs the shipped resolve 0.0548 (bound 0.02)
  [ortho TAA resolved (supersampled reference)] lighting parity (GPU vs software): MAE 0.0034 over 307200 covered pixels | p95 0.0190 p99 0.0203
  [ortho TAA resolved (supersampled reference)] coverage: software 307200 px | gpu 307200 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [ortho TAA resolved (supersampled reference)] max diff 0.2928 at (239, 0): software (0.0414,0.0437,0.3997) gpu (0.3210,0.1570,0.1069)
  [ortho TAA resolved (supersampled reference)] gbuffer software albedo=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } world=Vec4 { x: 2.0007813, y: 5.985185, z: 0.0, w: 1.0 } depth=0.3970
  [ortho TAA resolved (supersampled reference)] gbuffer gpu      albedo=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } world=Vec4 { x: 2.000781, y: 5.985159, z: 0.0, w: 1.0 }
  [ortho TAA resolved (supersampled reference)] interior MAE 0.0033 (302736 px) | edge MAE 0.0000 (0 px) | interior max diff 0.0261 at (246, 166)
  [ortho TAA resolved (supersampled reference)] diff histogram: <0.02 302288 | <0.05 448 | <0.1 0 | <0.2 0 | >=0.2 0
  [ortho TAA resolved (supersampled reference)] surface-identity excluded: 0 px (corner: G-buffer normal dot < 0.9, positions agree)
  [ortho TAA resolved (supersampled reference)] geometry mismatch (sampled grid): 0/1131 pixels differ by >0.1 m
  [ortho TAA] asserted bounds: MAE 0.0034 < 0.02 | p95 0.0190 < 0.08 | edge MAE 0.0000 < 0.03 | interior MAE 0.0033 < 0.005 | interior max 0.0261 < 0.15
  [ortho TAA] failures() checks: none
  [ortho TAA] vs supersampled over 307200 covered px: TAA MAE 0.0034 | single jittered frame MAE 0.0204
  [moving TAA] last frame vs single jittered frame: max diff 0.194229
  [moving TAA] settled history weight 0.9000 | phase weights 0.0253..0.1227 (4.86x span) | last phase 0
  [moving TAA resolved (supersampled reference)] lighting parity (GPU vs software): MAE 0.0134 over 305619 covered pixels | p95 0.0861 p99 0.1314
  [moving TAA resolved (supersampled reference)] coverage: software 305619 px | gpu 305619 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [moving TAA resolved (supersampled reference)] max diff 0.1685 at (112, 214): software (0.3646,0.1659,0.0320) gpu (0.2026,0.1001,0.2006)
  [moving TAA resolved (supersampled reference)] gbuffer software albedo=Vec4 { x: 1.0, y: 0.40000004, z: 0.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } world=Vec4 { x: 3.9857502, y: 0.49397862, z: 0.0, w: 1.0 } depth=0.9880
  [moving TAA resolved (supersampled reference)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 0.4, z: 0.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } world=Vec4 { x: 3.9857795, y: 0.49400678, z: 0.0, w: 1.0 }
  [moving TAA resolved (supersampled reference)] interior MAE 0.0137 (296112 px) | edge MAE 0.0099 (5043 px) | interior max diff 0.1282 at (465, 81)
  [moving TAA resolved (supersampled reference)] diff histogram: <0.02 225407 | <0.05 40570 | <0.1 31617 | <0.2 3561 | >=0.2 0
  [moving TAA resolved (supersampled reference)] surface-identity excluded: 0 px (corner: G-buffer normal dot < 0.9, positions agree)
  [moving TAA resolved (supersampled reference)] interior max pixel (465, 81): software normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } depth=0.987721 | gpu normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } depth=0.987721 (from world Vec4 { x: -2.7402709, y: 2.994026, z: 0.0, w: 1.0 })
  [moving TAA resolved (supersampled reference)] geometry mismatch (sampled grid): 0/1131 pixels differ by >0.1 m
  [moving TAA] vs supersampled over 307200 covered px: TAA MAE 0.0136 | single jittered frame MAE 0.0116 | ratio 0.86x
  [moving TAA] asserted bounds: MAE 0.0134 < 0.02 | p95 0.0861 < 0.1 | edge MAE 0.0099 < 0.03 | interior MAE 0.0137 < 0.02 | interior max 0.1282 < 0.15
  [moving TAA] failures() checks: none
test gpu_deferred_parity ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out; finished in 168.16s
```

## Blocked attempts (not rows)

Both are the same row-17 test, blocked by another package's in-progress edit in the
shared tree; the retry at 00:47:46 is row 17.

- **00:34:16**, `cargo test -p ferge-prologue --lib ... deferred_district_submits_one_instanced_draw_per_batch`:
  `error[E0596]: cannot borrow `level` as mutable` at `prologue/src/app.rs:6990` (exit 101).
- **00:38:49**, same command: `error[E0133]` for `std::ptr::const_ptr::add` at
  `crates/render/src/gpu_deferred.rs:15273,15287` (exit 101).

## Summary

All 21 `#[ignore]` attributes present at the final HEAD have a row above, and every row
passed on the desktop. No failure needed routing. The long runs were the mission smoke
(702.40 s), the parity bench (168.16 s) and the frame smoke (56.78 s); the rest finished
in seconds.

## Sky-dome HLSL arm oracle (added 2026-12-20, HEAD `de4f136`)

`HLSL_SKY_DOME_ARM_ENABLED = true` only after the pass-level oracle
`render::tests::hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass`
(`cargo test -p ferge-prologue --lib -j 2 -- --ignored --exact render::tests::hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass --nocapture`).
Machine: Radeon RX 580 Series, driver 31.0.21924.61, GL 4.6.0 Compatibility Profile Context 26.1.1.251211.

```
[BlizzardDusk] sky-dome pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 65536
[BlizzardDusk] [VaultInterior control] sky vs Rust: MAE 102.357691 | differing pixels 36781 / 65536
[BlizzardDusk] [narrow projection control] sky vs Rust: MAE 19.509374 | differing pixels 39991 / 65536
[BlizzardDay] sky-dome pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 65536
[BlizzardDay] [BlizzardDusk control] sky vs Rust: MAE 18.252843 | differing pixels 36781 / 65536
[BlizzardDay] [narrow projection control] sky vs Rust: MAE 15.291122 | differing pixels 35330 / 65536
[VaultInterior] sky-dome pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 65536
[VaultInterior] [BlizzardDusk control] sky vs Rust: MAE 102.357691 | differing pixels 36781 / 65536
```

Coverage is full-frame on both arms (65536/65536, 0 missing, 0 extra) for each of the
three environment modes. The wrong-environment and narrow-projection controls move the
image, so the pin is not vacuous. The first oracle run failed on a real layout error -
std140 places `SkyParams`' int at offset 28 (a `vec3` is 16-byte aligned but 12 bytes
long), not 32 - which the packer now matches; the run above is after that fix.
