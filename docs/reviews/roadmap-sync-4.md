# Roadmap sync 4 — HEAD `dd03c84` (2026-12-11)

Docs-only sync by the Ferge swarm documenter. Exclusive ownership honoured:
only `docs/ROADMAP.md` and this report (`docs/reviews/roadmap-sync-4.md`)
were written by this sync. No source, Cargo files, `README.md`,
`BENCHMARKS.md` or `COMPARISON.md` were edited (other owners). No mutating
git command, no deletions, and no test-suite or benchmark run were performed.

Snapshot: this sync was tasked against HEAD `dd03c84`. The reconciled range
is `3da867a..dd03c84` (10 commits, measured). The tree was clean at sync
start.

Method: read `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`
(including the Blocked section), `docs/reviews/roadmap-sync-3.md`,
`docs/reviews/qa-wave9-merges.md` and `docs/reviews/qa-wave10-merges.md`;
`git log --oneline 3da867a..HEAD` and `git log --stat --oneline
3da867a..HEAD` for every commit in that range; `git status --short`
snapshots at sync start (clean) and after editing; `git diff
--name-only 3da867a..HEAD` (12 paths: the render, benchmark, prologue
and docs files named below — every other file is untouched in the
range); targeted HEAD `git grep` checks (`Inventory` in
`prologue/src/mission.rs`/`app.rs`, `reset_trigger_for_switch` /
`switch_to_inner` / `try_collect` / `ReloadCancelled` in
`prologue/src/weapons.rs`, `wanted_exact` / `mission_blips` /
`push_blip` / `hit(false)` in `prologue/src/app.rs`, and
`u_detail_map` / `u_wrinkle_map` / `u_detail_scale` /
`u_wrinkle_strength` in `crates/render/src/shader.rs` and
`prologue/src/render.rs`), plus a direct read of
`prologue/src/app.rs:1210-1309` for the HUD feed lines.

## Files changed

- `docs/ROADMAP.md` — Done, In flight, Session baseline, Next (below).
  The Blocked section was not edited (verified below).
- `docs/reviews/roadmap-sync-4.md` — this report (new file).

## Headlines pruned from Next (merged since the last sync)

Each headline below moved to Done; only its named residual (if any)
stays in Next, under the same item number (numbering retained 1–27
from sync 3 for cross-reference stability; severity labels are
current):

- Inventory wired into the mission (old item 9, INVENTORY-F9) —
  `bf89fea` (versioned save payload). HEAD grep: `mission.inventory`
  at `mission.rs:274`, `InventorySnapshot::capture`/`restore` at
  `:155,179`, app-side pack/unpack at `app.rs:1653,1675`. Subject/stat
  only — post-wave10, no QA review yet. Residuals: wave10 I1/I2
  (item 9), re-audit of the new save payload (item 21).
- Inventory trigger re-base on switch, holstered fire cap and
  reload-cancel events (old item 9 headlines F1/F2) — `f18934d`,
  wave10-verified except I1/I2. Residuals: I1 mode-asymmetric
  re-base, I2 zero-grant pickup (item 9).
- Detail/wrinkle maps through the forward PBR path (old item 23,
  wave8 L6) — `a25cffd`. HEAD grep: shader declares and samples
  `u_detail_map`/`u_wrinkle_map` (`shader.rs:232-238,387,402-407`),
  forward path binds and drives them (`render.rs:1807-1822`).
  Subject/stat + grep only — post-wave10, no QA review yet; the
  `b799475` missing-inputs pin (wave10 D1 Low) is superseded by the
  carrying and not asserted closed beyond it. Residuals: wave8
  L7/L8 re-audits (item 23).
- Top-left rule in the software shadow-depth rasterizer (old item
  23, wave6 F4 Low) — `c1edd1b`, wave10-verified core logic.
  Residual: wave10 S1 (Medium, f32 epsilon both-reject hole at
  shadow-map coordinates) (item 23).
- SSAO parity surface-identity exclusion (`182e6a9`, thresholds
  unchanged) — Blocked bullet now marked RESOLVED via `670aaff`;
  that section is unchanged by this sync. Residuals: wave10 B1
  (unbounded exclusion) / B2 (per-pixel readback cost) (item 23).
- Wave-9 review (the four commits sync 3 flagged as having no wave
  QA: `659f09e`, `68e5baf`, `f40377f`, `3da867a`) — archived in
  `90d67a8`. Verified headlines are already in Done; wave-9
  residuals H1/M1–M7/L1–L6 are now named in items 12, 14, 22, 23
  and 26, replacing the previous "subject/stat only, no QA yet"
  caveats for those commits.

## `docs/ROADMAP.md`

### Done

- Added one grouped post-`3da867a` bullet (`c1edd1b`..`dd03c84`, 10
  commits including the prior roadmap sync `5f8a629`) covering all
  10 commits, grouped by subsystem, each a paraphrase of a real
  commit subject with its hash (`git log --stat` for the range, run
  this sync):
  - render/benchmark: `c1edd1b`, `182e6a9` (with `670aaff` noted
    for the RESOLVED Blocked marker);
  - prologue: `b799475`, `a25cffd`, `f18934d`, `bf89fea`;
  - docs: `5f8a629`, `670aaff`, `90d67a8`, `dd03c84`.
