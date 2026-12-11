# Roadmap sync 2 — HEAD `8285ef5` (2026-12-11)

Docs-only sync by the Ferge swarm documenter. Exclusive ownership honoured:
only `docs/ROADMAP.md` and this report (`docs/reviews/roadmap-sync-2.md`)
were written. No source, Cargo files, `README.md`, `BENCHMARKS.md` or
`COMPARISON.md` were edited (a media agent owns those). No mutating git
command, no deletions, and no test-suite or benchmark run were performed.

Method: read `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`,
`docs/reviews/roadmap-sync.md`, `docs/reviews/backlog-consolidated.md`,
`docs/reviews/doc-drift.md` and the wave QA reports
(`qa-wave1-merges.md`, `qa-wave2-merges.md`, `qa-wave3-core.md`,
`qa-wave3-render-asset.md`, `qa-wave4-merges.md`, `qa-wave5-core.md`, and
`qa-wave5-prologue.md`, which appeared untracked during the sync);
`git log --oneline -1` (HEAD `8285ef5`), `git log --oneline 8cfc977..HEAD`
(39 commits), `git show --stat` for every commit in that range,
`git status --short` / `git diff --stat` at sync start and again at the
end, and targeted `git grep HEAD` / `git show HEAD:<path>` reads for
inventory, HUD and GLB evidence (HEAD numbering used because the working
tree was dirty).

## Files changed

- `docs/ROADMAP.md` — Done, In flight, Session baseline, Next (below).
  The Blocked section was not edited (verified byte-identical, below).
- `docs/reviews/roadmap-sync-2.md` — this report (new file).

## Headline discrepancies found during reconciliation

Several items the previous sync left in Next as open Highs have since
merged, so they moved to Done and out of Next (only named remainders
stay queued):

- Async streamer liveness (old Next 1) — `640c795` condvar rewrite with
  concurrent shutdown and panic-safe workers (`git show --stat 640c795`:
  `crates/asset/src/async_streamer.rs` only).
- Software post-stack parity headline (old Next 2) — `96558ca` exact
  non-pow2 texel mapping / GPU-mirrored bloom / alpha-preserving post;
  wave3-render-asset verified the alpha/SDR stage and left L3/L4 lows.
- Script-VM headlines (old Next 7) — `9f982ad` retains waits across
  handoff, exact int/float comparisons and snapshot validation; wave4
  verified the manager/fiber path sound and found W1/W2/W3 remainders.
- Vehicle v2 (old Next 12) — `211a54a` merges implicit wheel spin, capped
  suspension and gear-aware drive (subject/stat only; see Could not
  verify).
- Prologue water R1/R2 (old Next 10) — `605ad3f` split shore fields,
  transactional resize, triangle foam and stable TBN (subject/stat only).
- Persistable TOFU headline (old Next 6, NET-AUTH-F2) — `8fd3f5b`
  persistable shared TOFU pins + reportable HELLO failures; wave5 found
  the new F1 race / F3 pin-drop residuals (Next item 2).
- Input chord false-positive (wave3-core F1) — addressed by `36f5576`
  one-shot tap release after `a2d57a3`; wave4 verified the core sound.
- Checkpoint-stat leak / camera-recoil re-base (wave2 F3/F7) —
  `33fba0f` subject/stat.
- Rasterizer overflow (wave2 F2) — `55f559e`; RPF resync/backslash
  (wave2 F4/F12) — `eff3218`; stopped-rail drop (wave2 F13) — `668bcf9`.

Items re-verified still open at HEAD `8285ef5` (committed tree):
inventory `switch_to_inner` has no trigger resync and no `Inventory`
reference exists in `mission.rs`/`app.rs` (`git show HEAD:weapons.rs`
850 onward; `git grep Inventory HEAD` empty; no commit in
`8cfc977..HEAD` touches `weapons.rs`); HUD production feed still has
`blips: &[]` (`app.rs:866`) and integer `wanted_exact` cast
(`app.rs:1165`) in HEAD; the GLB buffer-layout validator is still
present at HEAD (`git show HEAD:crates/asset/src/loader.rs`, validator
body with `end > buffer.byte_length`).

New wave High/Medium findings added at the top of Next (items 1–8):
wave3-render-asset H1 (GLB), M1 (PTFX mirror), M2 (GL state), M3+M4
(stride/texture); wave4 VM-W1/W2, VEH-1/VEH-2; wave5-core F1 (TOFU
race, High), F3 (platform pin-drop), F2 (NG plaintext edge).
Wave5-prologue (appeared mid-sync) M-01/M-02 Mediums and its Lows were
folded into the HUD (item 10), camera (item 19) and audio (item 20)
items rather than renumbering the whole list; its D-01 finding is this
sync itself.

