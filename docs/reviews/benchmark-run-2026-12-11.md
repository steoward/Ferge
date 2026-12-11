# Benchmark run - 2026-12-11

## Status

**FAIL (partial).** The full suite (`cargo run --release --bin benchmark`) aborts with a
panic in the GPU/software parity focused scenes, so the suites that come after the GPU
section never run in that process. The focused `jobs`, `net` and `transport` suites pass.
The focused `deferred` suite aborts with the same panic (the `deferred` filter also enables
the GPU suite and makes a missing GL context fatal, `src/bin/benchmark.rs:108-116`). The
suites that the full run never reached (`audio`, `navigation`, `texture`, `rsc7`,
`rasterizer`) were then run individually and all pass.

The optional `cargo test --workspace -- --list` workspace-test-count step was **not** run.

## Revision

- HEAD: `22095749e7616efbf775530fbb78e88d03146797` (`2209574`)
- Commit: `fix(asset): validate buffer 0 against the BIN chunk actually present` (Fri Dec 11 18:26:31 2026 +0400)
- Working tree at run time: `README.md` modified by another owner (untouched here).

## Host

| Item | Value |
|:---|:---|
| CPU | Intel Core i7-9700K @ 3.60 GHz, 8 cores / 8 logical processors |
| RAM | 31.9 GB |
| GPU | Radeon RX 580 Series (OpenGL context available, so the GPU suite ran) |
| OS | Microsoft Windows 11 Pro 10.0.26300, build 26300 |
| Target | `x86_64-pc-windows-msvc` |
| Toolchain | rustc 1.93.1 (01f6ddf75 2026-02-11), cargo 1.93.1 (083ac5135 2025-12-15) |
| Profile | release (`opt-level=3`, LTO, `codegen-units=1`) |

The pre-existing `target/release/benchmark.exe` was stale (2026-12-08), so the binary was
rebuilt at HEAD first (`cargo build --release --bin benchmark`, 38.35 s) before any run.

## Exact command lines

```
cargo build --release --bin benchmark
cargo run --release --bin benchmark
cargo run --release --bin benchmark deferred
cargo run --release --bin benchmark jobs
cargo run --release --bin benchmark net
cargo run --release --bin benchmark transport
cargo run --release --bin benchmark audio
cargo run --release --bin benchmark navigation
cargo run --release --bin benchmark texture
cargo run --release --bin benchmark rsc7
cargo run --release --bin benchmark rasterizer
```

`benchmark <filter>` matches section names by substring in either direction
(`src/bin/benchmark.rs:88-121`); there is no `--help`. The `deferred` filter selects both
`Deferred Render Pipeline (ow-render)` and `Deferred Render Pipeline - GPU`, and sets
`require_gpu = true`. The last five commands were run individually only because the panic
in the full run aborted the process before reaching those sections.

## Headline numbers

Full run unless marked. `[1]` = from the individual suite run after the full-run abort.

| Subsystem | Headline |
|:---|:---|
| Math - Vec3 dot+cross+norm | 22.35 ms / 89.5 M ops/s / 11.18 ns/op |
| Math - quaternion slerp | 99.57 ms / 20.1 M ops/s / 49.78 ns/op |
| Math - Mat4 multiply | 11.23 ms / 89.1 M ops/s / 11.23 ns/op |
| Math - Transform compose | 36.02 ms / 27.8 M ops/s / 36.02 ns/op |
| Memory pool - insert / get / remove | 26.36 / 11.62 / 23.80 ns/op |
| ECS 5,000 entities | 0.48 ms/frame / 2,104 FPS |
| ECS 20,000 entities | 7.22 ms/frame / 138 FPS |
| Physics - GJK sphere / box | 237.73 / 100.43 ns |
| Physics - analytic narrowphase sphere / box | 24.21 / 18.14 ns |
| Physics - GJK/EPA hull-hull | 2,687.27 ns |
| Physics - SpatialHash insert 2k bodies | 0.70 ms (0 candidate pairs) |
| Vehicles 50 / 200 / 500 | 39.99 / 175.47 / 434.47 us per frame (0.80 / 0.88 / 0.87 us per vehicle-step) |
| World streaming (1,600 sectors) | 240.44 us/update / 4,159 updates/s (512 active) |
| Atmosphere evaluation | 106.05 ns/op |
| Orbit camera update + view | 241.57 ns/op |
| Script fibers (1,000) | 4.83 us/frame / 4.83 ns per fiber-tick |
| Jobs - sequential / parallel | 50.18 ms / 6.59 ms - **7.61x** on 7 workers |
| Net replication - initial / steady | 1.434 ms / 54.9 KB (32 pkts) - 1.018 ms / 33.4 KB (32 pkts) |
| Net transport - 500 x 200 B, 5% loss | 0.68 ms / 740 k msg/s; sent 553, retrans 53, dropped 47 |
| Deferred software - shadow / geometry / lighting / post | 5.50 / 6.37 / 21.91 / 13.52 ms per frame |
| Deferred software total | **47.29 ms/frame / 21.1 FPS** |
| Deferred GPU 640x480 (81 objects) | **10.80 ms/frame / 93 FPS** (software reference 47.29 ms, 4.4x) |
| GPU lighting parity vs software | MAE 0.0001, p95 0.0004, p99 0.0005 over 104,402 px; 0 missing / 0 extra |
| Audio mixer (1,024 frames x 32 voices) | 2,533.48 ms / 1.62 M ops/s / 618.52 ns/op `[1]` |
| Navigation - A* 512x512 maze | 1,382.87 ms / 145 paths/s (6.91 ms/path) `[1]` |
| RPF TOC / GTA 5 archive stream | 0.61 ms (23 files, 6 folders, Open) / 16.18 ms, 3.71 MB, 229.5 MB/s `[1]` |
| Texture streaming - 1,000 textures | 0.59 us/frame / 1.69 M FPS headroom / 50.3 MB VRAM `[1]` |
| RSC7 drawables (20,000) | 100.27 ms / 199,469 drawables/s / 55.9 MB/s `[1]` |
| Software rasterizer 640x480 Phong | 7.04 ms/frame / 142 FPS; 6.8 Mpixels/s `[1]` |