- `a25cffd` and `bf89fea` are explicitly flagged in the bullet as
  subject/stat + HEAD grep only (post-wave10, no QA review yet);
  `c1edd1b`/`182e6a9`/`b799475`/`f18934d` carry their wave-10
  residual cross-references (S1, B1/B2, D1, I1/I2).

### In flight (rewritten from `git status --short`)

- Snapshot at sync start (HEAD `dd03c84`, before this sync's edits):
  clean tree — no modified, no untracked files (measured).
- Recorded this sync's own two files as uncommitted (not claimed as
  merged).
- Recorded that everything sync 3 listed as in flight has landed:
  its own edits in `5f8a629`, the concurrent `src/bin/benchmark.rs`
  modification as `182e6a9` (Blocked SSAO RESOLVED in `670aaff`),
  and the post-`3da867a` HEAD advance is reconciled here.
- Recorded the wave-9 (`90d67a8`) and wave-10 (`dd03c84`) reviews as
  tracked.

### Session baseline

- HEAD updated to `dd03c84` (`docs: archive the wave-10 QA review`);
  range `3da867a..HEAD` stated as 10 commits including the prior
  sync `5f8a629` (measured); previous sync `5f8a629` (at `3da867a`,
  report `docs/reviews/roadmap-sync-3.md`) named.
- Test-count policy kept exactly: **1856 passing, 0 failed, 8 ignored
  at `556d0ed`** remains the last *measured full-suite* count; no
  newer count is claimed at `dd03c84`, and "this sync ran no full
  suite" is stated. No count was invented.
