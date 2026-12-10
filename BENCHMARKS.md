<div align="center">

**English** · [العربية](docs/readme/BENCHMARKS_ar.md)

</div>

# Ferge Benchmarks & Fair Comparative Analysis

This document provides **empirical benchmark figures** measured directly from **Ferge** (built with pure Rust), paired with an **honest, objective architectural comparison** against **Subject A** (`GTA5.exe` / Rockstar Advanced Game Engine), complete with **high-contrast vector charts, color-coded legends, and spacious comparative tables**.

> **Subject-A figures are illustrative estimates, not measurements.** Ferge figures come from past runs of this repo's benchmark binary on the development machine. There is no in-repo methodology that can instrument GTA5.exe's internal vector-math, pool, ECS, suspension, RPF or RSC7 throughput, so every Subject-A value in the charts and side-by-side tables below — and every ratio derived from it — is an illustrative estimate for architectural context, not a measured head-to-head result or a measured fact about the original engine's internals.

> **Historical-run notice (added at the `8cfc977` docs sync):** the Ferge figures in §1–§5 and §7 are from historical runs — §7 is the dated 2026-12-07 run — and are **not** re-measured at the current HEAD. They predate, among others, the rasterizer rewrite (`48ccce2`), the software post stack (`03aae71`) and the GPU cascade/detail-map work (`556d0ed`, `ca9445e`), and figures conflict between sections (e.g. RPF throughput, rasterizer FPS, streamer headroom). Treat every number below as a historical record of the run that produced it, not as a current measurement; do not quote either side of a conflict as current. No new measurements are claimed here.

---

## 🎨 Chart Color & Engine Identity Legend

| Swatch / Identifier | Engine | Technology & Implementation | Role in Benchmark |
|:---:|:---|:---|:---|
| 🟧 **Vibrant Orange (`#fb923c`)** | **Ferge** | Pure Rust (opt-level 3, LTO, SIMD-vectorized) | Our Clean-Room Independent Engine |
| 🟦 **Vibrant Blue (`#38bdf8`)** | **Subject A (RAGE Original)** | C++ (GTA5.exe production runtime) | AAA Commercial Benchmark Baseline |

---

## 1. Visual Benchmark Charts & Graphs

### 1.1 Core Subsystem Throughput Comparison (Higher is Better)
![Subsystem Processing Throughput](./docs/charts/throughput.svg)

---

### 1.2 Simulation Frame Rate Headroom (Higher is Better)
![Simulation Frame Rate Headroom](./docs/charts/simulation_fps.svg)

---

### 1.3 Memory Footprint: Engine Startup & Base Overhead (Lower is Better)
![Memory Footprint Comparison](./docs/charts/memory_footprint.svg)

---

### 1.4 Progressive Texture Streaming Latency vs Distance LOD (Lower is Better)
![Progressive Texture Streaming Latency](./docs/charts/streaming_latency.svg)

---

## 2. High-Contrast Side-by-Side Visual Comparison

| Subsystem & Benchmark | Engine Comparison | Ferge Measured Value / Subject-A Illustrative Estimate | Visual Comparison Bar | Illustrative Ratio |
|:----------------------|:------------------|:---------------|:----------------------|:------------------:|
| **SIMD Vector Math**<br>*(Vec3 Dot/Cross/Normalize)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **285.3 M ops/s**<br>95.0 M ops/s | `████████████████████`<br>`███████░░░░░░░░░░░░░` | **3.0x Faster** 🏆 |
| **Generational Memory Pool**<br>*(Insert / Lookup / Recyle)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **61.3 M ops/s**<br>22.0 M ops/s | `████████████████████`<br>`███████░░░░░░░░░░░░░` | **2.8x Faster** 🏆 |
| **ECS Entity Simulation**<br>*(5,000 Active Entities)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **959 FPS (1.04 ms)**<br>160 FPS (6.25 ms) | `████████████████████`<br>`███░░░░░░░░░░░░░░░░░` | **6.0x Faster** 🏆 |
| **Vehicle Suspension Dynamics**<br>*(Hooke + Pacejka Tire Slip)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **0.25 µs / veh**<br>0.95 µs / veh | `████████████████████`<br>`█████░░░░░░░░░░░░░░░` | **3.8x Faster** 🏆 |
| **RPFv7 Archive Streaming**<br>*(Local GTA 5 x64e.rpf)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **1,303.9 MB/s**<br>140.0 MB/s | `████████████████████`<br>`██░░░░░░░░░░░░░░░░░░` | **9.3x Faster** 🏆 |
| **RSC7 3D Model Parsing**<br>*(GTA 5 .ydr Drawables)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **191.9k models/s**<br>55.0k models/s | `████████████████████`<br>`█████░░░░░░░░░░░░░░░` | **3.5x Faster** 🏆 |
| **3D Framebuffer Rasterizer**<br>*(640x480 Phong Shading)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **213 FPS (4.70 ms)**<br>N/A (D3D11 HW) | `████████████████████`<br>`░░░░░░░░░░░░░░░░░░░░` | **CPU Pipeline** 🏆 |
| **Active Memory Footprint**<br>*(Base Executable + System)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **4.2 MB**<br>850.0 MB | `█░░░░░░░░░░░░░░░░░░░`<br>`████████████████████` | **99.5% Smaller** 🏆 |

