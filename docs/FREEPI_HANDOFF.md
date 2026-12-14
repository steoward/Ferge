# Ferge handoff to FreePi teams · 2026-12-14

Start from the local commit containing this file. [Current work](ROADMAP.md#current-work-against-gta-v-rage)
supersedes the December 13 audit. The sole comparison is Ferge versus
GTA V (RAGE). [REA evidence and process samples](RAGE_BINARY_NOTES.md#runtime-observations)
describe different workloads. No frame-rate comparison was established.

## Verification at the stop request

- Windows workspace suite with the lockfile passed 2,840 tests, with 8
  ignored by default. Strict workspace Clippy and all three separately
  run deferred GPU tests passed.
- The debug mission passed all 11 stages in 3,526 frames on the procedural
  fallback. The Blender exporter subsequently gained the missing eight
  bytes in its length calculation. A Blender 5.2 cube export passed, and
  the validator rejected a deliberately short length.
- Eight ignored local GLB files had only their length fields corrected.
  Originals remain in the local ignored analysis directory. The corrected
  debug render used Blender geometry with 8 batches and 19,106 triangles.
  All 17 level and 20 mission integration tests passed.
- The display loader now logs and replaces non-finite UV components with
  zero in memory. The strict decoder and source files are unchanged in
  behavior and contents respectively. The local legacy mesh had two bad
  V coordinates. The final release build succeeded. Its two end-to-end
  tests were interrupted at the user's stop request. Their result is unknown.

## Wave 17 (same day)

The audit backlog was traced item by item against `888917f` by area-owned
agents. The full ledger, the decisions and the honest remainders are in
[the wave-17 merge record](reviews/wave-17-merges.md); the roadmap items
themselves now say fixed-with-a-pin, already-fixed-at-HEAD (commit + pinning
test), by-design-with-a-contract, or untraced.

- The workspace suite is green (≈2 800 tests, 0 failed, 8 `#[ignore]`d by
  default — the count of `#[ignore]` attributes in the tree at HEAD)
  and strict workspace Clippy is clean. `cargo fmt --check` is still dirty in
  crates this wave never touched, so formatting was not applied.
- Real defects fixed: RPF resource-version synthesis from a non-extension name
  segment, `TerrainChunk::height_at_lod` returning `SOME(NaN)`, glTF
  `detail_scale`/`wrinkle_strength` never authored from assets, the shadow
  normal offset differing between the software and GPU paths, PPM export
  materialising the whole image before truncating the target, and a **new**
  physics defect (a non-finite public `restitution`/`friction` produced a NaN
  velocity).
- Security: the v3 HELLO cookie is now enforced by default
  (`Session::without_hello_cookie` opts out); v2 peers are unaffected.
- Behaviour notes for embedders: `Level::procedural()` bounds now grow to the
  built geometry (read `level.bounds_min/max`, never the old ±200/−400
  literals), `Car::odometer` is `f64`, native windows are thread-affine, and a
  bare `SessionTable` now costs one extra round trip per v3 handshake.
- Two-peer netplay is no longer only a transport: `prologue/src/netplay.rs`
  drives host-authoritative snapshot deltas between two `NetplaySession`s. It is
  still **not a playable two-peer mode** — no server loop, prediction or input
  protocol (the module doc says so).

## Next ownership and dependencies

1. Runtime QA owns verification. Re-run the ignored release tests in
   `prologue/tests/smoke_render.rs` serially. Confirm the Blender source,
   no unexpected fallback and the UV replacement count. Share the logs
   before accepting the build. Do not run a second interactive copy.
2. Asset QA owns `tools/blender_mcp` and cache diagnostics. Check the
   original producer of non-finite UVs. Preserve strict decoder behavior
   and exclude all local game assets and generated caches from commits.
3. Engine integration owns the remaining roadmap triage: item 11's parity/perf
   half (`src/bin/benchmark.rs` still fits one cascade; CSM-15 sampler tail;
   CSM-16 per-cascade raster cost), the population lows and `.ycd`/converter
   lows under items 26 and 27, and items 17 and 25, which this wave did not
   trace. Coordinate file ownership before assigning overlapping work.

The transport layer plus `netplay.rs` do not constitute a playable two-peer mode.
Further animation decoding and other [open constraints](ROADMAP.md#blocked-or-out-of-scope)
remain. No release or remote push is part of this checkpoint.