- Green-suites bullet kept in the permitted form ("Full suite
  currently passes; no newer passing count is claimed here"),
  attributed as the leader-reported result at this sync — not a
  count measured by this sync — noting the Blocked SSAO bullet is
  now marked RESOLVED (`182e6a9`/`670aaff`) and unchanged here.
- Model-variant bullet left unchanged (2026-12-09 note, caveated).

### Next (numbering retained 1–27; headlines pruned, residuals updated)

- Preamble rewritten: new re-audit basis (HEAD `dd03c84`, 10-commit
  range, wave-9/wave-10 reports), the pruned-headline list, the
  replacement of the "no QA yet" caveat for `659f09e`/`68e5baf`/
  `f40377f`/`3da867a` by their wave-9 residuals, and the new caveat
  that `a25cffd`/`bf89fea` have no wave QA yet (both after the
  wave-10 point `f18934d`).
- Item 9 (inventory): rewritten — `f18934d` headlines (switch
  re-base `weapons.rs:626,874,897,900`, holstered cap,
  `ReloadCancelled` `:340,490`) and the `bf89fea` mission wiring
  (F9) pruned; wave10 I1 (Auto held double-fire / Semi eaten press)
  and I2 (zero-grant pickup, `try_collect` `:1112`) remain, with
  I1 to be re-audited against the new wiring.
- Item 10 (HUD): HEAD line refs refreshed after `bf89fea` shifted
  `app.rs` — `mission_blips` `:802,1228`, `wanted_exact` cast
  `:1292`, `hit(false)` `:1300` (comment `:1295-1297`), `push_blip`
  `:1216-1220` (source-only validation confirmed by direct read).
  No substance change.
- Item 12 (net residuals): `f40377f` caveat replaced by its wave-9
  verdict — f64 distances, entity cap and step-by-step wrap
  verified; wave9 L5 (≥2^31-tick jumps, raw-tick API,
  `snapshot.rs:306-342` at wave9) remains.
- Item 14 (RAGE/GTA): `659f09e` caveat replaced by its wave-9
  verdict — entry bound and decompression fixes verified; wave9 M7
  (duplicate-pointer output-memory amplification,
  `rsc7.rs:853-856,882-894,934-946` at wave9) and L4 (`to_indices`
  padding heuristic, `:539-553`) remain.
- Item 16 (water): one sentence scoped — `a25cffd`'s render.rs
  touch is the forward path, not the water logic; its residuals
  are item 23. Wave8 L10 kept as at-wave8 refs.
- Item 21 (mission/weapons): inventory-wiring gap sentence replaced
  — `weapons.rs` was touched by `f18934d` and the mission wiring
  landed in `bf89fea` (subject/stat only, re-audit its
  snapshot/restore/versioning seams); API residuals cross-pointed
  to item 9.
- Item 22 (foundations/world-physics): `3da867a` caveat replaced by
  its wave-9 verdict — same-thread GL/cursor fixes verified; wave9
  H1 (`get_symbol` safe-fn transmute, `library.rs:54-82` at wave9),
  M1 (thread-local GL ownership vs `Send + Sync`,
  `window.rs:363-364,908-965,1310-1339`), M2 (capture steal / Drop
  leaves cursor clipped, `:1094-1117,1310-1355`) and L6
  (`ShowCursor` counters, `:358,1051-1071`) remain.
- Item 23 (render residuals): F4 shadow-rasterizer headline pruned
  (`c1edd1b` done) with wave10 S1 (Medium epsilon hole,
  `deferred.rs:2344-2351,2531-2548` at wave10) added alongside the
  wave6 F2 colour-pass residual; `68e5baf` caveat replaced by
  wave9 M3/M4/M5 and L1/L2 (`light.rs`, `pbr_pipeline.rs`,
  non-re-sanitizing consumers); wave8 L6 pruned (`a25cffd` forward
  carrying, HEAD grep refs), L7/L8 kept as re-audits; wave10 B1/B2
  (benchmark exclusion bound/readback cost) added, thresholds noted
  unchanged.
- Item 26 (population/nav/RPF/YCD): `659f09e` caveat replaced by
  its wave-9 verdict — budget/teleport/prune verified; wave9 M6
  (Y-distorted eviction ranking, `smart_streamer.rs:186-199` at
  wave9) and L3 (no hysteresis, `:204-224`) remain.
- Item 27 (lower queue): wave-9/wave-10 archival (`90d67a8`,
  `dd03c84`) added to the tracked-reports sentence.
- Items 1–8, 11, 13, 15, 17–20, 24, 25: no substance change. Their
  files are untouched in `3da867a..HEAD` by the range file list
  (named in Method), so their at-review refs and untouched-evidence
  statements from sync 3 remain accurate at HEAD; they were not
  re-traced line-by-line (see below).
- **Blocked section left unchanged** — no diff hunk touches it
  (verified below); the SSAO bullet already marked RESOLVED by
  `670aaff` (`182e6a9`) stays byte-for-byte, threshold language
  untouched.

## Could not verify / left untouched

- **No test suite or benchmark was run.** The 1856 figure is carried
  only as the measured `556d0ed` count. "The full suite currently
  passes" is the leader-reported claim at this sync (tasked form),
  not a measurement by this documenter; targeted counts inside the
  wave reports were not converted into a full-suite claim.
- **`a25cffd` and `bf89fea` have no QA review in the tree** — both
  landed after `f18934d` (the wave-10 review point). Their Done
  entries paraphrase subjects/stats only, backed by the HEAD greps
  in Method showing the named wiring/carrying exists; Next phrases
  their remainders as re-audits, not individually verified fixes or
  verified-open defects. In particular, whether `bf89fea`'s wiring
  changes wave10 I1's callers, and whether `a25cffd` closes wave8
  L7/L8 beyond the shader clamp at `shader.rs:407`, are unverified.
- **Wave findings are quoted at their review HEADs.** Wave-9 refs
  are at `3da867a`, wave-10 refs at `f18934d`; files untouched
  since their review (per the range file list) carry the same refs
  at HEAD. HEAD spot-checks this sync are limited to the greps and
  the `app.rs` read listed under Method.
- **Most re-audit items were not re-traced line-by-line** (GLB Lows,
  TOFU uppercase-prefix, PTFX mirror, GL VAO restore, byteStride,
  VM waits, prologue vehicles, NG edge, CSM/TAA/soft-deferred
  remainders, animation, vehicle v2, camera, audio, terrain,
  input, population/navigation/YCD remainders). They stay queued
  as re-audits against the named fixing commits, not asserted open
  — except the items explicitly rechecked at HEAD above and the
  wave-9/wave-10 residuals (items 9, 12, 14, 22, 23, 26 as updated).
- **`README.md`/`BENCHMARKS.md`/`COMPARISON.md`** are outside this
  ownership and were not pre-empted, even where reports flag them.

## Verification performed after editing

- Range size: `git log --oneline 3da867a..HEAD` measures 10 commits,
  matching the Done/Session-baseline/preamble statements.
- Scripted check of the edited ROADMAP: 208 unique backticked
  hashes, 0 unresolved against `git rev-parse --verify
  <hash>^{commit}`; Next numbering reads back as a sequential 1–27
  list.
- Blocked section: `git diff --unified=0 -- docs/ROADMAP.md` hunks
  end at old line 723 (item 27); no hunk touches `## Blocked or out
  of scope` or beyond (old line 734), so the section — including
  the RESOLVED SSAO bullet — is unchanged from HEAD.
- Stale-string sweep on the edited ROADMAP (`at HEAD
  \`3da867a\`` as a current-state claim, the 25-commit range, the
  old "subject/stat only, no wave QA" wording for
  `659f09e`/`68e5baf`/`f40377f`/`3da867a`, "still not wired"): no
  stale matches (the `blips: &[]` token survives only in item 10's
  "old hard-wired … is pruned" sentence, as in sync 3).
- Grep for `1856` confirms the only full-suite count is the
  `556d0ed` attribution plus the explicit no-newer-count statements.
- `git status --short` after editing shows only this sync's own
  files (`M docs/ROADMAP.md`, `?? docs/reviews/roadmap-sync-4.md`);
  no concurrent-owner churn was observed during this sync.
