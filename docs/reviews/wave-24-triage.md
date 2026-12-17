# Wave 24 triage — the next ranked backlog, derived from the product comparison

**Package:** `next-backlog-triage`
**Date:** 2026-12-17
**Tree:** evidence was checked at `HEAD 3369c08` (the tree kept receiving
commits while this was written, so that is no longer the tip) plus uncommitted
work in `crates/**` and `prologue/**`; **no build was run** for this report, per
the brief.
**Scope:** this file only (`docs/reviews/wave-24-triage.md`).

## 0. Method and evidence rules

- Read end to end: `COMPARISON.md`; `BENCHMARKS.md` only where it bounds a
  claim; `docs/ROADMAP.md` (Done, the archived ranked audit, the per-item
  remaining scope); the QA set `docs/reviews/qa-*.md` was surveyed (titles,
  summaries and limit sections) and the attestation of record for the latest
  wave is `docs/reviews/wave-23-merges.md`. The older consolidated inventory
  `docs/reviews/backlog-consolidated.md` is a pointer only: it is dated
  2026-12-10 and most of it has since been re-traced by waves 17–23, so it is
  not a status source.
- Claims about current behaviour carry `file:line` at the named HEAD, and name
  the symbol or test where one exists, because line numbers move with every
  commit (several files cited here changed during the writing of this report).
  Absence claims are stated with the grep that establishes them.
- Test figures are `#[test]` **attribute** counts at HEAD
  (`git grep -o '#\[test\]' HEAD -- ...`), not passing counts: at the HEAD
  checked, the workspace carried **3,434** attributes (crates 2,380,
  `ferge-prologue` 876, root 178). They move with every merge; the machine-local
  pass count is whatever `cargo test --workspace` reports (README **Tests**).
- Tags used for each gap: **[MISSING]** no subsystem, **[SHALLOW]** the subsystem
  exists but is far narrower than the target, **[NOT WIRED]** the engine has it
  but the playable game does not use it, **[EXTERNAL]** blocked by data the
  clean-room posture cannot obtain, **[NON-GOAL]** deliberately not pursued.
- Standing rule respected throughout: **no frame-rate, parity or performance
  claim against GTA V (RAGE)** is made. Subsystem names and file formats are not
  offered as evidence of parity (`COMPARISON.md:11-13`).

### 0.1 The central fact of this triage

The Prologue depends on 11 of the 15 library crates
(`prologue/Cargo.toml:17-28`; members at `Cargo.toml:9-26`), but a grep of
`prologue/src` at HEAD finds **no use** of `StreamingManager`, `PopulationManager`,
`NavGrid`, `PhysicsWorld`, `EnvironmentSystem`, `OrbitCameraRig` or
`TextureStreamer`. Those systems are exercised by the root showcase
(`src/main.rs:27-33`) and the benchmark binary (`src/bin/benchmark.rs:16`), not by
the game. The Prologue uses `ow_world` only for `WaterBody`
(`prologue/src/render.rs:26`) and `ow_physics` only for `Heightfield`
(`prologue/src/level.rs:28`); character and world collision are hand-rolled in
`prologue/src/collision.rs` (`move_capsule` at `:446`).

This is why the next backlog is dominated by **integration** rather than
invention: the engine already contains tested versions of streaming, population,
navigation, environment, camera and rigid-body physics, and the product does not.
The packages in §3 are therefore ordered so that wiring a working subsystem comes
before extending it.

## 1. Capability matrix

Each row of `COMPARISON.md` §2, then the product capabilities the comparison
does not name. "Tests" means `#[test]` attributes at HEAD, not a pass claim.

### C1. Platform / OS

**Evidence.** `ow-platform` exposes window, filesystem, thread pool, time,
dynamic libraries, pacing, settings and XInput
(`crates/platform/src/lib.rs:1-24`). The window is Win32 with a hand-bound
OpenGL context (`crates/platform/src/window.rs:1102`, FFI at `:1942`); the
Prologue's app module compiles only on Windows (`prologue/src/lib.rs:37-38`).
Pad support is XInput (`crates/platform/src/xinput.rs:179,254`). 146 tests.

**Gap.** [SHALLOW] The shipping platform is Windows-x64 + OpenGL. There is no
Vulkan/D3D12/Metal backend and no non-Windows window/GL path (unix arms exist
only in filesystem and dynamic-library loading). RAGE's reference build is
Direct3D 11 (`COMPARISON.md:66`). Porting is a program, not a package; console
targets are a business decision (§4).

### C2. Core Memory

**Evidence.** `ow-memory` ships a generational pool, bump allocator, free-list
and stack allocator (`crates/memory/src/lib.rs:1-7`); `ow-core` owns the engine,
event bus, scene and resource manager (`crates/core/src/lib.rs:1-9`). 38 + 57
tests.

**Gap.** [SHALLOW] The pools are sound but there is no world-scale residency
budget: the Prologue's terrain is a single heightfield capped at a 1025-sample
resolution (`prologue/src/level.rs:749`), and streaming budgets are byte
counters, not a measured CPU/GPU envelope
(`crates/world/src/streaming.rs:107-119`).
A larger world needs one budget across mesh, texture, collision and audio
residency. This is not a blocker today; it becomes one when the district lands.

### C3. Math

**Evidence.** `Vec2/3/4`, `Mat3/4`, `Quat`, `Transform`
(`crates/math/src/lib.rs:1-9`). 78 tests.

**Gap.** [SHALLOW] No explicit SIMD: a grep for `std::arch`, `core::arch`,
`_mm_` and `Simd` over `crates/math/src` at HEAD returns nothing; vectorisation
is whatever LLVM does with the POD types, as the project's own benchmark note
says (`BENCHMARKS.md:104`). RAGE uses hand-written SIMD. This is a performance
headroom item only, ranked low.

