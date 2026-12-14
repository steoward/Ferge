# Wave 17 — merge record

Wave 17 was a verification-first wave: the audit backlog (`docs/ROADMAP.md`
"Audit backlog") was traced item by item against `HEAD 888917f` by area-owned
agents, and work was only "done" when it was either **fixed with a failing-first
pin**, **proved already fixed at HEAD with a commit and a pinning test**, or
**recorded as by-design with a documented contract**. "Untraced" was an
acceptable, recorded outcome; invented work was not.

Base commit: `888917f`. Everything below is in the single wave-17 commit.

## Gates

| Gate | Result |
| --- | --- |
| `cargo test --workspace --no-fail-fast -j 2` | all suites green (≈2 800 tests, 0 failed; ignored tests pre-existing — the tree holds 8 `#[ignore]` attributes at `547f6d4`, counted directly; an earlier version of this row said 9, corrected in wave 18) |
| `cargo clippy --workspace --all-targets -j 2 -- -D warnings` | clean (re-run after `netplay.rs` landed and after the F4 cleanup) |
| `cargo clippy -p <crate> --all-targets -j 2 -- -D warnings` per lane | clean for every touched crate |
| `node --test .opencode/tests/ferge-routing.test.mjs` | 13/13 |
| `cargo fmt --all --check` | **still dirty, pre-existing baseline** — 2 070 files including crates this wave never touched, so formatting was deliberately not applied mid-wave |
| Desktop-GL `#[ignore]` GPU tests (`ow-render --lib -- --ignored`) | 4 passed (cascades, point-shadow cube, TAA, rasterizer bench) |
| `#[ignore]` GPU parity oracle (`--bin benchmark`) | 1 passed, 25.9 s, MAE 0.0001 on the base scene |

## Per-lane ledger

Real fixes (new code + a pin that fails without it):

- `crates/asset/src/rpf.rs` — `resource_version_from_name` no longer synthesises
  a version from trailing digits in a name without a real extension
  (`something.v1` was read as resource version 1).
- `crates/world/src/terrain.rs` — `height_at_lod` returns `None` instead of
  `Some(NaN)` for a decimated tier.
- `crates/asset/src/model.rs` + `loader.rs` + `lib.rs` — `GltfMaterialExtras`
  parses `detail_scale`/`wrinkle_strength` from glTF `materials[].extras`, which
  closes the L7 "not authored from assets" hop.
- `crates/render/src/deferred.rs` — one canonical shadow normal offset for the
  software and GPU paths (`shadow_normal_offset`, `cube_face_texel_world`,
  `perspective_texel_world`, `ShadowMap::texel_world` from both fits);
  `MaterialScalar` absent/value/malformed semantics.
- `crates/render/src/rasterizer.rs` — PPM export validates before truncating and
  streams one reusable row instead of materialising the image.
- `crates/render/src/gpu_deferred.rs` — F4 cleanup: the redundant
  `last_render_projection()` accessor and its cell/type/test were **deleted**;
  `render_for_overlays(..) -> Mat4` is the only way to get the frame projection,
  pinned by `overlay_projection_carries_the_taa_jitter`.
- `crates/physics/src/world.rs` + `body.rs` — **new defect found by the wave**:
  a non-finite public `restitution`/`friction` poisoned the solver
  (`restitution = inf` produced a NaN velocity). Both contact builders now
  sanitise the pair and the solver refuses a non-finite impulse.
- `crates/net/src/session.rs` — HELLO cookie **enforced by default** for v3
  (`Session::new`, `SessionTable::with_capacity`), with explicit
  `without_hello_cookie` off-switches; v2 unaffected.
- `crates/core/src/resource.rs` — the previous L7 accounting pin was toothless;
  `a_registration_is_never_visible_before_it_is_accounted` fails with split locks.
- `prologue/src/netplay.rs` (new) + `prologue/tests/netplay_tests.rs` (new) —
  minimal two-peer netplay: host-authoritative snapshot deltas over `ow_net`,
  a peer that applies them to its own entity list, a fixed tick, bounded local
  input, typed errors and a disabled path. 11 in-module + 3 integration tests.
- `prologue/src/app.rs` — HUD extras freeze while the pause menu is open and the
  fed step is consumed only by a draw that actually aged the widgets.
- `prologue/src/hud.rs` — the three draw entry points report whether they drew.
- `prologue/src/level.rs` + `level_data.rs` + `collision.rs` — the level bounds
  are the single authority for "where ground exists": `fit_bounds_to_geometry`,
  manifest-driven bounds, and `raycast_terrain` clipped to
  bounds ∩ heightfield footprint.
- `prologue/src/vehicles.rs` — the wheel-mesh cache key (bucket → radius) is
  documented and pinned.
- `.opencode/plugins/ferge-routing/index.js` — `replay` split into `replayRaw`
  so routing no longer re-applies a recorded call; 4 of the 13 tests fail on the
  old bytes.
- `tools/gta_live_probe.ps1` — `capture`/`key` refuse before any Win32
  registration or process lookup unless `-AllowInteractive` is passed.

Proved already fixed at HEAD, with commit + pin (no code change):

