# Roadmap sync 3 — HEAD `3da867a` snapshot (2026-12-11)

Docs-only sync by the Ferge swarm documenter. Exclusive ownership honoured:
only `docs/ROADMAP.md` and this report (`docs/reviews/roadmap-sync-3.md`)
were written by this sync. No source, Cargo files, `README.md`,
`BENCHMARKS.md` or `COMPARISON.md` were edited (other owners). No mutating
git command, no deletions, and no test-suite or benchmark run were performed.

Snapshot note: this sync was tasked against HEAD `3da867a`. The tree was
clean at sync start; during the sync concurrent owners advanced HEAD to
`c1edd1b` and left `src/bin/benchmark.rs` modified. Those post-snapshot
changes are recorded in ROADMAP's In flight section and below, not
reconciled; the reconciled range is `8285ef5..3da867a` (25 commits).

Method: read `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`,
`docs/reviews/roadmap-sync-2.md`, and the wave-6/7/8 QA reports plus
`qa-glb-fix.md` (all now tracked in the tree); `git log --oneline
8285ef5..HEAD` (25 commits at the snapshot) and `git log --stat` /
`git show --stat` for every commit in that range; per-file
`git log --oneline 8285ef5..HEAD -- <path>` checks for the files whose
Next items were carried as unchanged; targeted HEAD `git grep` checks
(`Inventory` in `mission.rs`/`app.rs`, `wanted_exact`/`push_blip`/
hit-marker feed in `app.rs`, the Ed25519 known-gap doc in `auth.rs`,
`byte_stride` in `loader.rs`, and any `glBindVertexArray` in
`gpu_deferred.rs`); and `git status --short` snapshots at sync start
(clean) and during/after the sync (churn recorded below).

## Files changed

- `docs/ROADMAP.md` — Done, In flight, Session baseline, Next (below).
  The Blocked section was not edited (verified below).
- `docs/reviews/roadmap-sync-3.md` — this report (new file).

Not mine: `src/bin/benchmark.rs` shows as modified in the working tree
from a concurrent owner during this sync. It was not touched, reviewed
line-by-line, or claimed here.

## Headlines pruned from Next (merged since the last sync)

Each headline below moved to Done; only its named residual (if any)
stays in Next, under the same item number (numbering retained from
sync 2 for cross-reference stability; severity labels are current):

- Mixamo GLB loading (old item 1, High) — `2209574` (buffer 0 vs the
  BIN chunk actually present) + `20fa163` (bound by the BIN payload
  exactly, both directions pinned). Wave7 ran the skinned tests green
  on the local Mixamo assets; wave8 verified `20fa163` with no
  High/Medium. Residual: wave8 loader Lows L1–L5 (item 1).
- Atomic TOFU pin + lossless pin persistence (old item 2 headlines,
  High/Medium) — `245d128`. Wave6 deep-dive A verified the atomic
  decision and the INI hex round-trip sound for encoder-produced
  pins. Residual: wave6 F1 (High) uppercase `known_host.` drop,
  carried Ed25519 gap, wave5 L6 re-audit (item 2).
- GL upload-state restore + deferred detail/wrinkle carrying —
  `bacf659` (wave8 verified the deferred path end-to-end and the
  upload restore table). Residuals: wave8 L6–L8 (items 16/23).
- Minimap blips from the live mission (part of old item 10) —
  `4f9eaed`. Residuals: integer `wanted_exact` cast, headshot-less
  hit markers, wave6 F7 anchor validation (item 10).
- Pivot-inside-collider exit (part of old item 19, Medium M-02) —
  `71c2e26`. Residual: wave6 F5 escape-distance Low (item 19).
- Checkpoint reload of an in-progress reload, stage-timed beat
  arming, fail-screen headlights — `a387b4d`, wave6 deep-dive B
  verified sound with no counted defect (item 21).
- Top-left fill-rule headlines — `8dd98aa`/`45e3984`. Residuals:
  wave6 F2 (Medium, f32 both-reject crack) and F4 (Low, shadow-depth
  rasterizer not migrated at wave6 review point) (item 23).
- Cascade/copy uniform audit test — `88d23a7`. Residuals: wave7 F3
  (Medium, hybrid program) and F8 (Low, tautological list) (item 11).

## `docs/ROADMAP.md`

### Done