### C4. Input

**Evidence.** `ow-input` provides keyboard/mouse/gamepad devices, bindings,
rebinding, modifier chords and device scoping (`crates/input/src/lib.rs:1-7`);
the Prologue merges an XInput pad into its own `PlayerInput`
(`prologue/src/input.rs:105-160`) and keeps the bindable action table in
`prologue/src/menu.rs:30-55`. 105 tests.

**Gap.** [SHALLOW + NOT WIRED] The game uses only `ow_input`'s key/action types
and reads the window directly (`prologue/src/input.rs:285-286`); the engine
`InputSystem` is used by the showcase. Win32/XInput only, no touch/gyro/other
platform backends. Not a gameplay blocker.

### C5. Physics

**Evidence.** `ow-physics` has rigid bodies, colliders, GJK/EPA, a spatial-hash
broadphase, raycasts, heightfield, cloth and rope (`crates/physics/src/lib.rs:1-21`).
143 tests. The Prologue consumes only `Heightfield` (`prologue/src/level.rs:28`).

**Gap.** [SHALLOW + NOT WIRED] There are **no joints or constraints** between
bodies: a grep for `joint|hinge|ball_socket|prismatic` over `crates/physics/src`
returns nothing, so articulated vehicles, ragdolls and breakable assemblies have
no engine primitive. "Ragdoll" exists only as a character-state label
(`crates/gameplay/src/lib.rs:44`). The game's capsule collision does not use
`PhysicsWorld`/`SpatialHash`/GJK at all (grep over `prologue/src` returns
nothing beyond `Heightfield`). No destruction/fracture.

### C6. World Streaming

**Evidence.** `ow-world::streaming` has sector ids, four LOD tiers, predictive
velocity focus, budgeted LRU eviction and camera-first protection
(`crates/world/src/streaming.rs:128,151,264,293`; pins
`predictive_focus_point_leads_velocity`, `memory_budget_evicts_beyond_limit`).
166 tests in `ow-world`. It is driven by the showcase (`src/main.rs:30-32`) and
the benchmark (`src/bin/benchmark.rs:16`).

**Gap.** [NOT WIRED + SHALLOW] Nothing in the game streams. The level loads as
one set of static batches and one heightfield; terrain is rebuilt whole with the
1025-sample cap (`prologue/src/level.rs:745,749`). The renderer object path has
no per-object view-frustum culling (grep over `crates/render/src/renderer.rs`
returns nothing; only shadow casters are AABB-culled per cascade,
`rasterize_shadow_inner` at `crates/render/src/deferred.rs:1505`, pinned by
`per_cascade_culling_rejects_casters_and_changes_no_texel` at `:5974`). World scale is therefore blocked in
three places at once: no streaming in the game, no culling/LOD, and a
single-field terrain.

### C7. Atmosphere & Sky

**Evidence.** `ow-world::environment` implements a 24-hour orbital clock and
eight weather presets (`crates/world/src/environment.rs:148-156`), demonstrated
by the showcase (`src/main.rs:28`).

**Gap.** [NOT WIRED] The Prologue has a fixed snowy night with a snow particle
system (`prologue/src/fx.rs:1`) and fixed per-material environment modes
(`env_mode` 0 sunset / 1 snowstorm / 2 interior, `prologue/assets/schema/level.schema.json:56-61`).
No day/night cycle, no weather transitions, no sky simulation in the game.

### C8. Camera System

**Evidence.** `ow_world::camera::OrbitCameraRig` provides character/vehicle modes with obstacle clamping
(`crates/world/src/camera.rs:46,308`), demonstrated in `src/main.rs:27`. The
Prologue has its own rig with cutscene/third-person/aim/vehicle modes
(`prologue/src/camera.rs:36-45`) and trauma shake (`:47-59`).

**Gap.** [SHALLOW] Two camera stacks with different features: the engine rig is not used by the game, there is no
first-person mode, and no free-look/photo mode. The duplication is a maintenance
cost more than a player-facing hole.

### C9. Crowd & Traffic

**Evidence.** `ow_world::population` has a directed road graph, lane keeping,
car following, ped separation/sidewalk preference and intersection reservations
(`crates/world/src/population.rs:1-9`, manager at `:1203`, update at `:1228`),
demonstrated in `src/main.rs:29`.

**Gap.** [NOT WIRED] The game has no ambient pedestrians or traffic. Its only
NPCs are mission-spawned cops and hostages
(`prologue/src/actors.rs:1292,1341`). The street is empty between scripted
beats, which is the largest single "this is not an open world yet" signal.

### C10. Vehicle Dynamics

**Evidence.** `ow-gameplay::handling` implements four-wheel raycast suspension,
transmission, Pacejka slip, ABS/traction control; `handling_data` parses GTA
`handling.dat` and maps mass, drive bias, brake force, steering lock and traction
(`crates/gameplay/src/handling_data.rs:15-23`). The Prologue ships three
archetypes: the getaway SUV, pursuit cruisers and a kinematic train
(`prologue/src/vehicles.rs:1-5`); the SUV is the player-drivable one, the
cruisers are script-driven and the train is a prop (`:5`). 170 `ow-gameplay` tests.

**Gap.** [SHALLOW] Three archetypes, one player-drivable car; `handling.dat`
has roughly 40 columns per vehicle (`COMPARISON.md:79`) and Ferge consumes five
of them, so most of a real vehicle's character is discarded. No bikes, boats or
aircraft, and no AI traffic in the game. The driving model itself is the
strongest gameplay subsystem in the tree.