## Failures and anomalies

1. **Full run aborts (exit 101).** Panic at `src\bin\benchmark.rs:2716:9`:
   `GPU/software parity failed 1 focused-scene check(s): [concave SSAO corner] interior max diff 0.1414 at (585, 363) exceeds 0.1`.
   The panic happens at the end of the GPU parity focused scenes, so `audio`, `navigation`,
   `texture`, `rsc7` and `rasterizer` are never executed in the full run. This is a real
   failure of the parity check, not an environment skip: the OpenGL context was available.
2. **`benchmark deferred` aborts with the same panic** (same line, same message, exit 101).
   Because the filter pulls in the GPU suite and requires it, the CPU deferred numbers are
   still printed before the panic, but the command cannot be used as a clean CPU-only run.
3. **GPU base parity passes on aggregate but has a few large outliers.** The asserted
   metrics pass (MAE 0.0001, p95 0.0004, interior MAE 0.0001, edge MAE 0.0002), yet the
   printed max diff is 0.4908 at (283, 264) with the software normal `(0,1,0)` against the
   GPU normal `(-1,0,0)`, and the histogram has 3 pixels `>= 0.2`. Small in count, large in
   magnitude.
4. **TAA-resolved parity is much worse than the base scene** (printed, apparently not
   asserted at the base thresholds): MAE 0.0098, p95 0.0691, p99 0.2539, edge MAE 0.0216,
   interior max diff 0.3524, geometry mismatch 14/416 sampled pixels, 486 missing / 448
   extra pixels on the GPU. Worth a follow-up even though the run does not fail on it.
5. **SpatialHash broadphase finds 0 candidate pairs.** With 2,000 AABBs spaced 12 units in a
   20-unit grid and 5-unit boxes, no pair actually overlaps, so the pair-detection part of
   that benchmark measures an empty result set.
6. **Apparent regressions vs the historical figures in `BENCHMARKS.md`.** That document
   states its numbers are historical and not re-measured at HEAD, and the host/thermal
   state is not controlled, so these are indications, not confirmed regressions:
   Vec3 math 11.18 vs 3.71 ns/op, slerp 49.78 vs 25.48, Mat4 11.23 vs 5.87, Transform
   36.02 vs 18.11, atmosphere 106.05 vs 6.53 ns, orbit camera 241.57 vs 14.47 ns, vehicles
   ~0.87 vs ~0.30 us/vehicle-step, streaming 240.44 vs 83.05 us/update, deferred total
   47.29 vs 25.0 ms/frame, GPU 10.80 ms (93 FPS) vs 6.2-7.7 ms historical, audio 618.52 vs
   459.20 ns/op, A* 6.91 vs 5.11 ms/path, rasterizer 142 vs 209 FPS.
   Improvements/agreements: ECS 5,000 at 0.48 ms (vs 2.09 ms historical), ECS 20,000 at
   7.22 ms (vs 7.93), RSC7 199,469 vs 175,071 drawables/s, GPU parity MAE 0.0001 vs 0.0065
   historical, RPF stream 229.5 MB/s matches the historical 240.5 MB/s of section 4.5 but
   not the 1,556.8 MB/s of section 7 (the two historical sections already conflict).
7. **Texture-streaming throughput scale changed:** 283,428.8 MB/s effective mip throughput
   and 1.69 M FPS headroom now, against 21,098 MB/s and 109,282 FPS historical. This is far
   outside normal variation and likely reflects a changed workload/metric rather than a
   real speedup; do not quote it as one.
8. **Jobs scaling:** 7.61x on 7 workers here, against the historical 3.42x. This host is a
   true 8-core (8 logical) i7-9700K, unlike the SMT part the historical note describes.

## Raw output

The sections below are captured verbatim from the run logs (stdout of the benchmark
binary). `[1]`-style commands in Appendix F were run individually after the full-run abort.

### A. Full suite (`cargo run --release --bin benchmark`)

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: Linear Algebra & SIMD Math (ow-math)
============================================================
  Vec3 dot + cross + norm             :    22.35 ms |     89475850 ops/sec |   11.18 ns/op
  Quaternion slerp interpolation      :    99.57 ms |     20087077 ops/sec |   49.78 ns/op
  Mat4 4x4 matrix multiplication      :    11.23 ms |     89064643 ops/sec |   11.23 ns/op
  Transform hierarchy composition     :    36.02 ms |     27765360 ops/sec |   36.02 ns/op

============================================================
  BENCHMARK: Generational Memory Pool (ow-memory)
