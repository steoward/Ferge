<div align="center">

**English** · [العربية](docs/readme/README_ar.md)

</div>

# Ferge

A high-performance, clean-room open-world game engine written in **Rust**, built from scratch using
independent architecture and original implementation, designed to match the
architectural capabilities of AAA engines such as Rockstar's RAGE (GTA V).

---

## 🎨 Engine Identity & Chart Color Legend

To eliminate ambiguity across all visual charts and performance graphs:

| Swatch / Identifier | Engine | Technology & Implementation | Role in Benchmark |
|:---:|:---|:---|:---|
| 🟧 **Vibrant Orange (`#fb923c`)** | **Ferge** | Pure Rust (opt-level 3, LTO, SIMD-vectorized) | Our Clean-Room Independent Engine |
| 🟦 **Vibrant Blue (`#38bdf8`)** | **Subject A (RAGE Original)** | C++ (GTA5.exe production runtime) | AAA Commercial Benchmark Baseline |

---

## Visual Architecture, Asset & Rendering Pipeline

```mermaid
flowchart TD
    classDef storage fill:#238636,stroke:#2ea043,stroke-width:2px,color:#ffffff;
    classDef rust fill:#ea580c,stroke:#fb923c,stroke-width:2px,color:#ffffff;
    classDef gpu fill:#8957e5,stroke:#a371f7,stroke-width:2px,color:#ffffff;

    subgraph Disk["Disk Storage (Local GTA 5 Archives)"]
        RPF["Local RPFv7 Archive (x64e.rpf)"]:::storage
        TOC["Table of Contents (0.15 ms parse)"]:::storage
        YDR["RSC7 3D Models (.ydr Drawables)"]:::storage
    end

    subgraph Ferge["Ferge Core Pipeline (Rust)"]
        Reader["Clean-Room RPF7 Reader"]:::rust
        RscParser["RSC7 3D Model & Mesh Extractor"]:::rust
        PQ["Distance and Frustum Priority Queue"]:::rust
        Decomp["MinizOxide Deflate Stream"]:::rust
        Streamer["Progressive Texture Streamer"]:::rust
        VRAM["LRU VRAM Budget Enforcer (512 MB)"]:::rust
        Rasterizer["3D Software Rasterizer (Z-Buffer / Phong)"]:::rust
    end

    subgraph Output["Rendering & Frame Output"]
        Ring["Async Transfer Ring Buffer"]:::gpu
        GPU["Resident GPU Mip Pyramid (Mip 4 to 0)"]:::gpu
        FB["FrameBuffer (640x480)"]:::gpu
        BMP["Exported Bitmap (docs/render_frame.bmp)"]:::storage
    end

    RPF --> TOC
    TOC --> Reader
    Reader --> Decomp
    Decomp --> Streamer
    TOC --> YDR
    YDR --> RscParser
    RscParser --> Rasterizer
    PQ --> Streamer
    Streamer --> VRAM
    VRAM --> Ring
    Ring --> GPU
    Rasterizer --> FB
    FB --> BMP
```

---

## Visual Performance Benchmarks

> **Historical figures:** the charts and Ferge values in this section are from
> past runs of this repo's benchmark binary on the development machine (the
> dated run recorded in BENCHMARKS.md §7 is 2026-12-07). They are **not**
> re-measured at the current HEAD and must not be quoted as current
> measurements; where figures conflict between sections, treat both as
> historical records.

### 1. Subsystem Throughput Comparison (Higher is Better)
![Subsystem Processing Throughput](./docs/charts/throughput.svg)

### 2. Simulation Frame Rate Headroom (Higher is Better)
![Simulation Frame Rate Headroom](./docs/charts/simulation_fps.svg)

### 3. Memory Footprint Comparison (Lower is Better)
![Memory Footprint Comparison](./docs/charts/memory_footprint.svg)

### 4. Progressive Texture Streaming Latency vs Distance (Lower is Better)
![Progressive Texture Streaming Latency](./docs/charts/streaming_latency.svg)

---

## High-Contrast Side-by-Side Comparison