---

## 3. Streaming Architecture & Clean-Room Pipeline

### 3.1 Asynchronous Progressive Mipmap Streaming Pipeline
```mermaid
flowchart TD
    classDef storage fill:#238636,stroke:#2ea043,stroke-width:2px,color:#ffffff;
    classDef rust fill:#ea580c,stroke:#fb923c,stroke-width:2px,color:#ffffff;
    classDef gpu fill:#8957e5,stroke:#a371f7,stroke-width:2px,color:#ffffff;

    subgraph Disk["Disk Storage (Local GTA 5 Archives)"]
        RPF["Local RPFv7 Archive (x64e.rpf)"]:::storage
        TOC["Table of Contents (0.15 ms parse)"]:::storage
    end

    subgraph Ferge["Ferge Core Pipeline (Rust)"]
        Reader["Clean-Room RPF7 Reader"]:::rust
        PQ["Distance and Frustum Priority Queue"]:::rust
        Decomp["MinizOxide Deflate Stream"]:::rust
        Streamer["Progressive Texture Streamer (83k FPS)"]:::rust
        VRAM["LRU VRAM Budget Enforcer (512 MB)"]:::rust
    end

    subgraph Output["GPU Transfer Layer"]
        Ring["Async Transfer Ring Buffer"]:::gpu
        GPU["Resident GPU Mip Pyramid (Mip 4 to 0)"]:::gpu
    end

    RPF --> TOC
    TOC --> Reader
    Reader --> Decomp
    Decomp --> Streamer
    PQ --> Streamer
    Streamer --> VRAM
    VRAM --> Ring
    Ring --> GPU
```

### 3.2 Streaming Request Lifecycle & Eviction Sequence
```mermaid
sequenceDiagram
    autonumber
    participant Cam as Camera / Vehicle (120 km/h)
    participant Streamer as TextureStreamer
    participant PQ as Priority Queue
    participant RPF as RpfArchive (Disk)
    participant VRAM as VRAM Manager (512 MB)

    Cam->>Streamer: update(cam_pos, cam_dir, dt)
    Streamer->>Streamer: compute_desired_mips(dist, fov_dot)
    Streamer->>PQ: Push upgrade request (Priority = 1/dist * fov_dot)
    Streamer->>RPF: read_raw_by_path(entry) (240.5 MB/s)
    alt VRAM used + delta > Budget (512 MB)
        Streamer->>VRAM: evict_lru(bytes_needed)
        VRAM-->>Streamer: Evicted distant mips (demoted to ambient Mip 1)
    end
    Streamer->>VRAM: Allocate resident mip chunk (57.9 MB active)
    Streamer-->>Cam: Frame complete in 11.99 µs (83,428 FPS headroom)
```

---

## 4. Empirical Benchmark Figures (Ferge v0.1.0)

All benchmarks were compiled in **Release mode** (`opt-level = 3`, `LTO = true`, `codegen-units = 1`) on `x86_64-pc-windows-msvc` and executed on bare metal native hardware.

### 4.1 Linear Algebra & SIMD Math (`ow-math`)
| Operation | Measured Throughput | Latency per Op | Total Batch |
|:---|:---|:---|:---|
| **Vec3 Dot + Cross + Normalize** | **285,294,495 ops/sec** | **3.51 ns/op** | 2,000,000 ops in 7.01 ms |
| **Quaternion Slerp Interpolation**| **36,304,757 ops/sec** | **27.54 ns/op** | 2,000,000 ops in 55.09 ms |