============================================================
  Pool::insert (generational handle)  :    26.36 ms |     37938858 ops/sec |   26.36 ns/op
  Pool::get (generational lookup)     :    11.62 ms |     86025945 ops/sec |   11.62 ns/op
  Pool::remove (slot recycling)       :    23.80 ms |     42016983 ops/sec |   23.80 ns/op

============================================================
  BENCHMARK: Data-Oriented ECS System Scheduling (ow-ecs)
============================================================
  ECS   5000 entities 50 frames :   0.48 ms/frame |    2104 FPS
  ECS  20000 entities 50 frames :   7.22 ms/frame |     138 FPS

============================================================
  BENCHMARK: Collision Broadphase & Narrowphase (ow-physics)
============================================================
  GJK sphere-sphere (no EPA)          :    11.89 ms |      4206417 ops/sec |  237.73 ns/op
  GJK box-box (no EPA)                :     5.02 ms |      9956788 ops/sec |  100.43 ns/op
  Narrowphase sphere-sphere (analytic) :     1.21 ms |     41305246 ops/sec |   24.21 ns/op
  Narrowphase box-box (analytic)      :     0.91 ms |     55114638 ops/sec |   18.14 ns/op
  GJK/EPA hull-hull contact           :    26.87 ms |       372125 ops/sec | 2687.27 ns/op
  SpatialHash insert 2k bodies        :     0.70 ms |      2847380 ops/sec |  351.20 ns/op
  SpatialHash candidate pairs found (    0 pairs):   0.32 ms

============================================================
  BENCHMARK: 4-Wheel Raycast Vehicle Simulation (ow-gameplay)
============================================================
    50 simultaneous 4-wheel vehicles :  39.99 µs/frame |  0.80 µs/veh/step |  25006 FPS headroom
   200 simultaneous 4-wheel vehicles : 175.47 µs/frame |  0.88 µs/veh/step |   5699 FPS headroom
   500 simultaneous 4-wheel vehicles : 434.47 µs/frame |  0.87 µs/veh/step |   2302 FPS headroom

============================================================
  BENCHMARK: Spatial World Streaming & Predictive Cache (ow-world)
============================================================
  1,600 sector grid streaming updates : 240.44 µs/update |   4159 updates/sec (active: 512)

============================================================
  BENCHMARK: Atmosphere, Celestial Orbits & Camera (ow-world)
============================================================
  Atmosphere & 24h orbit evaluation   :    21.21 ms |      9429648 ops/sec |  106.05 ns/op
  OrbitCameraRig update + view matrix :    48.31 ms |      4139647 ops/sec |  241.57 ns/op

============================================================
  BENCHMARK: Cooperative Script Fiber Scheduler (ow-gameplay)
============================================================
  1000 concurrent script fibers :   4.83 µs/frame |  4.83 ns/fiber/tick | 206868 FPS headroom

============================================================
  BENCHMARK: Job System & Parallel For (ow-platform)
============================================================
  Sequential integer mixing           :    50.18 ms |    398588201 ops/sec |    2.51 ns/op
  parallel_for integer mixing         :     6.59 ms |   3034210726 ops/sec |    0.33 ns/op
  7 workers                       :   7.61x speedup

============================================================
  BENCHMARK: Entity Snapshot Replication (ow-net)
============================================================
  Initial sync 2000 entities    :    1.434 ms |  32 packets |    54.9 KB
  Steady delta 2000 entities  :    1.018 ms |  32 packets |    33.4 KB

============================================================
  BENCHMARK: Reliable Datagram Transport (ow-net)
============================================================
  500 messages x 200B, 5% loss  :    0.68 ms wall |   740083 msg/s
  datagrams sent=553 retrans=53 acked=497 dropped=47

============================================================
  BENCHMARK: Deferred Render Pipeline (ow-render)
============================================================
  Shadow 1024^2               :    5.50 ms/frame
  Geometry 640x480 (81 objects) :    6.37 ms/frame
  Lighting + SSAO             :   21.91 ms/frame
  Post (bloom/tonemap/FXAA)    :   13.52 ms/frame
  Total deferred frame        :   47.29 ms/frame |   21.1 FPS
  Post bloom                 :    8.71 ms/frame
  Post tonemap               :    8.10 ms/frame
  Post fxaa                  :    7.53 ms/frame
  Post all                   :   10.34 ms/frame

============================================================
  BENCHMARK: Deferred Render Pipeline - GPU (ow-render / OpenGL)