- Added one grouped post-`8285ef5` bullet (`d0dc81e`..`3da867a`, 25
  commits including the prior sync `d0dc81e`) covering all 24
  substantive commits, grouped by subsystem, each a paraphrase of a
  real commit subject with its hash (`git log --stat` for the range,
  run this sync):
  - asset: `2209574`, `20fa163`, `659f09e`;
  - render: `dd211c2`, `8dd98aa`, `45e3984`, `88d23a7`, `68e5baf`;
  - net/platform: `245d128`, `f40377f`, `3da867a`;
  - prologue/world: `4f9eaed`, `71c2e26`, `a387b4d`, `ba56aa6`,
    `7e61973`, `8b31fe9`, `a7fba75`, `fb1a2f1`, `bacf659`;
  - docs: `3d704ea`, `8cb390a`, `0b00db8`, `be75f9f`.
- Fixed one stale cross-reference in the previous Done bullet: the
  `eb95f91` Mixamo GLB rejection is now described as "then Next
  item 1, fixed in the wave below" instead of implying it is open.

### In flight (rewritten from `git status --short`)

- Snapshot at sync start (HEAD `3da867a`, before this sync's edits):
  clean tree — no modified, no untracked files (measured).
- Recorded that everything sync 2 listed as modified-uncommitted has
  landed (`245d128`, `dd211c2`, `71c2e26`, `4f9eaed`/`7e61973`,
  `ba56aa6`, `a387b4d`) and everything it listed as untracked is now
  tracked (`3d704ea` design/QA set, `8cb390a` wave-7/GLB/benchmark/
  readme-sync reports, `be75f9f` wave-8 report).
- Recorded this sync's own two files as uncommitted, plus the
  concurrent churn observed during the sync: HEAD advanced past the
  tasked snapshot to `c1edd1b` and another owner's
  `src/bin/benchmark.rs` modification appeared. Neither post-snapshot
  change is reconciled or claimed here.

### Session baseline

- HEAD updated to `3da867a` with subject; range `8285ef5..HEAD`
  stated as 25 commits including the prior sync `d0dc81e` (measured
  at snapshot); previous sync `d0dc81e` with its report named.
- Test-count policy kept exactly: **1856 passing, 0 failed, 8 ignored
  at `556d0ed`** remains the last *measured full-suite* count; no
  newer count is claimed at `3da867a`, and "this sync ran no full
  suite" is stated. No count was invented.
- Replaced the previous not-green bullet with the permitted form
  "The full suite currently passes; no newer passing count is claimed
  here" (the same form recorded in `docs/reviews/readme-sync.md`),
  attributed as the leader-reported result at this sync — not a count
  measured by this sync — and noting both former failing targets are
  fixed (`2209574`/`20fa163` GLB, `00d419b` `prologue_scan`) and that
  the claim does not touch the benchmark-run SSAO abort in Blocked.
- Model-variant bullet left unchanged (still date-stamped 2026-12-09
  and caveated; the routing plugin tracking note remains accurate).

### Next (numbering retained 1–27; headlines pruned, residuals updated)

- Preamble rewritten: new re-audit basis (HEAD `3da867a`, 25-commit
  range, wave6/7/8 + `qa-glb-fix.md`), the stability rationale for the
  numbering, the pruned-headline list, and the caveat that
  `659f09e`/`68e5baf`/`f40377f`/`3da867a` have no wave QA review yet
  (all after the wave-8 point `8cb390a`), so their remainders are
  re-audit items only.
- Item 1: High GLB regression replaced by wave8 loader Lows L1–L5
  with the `2209574`/`20fa163` evidence (wave7 skinned runs, wave8
  no-High/Medium verdict, loader untouched since per per-file log).
- Item 2: race/pin-drop headlines marked done per wave6 deep-dive A;
  remaining High is wave6 F1 (uppercase `known_host.` drop,
  `settings.rs:321-332` at wave6; no later `settings.rs` commit);
  Ed25519 gap re-cited to HEAD `auth.rs:19-22` (grep this sync);
  wave5 L6 kept as a re-audit against `245d128` without stale lines.
- Item 3 (PTFX mirror): unchanged defect text; added per-file-log
  evidence that `ptfx.rs` is untouched in the range.
- Item 4 (GL state): rewritten around `dd211c2` + wave6 F3 (guard
  restores only `GL_CULL_FACE` at `:2068-2080`, draws mutate the
  caller's VAO via `bind_vertex_layout :5292-5325`); VAO-absence
  rechecked at HEAD (grep empty); cascade-setup/L8 remainders updated
  to HEAD lines (`:2050`, `:2699`, `:5243`, `:2946`); `bacf659`
  upload restore explicitly excluded (different path, wave8-verified).
- Item 5 (byteStride/texture): marked unchanged by this wave with
  evidence (`byte_stride` parse-only at HEAD `loader.rs:121` by grep;
  `texture.rs` untouched in range); decoder/check lines updated to
  the wave8 review refs.
- Item 6 (VM waits): unchanged; added `script.rs`-untouched evidence.
- Item 7 (prologue vehicles): unchanged; noted `vehicles.rs`
  untouched and that `ba56aa6` (geom/level, wave6-verified enclosed
  fallback wheels) does not address VEH-1/VEH-2.
- Item 8 (NG plaintext edge): unchanged; added `rpf.rs`-untouched
  evidence.
- Item 9 (inventory): re-verified at HEAD `3da867a` this sync —
  `switch_to_inner` still at `weapons.rs:850` with no trigger resync,
  `weapons.rs` untouched in range, `Inventory` grep still empty in
  `mission.rs`/`app.rs` despite `a387b4d`.
- Item 10 (HUD): blips headline pruned (`4f9eaed`; HEAD
  `mission_blips` at `app.rs:783,1192` by grep); remaining
  `wanted_exact` integer cast (`app.rs:1256`) and `hit(false)`
  (`app.rs:1264`, comment `:1260-1261`) at HEAD by grep; wave6 F7
  anchor Low added (`push_blip` `app.rs:1180-1182` at HEAD);
  wave2 F8 / wave5-prologue M-01 kept as re-audits (`hud.rs`/`ui.rs`
  untouched in range).
- Item 11 (CSM): added wave7 F3/F8 against the `88d23a7` audit test;
  CSM-5/7/8–17 remain re-audit items.
- Item 12 (net residuals): design note now tracked (`3d704ea`, was
  "untracked"); interest/baseline/sequence-wrap re-audit pointed at
  `f40377f` as subject/stat only, with no per-item fix asserted.
- Item 13 (VM lows): unchanged; added `script.rs`-untouched note.
- Item 14 (RAGE/GTA): added `659f09e` RSC7 hardening as
  subject/stat-only re-audit; loader headlines cross-pointed to
  items 1/5 as before.
- Item 15 (asset pipeline): added untouched evidence for
  `gta.rs`/`ptfx.rs` in the range; ped remainder unchanged as a
  re-audit.
- Item 16 (water): added wave8 L10 (stale comment/redundant reset in
  the `bacf659` water-normal block, `render.rs:816-835` at wave8);
  `bacf659` explicitly scoped as not the water surface logic.
- Item 17 (animation): range updated to `8285ef5..HEAD` with the
  clarification that the Mixamo loading fix (item 1) is the asset
  loader, not this state machine.
- Item 18 (vehicle v2): added `handling.rs`-untouched evidence
  (`ba56aa6` is prologue `geom.rs`, a different file).
- Item 19 (camera): M-02 headline pruned (`71c2e26`); remaining
  wave6 F5 escape-distance Low (`camera.rs:237-263` at wave6, file
  untouched since) with L-04–L-07 demoted to re-audit against
  `71c2e26`; render-camera L1/L2 and `TimeOfDay` Low unchanged
  (`environment.rs` untouched in range).
- Item 20 (audio): unchanged; added no-audio-file-touched evidence.
- Item 21 (mission/weapons): `a387b4d` checkpoint-reload/beat/
  headlight items marked pruned (wave6 deep-dive B); `fb1a2f1` seam
  tests noted; `weapons.rs`-untouched and item-9 cross-point added.
- Item 22 (foundations/world-physics): added `3da867a` platform
  ownership as subject/stat-only re-audit (post-wave8, no QA yet).
- Item 23 (render residuals): added wave6 F2 (Medium, f32 top-left
  crack; both rasterizer files untouched since `8dd98aa`/`45e3984`)
  and F4 (shadow-depth rasterizer, at the wave6 review point),
  `68e5baf` as subject/stat-only re-audit, and wave8 L6–L8 for
  `bacf659`; TAA/soft-deferred/render-final remainders unchanged.
- Item 24 (terrain): added `fb1a2f1` GroundProbe pinning
  (wave7-verified) and wave6 F6 (`cell_covered` unchecked `ix + 1`,
  `level.rs:440-445` at wave6, file untouched since); report F9–F14
  kept as re-audit against the pinning tests.
- Item 25 (input): added `8b31fe9`/`7e61973` headlines (wave7-verified
  in isolation) with wave7 F4 (`look_dt`/pre-poisoned look fields),
  F5 (bit-exact wording) and F9 (`--frames 0` splash) residuals;
  IN-1 and rebinding re-audits unchanged (`crates/input` untouched).
- Item 26 (population/nav/RPF/YCD): added untouched evidence for
  those files in the range and pointed the async/smart-streamer
  re-audit at `659f09e` (subject/stat only).
- Item 27 (lower queue): archival of design/QA reports recorded as
  done (`3d704ea`/`8cb390a`/`be75f9f`); wave7 F6/F7 CLI/smoke Lows
  and wave8 L9/L11 added with untouched-file evidence for the
  converter/plugin remainders.
- **Blocked section left unchanged** — no diff hunk touches it
  (verified below); the SSAO residual bullet recorded by `0b00db8`
  stays byte-for-byte, threshold language untouched.

## Could not verify / left untouched

- **No test suite or benchmark was run.** The 1856 figure is carried
  only as the measured `556d0ed` count. "The full suite currently
  passes" is the leader-reported claim at this sync (tasked form,
  also recorded in `readme-sync.md`), not a measurement by this
  documenter; targeted counts inside the wave reports were not
  converted into a full-suite claim.
- **Post-wave-8 commits have no QA review in the tree** —
  `659f09e` (smart-streamer/RSC7), `68e5baf` (light/PBR),
  `f40377f` (net interest/baseline) and `3da867a` (platform
  GL/Win32) all landed after `8cb390a` (the wave-8 review point).
  Their Done entries paraphrase subjects/stats only; Next phrases
  their remainders as re-audits, not individually verified fixes or
  verified-open defects.
- **Post-snapshot churn is not reconciled.** HEAD advanced to
  `c1edd1b` and `src/bin/benchmark.rs` was modified by concurrent
  owners during this sync, after the tasked `3da867a` snapshot.
  Whatever those changes do (including to item 23's shadow-depth
  residual) belongs to the next sync; the benchmark diff was not
  reviewed here.
- **Wave findings are quoted at their review HEADs.** Wave6/7/8 line
  refs are cited as at-review refs; where a file is untouched since
  its review (per-file log in `8285ef5..HEAD`), the ref is also the
  HEAD ref. HEAD spot-checks performed this sync are limited to the
  greps listed under Method (inventory, HUD feed, Ed25519 doc,
  `byte_stride`, VAO absence, touched-file lists).
- **Most re-audit items were not re-traced line-by-line** (CSM lows,
  animation/ped lows, camera C09–C18, audio/master-bus lows,
  terrain-integration F-items, population/navigation/RPF/YCD lows,
  foundations/world-physics remainder, render-final F-items,
  `qa-ycd.md` remainder, PTFX/VM/NG carried items behind
  untouched-file evidence). They stay queued as re-audits against
  the named fixing commits, not asserted open — except the items
  explicitly rechecked at HEAD above and the wave-reported
  residuals (items 1–5, 10, 11, 19, 23–25 as updated).
- **`README.md`/`BENCHMARKS.md`/`COMPARISON.md`** are outside this
  ownership and were not pre-empted, even where reports flag them.

## Verification performed after editing

- Range size at snapshot: `git log --oneline 8285ef5..3da867a`
  measures 25 commits, matching the Done/Session-baseline/preamble
  statements (a final check after the concurrent `c1edd1b` landing
  measures 26 to *current* HEAD — the post-snapshot advance recorded
  above, not part of the reconciled range).
- Scripted check of the edited ROADMAP: 199 unique backticked hashes,
  0 unresolved against `git log --all`; Next numbering reads back as
  a sequential 1–27 list.
- Blocked section: `git diff --unified=0 -- docs/ROADMAP.md` has no
  hunk in `## Blocked or out of scope` onward (last hunk ends at the
  old item-27 lines; the Blocked header appears only as context), so
  the section — including the `0b00db8` SSAO residual bullet — is
  unchanged from HEAD.
- Stale-string greps on the edited ROADMAP (`8cfc977..HEAD`, "at HEAD
  `8285ef5`", "untracked in", the old GLB-regression and TOFU-race
  titles, `blips: &[]` as a live claim): no stale matches (the
  `blips: &[]` token survives only in item 10's "old hard-wired …
  is pruned" sentence).
- Grep for `1856` confirms the only full-suite count is the
  `556d0ed` attribution plus the explicit no-newer-count statements.
- `git diff --stat -- docs/ROADMAP.md` touches only ROADMAP on this
  sync's side; the only other modified entry is the concurrent
  owner's `src/bin/benchmark.rs` (see In flight / Could not verify).