> **Subject-A figures are illustrative estimates, not measurements.** The Ferge values below come from past runs of this repo's benchmark binary on the development machine. There is no in-repo methodology that can instrument GTA5.exe's internal vector-math, pool, ECS, suspension, RPF or RSC7 throughput, so every Subject-A (RAGE Original) value in this table and in the charts above — and every ratio derived from it — is an illustrative estimate for architectural context, not a measured head-to-head result.

| Subsystem & Benchmark | Engine Comparison | Ferge Measured Value / Subject-A Illustrative Estimate | Visual Comparison Bar | Illustrative Ratio |
|:----------------------|:------------------|:---------------|:----------------------|:------------------:|
| **SIMD Vector Math**<br>*(Vec3 Dot/Cross/Normalize)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **286.0 M ops/s**<br>95.0 M ops/s | `████████████████████`<br>`███████░░░░░░░░░░░░░` | **3.0x Faster** 🏆 |
| **Generational Memory Pool**<br>*(Insert / Lookup / Recyle)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **62.6 M ops/s**<br>22.0 M ops/s | `████████████████████`<br>`███████░░░░░░░░░░░░░` | **2.8x Faster** 🏆 |
| **ECS Entity Simulation**<br>*(5,000 Active Entities)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **959 FPS (1.04 ms)**<br>160 FPS (6.25 ms) | `████████████████████`<br>`███░░░░░░░░░░░░░░░░░` | **6.0x Faster** 🏆 |
| **Vehicle Suspension Dynamics**<br>*(Hooke + Pacejka Tire Slip)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **0.26 µs / veh**<br>0.95 µs / veh | `████████████████████`<br>`█████░░░░░░░░░░░░░░░` | **3.6x Faster** 🏆 |
| **RPFv7 Archive Streaming**<br>*(Local GTA 5 x64e.rpf)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **1,303.9 MB/s**<br>140.0 MB/s | `████████████████████`<br>`██░░░░░░░░░░░░░░░░░░` | **9.3x Faster** 🏆 |
| **RSC7 3D Model Extraction**<br>*(GTA 5 .ydr Drawables)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **191.9k models/s**<br>55.0k models/s | `████████████████████`<br>`█████░░░░░░░░░░░░░░░` | **3.5x Faster** 🏆 |
| **3D Framebuffer Rasterizer**<br>*(640x480 Phong Shading)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **213 FPS (4.70 ms)**<br>N/A (D3D11 HW) | `████████████████████`<br>`░░░░░░░░░░░░░░░░░░░░` | **CPU Pipeline** 🏆 |
| **Active Memory Footprint**<br>*(Base Executable + System)* | 🟧 **Ferge (Rust)**<br>🟦 **RAGE Original (C++)** | **4.2 MB**<br>850.0 MB | `█░░░░░░░░░░░░░░░░░░░`<br>`████████████████████` | **99.5% Smaller** 🏆 |

> **Full Detailed Benchmarks**: See [BENCHMARKS.md](BENCHMARKS.md) for complete empirical data tables, cache hit analysis, and architectural comparisons.

---

## Legal Clean-Room Notice