### C11. Skeletal Animation

**Evidence.** `ow-animation` covers skeletons, tracks, clips, blend trees,
masks, additive poses, 2-bone IK, skinning, retargeting, morph/viseme tracks and a
layered state machine (`crates/animation/src/lib.rs:13-42`); the Prologue drives
a GTA-rig ped through `PedAnimator` with GLB clips
(`prologue/src/skinned.rs:685`, retarget in `prologue/src/gta_rig.rs`). 136 tests.

**Gap.** [SHALLOW] The game's clip roster is six clips
(`prologue/src/assets.rs:438-443`: walk, sprint, combat advance, march, hostage
reaction, shoot stance) for one humanoid bank. No facial/lip-sync authoring in
the game manifest (the morph sampler exists at `prologue/src/skinned.rs:1686-1731`
but nothing authors visemes), no ragdoll, no animation variety per faction or
weapon.

### C12. Audio

**Evidence.** `ow-audio` is a software mixer with 3-D voices, occlusion, reverb
zones, buses and a master bus (`crates/audio/src/lib.rs:1-20`). The Prologue
streams mixed buffers to `winmm` `waveOut` (`prologue/src/audio.rs:1`, FFI
`:1168`) and synthesises a looping radio bed (`:287`, started at `:1019`).
151 tests.

**Gap.** [SHALLOW] WAV PCM/IEEE-float only; compressed payloads are rejected
(`crates/audio/src/wav.rs:1-6`). No streaming music assets, no dialogue/voice
system, no music director, no HRTF/binaural path, and the output backend is
Windows-only with `waveOut`'s latency. The mixer is capable; the content pipeline
behind it is thin.

### C13. Navigation & Pathfinding

**Evidence.** `ow_world::navigation` is a walkable-cell grid with A*, octile
heuristic, hierarchical clusters, off-mesh portals and bounded smoothing
(`crates/world/src/navigation.rs:94`, portals at `:326,336`), demonstrated in
`src/main.rs:33`.

**Gap.** [NOT WIRED] The game never queries it (grep over `prologue/src`
returns nothing). It is a cell-layer navmesh, not a baked polygon navmesh, and
crowd avoidance lives in the population layer rather than the pathfinder
(`COMPARISON.md:109`). Cops move with hand-written steering in `actors.rs`, so
they cannot route around the bank to a player who is out of sight.

### C14. Asset Pipeline

**Evidence.** `ow-asset` covers glTF/GLB, RPFv7, RSC7, RAGE drawables/textures,
GTA ped/vehicle assembly, PTFX, `.ycd` headers, VFS and the async streamer
(`crates/asset/src/lib.rs:16-31`); the Blender pipeline is documented in
`README.md:221-252`. 492 tests.

**Gap.** [EXTERNAL + SHALLOW] NG/AES-encrypted archives are refused
(`crates/asset/src/rpf.rs:78,859-876`); per-frame packed `.ycd` animation is not
decoded (`crates/asset/src/ycd.rs:52,136`); glTF sparse accessors fail the load
rather than substituting (`crates/asset/src/loader.rs:14,178`). More importantly
for the product, the game reads only ped and vehicle models from the local
install (`prologue/src/assets.rs:489`); there is **no world/map/collision
assembly** from RAGE data. The world is hand-authored.

### C15. Rendering & Output

**Evidence.** `ow-render` has software and OpenGL GPU deferred paths, cascaded
shadows, SSAO, TAA, GGX PBR, particles and a texture streamer
(`crates/render/src/lib.rs:18-32`); the Prologue defaults to GPU deferred
(`prologue/src/app.rs:101`) and the HLSL-authored ground-shadow arm is live
(`crates/render/src/shader.rs:781`). 359 tests.

**Gap.** [SHALLOW] OpenGL only (`crates/platform/src/window.rs:1942`); no
global illumination or ray tracing; image output is BMP/PPM only, no HDR display
or video capture; no Scaleform-style UI (a retained UI is the deliberate
alternative, `README.md:273`). Scalability is the near-term issue: no per-object
view culling (above), and LOD/instancing only began arriving in wave 23. The
deferred core is the most mature engine subsystem; fidelity claims are still
bounded by the "no GTA V comparison" rule.

### C16. Scripting VM

**Evidence.** `ow-gameplay::script` has cooperative fibers and a `ScriptVm`
with call frames, waits, budgets and validated snapshots
(`crates/gameplay/src/script.rs:288,1400`). The Prologue's police-arrival beat
is a real VM program (`prologue/src/mission.rs:2313`) with a typed end
classification (`BeatEnd` at `:2247`).

**Gap.** [SHALLOW + EXTERNAL] It is a synthetic clean-room subset, explicitly
"not real GTA `.ysc` semantics" (`COMPARISON.md:101`); most mission logic is
Rust, and there is no script authoring format or compiler for content people.
Real YSC compatibility is blocked by the packed reference binaries
(`docs/reviews/backlog-consolidated.md:67`) and is a product decision, not a
task (§4).

### C17. Networking

**Evidence.** `ow-net` has snapshot/delta replication, a reliable sequenced
transport with AIMD, sessions with replay windows, production
ChaCha20-Poly1305/X25519, authenticated handshake v4 and legacy v2
(`crates/net/src/lib.rs:12-23`; versions at `crates/net/src/auth.rs:49,58`), with
the HELLO cookie on by default for servers (`crates/net/src/session.rs:422`,
pinned at `:4882`). The Prologue has a two-peer driver
(`prologue/src/netplay.rs:25-37`), a `--netplay` CLI (`prologue/src/main.rs:8`)
and renders the join's remote world as shadow casters
(`prologue/src/app.rs:1193`). 238 tests.

