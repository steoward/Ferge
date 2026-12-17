# Wave 23 — merge record

Base commit: `caecc7c` (wave 22: the transport header is authenticated under the
session key, wire v4). Forty packages reported into `.swarm/wave23-results.md`,
and this document is the public record of them. It keeps the separation waves 19
and 20 established: **what a package claimed**, **what was actually measured**,
and **what was rejected or left open** are three different things, and none of
them is allowed to stand in for another.

The wave's rule is the one wave 18 introduced and every wave since has tightened:
**a fix is not done until its pin has been seen red without it**, and
**"already fixed at HEAD" is only a closure when it names the commit or the
`file:line` that closed it.** A truthful "no change needed, evidence X" is a
valued outcome; an invented fix is not.

The Lead's batches in the wave, all verified in `git log --oneline`:
`e24fe62` (batch 1: 48 files, +7398/−380), `cdd3681` (audio), `1c2b284`
(core/memory), `f4cf80c` (math), `93f21a5` (prologue handling/vehicles),
`d82a32c` (prologue input), `dd03b5f` (gpu_deferred: signed TAA history and the
uniform-block upload entry points), `edb3e3d` (Arabic docs), `2dfb861`
(heightfield normals in f64), `2c7cd08` (input). The tree kept receiving commits
while this record was written; §"Merge state" says how that tail is treated.

**No workspace gate is claimed here.** Each package ran
`cargo test -p <crate>` and
`cargo clippy -p <crate> --all-targets -j 2 -- -D warnings` on the crates it
touched; the numbers below are quoted as each package reported them. The final
`cargo test --workspace --no-fail-fast -j 2` and the workspace clippy are
**re-run by the Lead after the wave**, and nothing in this document is that
gate.

---

## The HLSL arm is live

This is the wave's headline, and it closes a question wave 19 deliberately left
open. At the end of wave 19 the derived ground-shadow arm was implemented,
statically verified and **disabled**: `HLSL_GROUND_SHADOW_ARM_ENABLED = false`,
because a `cbuffer` member has no uniform location and the engine had no
uniform-block upload path at all, and because no GPU parity run existed for any
ported shader. Both prerequisites are now met.

- **The upload path exists.** `hlsl-arm` delivered `UniformBlock` /
  `GroundShadowBlocks`, the std140 packers and binding restore in
  `crates/render/src/gpu_deferred.rs` (`GroundShadowBlocks` at HEAD
  `gpu_deferred.rs:3741`), with the block metadata table pinned against the
  shipped goldens. At that point the arm correctly stayed `false`: the pass's
  upload site, `prologue/src/render.rs`, was outside the package's ownership,
  and with block-qualified lookups returning `-1` there the derived program drew
  0 px at MAE 0.50793 against the Rust arm. The parity oracle itself already
  passed at that stage (MAE 0.00000, identical vehicle/character coverage), and
  the four ignored GPU tests in the crate were run and passed - what was missing
  was the wiring, not the shader.
- **The pass is wired.** The continuation `hlsl-arm-wire` moved the pass onto
  `GroundShadowBlocks` (`prologue/src/render.rs:1022`, `:3842` at HEAD) and set
  `HLSL_GROUND_SHADOW_ARM_ENABLED = true` (`crates/render/src/shader.rs:781` at
  HEAD - line numbers in that file have moved once already).
- **The oracle spoke.** As reported by the package on GL 4.6 / RX 580:
  shadow-map MAE **0.00000** with identical coverage (vehicle 1946/1946 texels,
  character 495/495); pass-level MAE **0.000000** over **10919/10919**
  pixels; the negative control matched **0 px** at MAE 0.50793; the smoke
  render passes with the arm live at 97.0 % non-background.
  `cargo test -p ow-render` 331 pass, prologue 737 lib + all integration
  suites, clippy clean.

These are the package's measurements, quoted, not re-run here. What is
verifiable in the tree is the durable part: the flag is `true` at HEAD, the pass
takes its blocks from `GroundShadowBlocks`, and the earlier failure mode (a
derived shader that draws nothing because its uniforms are block-qualified)
reappears as the negative control, at the same 0 px / MAE 0.50793.

**What is still not claimed:** the oracle covers the ground-shadow pass. The
newly ported shaders remain **interface equivalence only** — no GPU parity run
exists for them.

### The seventh port (and the ones after it)