============================================================
  640x480 deferred (81 objects):   10.80 ms/frame |       93 FPS
  software reference          :   47.29 ms/frame | speedup   4.4x
  centre pixel RGBA           : [164, 162, 165, 255]
  lighting parity (GPU vs software): MAE 0.0001 over 104402 covered pixels | p95 0.0004 p99 0.0005
  coverage: software 104402 px | gpu 104402 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  max diff 0.4908 at (283, 264): software (0.5866,0.5016,0.4929) gpu (0.0958,0.1088,0.1346)
  gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.9000148, y: 0.5, z: 2.7707114, w: 1.0 } depth=0.9907
  gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.9, y: 0.49993667, z: 2.770575, w: 1.0 }
  interior MAE 0.0001 (72266 px) | edge MAE 0.0002 (31846 px) | interior max diff 0.0010 at (428, 238)
  diff histogram: <0.02 104103 | <0.05 3 | <0.1 1 | <0.2 2 | >=0.2 3
  geometry mismatch (sampled grid): 0/418 pixels differ by >0.1 m

  -- TAA-enabled parity variant --
  [TAA] first enabled frame vs lighting: max diff 0.000000
  [TAA] moving-camera history blend vs single frame: max diff 0.378662
  [TAA] static-camera convergence: mean diff 0.004173 | max diff 1.000000
  [TAA] settled vs single jittered frame: max diff 0.373535
  [TAA] reset_taa_history frame vs lighting: max diff 0.000000
  [TAA] camera-cut frame vs lighting: max diff 0.000000
  [TAA] non-finite pixels in every resolved readback: 0
  [TAA resolved] lighting parity (GPU vs software): MAE 0.0098 over 103916 covered pixels | p95 0.0691 p99 0.2539
  [TAA resolved] coverage: software 104402 px | gpu 104364 px | missing on gpu 486 | extra on gpu 448 | alpha mismatches 0
  [TAA resolved] max diff 0.5288 at (179, 282): software (0.0982,0.0789,0.0847) gpu (0.6270,0.4648,0.4241)
  [TAA resolved] gbuffer software albedo=Vec4 { x: 0.99999994, y: 0.99999994, z: 0.99999994, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: 3.7, y: -0.24352936, z: 2.3254943, w: 1.0 } depth=0.9914
  [TAA resolved] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: 3.1633856, y: 0.5, z: 3.7016578, w: 1.0 }
  [TAA resolved] interior MAE 0.0047 (72266 px) | edge MAE 0.0216 (31361 px) | interior max diff 0.3524 at (431, 202)
  [TAA resolved] diff histogram: <0.02 94852 | <0.05 2933 | <0.1 2846 | <0.2 1530 | >=0.2 1466
  [TAA resolved] geometry mismatch (sampled grid): 14/416 pixels differ by >0.1 m
  [TAA] resolved parity MAE 0.0098 (threshold 0.02) | p95 0.0691 | interior MAE 0.0047 | edge MAE 0.0216
  cube depth at Vec3 { x: 2.8, y: 0.5, z: 0.0 }: gpu 0.9790 software Some(0.978903) (face 5, px 136, py 21)
  [cube probe] face 0: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 1: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 2: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 3: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 4: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 5: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [textured + normal map] lighting parity (GPU vs software): MAE 0.0000 over 265531 covered pixels | p95 0.0001 p99 0.0001
  [textured + normal map] coverage: software 265531 px | gpu 265920 px | missing on gpu 0 | extra on gpu 389 | alpha mismatches 0
  [textured + normal map] max diff 0.0027 at (561, 478): software (0.0269,0.0399,0.0602) gpu (0.0257,0.0381,0.0575)
  [textured + normal map] gbuffer software albedo=Vec4 { x: 0.21951973, y: 0.32503697, z: 0.45907992, w: 0.5 } normal=Vec4 { x: 0.26174906, y: -0.16203508, z: 0.9514368, w: 0.0 } world=Vec4 { x: -3.485752, y: -3.4424505, z: 0.0, w: 1.0 } depth=0.9838
  [textured + normal map] gbuffer gpu      albedo=Vec4 { x: 0.21960784, y: 0.3254902, z: 0.45882353, w: 0.5019608 } normal=Vec4 { x: 0.26171875, y: -0.1619873, z: 0.9511719, w: 0.0 } world=Vec4 { x: -3.4857426, y: -3.4424415, z: 0.0, w: 1.0 }
  [textured + normal map] interior MAE 0.0000 (260625 px) | edge MAE 0.0000 (2692 px) | interior max diff 0.0013 at (175, 92)
  [textured + normal map] diff histogram: <0.02 263317 | <0.05 0 | <0.1 0 | <0.2 0 | >=0.2 0
  [textured + normal map] geometry mismatch (sampled grid): 0/963 pixels differ by >0.1 m
  [non-uniform scale] lighting parity (GPU vs software): MAE 0.0001 over 34718 covered pixels | p95 0.0003 p99 0.0017
  [non-uniform scale] coverage: software 34718 px | gpu 34718 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [non-uniform scale] max diff 0.0031 at (315, 220): software (0.5994,0.6131,0.6394) gpu (0.5967,0.6104,0.6362)
  [non-uniform scale] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.45 } normal=Vec4 { x: 0.2435776, y: 0.55902946, z: 0.79256296, w: 0.1 } world=Vec4 { x: 0.06757837, y: 0.63737833, z: 1.8103204, w: 1.0 } depth=0.9845
  [non-uniform scale] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.4509804 } normal=Vec4 { x: 0.24353027, y: 0.55859375, z: 0.79248047, w: 0.099975586 } world=Vec4 { x: 0.06757617, y: 0.63739604, z: 1.8103073, w: 1.0 }
  [non-uniform scale] interior MAE 0.0001 (25441 px) | edge MAE 0.0001 (9277 px) | interior max diff 0.0030 at (316, 218)
  [non-uniform scale] diff histogram: <0.02 34718 | <0.05 0 | <0.1 0 | <0.2 0 | >=0.2 0
  [non-uniform scale] geometry mismatch (sampled grid): 0/136 pixels differ by >0.1 m
  [concave SSAO corner] software SSAO darkening: mean 0.0003 | max 0.1435
  [concave SSAO corner] lighting parity (GPU vs software): MAE 0.0001 over 254577 covered pixels | p95 0.0005 p99 0.0006
  [concave SSAO corner] coverage: software 254577 px | gpu 254577 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [concave SSAO corner] max diff 0.3021 at (499, 89): software (0.1852,0.1778,0.1767) gpu (0.4229,0.4417,0.4788)
  [concave SSAO corner] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.4999998, y: 2.4999886, z: 1.7532299, w: 1.0 } depth=0.9857
  [concave SSAO corner] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.5000143, y: 2.5, z: 1.7532582, w: 1.0 }
  [concave SSAO corner] interior MAE 0.0001 (242915 px) | edge MAE 0.0003 (8830 px) | interior max diff 0.1414 at (585, 363)
  [concave SSAO corner] diff histogram: <0.02 251735 | <0.05 5 | <0.1 1 | <0.2 3 | >=0.2 1
  [concave SSAO corner] geometry mismatch (sampled grid): 0/932 pixels differ by >0.1 m
  [second casting light] shadow owners: point 1, spot 1 (index 0 has cast_shadows=false)
  [second casting light] lighting parity (GPU vs software): MAE 0.0002 over 193866 covered pixels | p95 0.0004 p99 0.0006
  [second casting light] coverage: software 193866 px | gpu 193866 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [second casting light] max diff 0.3245 at (384, 208): software (0.4914,0.4035,0.4195) gpu (0.1670,0.2328,0.2983)
  [second casting light] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.485271, y: -1.2, z: -4.3590803, w: 1.0 } depth=0.9943
  [second casting light] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } world=Vec4 { x: -1.7999941, y: 0.7851414, z: -0.39999998, w: 1.0 }
  [second casting light] interior MAE 0.0001 (187553 px) | edge MAE 0.0007 (4155 px) | interior max diff 0.0312 at (317, 278)
  [second casting light] diff histogram: <0.02 191696 | <0.05 2 | <0.1 0 | <0.2 0 | >=0.2 10
  [second casting light] geometry mismatch (sampled grid): 0/701 pixels differ by >0.1 m
  [fog control (density 0)] lighting parity (GPU vs software): MAE 0.0002 over 119878 covered pixels | p95 0.0005 p99 0.0005
  [fog control (density 0)] coverage: software 119878 px | gpu 119878 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [fog control (density 0)] max diff 0.3418 at (621, 384): software (0.1152,0.1319,0.1670) gpu (0.4570,0.4563,0.4648)
  [fog control (density 0)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog control (density 0)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog control (density 0)] interior MAE 0.0001 (17127 px) | edge MAE 0.0003 (101137 px) | interior max diff 0.0002 at (399, 277)
  [fog control (density 0)] diff histogram: <0.02 118242 | <0.05 5 | <0.1 0 | <0.2 0 | >=0.2 17
  [fog control (density 0)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [fog (density 0.006, software fog)] lighting parity (GPU vs software): MAE 0.0003 over 119878 covered pixels | p95 0.0005 p99 0.0006
  [fog (density 0.006, software fog)] coverage: software 119878 px | gpu 119878 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [fog (density 0.006, software fog)] max diff 0.3208 at (621, 384): software (0.1550,0.1732,0.2110) gpu (0.4758,0.4773,0.4902)
  [fog (density 0.006, software fog)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog (density 0.006, software fog)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog (density 0.006, software fog)] interior MAE 0.0001 (17127 px) | edge MAE 0.0003 (101137 px) | interior max diff 0.0002 at (222, 312)
  [fog (density 0.006, software fog)] diff histogram: <0.02 118242 | <0.05 5 | <0.1 0 | <0.2 1 | >=0.2 16
  [fog (density 0.006, software fog)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [fog (density 0.006, CPU fog reference)] lighting parity (GPU vs software): MAE 0.0003 over 119878 covered pixels | p95 0.0005 p99 0.0006
  [fog (density 0.006, CPU fog reference)] coverage: software 119878 px | gpu 119878 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [fog (density 0.006, CPU fog reference)] max diff 0.3208 at (621, 384): software (0.1550,0.1732,0.2110) gpu (0.4758,0.4773,0.4902)
  [fog (density 0.006, CPU fog reference)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog (density 0.006, CPU fog reference)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog (density 0.006, CPU fog reference)] interior MAE 0.0001 (17127 px) | edge MAE 0.0003 (101137 px) | interior max diff 0.0002 at (222, 312)
  [fog (density 0.006, CPU fog reference)] diff histogram: <0.02 118242 | <0.05 5 | <0.1 0 | <0.2 1 | >=0.2 16
  [fog (density 0.006, CPU fog reference)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [skinned geometry] SKIPPED: software deferred has no skinning path (RenderObject carries no bone palette)
```

### B. `cargo run --release --bin benchmark deferred`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: Deferred Render Pipeline (ow-render)
============================================================
  Shadow 1024^2               :    5.56 ms/frame
  Geometry 640x480 (81 objects) :    5.77 ms/frame
  Lighting + SSAO             :   21.86 ms/frame
  Post (bloom/tonemap/FXAA)    :   13.21 ms/frame
  Total deferred frame        :   46.41 ms/frame |   21.5 FPS
  Post bloom                 :    8.65 ms/frame
  Post tonemap               :    7.73 ms/frame
  Post fxaa                  :    6.16 ms/frame
  Post all                   :    9.74 ms/frame

============================================================
  BENCHMARK: Deferred Render Pipeline - GPU (ow-render / OpenGL)
============================================================
  640x480 deferred (81 objects):   11.68 ms/frame |       86 FPS
  software reference          :   46.41 ms/frame | speedup   4.0x
  centre pixel RGBA           : [164, 162, 165, 255]
  lighting parity (GPU vs software): MAE 0.0001 over 104402 covered pixels | p95 0.0004 p99 0.0005
  coverage: software 104402 px | gpu 104402 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  max diff 0.4908 at (283, 264): software (0.5866,0.5016,0.4929) gpu (0.0958,0.1088,0.1346)
  gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.9000148, y: 0.5, z: 2.7707114, w: 1.0 } depth=0.9907
  gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: 0.9, y: 0.49993667, z: 2.770575, w: 1.0 }
  interior MAE 0.0001 (72266 px) | edge MAE 0.0002 (31846 px) | interior max diff 0.0010 at (428, 238)
  diff histogram: <0.02 104103 | <0.05 3 | <0.1 1 | <0.2 2 | >=0.2 3
  geometry mismatch (sampled grid): 0/418 pixels differ by >0.1 m

  -- TAA-enabled parity variant --
  [TAA] first enabled frame vs lighting: max diff 0.000000
  [TAA] moving-camera history blend vs single frame: max diff 0.378662
  [TAA] static-camera convergence: mean diff 0.004173 | max diff 1.000000
  [TAA] settled vs single jittered frame: max diff 0.373535
  [TAA] reset_taa_history frame vs lighting: max diff 0.000000
  [TAA] camera-cut frame vs lighting: max diff 0.000000
  [TAA] non-finite pixels in every resolved readback: 0
  [TAA resolved] lighting parity (GPU vs software): MAE 0.0098 over 103916 covered pixels | p95 0.0691 p99 0.2539
  [TAA resolved] coverage: software 104402 px | gpu 104364 px | missing on gpu 486 | extra on gpu 448 | alpha mismatches 0
  [TAA resolved] max diff 0.5288 at (179, 282): software (0.0982,0.0789,0.0847) gpu (0.6270,0.4648,0.4241)
  [TAA resolved] gbuffer software albedo=Vec4 { x: 0.99999994, y: 0.99999994, z: 0.99999994, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: 3.7, y: -0.24352936, z: 2.3254943, w: 1.0 } depth=0.9914
  [TAA resolved] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: 3.1633856, y: 0.5, z: 3.7016578, w: 1.0 }
  [TAA resolved] interior MAE 0.0047 (72266 px) | edge MAE 0.0216 (31361 px) | interior max diff 0.3524 at (431, 202)
  [TAA resolved] diff histogram: <0.02 94852 | <0.05 2933 | <0.1 2846 | <0.2 1530 | >=0.2 1466
  [TAA resolved] geometry mismatch (sampled grid): 14/416 pixels differ by >0.1 m
  [TAA] resolved parity MAE 0.0098 (threshold 0.02) | p95 0.0691 | interior MAE 0.0047 | edge MAE 0.0216
  cube depth at Vec3 { x: 2.8, y: 0.5, z: 0.0 }: gpu 0.9790 software Some(0.978903) (face 5, px 136, py 21)
  [cube probe] face 0: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 1: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 2: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 3: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 4: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [cube probe] face 5: occluder renders at (147, 179) depth 0.9497 | GL sampler reads (147, 179) depth 0.9497
  [textured + normal map] lighting parity (GPU vs software): MAE 0.0000 over 265531 covered pixels | p95 0.0001 p99 0.0001
  [textured + normal map] coverage: software 265531 px | gpu 265920 px | missing on gpu 0 | extra on gpu 389 | alpha mismatches 0
  [textured + normal map] max diff 0.0027 at (561, 478): software (0.0269,0.0399,0.0602) gpu (0.0257,0.0381,0.0575)
  [textured + normal map] gbuffer software albedo=Vec4 { x: 0.21951973, y: 0.32503697, z: 0.45907992, w: 0.5 } normal=Vec4 { x: 0.26174906, y: -0.16203508, z: 0.9514368, w: 0.0 } world=Vec4 { x: -3.485752, y: -3.4424505, z: 0.0, w: 1.0 } depth=0.9838
  [textured + normal map] gbuffer gpu      albedo=Vec4 { x: 0.21960784, y: 0.3254902, z: 0.45882353, w: 0.5019608 } normal=Vec4 { x: 0.26171875, y: -0.1619873, z: 0.9511719, w: 0.0 } world=Vec4 { x: -3.4857426, y: -3.4424415, z: 0.0, w: 1.0 }
  [textured + normal map] interior MAE 0.0000 (260625 px) | edge MAE 0.0000 (2692 px) | interior max diff 0.0013 at (175, 92)
  [textured + normal map] diff histogram: <0.02 263317 | <0.05 0 | <0.1 0 | <0.2 0 | >=0.2 0
  [textured + normal map] geometry mismatch (sampled grid): 0/963 pixels differ by >0.1 m
  [non-uniform scale] lighting parity (GPU vs software): MAE 0.0001 over 34718 covered pixels | p95 0.0003 p99 0.0017
  [non-uniform scale] coverage: software 34718 px | gpu 34718 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [non-uniform scale] max diff 0.0031 at (315, 220): software (0.5994,0.6131,0.6394) gpu (0.5967,0.6104,0.6362)
  [non-uniform scale] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.45 } normal=Vec4 { x: 0.2435776, y: 0.55902946, z: 0.79256296, w: 0.1 } world=Vec4 { x: 0.06757837, y: 0.63737833, z: 1.8103204, w: 1.0 } depth=0.9845
  [non-uniform scale] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.4509804 } normal=Vec4 { x: 0.24353027, y: 0.55859375, z: 0.79248047, w: 0.099975586 } world=Vec4 { x: 0.06757617, y: 0.63739604, z: 1.8103073, w: 1.0 }
  [non-uniform scale] interior MAE 0.0001 (25441 px) | edge MAE 0.0001 (9277 px) | interior max diff 0.0030 at (316, 218)
  [non-uniform scale] diff histogram: <0.02 34718 | <0.05 0 | <0.1 0 | <0.2 0 | >=0.2 0
  [non-uniform scale] geometry mismatch (sampled grid): 0/136 pixels differ by >0.1 m
  [concave SSAO corner] software SSAO darkening: mean 0.0003 | max 0.1435
  [concave SSAO corner] lighting parity (GPU vs software): MAE 0.0001 over 254577 covered pixels | p95 0.0005 p99 0.0006
  [concave SSAO corner] coverage: software 254577 px | gpu 254577 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [concave SSAO corner] max diff 0.3021 at (499, 89): software (0.1852,0.1778,0.1767) gpu (0.4229,0.4417,0.4788)
  [concave SSAO corner] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.4999998, y: 2.4999886, z: 1.7532299, w: 1.0 } depth=0.9857
  [concave SSAO corner] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.5000143, y: 2.5, z: 1.7532582, w: 1.0 }
  [concave SSAO corner] interior MAE 0.0001 (242915 px) | edge MAE 0.0003 (8830 px) | interior max diff 0.1414 at (585, 363)
  [concave SSAO corner] diff histogram: <0.02 251735 | <0.05 5 | <0.1 1 | <0.2 3 | >=0.2 1
  [concave SSAO corner] geometry mismatch (sampled grid): 0/932 pixels differ by >0.1 m
  [second casting light] shadow owners: point 1, spot 1 (index 0 has cast_shadows=false)
  [second casting light] lighting parity (GPU vs software): MAE 0.0002 over 193866 covered pixels | p95 0.0004 p99 0.0006
  [second casting light] coverage: software 193866 px | gpu 193866 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [second casting light] max diff 0.3245 at (384, 208): software (0.4914,0.4035,0.4195) gpu (0.1670,0.2328,0.2983)
  [second casting light] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -2.485271, y: -1.2, z: -4.3590803, w: 1.0 } depth=0.9943
  [second casting light] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 0.0, z: 1.0, w: 0.0 } world=Vec4 { x: -1.7999941, y: 0.7851414, z: -0.39999998, w: 1.0 }
  [second casting light] interior MAE 0.0001 (187553 px) | edge MAE 0.0007 (4155 px) | interior max diff 0.0312 at (317, 278)
  [second casting light] diff histogram: <0.02 191696 | <0.05 2 | <0.1 0 | <0.2 0 | >=0.2 10
  [second casting light] geometry mismatch (sampled grid): 0/701 pixels differ by >0.1 m
  [fog control (density 0)] lighting parity (GPU vs software): MAE 0.0002 over 119878 covered pixels | p95 0.0005 p99 0.0005
  [fog control (density 0)] coverage: software 119878 px | gpu 119878 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [fog control (density 0)] max diff 0.3418 at (621, 384): software (0.1152,0.1319,0.1670) gpu (0.4570,0.4563,0.4648)
  [fog control (density 0)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog control (density 0)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog control (density 0)] interior MAE 0.0001 (17127 px) | edge MAE 0.0003 (101137 px) | interior max diff 0.0002 at (399, 277)
  [fog control (density 0)] diff histogram: <0.02 118242 | <0.05 5 | <0.1 0 | <0.2 0 | >=0.2 17
  [fog control (density 0)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [fog (density 0.006, software fog)] lighting parity (GPU vs software): MAE 0.0003 over 119878 covered pixels | p95 0.0005 p99 0.0006
  [fog (density 0.006, software fog)] coverage: software 119878 px | gpu 119878 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [fog (density 0.006, software fog)] max diff 0.3208 at (621, 384): software (0.1550,0.1732,0.2110) gpu (0.4758,0.4773,0.4902)
  [fog (density 0.006, software fog)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog (density 0.006, software fog)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog (density 0.006, software fog)] interior MAE 0.0001 (17127 px) | edge MAE 0.0003 (101137 px) | interior max diff 0.0002 at (222, 312)
  [fog (density 0.006, software fog)] diff histogram: <0.02 118242 | <0.05 5 | <0.1 0 | <0.2 1 | >=0.2 16
  [fog (density 0.006, software fog)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [fog (density 0.006, CPU fog reference)] lighting parity (GPU vs software): MAE 0.0003 over 119878 covered pixels | p95 0.0005 p99 0.0006
  [fog (density 0.006, CPU fog reference)] coverage: software 119878 px | gpu 119878 px | missing on gpu 0 | extra on gpu 0 | alpha mismatches 0
  [fog (density 0.006, CPU fog reference)] max diff 0.3208 at (621, 384): software (0.1550,0.1732,0.2110) gpu (0.4758,0.4773,0.4902)
  [fog (density 0.006, CPU fog reference)] gbuffer software albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5 } normal=Vec4 { x: -1.0, y: 0.0, z: 0.0, w: 0.0 } world=Vec4 { x: -6.0000005, y: -1.5016221, z: -2.0273988, w: 1.0 } depth=0.9884
  [fog (density 0.006, CPU fog reference)] gbuffer gpu      albedo=Vec4 { x: 1.0, y: 1.0, z: 1.0, w: 0.5019608 } normal=Vec4 { x: 0.0, y: 1.0, z: 0.0, w: 0.0 } world=Vec4 { x: -5.9971447, y: -1.5, z: -2.0238, w: 1.0 }
  [fog (density 0.006, CPU fog reference)] interior MAE 0.0001 (17127 px) | edge MAE 0.0003 (101137 px) | interior max diff 0.0002 at (222, 312)
  [fog (density 0.006, CPU fog reference)] diff histogram: <0.02 118242 | <0.05 5 | <0.1 0 | <0.2 1 | >=0.2 16
  [fog (density 0.006, CPU fog reference)] geometry mismatch (sampled grid): 0/427 pixels differ by >0.1 m
  [skinned geometry] SKIPPED: software deferred has no skinning path (RenderObject carries no bone palette)
```

### C. `cargo run --release --bin benchmark jobs`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: Job System & Parallel For (ow-platform)
============================================================
  Sequential integer mixing           :    46.97 ms |    425843596 ops/sec |    2.35 ns/op
  parallel_for integer mixing         :     6.42 ms |   3113518899 ops/sec |    0.32 ns/op
  7 workers                       :   7.31x speedup

All benchmark suites completed successfully.
```

### D. `cargo run --release --bin benchmark net`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: Entity Snapshot Replication (ow-net)
============================================================
  Initial sync 2000 entities    :    1.072 ms |  32 packets |    54.9 KB
  Steady delta 2000 entities  :    1.235 ms |  32 packets |    33.4 KB

All benchmark suites completed successfully.
```

### E. `cargo run --release --bin benchmark transport`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: Reliable Datagram Transport (ow-net)
============================================================
  500 messages x 200B, 5% loss  :    0.64 ms wall |   775916 msg/s
  datagrams sent=553 retrans=53 acked=497 dropped=47

All benchmark suites completed successfully.
```

### F1. `cargo run --release --bin benchmark audio`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: Software Audio Mixer (ow-audio)
============================================================
  Mix 1024 frames x 32 3D voices      :  2533.48 ms |      1616751 ops/sec |  618.52 ns/op

All benchmark suites completed successfully.
```

### F2. `cargo run --release --bin benchmark navigation`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: Navigation & A* (ow-world)
============================================================
  A* 512x512 maze path (reused scratch) :  1382.87 ms |          145 ops/sec | 6914336.50 ns/op

All benchmark suites completed successfully.
```

### F3. `cargo run --release --bin benchmark texture`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: RPFv7 Archive IO & Progressive Texture Streaming (ow-asset / ow-render)
============================================================
  Target GTA 5 Archive: D:\Games\Grand Theft Auto V\mods\x64e.rpf
  RPF Table of Contents parsed :     0.61 ms | 23 files | 6 folders | Encryption: Open
  GTA 5 Local Archive Stream   :    16.18 ms |     3.71 MB read |      229.5 MB/s throughput
  1000 Textures (512MB Budget) :   0.59 µs/frame | 1692047 FPS headroom |   50.3 MB active VRAM
  Progressive Mip Streamed     :   50.3 MB total | 283428.8 MB/s effective throughput | 0 evictions

All benchmark suites completed successfully.
```

### F4. `cargo run --release --bin benchmark rsc7`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: GTA 5 RSC7 Resource Parsing & 3D Mesh Extraction (ow-asset)
============================================================
  20000 RSC7 3D Drawables parsed :   100.27 ms |     199469 drawables/sec |    55.9 MB/s throughput
  Extracted Geometry Metrics   : 9 vertices | 12 triangles verified per model

All benchmark suites completed successfully.
```

### F5. `cargo run --release --bin benchmark rasterizer`

```text
╔══════════════════════════════════════════════════════════╗
║               Ferge Engine BENCHMARK SUITE               ║
║          High-Performance Subsystem Auditing             ║
╚══════════════════════════════════════════════════════════╝
Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)
Hardware Target: x86_64 Native

============================================================
  BENCHMARK: 3D Software Rasterization & Framebuffer Pipeline (ow-render)
============================================================
  640x480 Phong 3D Render Loop :   7.04 ms/frame |     142 FPS |   0.00 Mtris/sec
  Rasterizer Pixel Fill Rate   :    6.8 Mpixels/sec | 28921200 frags processed | 28906200 depth passed

All benchmark suites completed successfully.
```

### G1. Panic - full run (`cargo run --release --bin benchmark`)

```text
thread 'main' (16960) panicked at src\bin\benchmark.rs:2716:9:
GPU/software parity failed 1 focused-scene check(s):
  [concave SSAO corner] interior max diff 0.1414 at (585, 363) exceeds 0.1
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
error: process didn't exit successfully: `target\release\benchmark.exe` (exit code: 101)
```

### G2. Panic - `cargo run --release --bin benchmark deferred`

```text
thread 'main' (16484) panicked at src\bin\benchmark.rs:2716:9:
GPU/software parity failed 1 focused-scene check(s):
  [concave SSAO corner] interior max diff 0.1414 at (585, 363) exceeds 0.1
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
error: process didn't exit successfully: `target\release\benchmark.exe deferred` (exit code: 101)
```