## `docs/ROADMAP.md`

### Done

- Added one grouped post-`8cfc977` bullet (`a344530`..`8285ef5`)
  covering all 39 commits in the range (minus the prior docs resync
  `3957221`, named in the bullet), grouped asset / render / core-world-
  physics-input-audio-net / VM-prologue / net-auth-infra-docs, each
  entry paraphrasing a real commit subject with its hash:
  asset `a344530`, `6ab91df`, `12a17d9`, `640c795`, `eff3218`, `70e8920`,
  `eb95f91`, `98b959d`, `00d419b`; render `a797657`, `55f559e`, `96558ca`,
  `72f1b65`, `b675a5c`; core/world/physics/input/audio/net `5e70b6f`,
  `41aefc3`, `0102509`, `64e6dd0`, `a2d57a3`, `36f5576`, `9f3579b`,
  `3d6a0a0`, `82ff5f6`, `52ac738`, `8285ef5`; VM/prologue `211a54a`,
  `33fba0f`, `9f982ad`, `85babc0`, `605ad3f`, `2bb52bc`, `5043b29`,
  `7cc4797`, `668bcf9`, `8cc115c`; net-auth/infra/docs `8fd3f5b`,
  `4e12fd2`, `9f6af84`. Evidence: `git log --oneline 8cfc977..HEAD` and
  `git show --stat` for every hash (all run this sync).
- Every hash cited anywhere in the edited ROADMAP was re-verified after
  editing: 173 unique backticked hashes, 0 unresolved against
  `git log --all` (scripted check, see Verification).

### In flight (rewritten)

- Replaced the stale `8cfc977` list with a fresh `git status --short` /
  `git diff --stat` snapshot at HEAD `8285ef5` (2026-12-11). At sync
  start the only modified files were `prologue/src/app.rs` and
  `prologue/src/mission.rs`; the tree then churned under concurrent
  owners, so the section lists the final snapshot — other owners'
  `crates/net/src/auth.rs`, `crates/net/src/session.rs`,
  `crates/render/src/gpu_deferred.rs`, `crates/world/src/camera.rs`,
  `prologue/src/app.rs`, `prologue/src/geom.rs`, `prologue/src/level.rs`,
  `prologue/src/mission.rs`, plus this sync's own `docs/ROADMAP.md` —
  and states the snapshot may keep moving. No diff contents are claimed
  as merged.
- Recorded that the previously listed modified files (`gta.rs`,
  `ptfx.rs`, `handling.rs`, `script.rs`, `docs/agent-dispatch.md`,
  `prologue/src/render.rs`) are now committed history (e.g. `a344530`,
  `6ab91df`/`12a17d9`, `211a54a`, `9f982ad`, `4e12fd2`, `605ad3f`).
- Untracked recount: `docs/design/`, `backlog-consolidated.md`,
  `doc-drift.md` and 33 untracked `docs/reviews/qa-*.md` (previous 27
  plus wave1–wave5 reports incl. `qa-wave5-prologue`, counted with
  `git status --short -- docs/reviews/qa-*.md`). Noted `.opencode/` is
  tracked since `4e12fd2`, so the old "clean clone loads no plugin"
  claim is gone; design/QA files remain uncommitted.

### Session baseline

- HEAD updated to `8285ef5` with subject and date 2026-12-11; range
  `8cfc977..HEAD` stated as 39 commits (measured); previous sync
  `3957221`.
- Test count kept exactly as last measured: **1856 passing, 0 failed,
  8 ignored at `556d0ed`**, explicitly called the last *measured
  full-suite* count, with "no newer full-suite passing count is claimed
  at `8285ef5`" and "this sync ran no full suite" stated. No count was
  invented.
- Added the "latest full run not green" bullet with the exact two
  reasons from the handoff: (1) skinned GLB asset rejection under
  repair ( corroborated by wave3-render-asset H1 code evidence and the
  HEAD validator read above), (2) `prologue_scan`, now fixed by
  `00d419b` (`git show --stat 00d419b`: `rpf.rs` + `tests/prologue_scan.rs`;
  wave5-core executed `prologue_scan` passing against the local install
  at `00d419b`). No run hash/date and no newer count are claimed; the
  failing-run provenance limits are in Could not verify below.
- Model-variant bullet kept date-stamped (2026-12-09) and caveated;
  updated only to note the plugin is now tracked (`4e12fd2`) while no
  tracked OpenCode config verifies model availability
  (`git ls-files | grep opencode` = plugin + its test only).

### Next (ranked, renumbered 1–27)

