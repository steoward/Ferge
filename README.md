<div align="center">

**English** · [العربية](docs/readme/README_ar.md)

</div>

# Ferge

A clean-room open-world game engine written in **Rust**, built from scratch using
independent architecture and original implementation, with its subsystem
decomposition modelled on AAA engines such as Rockstar's RAGE (GTA V). The
[comparison](COMPARISON.md) maps responsibilities layer by layer and states where
Ferge is narrower than its reference; matching a subsystem name or a file format
is not offered as evidence of parity.

---

## Ferge and GTA V (RAGE)

[Compare the engines](COMPARISON.md) · [Read the benchmarks](BENCHMARKS.md) · [Track remaining work](docs/ROADMAP.md)

The reference build is GTA V for Windows, version `1.0.3411.0`. The
[reference measurements](docs/RAGE_BINARY_NOTES.md#runtime-observations)
separate Windows process counters from static REA findings.

---

## Visual Architecture, Asset & Rendering Pipeline

```mermaid
flowchart TD
    classDef storage fill:#238636,stroke:#2ea043,stroke-width:2px,color:#ffffff;
    classDef rust fill:#ea580c,stroke:#fb923c,stroke-width:2px,color:#ffffff;
    classDef gpu fill:#8957e5,stroke:#a371f7,stroke-width:2px,color:#ffffff;

    subgraph Disk["Disk Storage (Local GTA 5 Archives)"]
        RPF["Local RPFv7 Archive (x64e.rpf)"]:::storage
        TOC["Table of Contents"]:::storage
        YDR["RSC7 3D Models (.ydr Drawables)"]:::storage
    end

    subgraph Ferge["Ferge Core Pipeline (Rust)"]
        Reader["Clean-Room RPF7 Reader"]:::rust
        RscParser["RSC7 3D Model & Mesh Extractor"]:::rust
        PQ["Distance and Frustum Priority Queue"]:::rust
        Decomp["MinizOxide Deflate Stream"]:::rust
        Streamer["Progressive Texture Streamer"]:::rust
        VRAM["LRU VRAM Budget Enforcer"]:::rust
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

## Legal Clean-Room Notice

This project is a **strict clean-room implementation** following the established legal paradigm of **OpenMW**, **ScummVM**, and **OpenRCT2**:
1. **Zero Copyrighted Assets in Git**: No source code, binary code, textures, audio, models, `.rpf` archives, or any other protected assets from Rockstar Games or Take-Two Interactive are copied, stored, or distributed in this repository.
2. **On-the-Fly Local Reading**: The engine reads user-owned local game files on the user's hard drive (`D:\Games\Grand Theft Auto V`) during runtime purely for educational and performance benchmarking.
3. **Headless / CI Compatibility**: When run on machines without GTA 5 installed, the engine automatically uses an integrated synthetic RPF container generator so the suite can run headlessly without GTA 5. Results are not identical on every machine (see the machine-local test-count note under **Tests**).
4. **Architectural Analysis**: Binary analysis of legally owned binaries via REA and Ghidra was restricted strictly to observing publicly derivable architectural concepts and publicly derivable resource-format facts and identifiers documented in `docs/RAGE_FORMAT_NOTES.md` (spatial streaming, predictive caching, 4-wheel raycast vehicle handling, cooperative script fibers, astronomical day/night cycles). Mathematical equations (Hooke's law, Pacejka slip models, celestial orbital mechanics) and module boundaries are not copyrightable.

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
| `ow-math` | `Vec2/3/4`, `Mat3/4`, `Mat4::inverse`, `Quat` (`from_euler`/`to_euler`), `Transform` (SIMD-ready POD; `ee7b138`, `88a10d6`) |
| `ow-core` | Engine bootstrap, event bus, scene graph, resources |
| `ow-memory` | Generational pool allocator, bump allocator, free-list, stack |
| `ow-input` | Keyboard, mouse, gamepad: edge detection, accumulated mouse delta, cross-device bindings, radial dead zone, focus-loss release, axis cancellation, analog bindings/modifiers/device scoping and the public feed API, key rebinding with conflict handling, opt-in sub-frame tap latching and modifier-chord taps (`57828b0`, `5688c3a`, `c8ceefa`, `596775a`, `a2d57a3`, `36f5576`) |
| `ow-ecs` | Data-oriented ECS with stage/priority scheduling |
| `ow-physics` | Rigid bodies, colliders, GJK/EPA narrowphase, SpatialHash broadphase, raycasts, Verlet cloth & rope |
| `ow-render` | Cameras, meshes, materials, shaders, lights, multi-pass deferred pipeline (cascaded shadow maps with orthographic fitting, point-cube shadows, G-buffer with per-material albedo/normal/detail/wrinkle maps, GGX lighting, edge-aware SSAO, TAA, bloom/tone-mapping/FXAA post), parallel software rasterizer with the GL top-left fill rule, particle system, progressive texture streamer (`48ccce2`, `a797657`, `8dd98aa`, `45e3984`) |
| `ow-audio` | Software 3D audio mixer: WAV decoding, voice management with stealing, spatial attenuation, panning & Doppler, occlusion, reverb zones, buses and a master bus (3-band EQ, compressor, limiter); non-finite play positions are rejected (`9bb46f7`, `6948a46`, `0102509`) |
| `ow-animation`| Bone hierarchies, keyframe tracks, blend trees, layered state machine with masks/additive overlays, 2-bone IK, morph targets/visemes, GPU skinning matrices, humanoid skeleton retargeting |
| `ow-asset` | glTF 2.0 & binary GLB container loader (buffer 0 validated against the BIN chunk actually present, `2209574`), hostile-input-hardened JSON/VFS/model/loader/texture parsing (`eb95f91`), clean-room RPFv7 archive reader with bounded inflate, encrypted-entry rejection and NG-encryption reporting, buffered RPF I/O and reader resync after I/O errors (`ddcf60b`, `8cfc977`, `00d419b`, `eff3218`), RAGE RSC7 resource reader (.ydr/.ydd/.yft/.ytd, BC1/BC2/BC3/BC7) with vehicle/ped assembly and GLB export, PTFX rule decoding, `.ycd` clip-dictionary header parser, RAGE-style virtual filesystem, condvar async asset streamer with concurrent shutdown (`640c795`) |
| `ow-gameplay` | Character controller, 4-wheel vehicle physics (transmission, slip, gear-aware drive, implicit wheel spin, capped suspension; `211a54a`), `handling.dat` parsing, weapons, AI, behavior trees, cooperative script fibers and the YSC-like script VM (call frames, waits retained across handoff, exact int/float comparisons, budgets, validated snapshots; `9f982ad`), grid A*, Verlet cloth/rope, versioned save slots (`9f3579b`) |
| `ow-world` | World streaming with predictive velocity caching, camera-first eviction and deterministic load order (`41aefc3`), 24h day/night, dynamic weather, orbit camera rig (a pivot starting inside a collider resolves to its padded exit, `71c2e26`), ambient population & traffic (lanes/car-following, ped avoidance, intersection reservations; `4931779`), hierarchical grid navigation/A* with off-mesh portals, heightfield/water |
| `ow-net` | Entity snapshot replication and reliable sequenced transport: quantized state, field-level deltas, interest management, bounded packet planning, AIMD congestion control with ACK/SACK retransmission over a lossy link, UDP link binding, an HMAC-SHA256-authenticated transport header under an established session (`security-net` #4, wire v4), session handshake with heartbeat/timeout, replay window, session rotation by re-handshake (the in-band rekey was removed in wave 21, `e705470`), a multi-client session table, and production ChaCha20-Poly1305 AEAD + X25519 key exchange (RustCrypto) behind the `Aead`/`KeyExchange` traits, with authenticated handshake v4 and legacy v2 (transcript binding, identity signatures, CONFIRM, trust policy; v4 adds the HMAC-authenticated transport header of `security-net` #4, so a forged ACK can no longer retire in-flight data), the v3 HELLO cookie enforced by default on every server (`crates/net/src/session.rs:421`, opt-out `without_hello_cookie`), persistable shared TOFU pins with an atomic first-use pin decision (`8fd3f5b`, `245d128`) and non-minimal varint rejection (`8285ef5`) |
| `ow-platform` | Cross-platform windowing, parallel job system (joinable jobs + panic-safe `parallel_for`, `12e291d`, `e710259`), filesystem, atomic settings writes, frame pacing, XInput, timers, dynamic libraries |
| `ow-shader` | HLSL → SPIR-V → GLSL authoring path beside the Rust-embedded GLSL: shells out to the Vulkan SDK tools (`dxc`, `spirv-val`, `spirv-cross`, `glslangValidator`), links no crates, returns a typed `ToolchainAbsent` state instead of panicking when they are missing, and verifies translated output against a sha256 golden set (`58eea00`) |

The workspace builds one `ow-*` crate per subsystem under `crates/` — the current
list is `Cargo.toml`, not a count restated here. It also builds `ferge-prologue`
(the playable Ludendorff mission in `prologue/`, bin defined at
`prologue/Cargo.toml:13-15`) and the root `ferge` showcase package.

## Build & Verify

```bash
cargo build --workspace          # debug build
cargo build --workspace --release # optimized release build
cargo test --workspace           # run full test suite (see Tests for the current count)
cargo clippy --workspace -- -D warnings # strict clippy gate
cargo run --bin ferge           # run engine simulation showcase (root src/main.rs, not the playable game)
cargo run --bin ferge-prologue  # run the playable Prologue mission (GPU deferred by default; add `-- --forward` for the forward PBR path)
cargo run --release --bin benchmark # run full performance benchmark suite
```

The warning-free gate is run per crate as that crate changes
(`cargo clippy -p <crate> --all-targets -- -D warnings`); no workspace-wide
zero-warning figure is asserted here, because such a figure describes whichever
lanes are mid-change on the machine that ran it.

## Native runtime

| Subsystem | Implementation | What it gives the game |
|---|---|---|
| Frame pacing | `ow-platform::pacing` | Fixed 60 Hz simulation at any presentation rate (24/30/60/120/144/240/unlimited), sleep+spin deadline, 1% low statistics |
| Settings | `ow-platform::settings` | `%APPDATA%\Ferge\settings.ini`, atomic writes, clamped values |
| Save slots | `ow-gameplay::save` | Versioned, CRC-protected `story_NN.fgs` / `sandbox_NN.fgs` with atomic replace |
| Gamepad | `ow-platform::xinput` | Native XInput, radial dead zone, analog triggers, rumble |

Controls: **F5** quick save, **F9** quick load, **F3** cycle frame cap, **F4**
cycle gamepad dead zone (`next_dead_zone` in `prologue/src/app.rs`); Story/Sandbox mode
is a settings preference (`last_mode`), not an **M** hotkey — no `0x4D` binding
exists in `prologue/src`. Settings are persisted where they change, not on
exit (`persist_settings` runs immediately after each F3/F4 change in
`prologue/src/app.rs`); **F5** writes the active per-mode
quick-save slot.

## Tests

**HEAD attribute anchors, 2026-12-20 (later sync)** (counts, not a run) — at
HEAD the tree carries 4,438 `#[test]` matches = 4,433 attributes
(`git grep -o '#\[test\]' HEAD -- '*.rs'`; `crates/` 2,833 matches / 2,828
attributes, `prologue/` 1,425, root `src/`+`tests/` 180; five matches are prose:
`crates/asset/src/rpf.rs:2391`, `crates/gameplay/tests/script_vm_fuzz.rs:5`,
`crates/net/tests/fuzz_decoders.rs:4`, `crates/net/tests/session_fuzz.rs:6`,
`crates/render/src/gpu_deferred.rs:11517`) and 22 `#[ignore]` attributes
(24 raw `#[ignore` matches: `gpu_deferred.rs` 12, `prologue/src/render.rs` 4,
`smoke_render.rs` 2, `cloth.rs` 2, `rasterizer.rs` 1, `benchmark.rs` 1; the other
two matches are prose at `crates/shader/tests/pipeline.rs:7` and
`prologue/tests/smoke_render.rs:4`). These are mechanical attribute counts, not
passing counts: no run is claimed here.

**Earlier HEAD attribute anchors, 2026-12-20** (counts, not a run; superseded by
the later sync above) — at HEAD the tree carries 4,393 `#[test]` matches = 4,389
attributes (`git grep -o '#\[test\]' HEAD -- '*.rs'`; `crates/` 2,807,
`prologue/` 1,406, root `src/`+`tests/` 180; four matches are prose, e.g.
`crates/net/tests/session_fuzz.rs:6`, so 4,389 attributes) and 20 `#[ignore]`
attributes (22 raw `#[ignore` matches: `gpu_deferred.rs` 12,
`prologue/src/render.rs` 3, `smoke_render.rs` 2, `rasterizer.rs` 1,
`benchmark.rs` 1, `cloth.rs` 1; the other two matches are prose at
`crates/shader/tests/pipeline.rs:7` and `prologue/tests/smoke_render.rs:4`).
These are mechanical attribute counts, not passing counts: no run is claimed
here.

**Local Windows run, 2026-12-14** — 2,840 tests passed, 8 ignored by default
(7 `#[ignore]` attributes in the tree plus one ignored doctest, which is why
`cargo test` reports 8). That run predates the
wave-17 merge (`888917f`, see [the wave-17 record](docs/reviews/wave-17-merges.md)),
which added tests — for example the netplay driver suite in
`prologue/tests/netplay_tests.rs` — so 2,840 is the pre-wave-17 figure, not a
count taken at HEAD. The tree that run was measured against (`547f6d4`) carries 2,885 `#[test]`
attributes (`crates/` 2,027, `prologue/` 680, root `src/`+`tests/` 178 — the parts
sum to 2,885; this paragraph printed 2,894 until wave 20, which no count of that
commit supports) and 7 `#[ignore]` attributes (`git grep -o '#\[test\]' 547f6d4 --
'*.rs'`, `git grep -n '^\s*#\[ignore' 547f6d4 -- '*.rs'`; a plain `#[ignore` grep
returns extra hits because the smoke test's module doc quotes the attribute, so
count the attribute form). An earlier 1,856 figure measured at `556d0ed`
(2026-12-10) is superseded by the 2026-12-14 run and is no longer presented as the
current count. The 2,840 pass count and the 2,885-attribute tree count are kept
as history: the 2026-12-20 HEAD anchors above supersede them as current figures.

On the worktree as of **2026-12-15** the same commands return 3,079 `#[test]`
attributes (`crates/` 2,146, `prologue/` 755, root `src/`+`tests/` 178) and 9
`#[ignore]` attributes (`git grep -o '#\[test\]' -- '*.rs'`, `git grep -n
'^\s*#\[ignore' -- '*.rs'`), while `cargo test --workspace --no-fail-fast -j 2` on
that worktree reported 57 suites, 3,081 passed, 0 failed and 8 ignored. No commit is
named for those two numbers: they describe a tree that was not committed when they
were taken, and naming a hash that does not resolve would repeat the defect this
paragraph is repairing. The two counts are different measures and need not agree —
the attribute count covers tracked files only, while the run also compiles the
gitignored `tests/gta_extract.rs` (`.gitignore:10`), so a clean clone runs one fewer
test. The attribute count is mechanically countable; the pass count is whatever your
machine reports, so only labelled runs are quoted. Both 2026-12-15 figures are
likewise superseded as current counts by the 2026-12-20 HEAD anchors above.
The three deferred GPU tests also passed when run explicitly. The count
depends on local tests and assets. `tests/rage_real_assets.rs` has 11 tests; the asset-dependent ones return early (skip-pass, logged explicitly) when the local GTA asset tree is absent, and their assertions run only when those assets are present. `tests/prologue_scan.rs` asserts the archive hierarchy when the local GTA install is present and skips explicitly otherwise. For the current suite on your machine, run `cargo test --workspace`.

- **World & Simulation** — sector conversions, predictive velocity streaming, camera-first budget evictions and deterministic load order (`41aefc3`), astronomical sun/moon orbits, dynamic weather blending, puddle wetness accumulation, camera collision clamping (including a pivot that starts inside a collider resolving to its padded exit, `71c2e26`), ambient road network traffic (lane/car-following, ped avoidance, intersection reservations), 4-wheel vehicle suspension, automatic/gear-aware transmission, implicit wheel spin and capped suspension (`211a54a`), handbrake drift slip, script fiber cooperative yielding, script-VM wait retention across handoff, exact int/float comparisons and snapshot validation (`9f982ad`).
- **Asset & Archive Pipeline** — RPFv7 header parsing, OpenIV TOC directory hierarchy reconstruction, compressed/uncompressed file streaming, sector alignment padding, bounded binary inflate with TOC extent validation and encrypted-entry rejection (`8cfc977`), NG-encryption reporting with scan skip (`00d419b`), RPF reader resync after I/O errors and backslash-edge normalization (`eff3218`), local GTA 5 installation verification, glTF 2.0 document parsing, binary GLB chunk extraction (including a short declared buffer length validated against the BIN chunk present, `2209574`), accessor buffer view offsets, skinned mesh extraction, hostile-input JSON/GLB/VFS/model/loader/texture hardening (`eb95f91`), `.ycd` count-mismatch reporting (`70e8920`), PTFX anchored-scalar demotion (`12a17d9`), GTA assembly recovery/fuzz-robustness pin (`a344530`), and the condvar async streamer under concurrent shutdown with panic-safe workers (`640c795`).
- **Render & Texture Streamer** — progressive mipmap pyramid computation, camera distance LOD attenuation, frustum directional weighting, LRU eviction under VRAM budget pressure, parallel rasterizer shared-edge ownership under the GL top-left fill rule (`8dd98aa`, `45e3984`), overflowing-projection rejection and wireframe clipping (`55f559e`), exact non-pow2 texel mapping with GPU-mirrored bloom and alpha-preserving post (`96558ca`), orthographic cascade fitting (`a797657`), and cascade/copy program uniform audits (`88d23a7`).
- **Animation** — bone hierarchy propagation, slerp quaternion tracks, 1D/2D blend trees, two-bone inverse kinematics (IK), aim constraints, vertex deformation skinning.
- **Collision & Physics** — GJK intersection, EPA penetration depth & contact normals, convex hull support mapping, spatial hash grid partitioning, rigid body gravity & restitution impulses.
- **Engine Systems** — generational pool recycling, character movement & health, weapon ammo & reload cycles, AI behavior state machines, quest objectives.
- **Audio** — WAV decoding (PCM and float), voice mixing, loop wrap, distance rolloff, stereo panning, Doppler shift, one-pole low-pass, occlusion (fresh occlusion rays with a finite listener, `5043b29`), reverb zones, voice stealing, bus mute/solo, the master bus (3-band EQ, compressor, limiter), non-finite play-position rejection (`0102509`) and radio-flag reconciliation with the live voice table (`82ff5f6`).
- **Navigation & Effects** — A* around walls, no diagonal corner cutting, costly-cell avoidance, blocked-endpoint snapping, hierarchical search with off-mesh portals, bounded path smoothing, navigation scratch reuse with generation restore, NaN-endpoint guards and checked grid sizing (`90bc65a`); deterministic particle emission, lifetimes, gravity, drag, camera-facing billboards and back-to-front prologue quad ordering (`e061616`, `19b7b61`).
- **Virtual Filesystem** — overlay shadowing, case-insensitive fallback, traversal rejection and merged listings.
- **Network Replication** — quantized state roundtrip, field-mask deltas, deterministic delta encoding, interest filtering, packet splitting with ordered reconstruction, and corrupt-packet rejection. A two-peer driver now sits on top of it: `prologue/src/netplay.rs` pairs two `NetplaySession`s, lets the host author snapshots from its entities and applies the decoded deltas on the joining peer, with tick advance, opaque local-input buffering and event polling (`NetplayMode::{Disabled,Host,Join}`, `MAX_NETPLAY_ENTITIES = 64`, `DEFAULT_TICK_RATE = 30.0`). It is **not a playable two-peer mode**: there is no server loop, no matchmaking or relay, and no NAT traversal; remote entities lag one round trip and are interpolated. The module also carries a co-op slice with numbered input frames that predicts and reconciles the joining player's own input, but the app does not wire it up. The `local_input` buffer still carries opaque bytes rather than an input protocol, and the module header states these limits (`prologue/src/netplay.rs:89-116`). The app's production path uses the authenticated transport (`NetplayDriver::from_config` builds a per-process Ed25519 identity and a Tofu trust store for joins), while the plain constructors remain for the deterministic in-process loopback.
- **Transport** — in-order delivery, cumulative/selective ACK retirement, RTO retransmission recovery, out-of-order buffering, duplicate suppression, receive-window overflow without false acks, and the delta planner driven end-to-end through a lossy loopback.
- **Sessions & AEAD** — authenticated handshake v4 and legacy v2 (transcript binding, identity signatures, CONFIRM, trust policy; v4 adds the HMAC-authenticated transport header) over a lossy link, the v3 HELLO cookie challenge enforced for every server by default (`hello_cookie: role == SessionRole::Server`, `crates/net/src/session.rs:421`, with `Session::without_hello_cookie`/`SessionTable::without_hello_cookie` as the documented opt-outs at `:390`/`:1464`), session-id agreement, production ChaCha20-Poly1305/X25519 data roundtrip, replay/tamper/cross-session rejection, heartbeat keep-alive, idle timeout and clean close, plus rotation by re-handshake — the in-band rekey was deleted in wave 21 (`e705470`): tag 7 is reserved and refused with a typed fault, and a rotation is a fresh handshake, pinned by `rotation_is_a_rehandshake_and_the_new_session_carries_traffic`, so a lost rotation message cannot wedge anything; AIMD congestion control in the transport tests, persistable shared TOFU pins with reportable HELLO failures (`8fd3f5b`), an atomic first-use pin decision and lossless pin persistence (`245d128`), and non-minimal varint rejection at the reader (`8285ef5`).
- **Input** — edge detection and accumulated mouse delta, cross-device bindings, radial dead zone, focus-loss release, axis cancellation, analog bindings/modifiers and device scoping, key rebinding with conflict handling and INI persistence, opt-in sub-frame tap latching, modifier-chord taps and one-shot tap release (`57828b0`, `5688c3a`, `c8ceefa`, `596775a`, `a2d57a3`, `36f5576`), plus prologue pad-merge/rumble/sensitivity sanitisation (`8b31fe9`).
- **UI layer** — anchored placement in every corner and centre, column stacking with gaps, centre alignment inside the content box, proportional bar filling with clamping, data-driven menu/HUD rows (selection cursor, formatted values, wanted stars, player/cop counts) built from pause-menu and HUD state, exact HUD star clipping (`8cc115c`), and minimap blips fed from the live mission (cops, cruisers and the objective; `4f9eaed`).
- **Skeletal Animation** — GLB skeleton/skin/clip recovery, upright skinned poses with moving vertices, smoothstep cross-fade weights, blended poses that stay between two source clips, upper/lower-body mask isolation, an additive aim overlay that scales with weight, humanoid bone matching across Mixamo and GTA names, global-delta retargeting onto a differently oriented rest pose, and a real Mixamo clip retargeted onto the GTA `SKEL_*` rig.
- **Deferred Rendering** — G-buffer fill (incl. per-material albedo/normal/detail/wrinkle maps and GL top-left fill-rule shared-edge ownership, `45e3984`), directional cascaded shadow projection with orthographic cascade fitting (`a797657`), spot and point-cube shadow PCF lookup, TAA history/resolve, light-facing shading, HDR tone mapping, bloom spread with exact non-pow2 texel mapping (`96558ca`), the complete pass chain, software post-processing parity tests against a CPU transcription of the GPU chain, and disabled-pass isolation (the GL-vs-software lighting MAE asserts live in the benchmark binary, not in `cargo test` — see item 16).
- **Math** — vector/matrix/quaternion algebra, transform compositions, view and perspective matrices.
- **ECS** — entity lifecycle, component storage, priority-based system scheduling.
- **Native Runtime** — frame-cap budgets, fixed-step splitting at 30/60/120/144/240 Hz, spiral-of-death protection, pacing statistics, INI round-trip and clamping, lossless persisted-pin handling in the settings layer (`245d128`), save CRC/version rejection, per-mode slot isolation, NaN sanitisation, radial XInput dead-zone mapping, and bounded prologue CLI dimensions (`a7fba75`).

## GTA 5 Asset Reverse Engineering & Blender MCP Pipeline

The engine's RAGE layer is not guesswork: it was recovered by reverse
engineering **real** GTA 5 resources on this machine with REA and Ghidra, and
the structures that this repository asserts are cross-checked against an
independent CodeWalker XML dump of the same asset. The notes label what is
asserted in a test, what was observed once, and what remains an unverified
inference (`docs/RAGE_FORMAT_NOTES.md`), so "recovered" does not mean "every
offset is confirmed".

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

## Ferge subsystems and their GTA V (RAGE) counterparts
1. **RPFv7 Package Reader & Progressive Texture Streamer**: Clean-room archive format reader for OPEN (unencrypted) local archives, with bounded inflate/TOC-extent validation, encrypted-entry rejection and NG-encryption reporting (`8cfc977`, `00d419b`), buffered I/O with allocation-free hashed path lookup (`90fcf58`) and reader resync after I/O errors (`eff3218`); the glTF/GLB loader validates buffer 0 against the BIN chunk actually present (`2209574`), and glTF materials author the deferred detail inputs from `materials[].extras`: `detail_scale` (a scalar or a two-component array) and `wrinkle_strength` are parsed into the material (`crates/asset/src/model.rs:301-331`, `crates/asset/src/loader.rs:206`) and carried by the Prologue material into both deferred paths (`prologue/src/assets.rs:86-100`). Features a progressive mipmap streamer maintaining resident textures across distance LOD pyramids under a byte VRAM budget with strict LRU budget eviction, fed by a condvar async streamer with concurrent shutdown and panic-safe workers (`640c795`). (Throughput figures formerly listed here — 240.5 MB/s, 83,428 FPS headroom — are historical 2026-12-07-run values from BENCHMARKS.md, not current measurements.)
2. **Spatial World Streaming**: Chunks partition the world on a spatial grid with multi-tier LOD (High, Medium, Low/SLOD, Impostor). Predictive streaming anticipates camera movement based on vehicle speed, loading upcoming chunks along the velocity vector while strictly enforcing memory quotas via camera-first LRU eviction and deterministic load order (`41aefc3`).
3. **4-Wheel Raycast Vehicle Dynamics**: Implements independent 4-wheel raycast suspension (Hooke's law with compression/rebound damping), speed-sensitive steering angle attenuation, longitudinal drivetrain traction (FWD/RWD/AWD with customizable drive bias), automatic multi-gear transmission with realistic engine RPM curves, and Pacejka-approximated lateral cornering grip with handbrake drift slip initiation. A GTA `handling.dat` parser (`handling_data.rs`) maps mass, brake force, steering lock, traction and drive bias onto the handling configuration while exposing every raw column; the drive model adds implicit wheel spin, capped suspension and gear-aware drive (`211a54a`).
4. **Atmospheric Environment & Dynamic Weather**: 24-hour orbital cycle calculating real celestial elevation vectors for Sun and Moon, dynamic weather presets (ExtraSunny, Clear, Clouds, Overcast, Rain, Thunderstorm, Foggy, Smog) with smooth parameter blending, volumetric fog, and ground puddle wetness accumulation during rain.
5. **Orbit Camera Rig with Obstacle Avoidance**: 3rd-person follow camera with velocity-lagged vehicle trailing and speed-dependent FOV stretching, coupled with predictive raycast obstacle checking that clamps distance to eliminate wall interior clipping; a pivot that starts inside a collider resolves to its padded exit face instead of pulling the camera inside the geometry (`71c2e26`).
6. **Ambient Crowd & Traffic Generation**: Directed road network graph with traffic lanes, speed limits, and intersection waypoints. Spawns ambient vehicles and pedestrians dynamically in an annulus ahead of the player while evicting distant entities; traffic adds lane-keeping/car-following, pedestrian avoidance and intersection reservations (`4931779`, lane/reservation/steering fixes `61b265c`).
7. **Cooperative Script Fiber Runner + Script VM**: Fiber-based coroutine scheduler allowing stateful mission logic, cutscenes, and ambient events to yield execution cooperatively (`WaitFrames`, `WaitSeconds`, `WaitUntil`) without stalling the main loop, plus a YSC-like bytecode VM (`ScriptVm`) with call frames, wait opcodes retained across handoff, exact int/float comparisons, budgets and validated snapshots (`9f982ad`).
8. **Software 3D Audio Mixer**: Multi-voice mixer with linear resampling, inverse-distance rolloff, constant-power stereo panning from the listener basis, Doppler, per-voice volume/pitch/loop control, occlusion, reverb zones with voice stealing, buses and a master bus (3-band biquad EQ, compressor, soft limiter; `9bb46f7`, `6948a46`, `bbbe58e`, `a1ff76f`), master gain and PCM/IEEE-float WAV decoding; non-finite play positions are rejected (`0102509`) and the radio flag is reconciled with the live voice table (`82ff5f6`). The Prologue drives it through a streaming `waveOut` backend, so gunfire, explosions, sirens and the train are heard from their world positions instead of one global sound channel.
9. **Grid Navigation & A\***: Walkable-cell navmesh layer with traversal costs, eight-connected A* using an octile heuristic, diagonal corner-cut rejection, blocked-endpoint snapping, hierarchical A* with off-mesh portals and bounded path smoothing (`37fd6fc`), scratch reuse with generation restore, NaN-endpoint guards and checked grid sizing (`90bc65a`), and line-of-sight string-pulling for compact waypoint paths.
10. **RAGE-Style Virtual Filesystem**: Overlay mounts for virtual roots (`common:/`, `platform:/`, `update:/`, `audio:/`, `assets:/`, ...) with update/DLC shadowing, separator normalization, traversal rejection, Windows-style case-insensitive fallback and merged directory listings.
11. **Verlet Cloth & Rope**: Position-based cloth sheet with structural/shear/bend constraints, pinning, gravity, wind, per-particle AABB collision and substepped integration, plus a one-dimensional rope chain sharing the same distance solver.
12. **Parallel Job System**: Persistent worker pool with joinable job handles and a blocking, panic-safe `parallel_for` that lets the calling thread participate, with nested-call detection that runs inner loops inline instead of deadlocking a saturated pool (`ee7b138`, `12e291d`, `e710259`).
13. **Entity Snapshot Replication**: Quantized entity state (position, velocity, heading, health, flags, kind, model), field-mask deltas against an acknowledged baseline, deterministic binary packets, interest-radius filtering with nearest-first caps, baseline history, and bounded packet planning that reconstructs the target world in order. A host-authoritative two-peer driver (`prologue/src/netplay.rs`) wires this and the reliable channel into the Prologue: the host snapshots its entities, the peer polls, applies the decoded deltas and feeds opaque local-input bytes back. It is not a playable two-peer mode — no server loop, matchmaking, relay or NAT traversal, and remote entities lag one round trip and are interpolated; a co-op slice in the same module predicts and reconciles the joining player's own input from numbered input frames, though the app does not wire it up, and `local_input` remains opaque bytes (limits listed at `prologue/src/netplay.rs:89-116`).
14. **Reliable Datagram Transport**: Sequenced packets with cumulative + selective ACKs, adaptive RTO from RTT samples (Karn's rule), retransmission, duplicate suppression, receive windowing, AIMD congestion control with SACK fast retransmit and pacing (`d459d81`), fail-closed sequence/crypto errors (`b886f03`), a sequence latch that engages only when a payload actually needs a sequence (`3d6a0a0`) and non-minimal varint rejection (`8285ef5`), a thin non-blocking UDP endpoint, and a deterministic lossy-link simulator with loopback tests that drive the delta planner end to end.
15. **Session Management & Production AEAD**: A handshake that agrees a session id and key, heartbeat/timeout handling, per-direction sequence numbers with a 64-bit sliding replay window, rotation by caller-driven re-handshake (in-band key rotation was removed in wave 21, `e705470`; the epoch field stays in the wire format but a session keeps the epoch its handshake installed), and authenticated frame protection behind `Aead`/`KeyExchange` traits with **production** implementations shipping in-tree — ChaCha20-Poly1305 AEAD and X25519 key exchange from the RustCrypto crates (`crates/net/src/rustcrypto.rs`, `SecureSession`/`SecureSessionTable` in `crates/net/src/secure.rs:100,103`), plus authenticated handshake v4 and legacy v2 with transcript binding and identity signatures, where the v3 HELLO cookie challenge is enforced for every server by default (`crates/net/src/session.rs:421`) and `without_hello_cookie` is the documented opt-out (`:390`, `:1464`), while v2 peers keep working unchallenged, half-open zombie-session rejection (`52873b8`), persistable shared TOFU pins with reportable HELLO failures (`8fd3f5b`) and an atomic first-use pin decision with lossless pin persistence (`245d128`). No cipher is hand-rolled; the insecure test AEAD remains only to exercise the state machine.
16. **Deferred Rendering Pipeline**: Shadow maps with PCF for directional (cascaded, with orthographic cascade fitting `a797657` and cascades wired into the GPU deferred path `556d0ed`; each cascade's receiver normal offset and depth bias come from one canonical pair rather than two copies — `shadow_normal_offset` pushes the receiver at least one cascade texel and `cascade_shadow_bias` rescales the legacy margin to the cascade's tighter depth range (`cascade_shadow_parameters` in `crates/render/src/deferred.rs` calling `cascade_shadow_bias` in `crates/render/src/gpu_deferred.rs`), the GPU shader's `shadow_normal_offset` mirror is pinned equal to the Rust function by `gpu_deferred::tests::shadow_offset_mirror_matches_the_software_formula` while the per-cascade upload calls `cascade_shadow_bias` in Rust, and the far-cascade trade-off is stated in the `cascade_shadow_bias` doc comment (`gpu_deferred.rs`): flooring the depth range at the map's own footprint caps the rescaled bias at 6x the requested value, so a far cascade cannot balloon it without bound), spot and point lights in both paths — point lights cast cube-map shadows for the first casting point light (`u_point_shadow_cube`, `crates/render/src/gpu_deferred.rs`), G-buffer (albedo/roughness, normal/metallic, world position, depth, plus per-material detail/wrinkle maps on the GPU path), deferred Cook-Torrance GGX lighting with SSAO and TAA, directional, point and spot lights plus fog, and a post stack (bloom mip chain, tone mapping, simplified FXAA, vignette, film grain, chromatic aberration) writing an inspectable LDR target, plus an OpenGL GPU backend whose lighting matched the software reference with MAE 0.0065 in the historical 2026-12-07 run recorded in BENCHMARKS.md; the 0.02 tolerance is asserted by the benchmark binary (`cargo run --release --bin benchmark gpu`), not by `cargo test`, and an explicit `benchmark gpu` run **panics** without a GL context (`bench_deferred_gpu` in `src/bin/benchmark.rs`; only the default suite skips); the software rasterizer and G-buffer apply the GL top-left fill rule on shared edges (`8dd98aa`, `45e3984`), the post stack uses exact non-pow2 texel mapping with GPU-mirrored bloom and alpha-preserving output (`96558ca`), and the GPU path draws from client arrays through the currently bound VAO without binding one of its own, snapshotting and restoring the caller's VAO state (`dd211c2`, `32ecdb2`), with the software rasterizer kept as the reference implementation.
17. **GTA Character Skeleton Recovery**: Locates the `gr::Skeleton` bone array in a `.yft` resource image by pointer scanning and decodes the real 353-bone hierarchy and bind pose (packed parent index, local quaternions), feeding the humanoid retargeting path.
18. **GTA Ped Mesh & Retargeted Render Path**: Extracts skinned geometries from `.ydd` drawable dictionaries across the full ped component set (head, upper, lower, hands, feet, teeth, hair, accessories), binds their original blend weights and per-vertex material colours to the recovered GTA skeleton, converts GTA's Z-up space to the engine's Y-up world, grounds the retargeted pose, and skins the real GTA mesh with Mixamo clips retargeted onto it.
19. **Retained-Mode UI Layer**: A widget tree (panels, rows, labels, bars, outlines, spacers) with anchor-based placement, column/row stacking, cross-axis alignment and data-driven menu/HUD screens flattened into bitmap-font draw commands. The Prologue's objective, money/police, health and weapon panels now render through it while the minimap keeps its specialised immediate drawing, with its blips now fed from the live mission (cops, cruisers and the objective; `4f9eaed`). This is a structured UI layer, not a Scaleform/Flash runtime.
20. **Input, Rebinding & Tap Latching**: Edge detection, accumulated mouse delta, cross-device bindings, radial dead zone, focus-loss release and axis cancellation (`57828b0`); post-update edges/wheel, analog bindings, modifiers, device scoping and the public feed API (`5688c3a`); key rebinding with conflict handling and INI persistence (`c8ceefa`); opt-in latching for sub-frame taps (`596775a`), modifier-chord taps kept alive across latched taps (`a2d57a3`) and one-shot tap release (`36f5576`).

---

## License

Apache-2.0. See `LICENSE`.