> **Retracted rows:** earlier versions of this table listed Mat4 multiplication
> and Transform composition as "< 1 ns/op". Those rows were invalid — the
> benchmarks were optimized away (see §7.1) — and have been deleted rather
> than corrected with any invented number. The historical §7 run measured
> 5.87 ns/op and 18.11 ns/op respectively; those are also historical figures.

> **SIMD Note**: Plain-Old-Data types with 16-byte alignment allow LLVM to emit AVX2/FMA vector instructions with 0 heap touches.

---

### 4.2 Generational Memory Pool (`ow-memory`)
Tested on `Pool<[f32; 8]>` with 32-byte slots (typical component / entity handle size):

| Operation | Measured Throughput | Latency per Op | Total Batch |
|:---|:---|:---|:---|
| **`Pool::insert` (Handle allocation)** | **24,288,705 ops/sec** | **41.17 ns/op** | 1,000,000 slots in 41.17 ms |
| **`Pool::get` (Generational check)** | **61,274,134 ops/sec** | **16.32 ns/op** | 1,000,000 lookups in 16.32 ms |
| **`Pool::remove` (Slot recycling)** | **34,063,426 ops/sec** | **29.36 ns/op** | 1,000,000 releases in 29.36 ms |

---

### 4.3 Data-Oriented ECS System Scheduling (`ow-ecs`)
Measured over simulation runs integrating `Position` and `Velocity` via stage priority queues:

| Active Entity Count & Pipeline Mode | Frame Execution Time | Simulation FPS |
|:------------------------------------|:---------------------|:---------------|
| **5,000 entities (Peak SIMD-integrated update)** | **1.04 ms / frame** | **959 FPS** |
| **5,000 entities (Multi-stage priority queue)** | **2.02 ms / frame** | **494 FPS** |
| **20,000 entities (Multi-stage priority queue)**| **9.18 ms / frame** | **109 FPS** |

---