**Gap.** [SHALLOW] Two peers only: no server loop, matchmaking, relay or NAT
traversal; no prediction/reconciliation; no input protocol; the driver runs over
the plain reliable channel rather than the authenticated session
(`prologue/src/netplay.rs:25-37`). It is a technical slice, not a playable
online mode.

### P1. Mission and campaign content (not a comparison row)

**Evidence.** One `Mission` with eleven fixed stages
(`prologue/src/mission.rs:3`, enum at `:44-57`), checkpoints per stage
(`:614-680`), and an
end-to-end smoke harness that drives the mission through its own objectives
(`prologue/src/smoke.rs:1-9`).

**Gap.** [MISSING] One linear mission. There is no mission select
(the pause menu has six items, `prologue/src/menu.rs:366-373`), no campaign
structure, no side missions, no replay, and no second playable level. This is
the largest content gap in the product.

### P2. Free roam, activities and economy

**Evidence.** `GameMode::Story | Sandbox` exists (`crates/gameplay/src/save.rs:21-25`)
and mission cash is tracked, but Sandbox is a save-slot label, not a gameplay
mode.

**Gap.** [MISSING] No free roam, no activities, no shops/safehouses, no economy
loop, no progression. The world exists only while a mission runs.

### P3. Wanted and police response

**Evidence.** The mission tracks a wanted level (`prologue/src/mission.rs:385`)
and the HUD draws it; cops are spawned by `spawn_cops`
(`prologue/src/actors.rs:1292`) and the police-arrival beat escalates it
(`prologue/src/mission.rs:2313`).

**Gap.** [SHALLOW] Wanted exists only as mission scripting. No persistent
wanted state across the world, no dispatch waves, no search/evasion, no
clearance by distance/time/bribe.

### P4. UI, map and menus

**Evidence.** Retained UI widgets (`prologue/src/ui.rs`), HUD with a rotating
minimap (`prologue/src/hud.rs:1853,2282`), pause/settings pages
(`prologue/src/menu.rs`), minimap blips fed by the mission
(`prologue/src/app.rs:1681`, pinned by
`minimap_blips_follow_cops_cruisers_and_the_objective` at `:3644`).

**Gap.** [SHALLOW] No full map screen, no mission select, no inventory/wardrobe
UI, no shop UI, no notification feed beyond subtitles. The HUD is a minimap, not
a map.

### P5. Save and progression

**Evidence.** Versioned, CRC-protected Story/Sandbox slots
(`crates/gameplay/src/save.rs:13-14,21`), F5/F9 quick save/load
(`README.md:160-166`).

**Gap.** [SHALLOW] Manual quick save only (no autosave found by grep in
`prologue/src`), no progression/unlocks, and the save schema is v1 with no
mission-id or world-state fields beyond the current mission snapshot.

### P6. Multiplayer game mode

**Gap.** [SHALLOW] See C17. There is no lobby, no server, no player avatar
replication beyond entities, and no anti-cheat/identity model.

### P7. Tooling and authoring

**Evidence.** A Blender level builder that mirrors the Rust level and exports
GLB + `level.json` (`prologue/tools/blender/build_level.py:1-29`), a JSON
schema (`prologue/assets/schema/level.schema.json`), the Blender GTA pipeline
(`tools/blender_mcp/blender_addon/ferge_gta_pipeline.py`), the smoke harness and
the benchmark binary.

**Gap.** [SHALLOW] No interactive editor, no mission-authoring format (missions
are Rust), no asset browser, and no content validation beyond load-time checks
and one smoke path. The pipeline is script-driven, which is fine for one agent
but not for a content team.

### P8. Assets and localisation

**Evidence.** The clean-room asset policy is stated at `prologue/src/assets.rs:3`
and asset roots at `:219-233`; procedural fallbacks exist for every model and
texture; Arabic translations of the docs exist under `docs/readme/`.

**Gap.** [SHALLOW] The game ships with procedural placeholder geometry and a
synthesised radio; there is no production art/audio pipeline at scale. In-game
strings are Rust literals with no localisation layer (grep finds no i18n
framework), so Arabic UI is a future feature, not a setting.

## 2. Ranked gaps

The ranking question is "what does a **playable GTA-like game** need first", not
"what is most impressive engineering". The Prologue is already playable as a
single mission, so the ranking is about turning it into an open-world game. Each
rank names the evidence from §1 and the packages from §3 that address it.

1. **World scale and streaming** (C6, C2, C15). The shipped world is one street
   strip measured at x∈[-220, 220], z∈[-400, 150] (`prologue/src/level.rs:2251-2252`),
   loaded whole, with a single terrain field and no view culling. Every other
   open-world feature (traffic, missions across a city, interiors) needs a world
   that can grow and unload. This is rank 1 because it is both the defining
   property of the genre and the hardest to bolt on later. Packages: W24-01,
   W24-07, W24-09, W24-20, W24-23, W24-30.
2. **Mission and content scale** (P1, P2). One 11-stage mission is the entire
   game (`prologue/src/mission.rs:3`, enum at `:44-57`). A GTA-class product is a campaign
   plus free roam, not one linear heist. Rank 2 because a bigger world with
   nothing to do is still not a game. Packages: W24-11, W24-22, W24-27, W24-28.
3. **Ambient life** (C9). No pedestrians or traffic in the game
   (`prologue/src/actors.rs:1292,1341` are the only NPC sources). Rank 3 because
   it is the cheapest large step in perceived world-ness: the engine system is
   already tested (`crates/world/src/population.rs:1203-1228`). Packages:
   W24-03, W24-14.