`hlsl-port-next` ported `TaaFragment`, the first multi-target, multi-sampler,
looped shader: the golden was 6983 B at the report, SHA-256 `1CA7733A…`
(verified: that digest is exactly the golden at `e24fe62`), trap 7 added to
`shaders/README.md`, the digest pin
extended to every golden, and the regeneration and cache-key pins updated.
`cargo test -p ow-shader` 20 pass, including `goldens_regenerate_byte_for_byte`
(`crates/shader/tests/pipeline.rs:79`). The package flagged a scope collision
with `shader-tooling-audit`, which was working in the same crate.

The digest is a good illustration of why this record distinguishes report-time
from HEAD: `1CA7733A…` is exactly the golden at `e24fe62`, and a later commit,
`4d5ee76` ("shaders: track the signed TAA position clamp in the HLSL port"),
regenerated it. The reported number was true when reported; it is not the
current one. Shader work continued past the snapshot: `e99a13a` hardened the
tooling wrapper and pinned further ports (`LightingFragment` among them;
`shaders/generated/LightingFragment.glsl` is in the tree at HEAD), and the
README now documents eight traps. Those later ports are **pending** in this
record and are not covered by the ground-shadow oracle.

---

## The two net fuzz runners

Both are ordinary `#[test]`s, not `cargo-fuzz` targets: a fixed xorshift seed
plus mutations of frames the crate's own builders produced. A failure is
reproducible byte for byte, no dependency was added, and they run in the default
suite.

- **`crates/net/tests/session_fuzz.rs`** (new, 1166 lines in `e24fe62`; package
  `session-fuzz`): **2624 inputs** over HELLO/CHALLENGE/WELCOME/CONFIRM/ACK/
  DATA/PING/CLOSE in every documented session state — a fresh
  cookie-challenging server, a fresh client after `start`, a half-open pair, an
  established pair, and a fresh `SessionTable` — built from prefixes, mutations
  and random bytes. Each case asserts: no panic (the exact input is reported),
  peak allocation linear in input length, and anything accepted is meaningful
  (an accepted WELCOME's CONFIRM must establish the matching server, an accepted
  DATA payload must re-seal and be delivered back, typed rejections are counted,
  and the retired-REKEY fault is checked whenever one appears). **No production
  defect was found and `session.rs` was not changed** — the runner is the
  deliverable. `cargo test -p ow-net` 234 unit + 2 integration + 2 doc pass.
- **`crates/net/tests/fuzz_decoders.rs`** (new, 539 lines; package `net-lows`):
  **2418 inputs** over the three decoders that face untrusted bytes — the
  transport datagram parser through `ReliableChannel::receive` on an untagged
  and a header-authenticated channel, `NetMessage::decode`, and
  `Delta::from_bytes`. Each case asserts no panic, allocation linear in input
  length, and that anything accepted re-encodes and decodes again. It was
  **bite-proven** by removing the `reserve_entries` guard
  (`crates/net/src/snapshot.rs:30`) and watching the allocation property fail.
  `cargo test -p ow-net` 234 lib + 1 integration + 2 doc pass.

The independent review (`wave23-review`) kept the net fuzz runner as KEEP:
deterministic, and non-vacuous.

---

## Real fixes, by crate

Every entry below had a pin that was **shown failing first**, unless the entry
says otherwise. Test counts are what the package reported for its own crate.

### ow-asset

- `asset-ycd`: the full 64-bit vftable word (tag **and** high half) is now
  compared for the dictionary root, scan targets, clip entries and hierarchy
  records. The pin failed first with the high half `0xDEADBEEF` parsed `Ok`
  (`record_vftable_high_half_is_part_of_the_signature`). YCD-8..12 were already
  fixed; YCD-13's `BadClipName` split was already done. 438 lib + 21 bin.
- `asset-loader-audit`: three fixes, each proven failing first — a
  present-but-invalid `byteOffset`/`byteLength`/`byteStride` now fails typed
  instead of silently reading 0; a single interleaved element yields its
  contiguous slice; `Rsc7VertexChannel` offsets near `usize::MAX` are
  bounds-checked instead of add-overflow panicking. ~40 findings traced to
  earlier commits. 445 lib + 27 bin.
- `rpf-io`: the slow-path lookup no longer returns pathless orphan entries, and
  the resource payload offset addition is checked (was an overflow panic). RPF-IO
  F1–F9 traced to `8cfc977` / `547f6d4` / `2f924d1`; two new pins proven failing
  first. 440 unit + 21 converter.