- New preamble: re-audit basis (HEAD `8285ef5`, 39-commit range, backlog
  snapshot, wave1–wave5 reports incl. wave5-prologue), the list of
  headlines moved to Done, and the location of the new items.
- Items 1–8 (new, top): item 1 GLB H1 (`loader.rs:164,456-488`);
  item 2 wave5 F1 High + F3 Medium + L6, with the Ed25519 residual now
  cited to the HEAD known-gap doc (`crates/net/src/auth.rs:19-22`,
  read via `git show HEAD:` this sync) instead of the dead backlog
  lines; item 3 PTFX M1 (`ptfx.rs:846-859,942,951-953`); item 4 GL
  state M2/L8 (`gpu_deferred.rs:2081-2094,2100-2473,2057-2059,2713,5288-5319,2960`);
  item 5 byteStride M4 + texture M3 (`loader.rs:491-526,581-594`,
  `texture.rs:127-146,263`); item 6 VM W1/W2/W3
  (`script.rs:138-205,1903-1916,1510-1518,1448-1476,1920-2073`);
  item 7 VEH-1…VEH-6 (`vehicles.rs:441-454,466-471,490-504,625,980,1078,1024,876`
  and `handling.rs:109-118`); item 8 NG F2
  (`rpf.rs:367,421,476-487,563-592,600-624`). All line refs are carried
  from the wave reports at their review HEADs; the "no later commit
  touches the file" basis is the `8cfc977..HEAD` subject/stat list
  (e.g. only `8285ef5` follows `00d419b`, touching `serialize.rs` only).
- Item 9 inventory residual: re-verified at HEAD as described above.
- Item 10 HUD residual: updated for `8cc115c` star clipping in
  `hud.rs`, HEAD `app.rs:866/1165` evidence, the uncommitted `app.rs`
  diff explicitly not claimed, wave2 F8, and wave5-prologue M-01 +
  L-01–L-03 folded in.
- Item 11 CSM: updated with `a797657`/`72f1b65`, GL half cross-pointed
  to item 4.
- Item 12 net residuals beyond item 2: NET-AUTH-F2 headline removed;
  echoes `3d6a0a0`/`8285ef5`, wave2 F14 / wave3-core F2 latch lows,
  net3/security-net remainders.
- Item 13 VM lows: VM2-01–05 marked addressed by `9f982ad` (wave4
  verification), W3 pointed to item 6.
- Item 14 RAGE/GTA: updated with `a344530`/`eb95f91`/`7cc4797`, new
  defects pointed to items 1/5, wave3 L1/L2/L5/L6 lows added.
- Item 15 asset pipeline: `gta.rs`/`ptfx.rs` no longer
  modified-uncommitted; ptfx #1–2 superseded by `6ab91df`/`12a17d9` +
  item 3, ped remainder kept.
- Item 16 water: WATER2-R1/R2 headlines marked done by `605ad3f`
  (subject/stat); vehicle residuals pointed to item 7.
- Item 17 animation: renumbered only, with the verified fact that no
  commit in `8cfc977..HEAD` touches animation (subject list).
- Item 18 vehicle v2: "STILL OPEN" replaced by re-audit against
  `211a54a`; no per-item V01–V10 fix is asserted.
- Item 19 camera: `668bcf9` added; wave5 render-camera L1/L2 and
  wave5-prologue world-orbit-rig M-02/L-04–L-08 (distinct rig, per
  wave5-prologue) folded in.
- Item 20 audio: `0102509`/`5043b29`/`82ff5f6` added; wave3-core F8/F9
  and wave5-prologue L-09 lows folded in.
- Item 21 mission/weapons: `33fba0f` (wave2 F3/F7) added.
- Item 22 foundations/world-physics: `5e70b6f`, `41aefc3`, `64e6dd0`,
  `9f3579b` added; wave2 F10/F11 as affected by `64e6dd0`, wave3-core
  F4–F7 world lows and F3 doc low folded in.
- Item 23 render residuals: `55f559e`/`96558ca` + wave3 L3/L4 added;
  F12 pointed to item 4.
- Item 24 terrain-integration: `41aefc3` noted, wave3-core F6 pointed
  to item 22.
- Item 25 input/rebinding: `a2d57a3`/`36f5576` headline, wave4 IN-1
  Low added, wave3-core F1 recorded as addressed.
- Item 26 world/population/nav/RPF/YCD: `eff3218`/`70e8920` headlines
  added, NG edge pointed to item 8, wave3 L6/L7 lows added.
- Item 27 lower queue: YCD remainder rechecked against `70e8920`,
  multiplayer now "after net auth, items 2/12", wave5 L3/L4 converter
  lows and wave4 JS-1/JS-2 plugin lows added, `9f6af84` RAGE-notes
  reconciliation recorded.
