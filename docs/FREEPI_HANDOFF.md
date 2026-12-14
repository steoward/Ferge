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

## Next ownership and dependencies

1. Runtime QA owns verification. Re-run the ignored release tests in
   `prologue/tests/smoke_render.rs` serially. Confirm the Blender source,
   no unexpected fallback and the UV replacement count. Share the logs
   before accepting the build. Do not run a second interactive copy.
2. Asset QA owns `tools/blender_mcp` and cache diagnostics. Check the
   original producer of non-finite UVs. Preserve strict decoder behavior
   and exclude all local game assets and generated caches from commits.
3. Engine integration owns roadmap triage. Confirm public API changes
   (`Car::odometer` is f64, VM snapshots include a program fingerprint,
   native windows are thread-affine). Prioritize remaining items 23, 24
   and 27. Coordinate file ownership before assigning any overlapping work.

The transport layer does not constitute a playable two-peer mode. Further
animation decoding and other [open constraints](ROADMAP.md#blocked-or-out-of-scope)
remain. No release or remote push is part of this checkpoint.