4. **Navigation-driven AI** (C13, C5). Cops cannot route around geometry because
   the pathfinder is unused; behaviour trees are unused too
   (`crates/gameplay/src/behavior.rs:345`). Once the world is multi-block, ad-hoc
   steering stops working. Packages: W24-02, W24-08, W24-16.
5. **Animation variety** (C11). Six clips for one bank
   (`prologue/src/assets.rs:438-443`). Rank 5 because the animation system is
   capable and the content is the bottleneck; it is also what makes combat and
   locomotion read as a game rather than a prototype. Package: W24-13.
6. **Combat AI and factions** (C9, P3). One cop archetype, no civilians
   reacting, no second faction, no persistent police response. Packages:
   W24-10, W24-15, W24-16.
7. **Vehicle variety** (C10). Three archetypes, one drivable, five mapped
   handling columns (`prologue/src/handling_data.rs:15-23`). Package: W24-12.
8. **Audio content and direction** (C12). The mixer is strong; there is one
   synthesised radio loop and WAV only (`prologue/src/audio.rs:287`,
   `crates/audio/src/wav.rs:1-6`). Packages: W24-05, W24-17.
9. **UI, map and metagame** (P3, P4, P5). Six pause items
   (`prologue/src/menu.rs:366-373`), a minimap but no map screen, no mission
   select. Packages: W24-18, W24-19, W24-24, W24-25, W24-26.
10. **Weapon sandbox** (not a comparison row; the combat half of P1/P3). Three weapons
    (`prologue/src/weapons.rs:42,56,70`). Package: W24-15.
11. **Networking** (C17, P6). A two-peer snapshot driver, no playable online mode.
    Ranked here, not higher, because a single-player GTA-like game is complete
    without it; it becomes important only if multiplayer is the product.
    Package: W24-21.
12. **Rendering scalability and fidelity** (C15). The deferred core is mature;
    what is missing is scale (culling, LOD, instancing) and reach (OpenGL only).
    Packages: W24-06, W24-20.
13. **Physics depth** (C5). No joints, ragdolls or destruction, and the game
    bypasses the solver. Package: W24-04 (joints) feeds later ragdoll work.
14. **Asset pipeline breadth** (C14). NG encryption and `.ycd` animation are
    external limits; map assembly is the real product gap and is ranked here
    because it is a huge reverse-engineering program, not a package. Next
    triage, or a product decision to author original content instead.
15. **Tooling and platform reach** (P7, C1). A script pipeline is enough for
    agents; a team needs an editor. Consoles/Linux are business decisions.
    Neither is packaged in this wave.

The ordering is deliberately "world -> content -> life -> player -> expansion".
It can be re-cut by the owner: if multiplayer is the product, rank 11 moves to
rank 2; if the goal is a polished single mission, ranks 1-4 mostly stop being
necessary.

## 3. Proposed packages

Thirty packages in five waves. Within one wave no two packages own the same
file, so a wave can run in parallel; a package never depends on another package
in its own wave. Sizes are estimates: **S** ≈ half a day, **M** ≈ a day, **L** ≈
two days for one agent, and an L may be split by the Lead before dispatch.
`DoD` is what a reviewer can check, not what the implementation hopes.

### Wave 1 - engine foundations (7 packages, all independent)

#### W24-01 `stream-world-api` (M)
**Scope.** Give `ow_world::streaming` the surface a game needs to stream a
hand-authored level: register a chunk with arbitrary geometry/collider payloads
(not just ids), a load/unload queue the caller drains, per-chunk LOD selection
from the camera, and stats a test can assert (resident bytes, loads/unloads).
Keep the predictive focus and budget eviction.
**Files owned.** `crates/world/src/streaming.rs`, `crates/world/src/lib.rs`.
**DoD.** A unit test registers synthetic chunks, moves the camera one sector and
asserts the load order and far-sector unload under a budget; the existing
`predictive_focus_point_leads_velocity` and `memory_budget_evicts_beyond_limit`
stay green; `cargo test -p ow-world` and clippy pass.
**Depends on.** -

#### W24-02 `navmesh-bake` (M)
**Scope.** Add a bake step to `ow_world::navigation` from axis-aligned collider
rectangles plus a heightfield into a walkable `NavGrid` with agent radius and
height clearance, blocked cells and costs; support incremental updates when a
door or collider changes.
**Files owned.** `crates/world/src/navigation.rs`.
**DoD.** A fixture with a wall and a door paths around the wall, through an open
door, and not through a closed one; a narrow gap is blocked by agent radius; the
existing A* tests stay green; clippy.
**Depends on.** -

#### W24-03 `population-graph` (M)
**Scope.** A converter from authored road/sidewalk data (nodes, lanes, speed
limits, sidewalk zones) to `RoadNetwork`, plus spawn/despawn callbacks so a game
can own the ambient entity list and read it back each frame. Keep deterministic
update and intersection reservations.
**Files owned.** `crates/world/src/population.rs`.
**DoD.** A crossroads fixture spawns vehicles for N simulated seconds with no
overlap and no reservation deadlock, and round-trips the ambient list; the
existing population tests stay green; clippy.
**Depends on.** -

#### W24-04 `physics-joints` (M)
**Scope.** Add ball, hinge, fixed and distance constraints to `ow-physics`,
solved in the existing impulse solver, plus a small ragdoll builder from a bone
hierarchy and capsule colliders.
**Files owned.** `crates/physics/src/joint.rs` (new), `crates/physics/src/world.rs`,
`crates/physics/src/lib.rs`.
**DoD.** A hinged pendulum stays on its arc over 600 steps; a two-body fixed
joint keeps relative pose under gravity; a five-capsule ragdoll settles without
NaN; clippy.
**Depends on.** -

