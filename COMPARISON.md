<div align="center">

**English** · [العربية](docs/readme/COMPARISON_ar.md)

</div>

# Ferge vs GTA V (RAGE)

[Runtime observations and REA evidence](docs/RAGE_BINARY_NOTES.md#runtime-observations) · [Open implementation gaps](docs/ROADMAP.md)

The tables compare responsibilities. GTA V subsystem descriptions are
architectural interpretations unless backed by a specific measurement.
Matching a subsystem name or a file format does not demonstrate parity.

**Subject A** — `GTA5.exe` (GTA V for Windows, version `1.0.3411.0`)
**Subject B** — Ferge (clean-room Rust reimplementation in this repo)

This document compares the two on **architecture**, **subsystem decomposition**
and **operational behaviour**. Only non-copyrightable architectural facts are
used. No proprietary code or asset data from Subject A were copied into
Subject B; publicly derivable format facts and identifiers are documented
(see `docs/RAGE_FORMAT_NOTES.md`).

---

## 1. Measured Physical Facts

The [binary inventory](docs/RAGE_BINARY_NOTES.md) records the REA and
Ghidra 12.1.4 results. Function counts are analysis candidates. The Rust
column describes the source tree. Direct performance ratios would require
a matched workload and equivalent measurements.

| Measured Characteristic | Subject A (GTA5.exe / RAGE) | Subject B: Ferge Engine (Rust) |
|:------------------------|:----------------------------|:-------------------------------|
| Binary / source size | 54,386,152 bytes (54.4 MB) | Rust source in this repo (no fixed line count stated here; count with `git ls-files '*.rs'`) |
| Source files | binary (monolithic image) | `.rs` files tracked in git (count varies; see `git ls-files '*.rs'`) |
| Top-level units | 1 monolithic executable | one `ow-*` crate per subsystem under `crates/` (the current list is `Cargo.toml`, not a count restated here), plus `prologue` and the root `ferge` package |
| Discovered functions | **93,768** | thousands of public functions (no fixed figure stated; count with `git grep -h "pub fn "`) |
| Memory blocks / segments | **13** (including dual `.text` regions) | heap + stack (Rust memory safety) |
| External library deps | **54 referenced DLL names** (`docs/RAGE_BINARY_NOTES.md:311`; the notes record no imported-symbol total, and earlier versions of this table stated 33 libraries / 445 symbols, which nothing in the repository supports) | RustCrypto + utility crates: `parking_lot`, `miniz_oxide`, `crossbeam`, `winapi` (Windows), `chacha20poly1305`, `ed25519-dalek`, `getrandom`, `hkdf`, `sha2`, `x25519-dalek` (+ std; internal `ow-*` crates are path deps, not external) |
| Test coverage | proprietary internal QA | Run `cargo test --workspace` for the current suite (canonical count in README) |
| Memory safety | raw C++ pointers, manual heaps | Rust (generational handles); unsafe FFI/GL bindings are marked `unsafe` (e.g. `crates/platform/src/library.rs:69`) |

---

## 2. Layered Architecture Comparison

The following map groups related responsibilities from each engine.

| Architectural Layer | Subject A (RAGE) | Subject B: Ferge Engine (Rust) |
|:--------------------|:-----------------|:-------------------------------|
| Platform / OS | direct Win32 (including D3D9, DINPUT8, XINPUT, DSOUND) | `ow-platform` (window, fs, thread pool, timer, dynamic lib) |
| Core Memory | custom sub-allocators over a 19.8 MB `.data` segment | `ow-memory` (generational pool, bump, free-list, stack) |
| Math | SIMD intrinsics inside `.text` | `ow-math` (Vec2/3/4, Mat3/4, Quat, Transform, Copy POD) |
| Input | DINPUT8 + XINPUT1_4 + IMM32 | `ow-input` (keyboard, mouse, gamepad with deadzones & actions) |
| Physics | in-house RAGE solver + GJK/EPA, cloth & rope | `ow-physics` (GJK/EPA narrowphase, SpatialHash broadphase, impulse solver, Verlet cloth/rope) |
| World Streaming | sector streaming from `.rpf` archives | `ow-world::streaming` (spatial grid, predictive velocity cache, budget LRU) |
| Atmosphere & Sky | time-of-day orbital cycle & weather presets | `ow-world::environment` (24h celestial orbits, weather blending, surface wetness) |
| Camera System | 3rd person & vehicle follow with obstacle raycast | `ow-world::camera` (OrbitCameraRig with predictive wall collision clamping) |
| Crowd & Traffic | ambient population generator along road nodes | `ow-world::population` (annulus spawner, road network, vehicle & ped AI) |
| Vehicle Dynamics | RAGE `handling.dat` 4-wheel raycast simulation | `ow-gameplay::handling` (4-wheel raycast suspension, transmission, Pacejka slip) plus `handling_data` (GTA `handling.dat` parser mapping mass, brake force, steering lock, traction and drive bias) |
| Skeletal Animation| multi-layer blend trees, 2-bone IK, rigs | `ow-animation` (bone hierarchies, 1D/2D blend trees, 2-bone IK, GPU skinning, humanoid retargeting); the Prologue plays GLB character clips through it with CPU linear-blend skinning, smoothstep cross-fades, layered upper/lower-body masks plus additive aim overlays, and retargets Mixamo clips onto the real GTA `SKEL_*` skeleton recovered from `.yft` |
| Audio | in-house RAGE audio engine: 3D positional sounds, occlusion, reverb, radio | `ow-audio` (software mixer: multi-voice mixing with voice stealing, resampling, distance rolloff, stereo panning, occlusion, reverb zones, buses and a master bus with EQ/compressor/limiter, WAV decoding) + `prologue::audio` streaming `waveOut` backend with a synthesized radio loop |
| Navigation & Pathfinding | navmesh-driven pedestrian/vehicle AI | `ow-world::navigation` (hierarchical walkable grid, A* with octile heuristic, traversal costs, off-mesh portals, bounded path smoothing) |
| Asset Pipeline | proprietary `#rsc` / `.ydr` containers | `ow-asset` (RPFv7 streamer, RSC7 / `.ydr` 3D model parser, `.ytd` texture dictionaries decoding BC1/BC2/BC3/BC7 and uncompressed formats, glTF 2.0 / GLB) |
| Rendering & Output | Direct3D 11 deferred renderer | `ow-render` (software deferred reference plus OpenGL GPU deferred pipeline: cascaded directional shadows, spot and point-cube shadows, TAA, per-material detail/wrinkle maps — authorable per material from glTF `materials[].extras` (`crates/asset/src/model.rs:301-331`); the software path derives every cascade's receiver offset and depth bias from one canonical Rust pair (`cascade_shadow_parameters` in `crates/render/src/deferred.rs`) whose bias helper `cascade_shadow_bias` the GPU path also uses (`crates/render/src/gpu_deferred.rs`), while the GPU side resolves the matching `u_cascade_bias[i]` uniforms itself (`gpu_deferred.rs`, `u_cascade_bias`); the GLSL transcription of the normal-offset floor inside `shadow_normal_offset` is a separate literal (`max(0.02, ...)`) that is now pinned equal to `deferred::MIN_SHADOW_NORMAL_OFFSET` over finite texels by `gpu_deferred::tests::shadow_offset_mirror_matches_the_software_formula` (the Rust constant pair itself is compared by `cascade_shader_floor_matches_the_software_shadow_offset`), so the two paths are pinned together only where a test says so; the Prologue defaults to GPU deferred and `--forward` selects the forward PBR path; BMP/PPM frame export) |
| Scripting VM | cooperative fibers running `.ysc` bytecode | `ow-gameplay::script` (cooperative ScriptFiber scheduler with wait conditions, plus the `ScriptVm` bytecode VM: call frames, wait opcodes, budgets, snapshots) |
| Networking | session stack, cloud services, `CPacket*` world-state replication | `ow-net` (snapshot/delta replication, reliable sequenced AIMD transport, sessions with production ChaCha20-Poly1305 AEAD + X25519 and authenticated handshake v4 (v3's HELLO cookie plus the HMAC-authenticated transport header of `security-net` #4) whose HELLO cookie challenge is on for every server by default, rotation by re-handshake, plus a host-authoritative two-peer driver in the Prologue that is not a playable two-peer mode) |

---

## 3. Subsystem-by-Subsystem Deep Dive

### 3.1 World Streaming & Spatial Partitioning
- **Subject A**: World map is divided into streaming boxes stored within encrypted `.rpf` archives. The streaming manager monitors camera position and vehicle speed to prioritize asset streaming.
- **Subject B (`ow-world::streaming`)**: Divides the world into an infinite XZ spatial grid (`SectorId`). Implements a multi-tier LOD hierarchy (`High`, `Medium`, `Low`, `Impostor`). Implements **predictive velocity caching** ($p_{\text{focus}} = p + v \cdot \Delta t_{\text{anticipate}}$) to pre-load upcoming sectors ahead of high-speed vehicles. Strictly enforces memory budgets (`StreamingBudget`) with LRU eviction.

### 3.2 4-Wheel Vehicle Dynamics & Handling
- **Subject A**: Uses the famous `handling.dat` specification featuring ~40 parameters per vehicle (mass, drive bias, transmission gear ratios, suspension stiffness, damping, roll bars, and traction curves).
- **Subject B (`ow-gameplay::handling`)**: Complete clean-room 4-wheel raycast vehicle physics:
  - Independent raycast suspension per wheel using Hooke's Law spring force and differential bump/rebound shock damping.
  - Speed-sensitive front wheel steering lock reduction.
  - Multi-gear automatic transmission with engine RPM tachometer curves and auto upshift/downshift.
  - Drivetrain torque delivery (FWD, RWD, AWD) with customizable front/rear bias.
  - Pacejka-approximated lateral cornering grip, load transfer, and handbrake rear-wheel lock initiating drift slip.

### 3.3 Atmosphere & Dynamic Weather
- **Subject A**: Atmospheric lighting system driven by a 24-hour game clock with orbital sun and moon positioning, and weather states (ExtraSunny, Clear, Clouds, Overcast, Rain, Thunder, Foggy, Smog).
- **Subject B (`ow-world::environment`)**: 24-hour astronomical clock with orbital mathematics computing directional vectors and zenith angles for Sun and Moon. Dynamic weather presets with continuous parameter interpolation (sun intensity, ambient tint, volumetric fog start/end, wind speed). Features dynamic ground surface puddle wetness accumulation during rainfall and evaporation under sunlight.

### 3.4 Camera Collision Clamping
- **Subject A**: Camera follows character or vehicle and casts rays into the world to clamp distance, preventing the camera from clipping into walls or terrain.
- **Subject B (`ow-world::camera`)**: `OrbitCameraRig` supporting character and vehicle tracking modes with exponential spring-damper easing. Integrates ray-AABB slab intersection to predictively clamp follow distance against obstacle colliders, ensuring the camera remains strictly outside geometric boundaries.

### 3.5 Ambient Crowd & Traffic Simulation
- **Subject A**: Popcycle engine generates ambient pedestrian and vehicle traffic along road graph nodes within an active ring around the player.
- **Subject B (`ow-world::population`)**: `PopulationManager` with `RoadNetwork` graph. Synthesizes vehicles along directed traffic lanes and pedestrians along sidewalk zones in an annulus ahead of the player (35m - 110m), smoothly despawning entities when they exit the active boundary.

### 3.6 Cooperative Script Fibers (Script VM)
- **Subject A**: RAGE executes gameplay missions and ambient scripts in cooperative fibers (`.ysc`), allowing scripts to sleep for frames or seconds without halting the game loop.
- **Subject B (`ow-gameplay::script`)**: `ScriptManager` provides lightweight cooperative `ScriptFiber` coroutines that yield execution with `WaitFrames`, `WaitSeconds`, or `WaitUntil` predicate closures, sharing global state flags (`ScriptContext`) across missions and ambient triggers. On top of the fibers, `ScriptVm` (`crates/gameplay/src/script.rs`) is a YSC-like bytecode VM with native dispatch, call frames, wait opcodes, execution budgets and snapshot/restore — a synthetic clean-room subset, not real GTA `.ysc` semantics (see ROADMAP Blocked).

### 3.7 Audio Mixing & Spatialisation
- **Subject A**: RAGE ships a full audio engine with 3D emitters, distance attenuation, occlusion, reverb zones, streaming radio and per-category buses.
- **Subject B (`ow-audio` + `prologue::audio`)**: A software mixer pulls registered sounds into interleaved stereo buffers. Voices resample with linear interpolation, loop or stop at their end, and support per-voice volume, pitch, pause/resume and position. Positional voices use inverse-distance rolloff faded to silence at a configurable maximum and constant-power panning from the listener's right vector. `wav` decodes PCM 8/16/24/32 and IEEE float32/64, and the Prologue streams mixed buffers to `winmm` `waveOut`, replacing the previous single-channel `PlaySoundW`. Occlusion (per-voice effect), reverb zones and voice stealing are implemented (`crates/audio/src/lib.rs:15-20` exports the master bus, occlusion and reverb-zone types), as is a master bus with 3-band EQ, compressor and limiter; the Prologue synthesizes a looping radio bed and plays it through the mixer (`prologue/src/audio.rs:305-331,1972-1996`) rather than streaming external radio assets.

### 3.8 Navigation & Pathfinding
- **Subject A**: Navigation meshes baked per region drive pedestrians, police and traffic, with area costs and corridor queries.
- **Subject B (`ow-world::navigation`)**: A walkable-cell grid with per-cell traversal costs, eight-connected A* using an octile heuristic, diagonal corner-cut rejection, blocked-endpoint snapping, hierarchical cluster search for large grids, off-mesh portal links between cells (`NavGrid::add_portal`, `crates/world/src/navigation.rs:17,331`), and supercover line-of-sight string pulling that reduces a cell corridor to a short waypoint polyline. It remains a hierarchical cell-layer navmesh with portals, not a baked polygon navmesh; crowd avoidance lives in the population/traffic layer, not the pathfinder.

### 3.9 Network Replication
- **Subject A**: RAGE replicates networked world state through hundreds of per-subsystem `CPacket*` classes (ped, vehicle, weapon, sound, rope, script, water, PTFX, ...), session management and cloud services.
- **Subject B (`ow-net`)**: A transport-agnostic replication core with quantized entity state, field-masked deltas against a client's acknowledged baseline, deterministic binary encoding (varints + little-endian fields), interest-radius filtering with nearest-first caps, baseline history and bounded packet planning. A reliable sequenced channel on top carries packets over an unreliable link with cumulative + selective ACKs, adaptive RTO, AIMD congestion control (`crates/net/src/transport.rs:10`), retransmission and duplicate suppression. Session management adds a handshake with session ids, heartbeats/timeouts and a 64-bit replay window, and authenticated frame protection sits behind `Aead`/`KeyExchange` traits **with production implementations shipping in-tree**: ChaCha20-Poly1305 AEAD and X25519 key exchange from RustCrypto (`crates/net/src/rustcrypto.rs:31,104`, type aliases `SecureSession`/`SecureSessionTable` in `crates/net/src/secure.rs:100,103`), plus authenticated handshake v4 - v3's cookie handshake with the transport header authenticated by HMAC-SHA256 under a direction-separated session key (`security-net` #4, `docs/design/net-transport-auth.md`) and rotation by re-handshake - whose HELLO cookie challenge is enforced for every server by default (`crates/net/src/session.rs:421`; `Session::without_hello_cookie` and `SessionTable::without_hello_cookie` at `:390`/`:1464` are the documented opt-outs) with transcript binding, identity signatures, CONFIRM bodies and a trust policy, while legacy v2 peers keep working unchallenged. No cipher is hand-rolled; an intentionally insecure test AEAD remains only to exercise the state machine.

  The Prologue now also drives it between two peers: `prologue/src/netplay.rs` pairs two `NetplaySession`s, lets the host snapshot its entities and the joiner apply the decoded deltas, with tick advance, opaque local-input buffering and event polling. This is a driver, **not a playable two-peer mode**: there is no server loop, matchmaking or relay, and no NAT traversal; remote entities lag one round trip and are interpolated, while a co-op slice in the same module predicts and reconciles the joining player's own input from numbered input frames (the app does not wire it up), and the `local_input` buffer still carries opaque bytes rather than an input protocol. The app's production path uses the authenticated transport above (`NetplayDriver::from_config`), while the in-process loopback keeps the plain constructors. Those limits are stated in the module header (`prologue/src/netplay.rs:89-116`), and no frame-rate or latency comparison against Subject A is claimed.

---

## 4. Verification & Test Metrics

Run `cargo test --workspace` for the current suite. The canonical count (with its machine-local caveats) lives in README **Tests**; no fixed test/pass-count numbers are stated in this secondary document.

| Test Suite | File Path | How to run |
|:---|:---|:---|
| World & Simulation | `tests/world_and_simulation_tests.rs` | `cargo test --test world_and_simulation_tests` |
| Animation System | `tests/animation_tests.rs` | `cargo test --test animation_tests` |
| Physics & Collision | `tests/collision_tests.rs` | `cargo test --test collision_tests` |
| GLTF Asset Pipeline | `tests/gltf_tests.rs` | `cargo test --test gltf_tests` |
| Engine Core Systems | `tests/engine_systems_tests.rs` | `cargo test --test engine_systems_tests` |
| Math & Algebra | `tests/engine_tests.rs` | `cargo test --test engine_tests` |
| ECS Subsystem | `tests/systems_tests.rs` | `cargo test --test systems_tests` |
| RSC7 & 3D Software Rasterizer | `tests/rsc7_and_rendering_tests.rs` | `cargo test --test rsc7_and_rendering_tests` |
| **Total Workspace** | **Integration suites + crate unit tests** | **`cargo test --workspace`** |

- **Compiler Status**: Debug and Release builds are expected to be warning-free; verify with `cargo build --workspace` on your tree. No measured warning count is stated, because a workspace-wide figure describes whichever lanes are mid-change on the machine that ran it.
- **Linter Status**: the gate this wave runs is per crate, `cargo clippy -p <crate> --all-targets -- -D warnings`; a workspace-wide zero-warning claim is not asserted.
- **Runtime Execution**: `cargo run --bin ferge` runs the root showcase; `cargo run --bin ferge-prologue` runs the playable Prologue mission (bin at `prologue/Cargo.toml:13-15`).

---

## 5. Clean-Room Legal Compliance

1. **Independent Implementation**: All code was written from scratch in Rust.
2. **No Proprietary Assets**: No proprietary code or asset data (textures, models, sound files, or decompiled code) exist in the codebase; publicly derivable format facts and identifiers are documented in `docs/RAGE_FORMAT_NOTES.md`.
3. **Architectural Observation Only**: Binary inspection via REA and Ghidra was strictly confined to non-copyrightable physical and architectural facts (section sizes, DLL dependencies, entry point structure, and observable real-time simulation paradigms) and publicly derivable format facts and identifiers documented in `docs/RAGE_FORMAT_NOTES.md` (for example resource layouts and bone-name families); no proprietary code or asset data were copied.
4. **Clean Boundaries**: The engine compiles to a standalone, modern multi-crate Rust workspace with no link dependencies on proprietary game libraries.