- **Blocked section left byte-identical** — verified by scripted
  comparison against `git show HEAD:docs/ROADMAP.md` (see Verification).

## Could not verify / left untouched

- **No test suite or benchmark was run.** The 1856 figure is carried
  only as the measured `556d0ed` count; targeted counts inside the wave
  QA reports were not converted into a full-suite claim.
- **Latest-full-run provenance.** The two failing targets are recorded
  as reported at handoff to this sync; no full-run log, date or HEAD
  hash for that run was in the evidence available here, so none is
  claimed in ROADMAP. The GLB leg is independently corroborated by
  wave3-render-asset H1 (code-traced against the six local Mixamo
  GLBs) and by the HEAD validator read; the `prologue_scan` leg by
  `00d419b`'s subject/stat and wave5-core's executed pass at `00d419b`.
- **Commits with no wave-QA review in the supplied reports** —
  `640c795` (async streamer), `605ad3f` (prologue water), `211a54a`
  (vehicle v2), `41aefc3`/`52ac738` world halves beyond wave3-core/
  wave5 scope, `8cc115c` beyond wave5-prologue, `2bb52bc`, `5043b29`,
  `7cc4797`, `9f3579b`, `8285ef5`: Done entries paraphrase their
  subjects/stats only, and Next phrases their remainders as re-audit
  items, not as individually verified fixes or verified-open defects.
  Wave2 F6 (zero-size shadow tolerance beyond cube maps) and F8 (HUD
  pause ageing) were not individually re-proven either way: F8 is
  carried in item 10 as a wave2 Low to re-audit against
  `8cc115c`/`2bb52bc`; F6 has no named owner item beyond the render
  re-audit in item 23 and is flagged here as unverified.
- **Wave findings are quoted at their review HEADs.** Items 1–8 rely
  on the wave reports' line refs plus the committed-range check that
  no later commit in `8cfc977..8285ef5` touches the implicated files
  (subject/stat level). They were not re-traced line-by-line in this
  sync, except the HEAD spot-checks named above (GLB validator,
  inventory switch, HUD feed lines, Ed25519 known-gap doc).
- **Many Next entries remain explicit re-audits** (CSM lows, animation/
  ped lows, camera C09–C18, master-bus/audio lows, terrain-integration,
  population/navigation/RPF/YCD lows, foundations/world-physics
  remainder, render-final F-items, `qa-ycd.md` remainder). They are
  queued to be rechecked against the named fixing commits, not asserted
  open. Items asserted still-open are only those rechecked at HEAD
  above plus the wave-reported items 1–8.
- **Modified-uncommitted diffs were not reviewed line-by-line** and are
  not claimed as merged; in particular the uncommitted `app.rs` diff
  touches minimap blips at HEAD+worktree level (seen only via a grep of
  the diff during this sync, and via wave5-prologue's external-failure
  note), which is why item 10 cites HEAD (`blips: &[]`) and flags the
  diff as unclaimed. Concurrent edits to `auth.rs`/`session.rs`/
  `gpu_deferred.rs`/`world/camera.rs` appeared during the sync and may
  address item 2/4/19 residuals in the worktree — unverified here.
- **`README.md`/`BENCHMARKS.md`/`COMPARISON.md` and the media files**
  are outside this ownership and were not pre-empted, even where wave
  reports (e.g. wave5-prologue D-01, M-01's promise claim) flag them.
- Working-tree churn continued during the sync (modified set grew from
  2 files to 9; `qa-wave5-prologue.md` appeared). In-flight claims in
  ROADMAP refer to the final snapshot taken this sync, not to a stable
  tree.

## Verification performed after editing

- `git log --oneline 8cfc977..HEAD | Measure-Object -Line` = 39,
  matching the Done/Session-baseline statements; untracked `qa-*.md`
  count = 33, matching In flight.
- Scripted check of the edited ROADMAP: all 173 unique backticked
  hashes resolve in `git log --all`; Next numbering reads back as a
  sequential 1–27 list; the Blocked section (`## Blocked or out of
  scope` onward) is byte-identical to HEAD (length and content compared
  against `git show HEAD:docs/ROADMAP.md`).
- Grep of the edited ROADMAP for stale strings (`STILL OPEN`,
  "HEAD `8cfc977`", the 2026-12-10 re-audit frame, old async/post
  High headers): no matches.
- Grep for `1856` confirms the only full-suite count in ROADMAP is the
  `556d0ed` attribution plus the explicit no-newer-count statements.
- `git diff --stat -- docs/ROADMAP.md` touches only ROADMAP on this
  sync's side; all other modified/untracked entries are other owners'
  concurrent work (see In flight).