#### W24-05 `audio-streaming` (M)
**Scope.** A pull-based streaming source in `ow-audio` (blocks on demand instead
of a whole `Sound` buffer), a WAV streaming implementation, and a decoder seam
for one compressed format. The compressed decoder is a dependency decision
(§4): without approval, ship the seam plus WAV streaming only.
**Files owned.** `crates/audio/src/stream.rs` (new), `crates/audio/src/wav.rs`,
`crates/audio/src/lib.rs`.
**DoD.** A long WAV streams with bounded resident blocks (asserted), seek and
loop work, existing WAV tests stay green, clippy.
**Depends on.** -

#### W24-06 `render-lod-batches` (M)
**Scope.** Per-mesh LOD selection by distance/screen size and instanced batch
submission in the renderer object path, with stable ordering and per-instance
transform/material data.
**Files owned.** `crates/render/src/renderer.rs`, `crates/render/src/gpu_mesh.rs`.
**DoD.** 1,000 instances of one mesh submit as one batch with correct per-instance
transforms; LOD switches at documented thresholds with no flicker across one
threshold; the existing software scene is pixel-identical; clippy.
**Depends on.** -

#### W24-07 `district-manifest` (M)
**Scope.** Extend the level manifest/loader from one street to a multi-block
district: per-sector static objects, road/sidewalk graph, interior portals, spawn
points and markers, with a v2 schema and a reader for the current v1 manifest.
**Files owned.** `prologue/src/level.rs`, `prologue/src/level_data.rs`,
`prologue/assets/schema/level.schema.json`.
**DoD.** A schema-valid two-sector fixture loads; bounds fit geometry unless
declared; per-sector batch lookup works; existing level tests stay green; clippy.
**Depends on.** -

### Wave 2 - game modules (8 packages)

#### W24-08 `navigator` (M)
**Scope.** Wrap `ow_world::navigation` for the game: bake from `Level` on load,
expose path queries for cops and peds, follow waypoints with steering, and
invalidate on door/collider changes.
**Files owned.** `prologue/src/navigator.rs` (new).
**DoD.** A synthetic street paths a cop around the bank wall and through an
opened vault door, and a stale-path test after a collider change; prologue lib
tests and clippy pass.
**Depends on.** W24-02.

#### W24-09 `world-stream` (M)
**Scope.** Register the level's static batches and colliders in
`StreamingManager`, drive it from the camera each frame, and expose
resident-sector queries to render and collision. No visual change at the shipped
budget; the point is that sectors can unload.
**Files owned.** `prologue/src/world_stream.rs` (new).
**DoD.** A tiny-budget test unloads far sectors while the camera sector survives;
colliders in resident sectors are queryable and unloaded ones are not; smoke
passes.
**Depends on.** W24-01.

#### W24-10 `wanted` (M)
**Scope.** A persistent wanted level with star thresholds, police response
waves (cruisers and foot cops), a search/evasion radius, and clearance by
leaving the area, waiting, or paying. The mission may force a level, but the
module is the authority.
**Files owned.** `prologue/src/wanted.rs` (new).
**DoD.** Pure-state tests cover escalation on crimes, decay after escape, no
escalation while hidden, and wave spawn/despawn; the mission's scripted
escalation tests still pass.
**Depends on.** -

#### W24-11 `mission-lib` (M)
**Scope.** Turn the fixed 11-stage mission into a small data-driven library: a
`MissionDef` with ordered objectives, each with enter/update/exit, markers,
checkpoints, rewards and a failure policy. Express the existing heist as the
first definition with no player-visible change.
**Files owned.** `prologue/src/missions/mod.rs` (new).
**DoD.** A trait-level test runs a synthetic two-objective mission to completion
and to failure; the heist compiles against the same interface; the smoke run is
unchanged.
**Depends on.** -

#### W24-12 `vehicle-catalog` (M)
**Scope.** Grow the Prologue from SUV/cruiser/train to a catalog of drivable
archetypes (at least sedan, van, bike) with handling rows, spawn markers and
per-archetype wheel/mesh bindings. The train stays a prop.
**Files owned.** `prologue/src/vehicles.rs`.
**DoD.** Each new archetype has an accelerate/brake/turn test, a handling-row
mapping test, and a smoke segment; clippy.
**Depends on.** -

#### W24-13 `clip-bank` (M)
**Scope.** Expand the Prologue's animation bank: idle, walk, run, sprint, aim,
fire, reload, hit, death, cover and vehicle enter/exit per role, driven by the
state machine with documented fallbacks; wire morph/viseme tracks where the
model has them.
**Files owned.** `prologue/src/assets.rs`.
**DoD.** Every state in the ped machine resolves to a non-fallback clip for the
player and cop roles; the wave-23 idle fallback pin still passes; clippy.
**Depends on.** -

#### W24-14 `ambient-life` (M)
**Scope.** Put ambient pedestrians and traffic in the Prologue using the
population graph: sidewalks, crossings, road-following vehicles, despawn behind
the player, and simple reactions to gunfire and collisions.
**Files owned.** `prologue/src/ambient.rs` (new).
**DoD.** A headless 60-second step keeps N peds/vehicles alive, none inside a
collider, all despawned beyond the radius; a smoke run renders them; clippy.
**Depends on.** W24-03, W24-07.

#### W24-15 `weapon-catalog` (M)
**Scope.** Add SMG, sniper, explosive and melee classes to the Prologue with
damage/falloff/fire mode/recoil data, inventory slots and pickups, reusing the
existing weapon VM.
**Files owned.** `prologue/src/weapons.rs`.
**DoD.** Each class has fire, reload and inventory-switch tests; the mission's
scripted weapon still works; clippy.
**Depends on.** -