- `qa-world-physics.md`/`-v2` V2-03..V2-24 (`f3795cb`, `64e6dd0`) — soft-step
  sweep, plane/broadphase pair filtering, event dedup across substeps, sleeper
  wake, NaN `inv_mass`, query ordering, scale-tolerant triangle normals.
- `qa-terrain-integration.md` F6–F14 (`317b83d`), `qa-camera.md` C09–C18
  (`60f8102` lineage), `qa-prologue-water.md` F3–F14 + `-water2` R1–R7
  (`0ddbd84`, `605ad3f`, `321595b`, `ed634db`), `qa-net3.md` F2–F9 (`52873b8`),
  `qa-math-platform2.md` F3–F15 and `qa-foundations.md` L1–L9, `qa-hud.md`
  residuals, `qa-mission-weapons.md`/`qa-weapons.md` (except the W07 doc fix),
  `qa-rebinding.md`/`qa-input.md`, and both asset reviews (31 findings).
- The M1 `unsafe impl Send/Sync for NativeWindow` is gone (removed by `888917f`)
  and the guarding `compile_fail,E0277` doctests are live.

By design / accepted, documented instead of changed:

- CSM-9 — hard cascade selection with no blend band.
- C14 — rail easing smooths between keys, so `Ease::Smooth` compounds.
- C18 — the shaken eye can sit slightly inside geometry near a wall.
- CSM-2 — `scene_bounds` growth trades cascade resolution for light-space
  margin.
- CSM-5 — the normal offset grows with the cascade texel and has **no numeric
  cap**; pinned exactly per cascade (0.09752 / 0.19137 / 0.40325 / 1.39360 world
  units for the shipped 1024² 4-cascade setup) and unchanged GPU↔software parity.
- `Session::handle` shares one HELLO bucket — it takes no source, so per-source
  admission is impossible by construction; `handle_from` is the only per-source
  key.
- VM2-10 — `WaitUntil` on a key that is never set waits indefinitely.
- `NavGrid::new`'s silent repair, `NAV_SCRATCH` re-entrancy and
  `deterministic_escape`'s tie-break.

## Decisions taken in this wave

1. **HELLO cookie default flipped to enforced** (v3 only). Accepted, not
   reverted: with the cookie off, a spoofable source could spend one X25519 key
   pair per token-bucket-admitted HELLO. Embedders that build a `SessionTable`
   without a builder now pay one extra round trip per v3 handshake.
2. **No numeric cap on the shadow normal offset.** The value is pinned exactly
   per cascade and the parity oracle is unchanged, so a cap would be a new
   untested behaviour change in the opposite direction.
3. **F4's `last_render_projection()` removed rather than tested.** The prologue
   already receives the exact projection from `render_for_overlays`; a second
   getter with no caller was dead API.
4. **`Level::procedural()` bounds grow to the built geometry** (x ±220,
   z −450..60). This enlarges the heightfield footprint and the light volume.
   Any harness that hard-coded the old ±200/−400 rectangle must read
   `level.bounds_min/max`.
5. **Netplay is two peers over one reliable channel, and says so.** No server
   loop, matchmaking, prediction/reconciliation, input protocol or NAT
   traversal — all stated in the module doc rather than implied away.
6. **`cargo fmt` was not run.** The baseline is dirty in untouched crates; a
   formatting commit would bury the wave's real diff.

## Known remainders

- CSM-4 parity half: `src/bin/benchmark.rs` still fits a single cascade
  (`ShadowPass::new(1024, 1)`), so there is no CPU↔GPU cascade parity scene.
- CSM-15 sampler tail (`deferred.rs:706-720` trusts `Cascade::index`), CSM-16
  perf (serial per-cascade software raster), CSM-2 margin trade-off unmeasured.
- Performance, not correctness: cloth broadphase per-`collide()` allocation,
  `Heightfield::raycast` per-ray O(N) Y-slab scan, prologue per-frame
  `Vec<GpuObject>` (needs an owned-batch API in `ow-render`), F8 allocation
  hotspots in `vehicles.rs`/`mission.rs`.
- Wave-16 F7 — the TAA ramp's "exact mean" doc caveat.
- Untraced: population F11/F12/F16/F18, `.ycd` YCD-8–13, converter lows, CLI
  `=` value forms and `next_value` single-dash values, smoke value ranges,
  security-net lows and real fuzz targets (in-tree LCG pins only).
- Harness limits worth recording: `spawn_teammate` caps at 8 durable members and
  `subagent` at 8 concurrent children (nested delegation is refused), so
  `AGENTS.md`'s "≥15 concurrent subagents" is unreachable in this session; the
  wave ran 8 durable lanes plus up to 8 subagents, and that ceiling is stated
  here rather than papered over.

## Process notes

- `prologue/src/netplay.rs` is a **new untracked file** — `git commit -a` alone
  would produce a tree that does not build (`lib.rs` declares `pub mod netplay;`).
  It must be added explicitly; the wave-17 commit does.
- The only manifest change is the Lead-authorised `ow-net` path dependency in
  `prologue/Cargo.toml` (one new `Cargo.lock` edge).
- No game assets, no `.rea-analysis/`, no `prologue/assets/local/` content and no
  `.swarm/` working notes entered the diff.