- `gta-assembly-review`: merged binary normals now use the inverse transpose
  (was rotation-only; pin failed first), and the vehicle shader table honours the
  declared count at `+0x18` (cap 64) instead of hardcoding 16. 13 QA-GTA + 10 AP
  findings traced to `cef8ab0` / `2177434` / `73cec61`. 442 lib + 27 converter;
  crate clippy was blocked by `manual_is_multiple_of` at
  `convert_gta_xml.rs:291`, routed to that file's owner.
- `converter-lows`: the `manual_is_multiple_of` lint was already fixed in the
  prior run (the reviewer's report predated it). 27 converter tests pass.

### ow-physics

- `physics-residuals`: `heightfield.rs`'s `raycast_dda` is bounded by the XZ
  slab instead of `bounds()`; measured **mean 36.5 / worst 288** height reads per
  ray versus 65536 before the fix. Cloth allocation was already fixed in
  `888917f`, and a steady-state no-reallocation pin was added. 118 pass.
- `cloth-alloc-pin`: the no-reallocation pin was rebuilt around a thread-scoped
  counting allocator (`broadphase_steady_state_does_not_reallocate`,
  `crates/physics/src/cloth.rs:1005` at HEAD). It asserts warmup allocates, the
  collider set is live, the probe observes an allocation after emptying the
  scratch, and then **240 steady-state `collide()` calls allocate exactly
  zero**. Bite-proven by reintroducing a fresh `Vec` per call (240 allocations)
  and restoring the file byte-identically (SHA-256 verified). No production
  change. 118 pass.
- A later commit, `2dfb861`, computes heightfield triangle normals in f64 so
  extremes keep their direction.

### ow-render

- `deferred-audit`: a hand-built zero-size `ShadowMap` no longer panics (it
  degrades to lit), and the lighting pass uses `finite_camera_eye`, so a
  non-finite camera pose cannot poison pixels (the pin produced
  `Vec4 { NaN, NaN, NaN, 1.0 }` before). F1–F10/F12 traced to `9213033` etc.
  331 pass.
- `render-audit`: behind-camera `world_to_screen` now rejects `w <= EPSILON`;
  `Light::with_direction` rejects any non-finite component instead of
  per-component fallback; PBR `safe_normalize` accepts every finite non-zero
  length; texture-streamer mip/VRAM sums saturate instead of overflowing.
  328 pass.
- `csm-timing`: caster AABB growth is reachability-filtered, so scene bounds no
  longer widen the lateral cascade box. Measured texels
  **0.142/0.280/0.551/2.172** versus **0.570/0.655/0.783/2.172** before, i.e.
  4.0×/2.3×/1.4× coarser. Added the GPU 4-cascade timing line (21.01 vs
  12.53 ms/frame single map); the software timing line already existed at
  `b3c1a09`. 328 pass plus the release benchmark.
- `rasterizer-depth`: software window depth was perspective-corrected
  (`(z/w)*w`) while GL window depth is affine; it is now
  `b0*z0+b1*z1+b2*z2`, attributes stay perspective-correct. The pin failed
  first (0.8983935 vs GL 0.8875; the old form reaches 1.3429 at the centroid).
  328 pass.
- `render-batch`: a layout-parameterised `GpuMesh` path plus owned `MeshBatch`
  (buffer updated in place) and `ObjectBatch`/`ObjectFrame` (allocation survives
  frames). The water pass and the deferred object list were switched, with
  64/256-frame pointer and capacity pins. **Open decision:** `GpuMesh`'s default
  `VERTEX_ATTRIBUTES` follows `Vertex` field order, not the engine shader layout;
  `ENGINE_VERTEX_ATTRIBUTES` was added and the default left untouched. 328 pass;
  prologue 723 pass with 2 failures in other packages' in-flight files.
- `render-taa-ssao` (closure, see below): a fresh GPU run reported MAE 0.0001,
  p95 0.0005, interior max 0.0693 < 0.1, geometry 0/932; 322 pass plus the GPU
  benchmark, all suites ok.

### ow-audio

- `audio-wav` (closure): the residual was already fixed by `58eea00`;
  `WavError::BlockAlign` and its pins exist (e.g.
  `a_short_block_align_names_the_block_not_the_bit_depth`), and qa-audio-v2 has
  no WAV lows. 149 pass.
- `audio-audit`: one doc-only fix — the non-finite-position / full-cap admission
  contract is now stated on all three play entry points (qa-wave3-core F8).
  50+ audio findings traced; the exception is AV2-2 (lock order, inspection
  only). 149 pass.
- `prologue-audio-audit` (closure + follow-up): every finding naming
  `prologue/src/audio.rs` was already fixed at HEAD with a pin. Two unfiled
  defects were routed: admission priority hardcoded to 0 in `ow-audio`, and the
  `looping` cache never reconciled with the live voice table. The follow-up
  `audio-voice-reconcile` was dispatched and landed as `cdd3681` (225 lines
  across `crates/audio/src/audio_system.rs` and `prologue/src/audio.rs`).
  Prologue lib 734 pass, audio module 22/22.

### ow-ecs

- `ecs-health`: `Health::is_alive()` now delegates to `ratio()` (one rule: alive
  iff ratio > 0), so a positive subnormal whose quotient underflows to 0 is
  dead. The pin failed first with
  `current=1.4e-45 max=3.4e38 ratio=0, left true right false`
  (`is_alive_agrees_with_ratio_for_poisoned_state`), and is pinned across f32
  extremes including NaN/inf. 45 pass.

### ow-gameplay

- `gameplay-audit`: `handling.dat` strips a U+FEFF BOM at the start of every
  line (a concatenated file could hide a model; the pin failed first with
  `data.get("SUV") == None`). Two hostile-input save pins were added
  (truncation at every offset, unknown payload mode). QA-V04/V09, the V2 rows,
  the BOM and the save CRC were traced. 160 pass.
- `vehicles-residual`: a wreck settles in the same frame (no phantom throttle),
  health latches the wreck and a wreck reports full wear, the odometer counts
  settled ground-plane travel only, and `WheelState::tire_force` is a documented
  `TireForce { raw, applied }` observable with an ellipse pin (reverting
  `combination_scale` moved the utilisation to 1.559). An f64 odometer pin was
  added. 157 pass; prologue 725 pass with 1 failure in `hud` (another owner);
  `vehicles::` 35 pass.
- `script-errors`: `ScriptManager::update` now returns `Vec<FinishedFiber>`
  (id, name, last_error) instead of dropping a faulted fiber's error; the pin
  covers clean (`None`), faulted (`Some(DivisionByZero)`) and a later empty
  update. 156 pass.
- `mission-vm-error`: `BeatEnd` is public with `Faulted { fiber, error }` and
  `classify`; the mission consumes `FinishedFiber` reports and records
  `last_beat_end`. The pin drives a real VM division-by-zero and asserts
  `Faulted { "ProloguePoliceArrival", DivisionByZero } != Truncated`, with a
  clean control; mutation-proven. `mission_tests` 22 pass, `ow-gameplay` 157.

### ow-platform

- `platform-audit`: `PacerConfig::stats_window` no longer panics on
  `usize::MAX` (the reservation is capped), the fps suffix parses
  case-insensitively, the owned `ClipCursor` rectangle follows WM_SIZE/WM_MOVE
  instead of trapping the pointer after a resize, and `known_host` lookups
  normalise directly-inserted keys (a case miss used to read as "no pin").
  136 pass + 3 compile-fail doctests.

### ow-animation

- `anim-idle`: at speed 0 a bank with no idle clip now holds the walk loop's
  neutral (hemisphere-aligned average) stance instead of frame 0, threaded
  through `advance_layer_with_idle`/`step_layers`. A synthetic animation GLB
  fixture plus an end-to-end pin prove only authored channels are applied
  (mutation-proven twice). 126 pass; prologue 725 with 1 `hud` failure (other
  owner).

### ow-net

- `net-secure-audit`: doc-only — the stale `forget_secret` comment was
  corrected (x25519-dalek's default features do enable zeroize, verified with
  `cargo tree -e features`). Every net auth/hardening/security finding naming
  `secure.rs`, `crypto.rs`, `rustcrypto.rs`, `messages.rs`, `snapshot.rs`,
  `replication.rs` or `lib.rs` was traced closed. 234 unit + 2 integration +
  2 doc pass.
- The two fuzz runners above.

### ferge-prologue

- `mission-weapons` (closure): all 23 assigned findings were already resolved
  at HEAD. 699 lib + 9 + 18 + 21 + 3 + 3 integration pass.
- `prologue-assets-audit`: `AssetLibrary` now releases GL textures exactly once
  (Drop + taken ids; closes qa-wave14 F2); `level_data` GLB/JSON parsing was
  hardened (attribute fallback, non-finite POSITION, declared indices, u32
  wrap, collider extents/ids) with 8 pins proven failing first; `geom` refuses
  degenerate cylinders/discs/ridges and non-finite matrices with 2 pins. All
  prior findings traced. 801 pass (739 lib + integrations).
- `prologue-camera-fx-audit`: `safe_view_dir` is scale-safe when the
  direction's length overflows (was `look == pos`), and follow/vehicle steps
  apply only for a finite non-zero step (was a NaN eye). Pins failed first.
  QA-C01..C18 and the fx findings traced closed. 739 lib + integration suites.
- `pause-hud-contract`: the `TooSmall` branch in `hud.rs` now asserts the
  whole-item scroll window (every interactive row inside viewport and panel,
  exactly one highlighted and visible, padded backgrounds whole, commands
  inside) across 320x200/500x400/1280x420 and every row selection;
  mutation-checked by disabling the highlight ("MENU must highlight exactly the
  selected row"). F-01..F-19 traced closed. 738 lib pass.
- `menu-ui` (partial): `ui.rs` now scrolls the pause/settings lists below the fit
  floor (whole-item window, selected row visible, shrink-to-fit, clamped
  sliders); the 1280x720 golden is byte-identical. F-01..F-15 traced: all
  fixed/documented at HEAD, F-12's pin in `menu.rs`. **One `hud.rs` assertion
  still pinned the old refusal contract**, which was out of this package's
  scope; the `pause-hud-contract` follow-up was dispatched and landed (above).
  724 pass with 1 failure at `hud.rs:4798`; `ui::tests` 71 pass.
- `mission-headlight-latch` (closure): F9(c) was already fixed by `a387b4d`;
  the pin is `the_fail_screen_still_latches_the_headlights`
  (`prologue/src/mission.rs:3391` at HEAD). Mutation check: removing the
  early-return settling made the pin fail, then the file was restored
  byte-identical. `mission_tests` 22 pass; 5 `level_data` failures in the shared
  tree belonged to another running package.
- `los-review`: no production change needed; the LOS memo contract holds
  (signature over every height bit + coverage, terrain revision, bounds).
  Adversarial pins were added (collider translate/resize/door/add/remove,
  terrain edits including direct field writes that do not bump the revision,
  bounds changes), and F7's bite was re-proved by temporarily removing the
  signature mix. 734 lib pass.
- `cli-smoke`: the full CLI grammar is documented and inline numerics now share
  `parse_u64`/`parse_dimension` with the space form (empty inline values
  rejected, dash-leading inline paths allowed), with 7 new tests over both forms
  of all 7 value options; smoke fields carry documented `StatBounds`
  (wall/elapsed/accuracy/cash) with named out-of-range errors and boundary pins.
  `smoke::` 13 pass, bin 16 pass, prologue 725 pass with 1 `hud` failure (other
  owner).

### Documentation

- `arabic-docs`: README_ar and COMPARISON_ar now say v4, the authenticated
  transport header, rotation by re-handshake, 54 referenced DLL names, and the
  missing `ow-shader` row was added; BENCHMARKS_ar was verified unchanged. The
  anchor grep is clean. `edb3e3d` later restored inline-code markers the Arabic
  set had lost.

---

## Closures: what "already fixed at HEAD" was closed by

These are the packages whose outcome was "no change needed", and the evidence
that makes that a closure rather than an assertion:

| Area | Closed by | Evidence |
| --- | --- | --- |
| WAV header residuals | `58eea00` (touched `wav.rs`, +77) | qa-audio-v2 has no WAV lows; `WavError::BlockAlign` pins exist |
| Mission weapons (23 findings) | already at HEAD | all 23 resolved as assigned; prologue suites green |
| Prologue audio findings | already at HEAD | every finding naming `prologue/src/audio.rs` has a pin |
| Render TAA/SSAO wave-16 F7 | `888917f` | fresh GPU run: MAE 0.0001, p95 0.0005, interior max 0.0693, geometry 0/932 (the single-pixel SSAO residual is an inherent D24-vs-f32 edge tie) |
| Mission headlight latch F9(c) | `a387b4d` | pin `the_fail_screen_still_latches_the_headlights`; mutation removing the settling fails it, file restored byte-identical |
| `net-lows` #12/#14/#15 | `3d6a0a0`, `b886f03`, `c9c5426`, `5aad55e`, `64ebff1` | the new decoder fuzz runner runs on top of them |
| YCD-8..12 / YCD-13 split | already at HEAD | `ycd.rs` tests; the vftable high-half pin |
| Cloth broadphase allocation | `888917f` | the counting-allocator pin |
| Deferred F1–F10/F12 | `9213033` etc. | traced per finding |
| GTA assembly 13 QA-GTA + 10 AP | `cef8ab0` / `2177434` / `73cec61` | traced per finding |
| RPF-IO F1–F9 | `8cfc977` / `547f6d4` / `2f924d1` | traced per finding |
| Converter `manual_is_multiple_of` | the prior run | whole-crate clippy clean |
| Menu F-01..F-15, HUD F-01..F-19, camera QA-C01..C18, anim state machine/ped animator, audio 50+, platform, asset-loader ~40, net secure | already at HEAD | each package traced every finding to a fix with a pin, or to "by design"; the exceptions are recorded in their sections |

The pattern is consistent: the QA documents are old, so the first job of each
package was to read the cited path at HEAD and discover that the roadmap's Done
section already listed the fix. The value of the package is then the evidence
line, not a diff.

---

## The disagreement: particles

Two audits disagreed about the particle findings. `particles-verify` settled it
by measurement, not by vote: **`render-audit` is right.** `deferred-audit`'s line
citations match `e061616^` byte-for-byte (checked with `git show`), so it
reviewed pre-fix code; `e061616` is "fix(render): camera-facing particle
billboards, live-only vertices and reusable buffers" (parent `f512631`).

The verify package added three tests only:
`expand_uses_an_arbitrary_camera_basis`,
`alive_count_and_built_vertices_match_the_live_set`, and
`a_recycled_expired_particle_leaves_the_alive_set`. All three fail with the
pre-fix bodies restored. `cargo test -p ow-render` 334 pass.

At the time of drafting the three tests were in the working tree, not yet at
HEAD, so the package is **pending** and its count is not a merged result.

---

## The independent review changed the record

`wave23-review` reviewed the first finished changes per file: **4 KEEP, 2
CONCERN**, plus one KEEP on the net fuzz runner. The two concerns were real and
both changed the wave:

1. **The cloth no-reallocation pin was unsound**: a same-size `Vec` can be
   reallocated into the same address, so the pin could pass on a real
   allocation. The `cloth-alloc-pin` follow-up replaced it with the
   counting-allocator pin described above, bite-proven with 240 allocations.
2. **The Arabic shadow-offset citation pointed at the compared Rust constant
   instead of the unpinned GLSL literal.** The Lead fixed the citations.

This is the wave-19 lesson repeating: an audit that cannot contradict the author
is not an audit.

---

## Open items routed to the next queue

Follow-ups dispatched during the wave and their outcome:

- `audio-voice-reconcile` → landed as `cdd3681`: preset admission priority (was
  hardcoded 0 in `ow-audio`) and the `looping` cache reconciled with live
  voices.
- `pause-hud-contract` → landed: replaces the `hud.rs` assertion that pinned the
  old refusal contract.
- `cloth-alloc-pin` → landed (the counting-allocator pin).
- `hlsl-arm-wire` → landed (the arm is live, §"The HLSL arm is live").
- `script-errors`' `mission.rs` follow-up → `mission-vm-error` landed
  `BeatEnd::Faulted` + `classify` and the mission's `last_beat_end`.
- `gta-assembly-review`'s clippy blocker (`manual_is_multiple_of` at
  `convert_gta_xml.rs:291`) → resolved; `converter-lows` reports the crate clean.

Still open or left as a decision:

- **`render-batch`:** `GpuMesh`'s default `VERTEX_ATTRIBUTES` follows `Vertex`
  field order rather than the engine shader layout; `ENGINE_VERTEX_ATTRIBUTES`
  exists but the default was deliberately not changed.
- **`net-secure-audit` AV2-2:** lock order, inspection only.
- **`hlsl-port-next`:** the scope collision with `shader-tooling-audit` was
  flagged; the later shader commits (`e99a13a`, `4d5ee76`) are the continuation
  and are pending in this record.
- **Lead follow-ups recorded from reports:**
  - English docs citation drift (deferred until the net/render packages stop
    moving line numbers): `README.md:125,212,269` and `COMPARISON.md:113` cite
    `session.rs:393` (HEAD was :422) and `:359`/`:1472` (HEAD was :391/:1468);
    `COMPARISON.md:66` cites `gpu_deferred.rs:1526/634/1120` (actual
    :1529/:637/:1123); `README.md:270` cites `benchmark.rs:755-757` (actual
    :787; `BENCHMARKS.md:276` is right). These line numbers were already moving
    when recorded.
  - The README Tests paragraph is a dated 2026-12-15 snapshot (3,079 `#[test]`,
    3,081 passed); a recount at HEAD is 3,087 `#[test]` and 9 `#[ignore]`.
    Attribute counts are not passing counts.
  - qa-prologue-v2 F6 residual → routed to `script-errors` (a finished fiber's
    error was dropped before the mission read it).

The dispatch queue (`.swarm/queue.md`, written at wave start) also records, as
next-queue work: the netplay follow-up (render the join's `remote_world`, `--netplay` CLI),
the TAA-resolved parity residual (interior max 0.3345 at (435,219), 1381
surface-identity exclusions, MAE 0.0098 < the 0.02 gate), and the client
identity / session-id width design decision. Those predate the wave's results
and are listed here as the queue's own record, not as wave-23 outcomes.

---

## Merge state: what is landed, what is pending

The `Merge` column of `.swarm/wave23-results.md` is a **report-time** state: at
that time 4 packages were `n/a`, 1 `reviewed`, 4 had a follow-up dispatched (the
HLSL arm, the audio cache, the HUD contract and the mission error path), and the
rest were `pending`. The Lead's batches have since landed much of that work
(the commits at the top of this document), but the tree kept moving while this
record was written, so this document does not assert a final state.

Concretely, at the time of drafting:

- `HLSL_GROUND_SHADOW_ARM_ENABLED = true` is in the committed tree, so
  `hlsl-arm-wire` is landed even though its row says pending.
- The particle-verify tests were still uncommitted.
- Uncommitted work remained under `crates/world`, `crates/render`,
  `crates/physics`, `crates/platform`, `crates/input`, `prologue/` and
  `shaders/`.
- HEAD had moved past the brief's batch list with further commits
  (`5ab6829`, `1118b03`, `e99a13a`, `96b30c5`, `bcb7d3a`, `9baa6f2`, `96092cb`,
  `33f71e5`, `1656fbc`, `4d5ee76` at the last check), covering prologue render
  flags, HUD minimap pins, shader tooling, the fail screen, chassis geometry,
  input chords, world hardening, physics and platform focus.

Packages still running or not represented in the results snapshot are
**pending**: they have no verdict in this record, and the `ow-world` work that
was writing during the wave has no row at all. The Lead's final gate and merge
decide them.

Some crates received committed work with **no package row in the snapshot**:
`ow-core`/`ow-memory` (`1c2b284`: panic-safe pool clear, resource contracts,
concurrency pins), `ow-math` (`f4cf80c`: saturating lerp, exact singular-matrix
rejection, finite look-at) and `ow-input` (`2c7cd08`, `9baa6f2`: press edges
across no-op rebinds, chord re-arming, mouse origin and modifier release). Their
code is in the tree, but this record attributes no verdict or failing-first proof
to them.

---

## Gates and honest limits

- **Per-package counts differ across rows for the same crate** (`ow-render`
  reports 322, 328, 331 and 334 in different rows; prologue lib 724–739)
  because the tree was moving while packages ran. Each row is what its package
  saw on its tree; none is a workspace count, and the largest is not "the"
  count.
- **The final workspace gate is the Lead's**: `cargo test --workspace
  --no-fail-fast` and workspace clippy are re-run after the wave. No
  workspace-wide result is claimed here.
- **Reds in shared files are not verdicts**: several prologue runs show failures
  in `hud.rs`, `level_data` or `vehicles` owned by other in-flight packages.
  They are recorded as cross-package observations, not as regressions of the
  reporting package.
- **GPU numbers are quoted, not re-run**: the HLSL oracle, the SSAO parity run
  and the CSM timing were measured by their packages on the named hardware
  (GL 4.6 / RX 580 for the HLSL oracle). No frame-rate or visual-quality
  comparison to GTA V is made anywhere in this record.
- **Interface equivalence is not pixel equivalence**: the ports beyond the
  ground-shadow pair have no GPU parity run, and this record does not imply
  one.
- **Staffing**: the dispatch queue records 15 packages in flight at the start of
  the wave; this record claims nothing beyond what the queue and the results
  file say.