This project is a **strict clean-room implementation** following the established legal paradigm of **OpenMW**, **ScummVM**, and **OpenRCT2**:
1. **Zero Copyrighted Assets in Git**: No source code, binary code, textures, audio, models, `.rpf` archives, or any other protected assets from Rockstar Games or Take-Two Interactive are copied, stored, or distributed in this repository.
2. **On-the-Fly Local Reading**: The engine reads user-owned local game files on the user's hard drive (`D:\Games\Grand Theft Auto V`) during runtime purely for educational and performance benchmarking.
3. **Headless / CI Compatibility**: When run on machines without GTA 5 installed, the engine automatically uses an integrated synthetic RPF container generator so the suite can run headlessly without GTA 5. Results are not identical on every machine (see the machine-local test-count note under **Tests**).
4. **Architectural Analysis**: Binary analysis of legally owned binaries via REA and Ghidra was restricted strictly to observing publicly derivable architectural concepts (spatial streaming, predictive caching, 4-wheel raycast vehicle handling, cooperative script fibers, astronomical day/night cycles). Mathematical equations (Hooke's law, Pacejka slip models, celestial orbital mechanics) and module boundaries are not copyrightable.

All code in this repository was authored from scratch in Rust.

---

## Engine Architecture

```
┌────────────────────────────────────────────────────────────────────────┐
│                              World Layer                               │
│   spatial streaming · astronomical sky · dynamic weather · traffic     │
├────────────────────────────────────────────────────────────────────────┤
│                            Gameplay Layer                              │
│   character · 4-wheel handling · weapons · AI · quests · script fibers │
├────────────────────────────────────────────────────────────────────────┤
│                           Animation & Asset                            │
│   skeletal rigs · blend trees · 2-bone IK · glTF 2.0 / RPFv7 streaming │
├────────────────────────────────────────────────────────────────────────┤
│                          Core Engine Layer                             │
│   memory · input · physics (GJK/EPA) · render passes · audio · ECS     │
├────────────────────────────────────────────────────────────────────────┤
│                           Platform Layer                               │
│   window · filesystem · thread pool · time · dynamic library loading   │
└────────────────────────────────────────────────────────────────────────┘
```

## Crates

| Crate | Responsibility |
|---|---|
| `ow-math` | `Vec2/3/4`, `Mat3/4`, `Quat`, `Transform` (SIMD-ready POD) |
| `ow-core` | Engine bootstrap, event bus, scene graph, resources |
| `ow-memory` | Generational pool allocator, bump allocator, free-list, stack |
| `ow-input` | Keyboard, mouse, gamepad with deadzone mapping & actions |
| `ow-ecs` | Data-oriented ECS with stage/priority scheduling |
| `ow-physics` | Rigid bodies, colliders, GJK/EPA narrowphase, SpatialHash broadphase, raycasts, Verlet cloth & rope |
| `ow-render` | Cameras, meshes, materials, shaders, lights, multi-pass deferred pipeline (cascaded shadow maps, point-cube shadows, G-buffer with per-material albedo/normal/detail/wrinkle maps, GGX lighting, SSAO, TAA, bloom/tone-mapping/FXAA post), particle system, progressive texture streamer |
| `ow-audio` | Software 3D audio mixer: WAV decoding, voice management with stealing, spatial attenuation & panning, occlusion, reverb zones, buses and a master bus (3-band EQ, compressor, limiter) |
| `ow-animation`| Bone hierarchies, keyframe tracks, blend trees, layered state machine with masks/additive overlays, 2-bone IK, morph targets/visemes, GPU skinning matrices, humanoid skeleton retargeting |
| `ow-asset` | glTF 2.0 & binary GLB container loader, JSON parser, clean-room RPFv7 archive reader with bounded inflate and encrypted-entry rejection, RAGE RSC7 resource reader (.ydr/.ydd/.yft/.ytd), RAGE-style virtual filesystem, async asset streamer |
| `ow-gameplay` | Character controller, 4-wheel vehicle physics (transmission & slip), weapons, AI, cooperative script fibers and the YSC-like script VM (call frames, waits, budgets, snapshots) |
| `ow-world` | World streaming with predictive velocity caching, 24h day/night, dynamic weather, orbit camera rig, ambient population & traffic, hierarchical grid navigation/A* with off-mesh portals, heightfield/water |
| `ow-net` | Entity snapshot replication and reliable sequenced transport: quantized state, field-level deltas, interest management, bounded packet planning, AIMD congestion control with ACK/SACK retransmission over a lossy link, UDP link binding, session handshake with heartbeat/timeout, replay window, epoch-based key rotation, a multi-client session table, and production ChaCha20-Poly1305 AEAD + X25519 key exchange (RustCrypto) behind the `Aead`/`KeyExchange` traits, with authenticated handshake v2 (transcript binding, identity signatures, CONFIRM, trust policy) |
| `ow-platform` | Cross-platform windowing, parallel job system (joinable jobs + parallel-for), filesystem, timers, dynamic libraries |

The workspace also builds `ferge-prologue` (the playable Ludendorff mission in
`prologue/`, bin defined at `prologue/Cargo.toml:13-15`) and the root `ferge`
showcase package.

## Build & Verify

```bash
cargo build --workspace          # debug build (0 warnings)
cargo build --workspace --release # optimized release build
cargo test --workspace           # run full test suite (1856 measured at 556d0ed on the development machine; see Tests)
cargo clippy --workspace -- -D warnings # strict clippy verification (0 warnings)
cargo run --bin ferge           # run engine simulation showcase (root src/main.rs, not the playable game)
cargo run --bin ferge-prologue  # run the playable Prologue mission (add --forward for the forward PBR path)
cargo run --release --bin benchmark # run full performance benchmark suite
```

## Native Runtime Advantages (vs. a browser port)

A browser-hosted engine inherits `requestAnimationFrame`, storage quotas and the
Gamepad API. A native build does not, and Ferge now uses that freedom:

| Subsystem | Implementation | What it gives the game |
|---|---|---|
| Frame pacing | `ow-platform::pacing` | Fixed 60 Hz simulation at any presentation rate (24/30/60/120/144/240/unlimited), sleep+spin deadline, 1% low statistics |
| Settings | `ow-platform::settings` | `%APPDATA%\Ferge\settings.ini`, atomic writes, clamped values |
| Save slots | `ow-gameplay::save` | Versioned, CRC-protected `story_NN.fgs` / `sandbox_NN.fgs` with atomic replace |
| Gamepad | `ow-platform::xinput` | Native XInput, radial dead zone, analog triggers, rumble |

Controls: **F5** quick save, **F9** quick load, **F3** cycle frame cap, **F4**
cycle gamepad dead zone (`prologue/src/app.rs:1009-1019`); Story/Sandbox mode
is a settings preference (`last_mode`), not an **M** hotkey — no `0x4D` binding
exists in `prologue/src`. Progress is autosaved on exit.

See [`docs/GRANDV_GAP_ANALYSIS.md`](docs/GRANDV_GAP_ANALYSIS.md) for the full
comparison against the browser port (Grand-V) and the remaining gaps.

## Tests

**1856 passing tests on this developer machine at `556d0ed`** across the workspace's integration suites and crate unit tests:

> **Count note:** 1856 is the count measured at `556d0ed` on the development machine, not a portable constant and not a count at the current HEAD. It includes the local, gitignored `tests/gta_extract.rs` extraction test, so a clean clone runs one fewer test. `tests/rage_real_assets.rs` has 11 tests; the asset-dependent ones return early (skip-pass, logged explicitly) when the local GTA asset tree is absent, and their assertions run only when those assets are present. `tests/prologue_scan.rs` asserts the archive hierarchy when the local GTA install is present and skips explicitly otherwise. For the current suite on your machine, run `cargo test --workspace`.

- **World & Simulation** — sector conversions, predictive velocity streaming, budget evictions, astronomical sun/moon orbits, dynamic weather blending, puddle wetness accumulation, camera collision clamping, ambient road network traffic, 4-wheel vehicle suspension, automatic transmission gear shifts, handbrake drift slip, script fiber cooperative yielding.
- **Asset & Archive Pipeline** — RPFv7 header parsing, OpenIV TOC directory hierarchy reconstruction, compressed/uncompressed file streaming, sector alignment padding, local GTA 5 installation verification, glTF 2.0 document parsing, binary GLB chunk extraction, accessor buffer view offsets, skinned mesh extraction.
- **Render & Texture Streamer** — progressive mipmap pyramid computation, camera distance LOD attenuation, frustum directional weighting, LRU eviction under VRAM budget pressure (512 MB).
- **Animation** — bone hierarchy propagation, slerp quaternion tracks, 1D/2D blend trees, two-bone inverse kinematics (IK), aim constraints, vertex deformation skinning.
- **Collision & Physics** — GJK intersection, EPA penetration depth & contact normals, convex hull support mapping, spatial hash grid partitioning, rigid body gravity & restitution impulses.
- **Engine Systems** — generational pool recycling, character movement & health, weapon ammo & reload cycles, AI behavior state machines, quest objectives.
- **Audio** — WAV decoding (PCM and float), voice mixing, loop wrap, distance rolloff, stereo panning, Doppler shift, one-pole low-pass, occlusion, reverb zones, voice stealing, bus mute/solo, and the master bus (3-band EQ, compressor, limiter).
- **Navigation & Effects** — A* around walls, no diagonal corner cutting, costly-cell avoidance, blocked-endpoint snapping, hierarchical search with off-mesh portals, bounded path smoothing; deterministic particle emission, lifetimes, gravity, drag and billboard output.
- **Virtual Filesystem** — overlay shadowing, case-insensitive fallback, traversal rejection and merged listings.
- **Network Replication** — quantized state roundtrip, field-mask deltas, deterministic delta encoding, interest filtering, packet splitting with ordered reconstruction, and corrupt-packet rejection.
- **Transport** — in-order delivery, cumulative/selective ACK retirement, RTO retransmission recovery, out-of-order buffering, duplicate suppression, receive-window overflow without false acks, and the delta planner driven end-to-end through a lossy loopback.
- **Sessions & AEAD** — authenticated handshake v2 (transcript binding, identity signatures, CONFIRM, trust policy) over a lossy link, session-id agreement, production ChaCha20-Poly1305/X25519 data roundtrip, replay/tamper/cross-session rejection, heartbeat keep-alive, idle timeout and clean close, plus epoch rotation with replay-window reset and repeated rekeys under loss; AIMD congestion control in the transport tests.
- **UI layer** — anchored placement in every corner and centre, column stacking with gaps, centre alignment inside the content box, proportional bar filling with clamping, and data-driven menu/HUD rows (selection cursor, formatted values, wanted stars, player/cop counts) built from pause-menu and HUD state.
- **Skeletal Animation** — GLB skeleton/skin/clip recovery, upright skinned poses with moving vertices, smoothstep cross-fade weights, blended poses that stay between two source clips, upper/lower-body mask isolation, an additive aim overlay that scales with weight, humanoid bone matching across Mixamo and GTA names, global-delta retargeting onto a differently oriented rest pose, and a real Mixamo clip retargeted onto the GTA `SKEL_*` rig.
- **Deferred Rendering** — G-buffer fill (incl. per-material albedo/normal/detail/wrinkle maps), directional cascaded shadow projection, spot and point-cube shadow PCF lookup, TAA history/resolve, light-facing shading, HDR tone mapping, bloom spread, the complete pass chain, GPU/software lighting parity asserts, and disabled-pass isolation.
- **Math** — vector/matrix/quaternion algebra, transform compositions, view and perspective matrices.
- **ECS** — entity lifecycle, component storage, priority-based system scheduling.
- **Native Runtime** — frame-cap budgets, fixed-step splitting at 30/60/120/144/240 Hz, spiral-of-death protection, pacing statistics, INI round-trip and clamping, save CRC/version rejection, per-mode slot isolation, NaN sanitisation, radial XInput dead-zone mapping.

## GTA 5 Asset Reverse Engineering & Blender MCP Pipeline

The engine's RAGE layer is not guesswork: it was recovered by reverse
engineering **real** GTA 5 resources on this machine with REA and Ghidra, and
every recovered structure is cross-checked against an independent CodeWalker
XML dump of the same asset.

| Document | Contents |
| --- | --- |
| [`docs/RAGE_FORMAT_NOTES.md`](docs/RAGE_FORMAT_NOTES.md) | The RSC7 container, the `gr::Drawable` / `gr::ShaderGroup` / `gr::Skeleton` layouts, the `GTAV1` vertex layout, the bone naming families and the texture conventions, each with the evidence that established it. |
| [`docs/BLENDER_MCP_ASSET_PIPELINE.md`](docs/BLENDER_MCP_ASSET_PIPELINE.md) | The complete authoring guide: characters, vehicles, weapons, props, LOD chains, texturing, animation clips and export. |
| [`docs/BLENDER_MCP_ASSET_PIPELINE_ar.md`](docs/BLENDER_MCP_ASSET_PIPELINE_ar.md) | The same guide in Arabic. |

| Component | Path | Purpose |
| --- | --- | --- |
| RAGE reader | `crates/asset/src/rage.rs` | Decodes real `.ydr` / `.ydd` / `.yft` / `.ytd` resources; `.ytd` textures decode as BC1/BC2/BC3/BC7 or uncompressed formats. |
| Animation bridge | `crates/asset/src/rage_bridge.rs` | Binds a RAGE skeleton and skin into `ow-animation`. |
| Verification | `tests/rage_real_assets.rs` | Automated cross-checks against real resources. |
| Blender addon | `tools/blender_mcp/blender_addon/ferge_gta_pipeline.py` | `SKEL_*` rigs, `FACIAL_*` morphs, LOD chains, RAGE-conformant export. |
| MCP server | `tools/blender_mcp/server.py` | Drives Blender over the Model Context Protocol. |
| Smoke test | `tools/blender_mcp/smoke_test.py` | End-to-end check against a real Blender instance. |

```bash
# verify the RAGE reader against the local GTA 5 installation
cargo test --test rage_real_assets

# verify the Blender pipeline against a real Blender instance
python tools/blender_mcp/smoke_test.py
```

## RAGE-Equivalent Subsystems Implemented
1. **RPFv7 Package Reader & Progressive Texture Streamer**: Clean-room archive format reader for OPEN (unencrypted) local archives, with bounded inflate and encrypted-entry rejection. Features a progressive mipmap streamer maintaining 1,000 textures across distance LOD pyramids with strict LRU budget eviction. (Throughput figures formerly listed here — 240.5 MB/s, 83,428 FPS headroom — are historical 2026-12-07-run values from BENCHMARKS.md, not current measurements.)
2. **Spatial World Streaming**: Chunks partition the world on a spatial grid with multi-tier LOD (High, Medium, Low/SLOD, Impostor). Predictive streaming anticipates camera movement based on vehicle speed, loading upcoming chunks along the velocity vector while strictly enforcing memory quotas via LRU eviction.
3. **4-Wheel Raycast Vehicle Dynamics**: Implements independent 4-wheel raycast suspension (Hooke's law with compression/rebound damping), speed-sensitive steering angle attenuation, longitudinal drivetrain traction (FWD/RWD/AWD with customizable drive bias), automatic multi-gear transmission with realistic engine RPM curves, and Pacejka-approximated lateral cornering grip with handbrake drift slip initiation. A GTA `handling.dat` parser (`handling_data.rs`) maps mass, brake force, steering lock, traction and drive bias onto the handling configuration while exposing every raw column.
4. **Atmospheric Environment & Dynamic Weather**: 24-hour orbital cycle calculating real celestial elevation vectors for Sun and Moon, dynamic weather presets (ExtraSunny, Clear, Clouds, Overcast, Rain, Thunderstorm, Foggy, Smog) with smooth parameter blending, volumetric fog, and ground puddle wetness accumulation during rain.
5. **Orbit Camera Rig with Obstacle Avoidance**: 3rd-person follow camera with velocity-lagged vehicle trailing and speed-dependent FOV stretching, coupled with predictive raycast obstacle checking that clamps distance to eliminate wall interior clipping.
6. **Ambient Crowd & Traffic Generation**: Directed road network graph with traffic lanes, speed limits, and intersection waypoints. Spawns ambient vehicles and pedestrians dynamically in an annulus ahead of the player while evicting distant entities.
7. **Cooperative Script Fiber Runner + Script VM**: Fiber-based coroutine scheduler allowing stateful mission logic, cutscenes, and ambient events to yield execution cooperatively (`WaitFrames`, `WaitSeconds`, `WaitUntil`) without stalling the main loop, plus a YSC-like bytecode VM (`ScriptVm`) with call frames, wait opcodes, budgets and snapshots.
8. **Software 3D Audio Mixer**: Multi-voice mixer with linear resampling, inverse-distance rolloff, constant-power stereo panning from the listener basis, per-voice volume/pitch/loop control, master gain and PCM/IEEE-float WAV decoding. The Prologue drives it through a streaming `waveOut` backend, so gunfire, explosions, sirens and the train are heard from their world positions instead of one global sound channel.
9. **Grid Navigation & A\***: Walkable-cell navmesh layer with traversal costs, eight-connected A* using an octile heuristic, diagonal corner-cut rejection, blocked-endpoint snapping, and line-of-sight string-pulling for compact waypoint paths.
10. **RAGE-Style Virtual Filesystem**: Overlay mounts for virtual roots (`common:/`, `platform:/`, `update:/`, `audio:/`, `assets:/`, ...) with update/DLC shadowing, separator normalization, traversal rejection, Windows-style case-insensitive fallback and merged directory listings.
11. **Verlet Cloth & Rope**: Position-based cloth sheet with structural/shear/bend constraints, pinning, gravity, wind, per-particle AABB collision and substepped integration, plus a one-dimensional rope chain sharing the same distance solver.
12. **Parallel Job System**: Persistent worker pool with joinable job handles and a blocking `parallel_for` that lets the calling thread participate, with nested-call detection that runs inner loops inline instead of deadlocking a saturated pool.
13. **Entity Snapshot Replication**: Quantized entity state (position, velocity, heading, health, flags, kind, model), field-mask deltas against an acknowledged baseline, deterministic binary packets, interest-radius filtering with nearest-first caps, baseline history, and bounded packet planning that reconstructs the target world in order.
14. **Reliable Datagram Transport**: Sequenced packets with cumulative + selective ACKs, adaptive RTO from RTT samples (Karn's rule), retransmission, duplicate suppression, receive windowing, a thin non-blocking UDP endpoint, and a deterministic lossy-link simulator with loopback tests that drive the delta planner end to end.
15. **Session Management & Production AEAD**: A handshake that agrees a session id and key, heartbeat/timeout handling, per-direction sequence numbers with a 64-bit sliding replay window, epoch-based key rotation announced inside the sealed channel, and authenticated frame protection behind `Aead`/`KeyExchange` traits with **production** implementations shipping in-tree — ChaCha20-Poly1305 AEAD and X25519 key exchange from the RustCrypto crates (`crates/net/src/rustcrypto.rs`, `SecureSession`/`SecureSessionTable` in `crates/net/src/secure.rs:31-34`), plus authenticated handshake v2 with transcript binding and identity signatures. No cipher is hand-rolled; the insecure test AEAD remains only to exercise the state machine.
16. **Deferred Rendering Pipeline**: Shadow maps with PCF for directional (cascaded), spot and point lights in both paths — point lights cast cube-map shadows for the first casting point light (`u_point_shadow_cube`, `crates/render/src/gpu_deferred.rs:315`), G-buffer (albedo/roughness, normal/metallic, world position, depth, plus per-material detail/wrinkle maps on the GPU path), deferred Cook-Torrance GGX lighting with SSAO and TAA, directional, point and spot lights plus fog, and a post stack (bloom mip chain, tone mapping, simplified FXAA, vignette, film grain, chromatic aberration) writing an inspectable LDR target, plus an OpenGL GPU backend whose lighting matched the software reference with MAE 0.0065 in the historical 2026-12-07 run recorded in BENCHMARKS.md; the 0.02 tolerance is asserted by the benchmark binary (`cargo run --release --bin benchmark gpu`), not by `cargo test`, and an explicit `benchmark gpu` run **panics** without a GL context (`src/bin/benchmark.rs:755-757`; only the default suite skips), with the software rasterizer kept as the reference implementation.
17. **GTA Character Skeleton Recovery**: Locates the `gr::Skeleton` bone array in a `.yft` resource image by pointer scanning and decodes the real 353-bone hierarchy and bind pose (packed parent index, local quaternions), feeding the humanoid retargeting path.
18. **GTA Ped Mesh & Retargeted Render Path**: Extracts skinned geometries from `.ydd` drawable dictionaries across the full ped component set (head, upper, lower, hands, feet, teeth, hair, accessories), binds their original blend weights and per-vertex material colours to the recovered GTA skeleton, converts GTA's Z-up space to the engine's Y-up world, grounds the retargeted pose, and skins the real GTA mesh with Mixamo clips retargeted onto it.
19. **Retained-Mode UI Layer**: A widget tree (panels, rows, labels, bars, outlines, spacers) with anchor-based placement, column/row stacking, cross-axis alignment and data-driven menu/HUD screens flattened into bitmap-font draw commands. The Prologue's objective, money/police, health and weapon panels now render through it while the minimap keeps its specialised immediate drawing. This is a structured UI layer, not a Scaleform/Flash runtime.

---

## License

Apache-2.0. See `LICENSE`.