### Wave 3 - game modules II (8 packages)

#### W24-16 `actor-ai` (L)
**Scope.** Replace hand-rolled cop steering with navigator paths and the
`ow-gameplay` behavior tree; add a second hostile faction and civilian reaction
states (flee, cower, call police); keep cover/flank/suppression as behavior
nodes.
**Files owned.** `prologue/src/actors.rs`.
**DoD.** A cop routes around a wall to the player; a civilian flees gunfire and a
second faction fights the cops; existing cover tests pass; clippy.
**Depends on.** W24-08, W24-10.

#### W24-17 `audio-director` (M)
**Scope.** A music/ambience director: dynamic states (explore, combat, chase,
pass/fail), ambient beds, stingers, and a dialogue player with subtitles,
streaming music through W24-05.
**Files owned.** `prologue/src/audio.rs`.
**DoD.** State transitions crossfade without clicks (asserted on the mixed
buffer); a dialogue line emits a subtitle event and stops at its end; the radio
bed still plays; clippy.
**Depends on.** W24-05.

#### W24-18 `hud-map` (M)
**Scope.** Extend the HUD from the circular minimap to a full map screen with
the district, roads, markers, blips, player arrow, zoom and waypoint setting;
keep the existing minimap pins.
**Files owned.** `prologue/src/hud.rs`.
**DoD.** A map-render test projects every marker inside the map rect and
round-trips a waypoint to world space; minimap blip tests stay green; clippy.
**Depends on.** -

#### W24-19 `menu-flows` (M)
**Scope.** Grow the pause menu into real flows: main menu (continue/new/load/
settings/quit), mission select, map, save/load slots, and video/audio/input
settings pages, keeping pad/keyboard navigation and the fit-or-refuse contract.
**Files owned:** `prologue/src/menu.rs`.
**DoD.** A navigation test walks every page and asserts fit-or-refuse at
320x200 and 1280x720; a save/load round-trip through the menu; clippy.
**Depends on.** -

#### W24-20 `render-scale` (M)
**Scope.** Use LOD/instancing and streaming in the Prologue render path:
per-object frustum culling, district LOD selection and prop instancing, so the
district renders far more objects than the street does today.
**Files owned.** `prologue/src/render.rs`.
**DoD.** A district-sized scene renders in N batches instead of M (asserted
counters); culling rejects objects behind the camera; the 1280x720 reference
frame stays within tolerance on the fixed camera; clippy. Only the project's own
before/after numbers are reported.
**Depends on.** W24-06.

#### W24-21 `netplay-client` (L)
**Scope.** Turn the two-peer driver into a usable co-op slice: replicate the
host's player, cops and vehicles with interpolated remote transforms and
animation, send real joiner input (move/aim/fire) through an input protocol, and
predict/reconcile the joiner's own player.
**Files owned.** `prologue/src/netplay.rs`.
**DoD.** An in-process pair under simulated latency converges the joiner's
predicted position to the host's authoritative one; remote entities interpolate;
a dropped input packet does not desync; clippy.
**Depends on.** -

#### W24-22 `mission-rewrite` (L)
**Scope.** Re-express the heist on the mission library: every stage becomes a
definition with objectives, markers, checkpoints, scripted beats and the wanted
system; add a director that runs the heist or any registered mission without
changing the smoke contract.
**Files owned.** `prologue/src/mission.rs`.
**DoD.** The smoke run passes all 11 stages; a second synthetic mission runs
through the director; checkpoint save/restore covers the new state; clippy.
**Depends on.** W24-07, W24-11.

#### W24-23 `district-content` (L)
**Scope.** Author the first district beyond the bank street: a Blender-built
multi-block area (roads, sidewalks, buildings, props) exported through
`build_level.py` into a v2 manifest, plus the authoring doc.
**Files owned.** `prologue/assets/generated/**`, `docs/LEVEL_AUTHORING.md` (new).
**DoD.** The export is reproducible, the engine loads it, the smoke path can
traverse from the bank into the district, and the doc explains the pipeline.
**Depends on.** W24-07.

### Wave 4 - integration (3 packages)

#### W24-24 `app-wiring` (L)
**Scope.** Wire every new module into the app loop in a fixed order (stream →
ambient → navigator → actors → wanted → mission → audio → HUD → render →
netplay), with one feature flag per module so a failure can be bisected, and
keep the smoke path deterministic. Mechanical wiring only; no behaviour changes
of its own.
**Files owned.** `prologue/src/app.rs`, `prologue/src/main.rs`.
**DoD.** The full smoke run passes with all flags on and with each flag off; a
test asserts the system order; clippy.
**Depends on.** W24-08 … W24-21.

#### W24-25 `ui-shell` (M)
**Scope.** Route HUD and menus through one retained-UI shell: screen stack,
focus, notifications, map screen and transitions, so W24-18/19 compose.
**Files owned.** `prologue/src/ui.rs`.
**DoD.** A screen-stack test pushes/pops every screen and keeps focus; the
existing pause/menu pins stay green; clippy.
**Depends on.** W24-18, W24-19.

#### W24-26 `save-progression` (M)
**Scope.** Version the save payload for the new state (wanted, ambient, mission
id, vehicle catalog, map waypoints) with a v1→v2 migration, and add progression
fields (money, completed missions, unlocked activities) while keeping CRC and
atomic replace.
**Files owned.** `crates/gameplay/src/save.rs`.
**DoD.** A v1 save loads into v2 with defaults; a v2 round-trip preserves every
field; a corrupted CRC is still rejected; clippy.
**Depends on.** W24-22.

### Wave 5 - product content (4 packages)