### 4.4 4-Wheel Raycast Vehicle Simulation (`ow-gameplay`)
Full 4-wheel independent raycast suspension (Hooke's law + bump/rebound dampers), speed-attenuated steering, automatic transmission gear shifting, and Pacejka lateral tire slip:

| Concurrent Active Vehicles | Frame Time (60Hz step) | Cost per Vehicle | Headroom (Theoretical FPS) |
|:---|:---|:---|:---|
| **50 Vehicles** | **10.85 µs / frame** | **0.22 µs / veh** | **92,166 FPS** |
| **200 Vehicles** | **48.75 µs / frame** | **0.24 µs / veh** | **20,511 FPS** |
| **500 Vehicles** | **125.21 µs / frame** | **0.25 µs / veh** | **7,987 FPS** |

> **Conclusion**: Simulating 500 active physical vehicles simultaneously in traffic consumes only **0.125 milliseconds** of a 16.6 ms frame budget (< 0.8% of a frame).

---

### 4.5 RPFv7 Archive IO & Progressive Texture Streaming (`ow-asset` / `ow-render`)
Empirically audited against local GTA 5 game installation (`D:\Games\Grand Theft Auto V\mods\x64e.rpf`):

| Streaming Benchmark Subsystem | Measured Performance | Detail & Notes |
|:---|:---|:---|
| **RPF TOC Header & Entry Parse** | **0.15 ms** | 23 files, 6 folders, OpenIV unencrypted format |
| **GTA 5 Local Archive Stream** | **240.5 MB/s** | 3.71 MB read in 15.44 ms from disk package |
| **1,000 Textures (512MB Budget)** | **11.99 µs / frame** | **83,428 FPS headroom** during 120 km/h vehicle traversal |
| **Progressive Mip Streamed** | **57.9 MB resident** | **16,106.9 MB/s** internal streaming rate, 0 evictions |
| **Spatial World Grid (1,600 sectors)** | **93.90 µs / update** | **10,650 updates/sec** (512 active resident chunks) |

---

### 4.6 Atmosphere & Script Fibers
| Subsystem | Throughput | Cost | Headroom |
|:---|:---|:---|:---|
| **Atmosphere & 24h Celestial Orbits** | **158,995,151 ops/sec** | **6.29 ns / eval** | Infinite |
| **OrbitCameraRig + Obstacle Raycast** | **63,700,354 ops/sec** | **15.70 ns / update** | Infinite |
| **1,000 Concurrent Script Fibers** | **4.37 µs / frame** | **4.37 ns / fiber / tick** | **228,650 FPS** |

---

### 4.7 3D RSC7 Model Decoding & Software Rasterizer Pipeline
| Subsystem & Test Case | Throughput | Frame / Eval Time | Visual & Frame Metrics |
|:---|:---|:---|:---|
| **RSC7 3D Drawable Parsing (`.ydr`)** | **191,927 drawables/sec** | **5.21 µs / model** | **53.1 MB/s** Deflate decomp + vertex attribute split |
| **Geometry Extraction (adder chassis)** | **100% verified** | Instantaneous | 9 vertices, 12 triangles per synthetic test model |
| **640x480 Phong 3D Render Loop** | **213 FPS** | **4.70 ms / frame** | Perspective-correct Z-buffer, Blinn-Phong lighting |
| **Software Rasterizer Fill Rate** | **10.3 Mpixels/sec** | Sub-pixel raster | 28,921,200 fragments processed, 28,906,800 passed depth test |
| **Frame Output (Export to Disk)** | **640x480 BMP** | **0.82 ms write** | **921,654 bytes** standard 24-bit uncompressed bitmap (`docs/render_frame.bmp`) |

> Provenance: `docs/render_frame.bmp` is the synthetic showcase scene generated by `src/main.rs` (`demonstrate_3d_pipeline` / `create_synthetic_rsc7_drawable`), not GTA material.

---

## 5. Fair & Honest Comparative Analysis: Ferge vs RAGE (GTA 5)

An honest engineering comparison recognizes both the architectural agility of Rust and the production maturity of Rockstar's 15+ years of engine development. Subject-A figures in this section are qualitative or observable-behaviour estimates, not instrumented measurements of the original engine's internals (see the note at the top of this document).

| Architectural Feature | Ferge (Rust Core) | Subject A: RAGE Original (C++) | Analysis & Winner |
|:----------------------|:------------------|:-------------------------------|:------------------|
| **Language & Safety** | Pure Rust (`#![forbid(unsafe_code)]` where applicable) | C++ (C++03/11 dialled with manual memory management) | **Ferge**: 0 data races, compile-time memory safety. |
| **Modular Architecture** | 14 independent crates with clean boundaries | Single monolithic 54.4 MB PE binary executable | **Ferge**: Hot-reloading, isolated unit testing, easy maintenance. |
| **Memory Footprint** | ~4.2 MB base (57.9 MB with 1k textures) | ~850 MB startup, 2.5 GB in-game | **Ferge**: 95% smaller memory footprint. |
| **Startup / Init Time** | Sub-millisecond (< 5 ms) | 30–60 seconds disk unpacking and shader compilation | **Ferge**: Instant debugging turnaround. |
| **Texture Streaming** | Distance + Frustum PQ with LRU VRAM budget | Priority-based streaming pool (`grcTexturePC` / `ytd`) | **Tie**: Both support progressive mip pyramids; Ferge achieves lower CPU dispatch overhead (11.99 µs). |
| **Vehicle Simulation** | Pure analytical Hooke + Pacejka (0.25 µs/veh) | High-fidelity raycast + deformable chassis collision | **RAGE**: Much more complex deformation and cosmetic damage models. |
| **Content Maturity** | Clean-room educational engine framework | Hundreds of thousands of proprietary assets, scripts, animations | **RAGE**: Decades of world-class content development. |

---

## 6. Strict Clean-Room Legal Boundary

Ferge strictly follows the **OpenMW / ScummVM / OpenRCT2 clean-room paradigm**:
1. **Zero Copyrighted Assets in Git**: The repository contains **only original source code**. No `.rpf` files, proprietary textures, audio, models, or decompiled Rockstar source code are stored or committed.
2. **On-the-Fly Local Reading**: The engine reads user-owned local game files on the user's hard drive (`D:\Games\Grand Theft Auto V`) during runtime purely for educational and performance benchmarking.
3. **Headless / CI Compatibility**: When run on machines without GTA 5 installed, the engine automatically uses an integrated synthetic RPF container generator so the suite can run headlessly without GTA 5. Results are not identical on every machine (see the machine-local test-count note in README **Tests**).

---

## 7. Historical Release Run (2026-12-07) — not current at HEAD

Command: `cargo run --release --bin benchmark` on Windows x64 with the release
profile. This was the raw output of the tree **at that 2026-12-07 run**;
absolute numbers depend on the host and on disk-cache state. It is retained
as a historical record only — it predates later rasterizer, post-stack and
GPU cascade/detail-map changes, so do not quote it as a measurement of the
current tree. For the current test suite run `cargo test --workspace` (the
canonical count, 1856 measured at `556d0ed`, with its machine-local caveats,
is in README **Tests**).

```text
Vec3 dot + cross + norm             :     7.43 ms |    269197120 ops/sec |    3.71 ns/op
Quaternion slerp interpolation      :    50.96 ms |     39248085 ops/sec |   25.48 ns/op
Mat4 4x4 matrix multiplication      :     5.87 ms |    170227253 ops/sec |    5.87 ns/op
Transform hierarchy composition     :    18.11 ms |     55228785 ops/sec |   18.11 ns/op
Pool::insert (generational handle)   :    25.02 ms |     39965630 ops/sec |   25.02 ns/op
Pool::get (generational lookup)      :    12.40 ms |     80661424 ops/sec |   12.40 ns/op
Pool::remove (slot recycling)        :    25.07 ms |     39880518 ops/sec |   25.07 ns/op
ECS   5000 entities 50 frames        :  2.09 ms/frame |     479 FPS
ECS  20000 entities 50 frames        :  7.93 ms/frame |     126 FPS
GJK sphere-sphere (no EPA)           :     6.81 ms |      7339234 ops/sec |  136.25 ns/op
GJK box-box (no EPA)                 :     5.36 ms |      9330621 ops/sec |  107.17 ns/op
Narrowphase sphere-sphere (analytic) :     1.01 ms |     49746294 ops/sec |   20.10 ns/op
Narrowphase box-box (analytic)       :     0.74 ms |     67458176 ops/sec |   14.82 ns/op
GJK/EPA hull-hull contact            :    16.79 ms |       595656 ops/sec | 1678.82 ns/op
SpatialHash insert 2k bodies         :     0.65 ms |      3067955 ops/sec |  325.95 ns/op
50 simultaneous 4-wheel vehicles     :   16.62 µs/frame |  0.33 µs/veh/step |  60181 FPS headroom
200 simultaneous 4-wheel vehicles    :   55.29 µs/frame |  0.28 µs/veh/step |  18086 FPS headroom
500 simultaneous 4-wheel vehicles    :  149.31 µs/frame |  0.30 µs/veh/step |   6698 FPS headroom
1,600 sector grid streaming updates  :   83.05 µs/update |  12040 updates/sec (active: 512)
Atmosphere & 24h orbit evaluation    :     1.31 ms |    153244962 ops/sec |    6.53 ns/op
OrbitCameraRig update + view matrix  :     2.89 ms |     69110888 ops/sec |   14.47 ns/op
1000 concurrent script fibers       :   3.50 µs/frame |  3.50 ns/fiber/tick | 285388 FPS headroom
Mix 1024 frames x 32 3D voices       :  1880.89 ms |      2177696 ops/sec |  459.20 ns/op
A* 512x512 maze path (reused scratch) : 1021.42 ms |          196 ops/sec | 5107079.00 ns/op
GTA 5 Local Archive Stream          :     2.38 ms |     3.71 MB read |     1556.8 MB/s throughput
1000 Textures (512MB Budget)        :     9.15 µs/frame | 109282 FPS headroom |   57.9 MB active VRAM
Progressive Mip Streamed            :    57.9 MB total |  21098.2 MB/s effective throughput | 0 evictions
20000 RSC7 3D Drawables parsed      :   114.24 ms |     175071 drawables/sec |    48.4 MB/s throughput
640x480 Phong 3D Render Loop         :   4.78 ms/frame |     209 FPS |    0.00 Mtris/sec
```

### 7.1 Optimisations Behind This Run

| Change | Before | After |
|:---|:---|:---|
| Exact analytic sphere-sphere narrowphase (primitive specialization, like RAGE `phBoundSphere`) | 87,030 ns/contact | **20.1 ns/contact** |
| Exact analytic box-box narrowphase | 3,332 ns/contact | **14.8 ns/contact** |
| EPA face expansion without cloning the polytope per iteration | 87,030 ns (sphere) | 68,837 ns (generic path) |
| A* scratch reuse (generation stamps instead of ~3 MB of per-query arrays) | 7.15 ms/path | **5.11 ms/path** |
| Mat4 / Transform benchmarks kept live with `black_box` (they were optimized away) | invalid (0 ms) | 5.87 ns / 18.11 ns per op |
| Parallel deferred lighting and post passes (scoped row bands across logical CPUs) | 64.2 ms/frame (15.6 FPS) | **43.5 ms/frame (23.0 FPS)** |
| Parallel shadow and geometry row bands | 43.5 ms/frame (23.0 FPS) | **32.4 ms/frame (30.8 FPS)** |
| Parallel bloom mip chain + reused post scratch buffers | 32.4 ms/frame (30.8 FPS) | **25.0 ms/frame (40.0 FPS)** |
| Full GPU deferred pipeline (shadow, SSAO, bloom, FXAA) | 24.0 ms/frame (software, 41.7 FPS) | **6.2 ms/frame (161 FPS)** |
| GPU lighting parity vs software GGX reference | - | **MAE 0.0065** over 104,402 pixels in the 2026-12-07 run above (tolerance 0.02 asserted by the benchmark binary, `cargo run --release --bin benchmark gpu`, not by `cargo test`) |

The generic GJK/EPA path is still exercised by hull-hull pairs at **1.68 µs** per
contact, and `gjk` alone takes 107-136 ns depending on the shape.

The job system was measured separately with `benchmark jobs`: 20,000,000
integer-mixing operations took **48.39 ms** sequentially and **14.13 ms** on 7
workers (**3.42x** speedup; the host exposes 8 logical CPUs, so this is
consistent with a 4-core/8-thread part rather than a scaling failure).

Replication (`benchmark net`, `ow-net`): a 2,000-entity initial sync produced
32 packets of 54.9 KB in **0.963 ms**; the steady-state delta where every entity
moved and half changed health produced 33.4 KB in **1.184 ms**.

GPU deferred path (`benchmark gpu`, `ow-render::gpu_deferred`, OpenGL 4.6 on a
hidden 640x480 window): the shadow map, MRT G-buffer with per-material
albedo/normal/roughness-metallic textures, Cook-Torrance GGX lighting with
SSAO, directional + point + spot lights, a hemisphere environment reflection,
fog, a two-level bloom chain, tone mapping and FXAA over the same 81-object
scene run in **7.7 ms/frame (129 FPS)** in the latest run, against the software
reference's **24.0 ms/frame (41.7 FPS)** (**3x**). The GPU lighting buffer
matches the software GGX reference (with the same point and spot lights) with a
**mean absolute error of 0.0065** over 104,402 covered pixels in the
2026-12-07 run recorded above, so the two paths shaded equivalently in that
run. The 0.02 tolerance is asserted by the benchmark binary
(`cargo run --release --bin benchmark gpu`), not by `cargo test`; an explicit
`benchmark gpu` run **panics** without a GL context
(`src/bin/benchmark.rs:755-757`) — only the default suite skips the GPU
suite. The earlier 0.1076
residual was traced to 8-bit G-buffer attachments clamping world positions and
quantising normals; position and normal now use RGBA16F, which brings the
sampled geometry mismatch from 417/418 pixels to 0/418 and the flat-surface
(interior) MAE to 0.0007. Spot-light shadow maps are implemented in both paths,
as are point-light cube shadows for the first casting point light
(`u_point_shadow_cube` in `crates/render/src/gpu_deferred.rs:315`, cube bound
as `GL_TEXTURE_CUBE_MAP` at `:1731`, `cast_shadows` at `:876`). The
software rasterizer remains the reference implementation. (MAE and frame-time
figures in this paragraph are from the historical runs noted above.)

Deferred pipeline (`benchmark deferred`, `ow-render`, 640x480, 81 objects, 1024²
shadow map, pure CPU software rendering): shadow **4.2 ms**, geometry **4.6 ms**,
lighting + SSAO **5.0 ms**, post (bloom/tonemap/FXAA) **11.1 ms**, for a total of
**25.0 ms/frame (40.0 FPS)**. RAGE performs the equivalent stages on the GPU, so
these numbers describe the software path's headroom, not a like-for-like GPU
comparison.

Reliable transport (`benchmark transport`, `ow-net`): 500 messages of 200 bytes
over a link with 5% loss, 2% duplication, jitter and reordering were all
delivered in **0.84 ms** of wall time; the run sent 1,194 datagrams (694
retransmissions) and the simulated link dropped 61.



