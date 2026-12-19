# Wave 25 GPU gate record (W25-19)

- **HEAD:** `7437a73` (`git rev-parse --short HEAD` when the captures below were taken). The tree is a live swarm checkout: HEAD advanced from `09eb228` to `7437a73` before the final captures, and to `cfa66d8` (a shader-port commit) while the 12-minute smoke run was still executing; the smoke binary had already been built at `7437a73`.
- **Date:** 2026-12-19 (UTC+04:00)
- **GPU:** ATI Radeon RX 580 Series; driver `31.0.21924.61` (`Win32_VideoController`); OpenGL `4.6.0 Compatibility Profile Context 26.1.1.251211` (printed by the tests)
- **Host:** Windows desktop session; rustc/cargo 1.100.1

This is a record, not a gate. Every number below is quoted from a run captured on this
desktop; no value is copied from another document. A test that is absent from the tree
or cannot run is listed under [Not run](#not-run).

## How the ignored tests were enumerated

`git grep -n '#\[ignore' -- '*.rs'` at HEAD returns 16 `#[ignore]` attributes. Two more
hits are doc-comment prose, not attributes: `crates/shader/tests/pipeline.rs:7` and
`prologue/tests/smoke_render.rs:4`.

| # | location | test | in this record |
|---|----------|------|----------------|
| 1 | `crates/render/src/gpu_deferred.rs:8511` | `hlsl_ground_shadow_arm_matches_the_rust_constant` | yes - live-arm oracle (ground shadow) |
| 2 | `crates/render/src/gpu_deferred.rs:8790` | `hlsl_downsample_arm_matches_the_rust_constant` | yes - live-arm oracle (bloom downsample) |
| 3 | `crates/render/src/gpu_deferred.rs:9011` | `taa_resolves_jittered_frames` | yes - TAA parity + motion checks |
| 4 | `crates/render/src/gpu_deferred.rs:9651` | `lighting_samples_the_point_shadow_cube` | yes |
| 5 | `crates/render/src/gpu_deferred.rs:9754` | `gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` | yes - skinned shadow IoU |
| 6 | `crates/render/src/gpu_deferred.rs:10151` | `cascade_layers_shadow_only_their_own_depth_range` | yes |
| 7 | `crates/render/src/gpu_deferred.rs:10814` | `wrinkle_gbuffer_matches_the_cpu_twin` | yes |
| 8 | `crates/render/src/gpu_deferred.rs:11005` | `instanced_gbuffer_matches_the_per_object_output` | yes |
| 9 | `crates/render/src/gpu_deferred.rs:11082` | `a_thousand_instances_submit_as_one_gbuffer_draw` | yes |
| 10 | `crates/render/src/gpu_deferred.rs:11107` | `an_object_without_an_instance_buffer_draws_once_with_identity` | yes |
| 11 | `crates/render/src/rasterizer.rs:3494` | `bench_rasterizer_640x480` | no - CPU performance benchmark, not a GPU test (see [Not run](#not-run)) |
| 12 | `prologue/src/render.rs:6189` | `hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` | yes - live-arm oracle through the real pass |
| 13 | `prologue/src/render.rs:6347` | `deferred_district_submits_one_instanced_draw_per_batch` | yes |
| 14 | `prologue/tests/smoke_render.rs:48` | `the_game_renders_a_frame_with_geometry_in_it` | yes |
| 15 | `prologue/tests/smoke_render.rs:118` | `the_full_mission_passes_in_the_real_binary` | yes |
| 16 | `src/bin/benchmark.rs:4074` | `gpu_deferred_parity` | yes |

Commands used (one test at a time, so GPU contexts never overlap):

```text
cargo test -p ow-render --lib -j 2 -- --ignored --nocapture --exact <module::test>
cargo test -p ferge-prologue --lib -j 2 -- --ignored --nocapture --exact <module::test>
cargo test -p ferge-prologue --test smoke_render -j 2 -- --ignored --nocapture
cargo test -p ferge --bin benchmark -j 2 -- --ignored --nocapture --exact gpu_deferred_parity
```

## Summary

| test | binary | result |
|------|--------|--------|
| `gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant` | ow-render (lib) | passed |
| `gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant` | ow-render (lib) | **FAILED** |
| `gpu_deferred::tests::taa_resolves_jittered_frames` | ow-render (lib) | passed |
| `gpu_deferred::tests::lighting_samples_the_point_shadow_cube` | ow-render (lib) | passed |
| `gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` | ow-render (lib) | passed |
| `gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range` | ow-render (lib) | passed |
| `gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin` | ow-render (lib) | passed |
| `gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output` | ow-render (lib) | passed |
| `gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw` | ow-render (lib) | passed |
| `gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity` | ow-render (lib) | passed |
| `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` | ferge-prologue (lib) | **FAILED** |
| `render::tests::deferred_district_submits_one_instanced_draw_per_batch` | ferge-prologue (lib) | passed |
| `the_game_renders_a_frame_with_geometry_in_it` | ferge-prologue (smoke) | passed |
| `the_full_mission_passes_in_the_real_binary` | ferge-prologue (smoke) | passed |
| `gpu_deferred_parity` | ferge (benchmark) | passed |

## ow-render (lib)

### `hlsl_ground_shadow_arm_matches_the_rust_constant` - live-arm oracle (ground shadow) - passed

```text
running 1 test
  [vehicle] ground-shadow parity (derived UBO vs Rust glUniform): MAE 0.00000 | p95 0.00000 | interior MAE 0.00000 | edge MAE 0.00000 (1037 px) | coverage rust 1946 px, hlsl 1946 px, missing 0, extra 0
  [character] ground-shadow parity (derived UBO vs Rust glUniform): MAE 0.00000 | p95 0.00000 | interior MAE 0.00000 | edge MAE 0.00000 (430 px) | coverage rust 495 px, hlsl 495 px, missing 0, extra 0
  [qualified glUniform, blocks unbound] ground-shadow parity: MAE 0.50793 | p95 0.95686 | coverage rust 1946 px, hlsl 0 px
  [qualified glUniform, blocks unbound] locations: model -1 view -1 proj -1 intensity -1 type -1
test gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.22s
```

### `hlsl_downsample_arm_matches_the_rust_constant` - live-arm oracle (bloom downsample) - **FAILED**

```text
running 1 test
  GL version: 4.6.0 Compatibility Profile Context 26.1.1.251211
  downsample parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 1024
  [blocks unbound] downsample vs Rust: MAE 43.830078 | differing pixels 1024 / 1024

thread 'gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant' (4180) panicked at crates\render\src\gpu_deferred.rs:8975:13:
GL error GL_INVALID_VALUE (0x501)
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
test gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant ... FAILED

failures:

failures:
    gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.20s
```

### `taa_resolves_jittered_frames` - TAA parity and motion checks - passed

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

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 2.76s
```

### `lighting_samples_the_point_shadow_cube` - passed

```text
running 1 test
test gpu_deferred::tests::lighting_samples_the_point_shadow_cube ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.24s
```

### `gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` - skinned shadow IoU - passed

```text
running 1 test
[skinned shadow] gpu/software IoU 1.0000, depth max 0.000000 mean 0.00000001 over 309286 texels; bind-pose fit IoU 0.6728, bind-pose draw IoU 0.5942; posed extremity Vec3 { x: -3.4092412, y: 7.1720576, z: 0.0 } 3.172 outside the bind box, bind-pose fit loses 4/5 extremity samples
test gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.55s
```

### `cascade_layers_shadow_only_their_own_depth_range` - passed

```text
running 1 test
[cascade] occluder depth | layer 0 0.7518 (floor 0.7518) | layer 1 0.3621 (floor 0.3810, expected 0.3621)
[cascade] far receiver 1.1155 -> 0.2009 | near receiver 1.0959 -> 1.0959
test gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.25s
```

### `wrinkle_gbuffer_matches_the_cpu_twin` - passed

```text
running 1 test
test gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.22s
```

### `instanced_gbuffer_matches_the_per_object_output` - passed

```text
running 1 test
test gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.23s
```

### `a_thousand_instances_submit_as_one_gbuffer_draw` - passed

```text
running 1 test
test gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 0.23s
```

### `an_object_without_an_instance_buffer_draws_once_with_identity` - passed

```text
running 1 test
test gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 507 filtered out; finished in 1.27s
```

## ferge-prologue (lib)

### `hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` - live-arm oracle through the real pass - **FAILED**

```text
running 1 test
  GL version: 4.6.0 Compatibility Profile Context 26.1.1.251211
  ground-shadow pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | coverage rust 10919 px, hlsl 10919 px, missing 0, extra 0

thread 'render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass' (4180) panicked at prologue\src\render.rs:6335:13:
assertion `left == right` failed: GL error 0x501
  left: 1281
 right: 0
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
test render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass ... FAILED

failures:

failures:
    render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 1268 filtered out; finished in 0.29s
```

### `deferred_district_submits_one_instanced_draw_per_batch` - passed

```text
running 1 test
test render::tests::deferred_district_submits_one_instanced_draw_per_batch ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1268 filtered out; finished in 0.29s
```

## ferge-prologue smoke (integration) - passed

`cargo test -p ferge-prologue --test smoke_render -j 2 -- --ignored --nocapture`

```text
screenshot: 1280x720, 97.0% non-background, 1974 distinct colours
test the_game_renders_a_frame_with_geometry_in_it ... ok
[SMOKE] frames=3518 wall=720.01s sim=54.6s stage=Some(Passed) cash=$179000 kills=8 acc=96% peds=11 vehicles=4
[SMOKE] stages: [ColdOpen, FollowTrevor, HostageControl, PlantC4, BlowVault, CollectCash, PoliceArrival, StreetShootout, Getaway, TrainCrossing, Passed]
[SMOKE] PASS
test the_full_mission_passes_in_the_real_binary ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 723.75s
```

## `gpu_deferred_parity` (benchmark binary) - passed

`cargo test -p ferge --bin benchmark -j 2 -- --ignored --nocapture --exact gpu_deferred_parity`

This run includes the base-scene parity, the TAA-enabled parity variant, the TAA
resolve diagnostic, the object/bone/instanced motion pins, the point-shadow cube
probe, and the focused parity scenes. Full captured output:

```text
============================================================
  BENCHMARK: Deferred Render Pipeline - GPU (ow-render / OpenGL)
============================================================
  640x480 deferred (81 objects):   11.04 ms/frame |       91 FPS
  640x480 x4 cascades       :   22.61 ms/frame | +11.57 ms vs single map (separate metric)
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
  [TAA diag] velocity+clamp+reject, catmull-rom   MAE 0.0230 (interior 0.0113 edge 0.0663 stable 0.0169 excluded 0.0653 smooth 0.0147 lighting-edge 0.1175) | vs single better 10526 worse 53456 | sampled  97.9% rejected   2.1% | clamp  80.1% D 0.02573 | half D 0.000010 | v-rejected   0.0%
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
test gpu_deferred_parity ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 54.93s
```

## Failures and routing

Both failures are GL-error drains after numerically exact parity probes. Neither is a
parity regression in the captured numbers, and neither was fixed here: this package owns
no Rust file.

1. `crates/render/src/gpu_deferred.rs:8975` - `hlsl_downsample_arm_matches_the_rust_constant`.
   The derived arm reproduces the Rust arm exactly (`MAE 0.000000 | worst channel delta 0 |
   differing pixels 0 / 1024`) and the deliberate unbound-UBO negative control moves the
   image (`MAE 43.830078 | differing pixels 1024 / 1024`), but the GL error drain right
   after it sees `GL_INVALID_VALUE (0x501)` and fails. On this driver the unbound-block
   draw raises `GL_INVALID_VALUE`. Route: the Lead decides whether the test should take
   and assert the expected error from the negative control, or whether the draw must be
   error-free; no threshold or assertion was touched.
2. `prologue/src/render.rs:6335` - `hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass`.
   Through the real pass the derived arm matches the Rust arm (`MAE 0.000000 | coverage
   rust 10919 px, hlsl 10919 px, missing 0, extra 0`), then `glGetError()` returns `0x501`
   (`left: 1281, right: 0`). Same `GL_INVALID_VALUE` class. Route: investigate which call
   in the probe leaves `0x501` on this driver; the parity metrics themselves are exact.

## Not run

- `crates/render/src/rasterizer.rs:3494` `bench_rasterizer_640x480` - **not run**: it is
  `#[ignore = "performance benchmark; run with --release --ignored --nocapture"]`, a CPU
  rasteriser performance benchmark, not a GPU test. It needs a release build and is
  outside this record.
- W25-07 overlay-crawl measurement - **not run**: no such test exists at HEAD. The only
  overlay/TAA pin in the tree is the non-ignored `overlay_projection_carries_the_taa_jitter`
  (`crates/render/src/gpu_deferred.rs:6652`), the alignment half that was already fixed
  before the wave. W25-07's remaining measurement half was restored to HEAD, so there is
  nothing to run and no number to record.

## Dependency state

- W25-01 and W25-13 are done; their pins live in the normal (non-ignored) suite.
- W25-07 is partial: the overlay-crawl measurement pin is absent (see [Not run](#not-run)).

---

## Correction - 2026-12-19 (HEAD `045150d`)

The historical text above is kept as written. It records the state at `7437a73`; both failures it routes were caused by one platform-shim bug, that bug is fixed, and both oracles now pass.

### Attribution: the `0x501` was `glGetUniformiv`, not the negative control

`a16390b` ("docs: diagnose the GL_INVALID_VALUE to a two-argument glGetUniformiv call", `docs/reviews/w25-gl-error-diagnosis.md`) reproduced both oracles and replayed the downsample oracle's exact GL call sequence with a `glGetError()` drain after every step. The verdict: the `0x501` is raised during **shader program creation**, by `glGetUniformiv` called from `separate_sampler_units` with two arguments instead of three. The real entry point is `void glGetUniformiv(GLuint program, GLint location, GLint *params)`; the shim declared `PfnGlGetUniformiv = fn(i32, *mut i32)` and called it as `(location, params)`, so the driver read `program = location` (a small uniform location such as `0`), which is not a program object, and raised `GL_INVALID_VALUE`. The bug was introduced by `e8dc454` (the W25-04 program-validation commit); the parity numbers were exact and unaffected (`w25-gl-error-diagnosis.md:12-31`).

The statement above that "On this driver the unbound-block draw raises `GL_INVALID_VALUE`" (`:439-441`) is an inference from where the drain sits, not a measurement (`w25-gl-error-diagnosis.md:154-159`). The replay drains clean after the unbound-block draw:

```text
[clean] glBindBufferBase(0, 0) - unbind
[clean] draw derived arm (block unbound)
```

The negative control is therefore **error-free on this driver**, and its assertion must stay the `moved_mae > 5.0` check (`crates/render/src/gpu_deferred.rs:9017`), not an expected-error assertion.

### Fix

`045150d` ("platform: pass the program handle to glGetUniformiv"):

- `PfnGlGetUniformiv` is `unsafe extern "system" fn(u32, i32, *mut i32)` (`crates/platform/src/window.rs:2549`);
- the wrapper takes `program` and forwards it, and its only caller passes it (`:3238`, in `separate_sampler_units`);
- `test_gl_program_validation_separates_sampler_units_and_reports_conflicts` (`:4323`) now drains the queue after creating its sampler program:

```rust
let probe_error = unsafe { gl::glGetError() };
assert_eq!(probe_error, 0, "sampler-unit probe raised GL error 0x{probe_error:X}");
```

(`crates/platform/src/window.rs:4345`.) `a16390b` states this drain fails on the pre-fix code with `0x501` and passes after the fix (`w25-gl-error-diagnosis.md:172-177`).

### Current results

Both oracles now pass. The commands are the ones above (`:37-44`):

```text
cargo test -p ow-render --lib -j 2 -- --ignored --nocapture --exact gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant
  reported: MAE 0.000000 | 0 / 1024 differing
            negative control: MAE 43.830078 | 1024 / 1024

cargo test -p ferge-prologue --lib -j 2 -- --ignored --nocapture --exact render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass
  reported: MAE 0.000000 | coverage 10919/10919 | missing 0 extra 0
```

**Where the numbers come from.** No post-fix run log is committed in the tree and I re-ran nothing; the pass figures are the repair package's report. The committed record's full forms of the same probe lines are `downsample parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 1024` and `[blocks unbound] downsample vs Rust: MAE 43.830078 | differing pixels 1024 / 1024` (`:86-87`), and `ground-shadow pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | coverage rust 10919 px, hlsl 10919 px, missing 0, extra 0` (`:191`); the fix commit is `045150d`.

Line numbers at HEAD: `hlsl_downsample_arm_matches_the_rust_constant` is `crates/render/src/gpu_deferred.rs:8840` (drain `:9023-9024`), `hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` is `prologue/src/render.rs:6201` (drain `:6345-6346`); this record cites `:8790`/`:8975` and `:6189`/`:6335` at `7437a73`.

---

## Re-capture - 2026-12-19 (HEAD `9752b35`)

Appended after the correction above; nothing above is rewritten. These runs were made on the same desktop as the original captures, one test at a time.

- **HEAD at capture:** `9752b35` (`9752b35469f1127217455f1cde1f6581f3c52b00`). The checkout also carried uncommitted edits by other agents (`prologue/src/render.rs`, `src/bin/benchmark.rs`); the ferge-prologue binary below was compiled with them. Their hunks in `prologue/src/render.rs` are confined to `:11-1746`, far from the oracle at `:6201-6350`.
- **GPU:** Radeon RX 580 Series; driver `31.0.21924.61` (`Win32_VideoController`); OpenGL `4.6.0 Compatibility Profile Context 26.1.1.251211` (printed by the tests).
- **Toolchain:** rustc/cargo 1.100.1.

### `hlsl_downsample_arm_matches_the_rust_constant` - passed

Assigned command:

```text
cargo test -p ow-render --lib -j 2 -- --ignored --exact hlsl_downsample_arm_matches_the_rust_constant --nocapture
```

Its libtest output:

```text
running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 509 filtered out; finished in 0.00s
```

With `--exact` libtest compares against the full test path, so the unqualified name selects nothing. Re-run with the full path to execute the test:

```text
cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant --nocapture
```

```text
running 1 test
  GL version: 4.6.0 Compatibility Profile Context 26.1.1.251211
  downsample parity (derived UBO vs Rust glUniform): MAE 0.000000 | worst channel delta 0 | differing pixels 0 / 1024
  [blocks unbound] downsample vs Rust: MAE 43.830078 | differing pixels 1024 / 1024
test gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 508 filtered out; finished in 0.19s
```

### `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` - passed

```text
cargo test -p ferge-prologue --lib -j 2 -- --ignored --exact render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass --nocapture
```

```text
running 1 test
  GL version: 4.6.0 Compatibility Profile Context 26.1.1.251211
  ground-shadow pass parity (derived UBO vs Rust glUniform): MAE 0.000000 | coverage rust 10919 px, hlsl 10919 px, missing 0, extra 0
test render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1280 filtered out; finished in 0.28s
```

### `gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling` - passed

The pin is `crates/render/src/gpu_deferred.rs:9724`, with `OVERLAY_CRAWL_BOUND = 2.5` (`:9701`); it asserts the post-overlay arm crawls above the bound and the HDR arm stays below it (`:9943-9948`).

```text
cargo test -p ow-render --lib -j 2 -- --ignored --exact gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling --nocapture
```

```text
running 1 test
  [overlay crawl] 1681 px footprint: post mean 4.9409 max 92 || HDR mean 1.2208 max 40 (byte diff/frame, settled cycle)
  [overlay crawl] resolved centre: post Vec4 { x: 0.37109375, y: 0.3774414, z: 0.39013672, w: 1.0 } | HDR Vec4 { x: 0.1541748, y: 0.7548828, z: 0.23791504, w: 0.83984375 } | difference 0.3774
  [overlay crawl] HDR composite centre: (102, 174, 120)
test gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 508 filtered out; finished in 0.32s
```

### Not run in this capture

Nothing assigned was skipped: all three tests ran and passed.