#### W24-27 `mission-content` (M)
**Scope.** Author two more missions on the mission library: a vehicle chase
through the district and a stealth/ambush mission using interiors and the wanted
system, each with objectives, checkpoints, dialogue hooks and a reward.
**Files owned.** `prologue/src/missions/*.rs`, `prologue/src/missions/mod.rs`.
**DoD.** Each mission completes in a scripted smoke test and fails at its
declared failure points; the registry exposes them by id; clippy.
**Depends on.** W24-11, W24-22, W24-24.

#### W24-28 `free-roam` (M)
**Scope.** A free-roam mode that starts the world without a mission, with the
wanted system live, ambient life, vehicle entry, map waypoints and activities
gated by the world. The mission becomes something started from the world.
**Files owned.** `prologue/src/free_roam.rs` (new).
**DoD.** A smoke run enters free roam, commits a crime, escapes the police,
enters a vehicle and starts a mission from a marker; clippy.
**Depends on.** W24-10, W24-14, W24-24, W24-26.

#### W24-29 `side-activities` (S)
**Scope.** Two repeatable free-roam activities: a checkpoint street race and a
delivery/robbery micro-mission, each with a reward, reusing the mission library.
**Files owned.** `prologue/src/activities/mod.rs` (new).
**DoD.** Each activity starts, completes, rewards and repeats in a test; clippy.
**Depends on.** W24-28.

#### W24-30 `interiors-and-doors` (M)
**Scope.** Enterable interiors beyond the bank (shop, police station,
safehouse) with portal-based loading from the streaming sectors and door state
driving navigation updates.
**Files owned.** `prologue/src/interiors.rs` (new), `prologue/src/level_data.rs`.
**DoD.** A test enters each interior through a portal, asserts the streamer
swaps sectors and the nav grid updates when a door opens; a smoke run walks in
and out; clippy.
**Depends on.** W24-07, W24-22, W24-24.

### Batch summary

| Wave | Packages | Parallel because |
|---|---|---|
| 1 | W24-01 … W24-07 | distinct crates/files |
| 2 | W24-08 … W24-15 | distinct prologue files; deps only on wave 1 |
| 3 | W24-16 … W24-23 | distinct prologue files (one owner each for `actors.rs`, `audio.rs`, `hud.rs`, `menu.rs`, `render.rs`, `netplay.rs`, `mission.rs`, `assets/generated/**`) |
| 4 | W24-24 … W24-26 | `app.rs`+`main.rs`, `ui.rs`, and `crates/gameplay/src/save.rs` are disjoint |
| 5 | W24-27 … W24-30 | `missions/` (W24-27), `free_roam.rs`, `activities/`, `interiors.rs`+`level_data.rs` are disjoint |

## 4. Product decisions for the owner

These are not technical tasks; an agent cannot choose them.

1. **Map source.** Import and assemble GTA V's world (a large reverse-engineering
   program: map/streaming/collision formats, and NG encryption blocks part of it)
   or author an original city (the current Blender pipeline). This choice decides
   whether W24-07/23/30 are "extend the district" or "port a map", and it has
   legal and distribution consequences.
2. **Content scale.** How much is enough: campaign length, mission count,
   district count, activities? The ranking assumes "more than one mission and a
   city", but the number is the owner's.
3. **Multiplayer scope.** Is online a core product or a side feature? If core,
   rank 11 must move up and the server/authority/identity model (and anti-cheat)
   become a program; if not, W24-21 stays a co-op slice.
4. **Art direction.** Procedural placeholder geometry and a synthesised radio
   are what exist now (`prologue/src/assets.rs:3`,
   `prologue/src/audio.rs:287`). Photoreal, stylised, or asset-import-heavy is a
   direction decision that changes every content package.
5. **Platform targets.** Windows-x64 + OpenGL is the only working combination
   (`crates/platform/src/window.rs:1184,1942`). Consoles require business
   agreements and a rendering backend; Linux/macOS require a window/GL path.
6. **Audio and localisation.** Original music vs licensed music, voice acting,
   English-only vs Arabic (the owner's language) in-game text. The code has no
   localisation layer today.
7. **Tone and rating.** GTA-like mature content vs a different tone; this
   bounds mission content, dialogue and marketing.
8. **Scripting strategy.** Keep the first-party synthetic VM
   (`COMPARISON.md:101`) or pursue real `.ysc` compatibility (blocked by the
   packed reference binaries). The first is faster for original content; the
   second enables mods.
9. **Performance target.** Since no comparison against GTA V is claimed
   anywhere, define the project's own target: resolution, hardware floor and
   frame budget.
10. **Legal posture.** Continue reading user-owned GTA files at runtime
    (never shipping assets), or move to wholly original assets. This affects
    what the game can be distributed as.

## 5. What this triage deliberately does not do

- It does not claim GTA V parity for any row, and gives no frame-rate,
  performance or visual-parity comparison against it.
- It does not re-open QA findings that waves 17-23 traced to a fix with a pin;
  the surviving routed items are the wave-23 record's list
  (`GpuMesh` default vertex attributes, `AV2-2` lock order, the TAA-resolved
  parity residual, and the client-identity design decision) plus the roadmap's
  still-untraced QA rows in item 21 (`docs/ROADMAP.md:1023-1032`), which a future
  triage should re-check rather than this one.
- It does not treat the absence of a `## Blocked or out of scope` section in the
  current roadmap as a planning statement: the anchor is linked at
  `docs/ROADMAP.md:6` but no such heading exists in the file at HEAD, so the
  blocked items are only described piecemeal (items 14 and 27, and
  `backlog-consolidated.md:64-71`). That is a documentation drift worth fixing
  when the roadmap is next synced.
