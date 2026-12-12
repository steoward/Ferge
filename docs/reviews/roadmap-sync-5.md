# Roadmap sync 5 — HEAD `64ebff1` snapshot (2026-12-13)

Docs-only sync by the Ferge documenter. Exclusive ownership honoured:
only `docs/ROADMAP.md` and this report (`docs/reviews/roadmap-sync-5.md`)
were written by this sync. No source, Cargo files, `README.md`,
`BENCHMARKS.md` or `COMPARISON.md` were edited (other owners). No
mutating git command, no deletions, and no test-suite or benchmark run
were performed.

Snapshot: tasked against HEAD `64ebff1`
(`feat(net): stateless HELLO cookie challenge and per-source rate buckets`).
The tree was clean at sync start (`git status --short` empty, measured).
The reconciled range is `3da867a..HEAD` (109 commits): 10 to `dd03c84`
(sync 4), 67 to `c06b705` (the Next re-audit, `fbe6ccf`), 32 to HEAD
(this sync).

Method: read `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`,
`docs/reviews/roadmap-sync-3.md` and `docs/reviews/next-reaudit.md`;
`git log --oneline 3da867a..HEAD` (109) and `git log --stat` for
`c06b705..HEAD` (32); per-cited-file HEAD reads/greps for every Next item
named below (loader buffer validation, `admit_hello` report mode, GL
frame-state capture, VM snapshot validation, HUD feed, CSM audit tests,
net cookie/buckets, RSC7 budget, ped animator wiring, camera recheck/rail
fade, audio id allocation, weapon cycle, cursor-clip ownership, light
read-only params, input modifier scoping, smart-streamer incumbency;
full line refs in the ROADMAP edits); the wave-16 QA report
(`docs/reviews/qa-wave16-merges.md`, `b9fca31`) used as a pointer only;
`git status --short` snapshots at sync start (clean).

## Files changed

- `docs/ROADMAP.md` — Done, In flight, Session baseline, Next (below).
  The Blocked section was not edited (verified below).
- `docs/reviews/roadmap-sync-5.md` — this report (new file).

## `docs/ROADMAP.md`

### Done

- Added one grouped post-`c06b705` bullet (`fbe6ccf`..`64ebff1`, 32
  commits including the prior re-audit `fbe6ccf` and the wave-16 archive
  `b9fca31`) covering all 32 commits by subsystem, each a paraphrase of a
  real commit subject with its hash (`git log --stat` for the range, run
  this sync): asset `e1e86b4`, `9ccfa18`, `c707399`, `10a5146`, `8c93f03`;
  render `365bd3c`, `a611c00`, `52d78a4`, `ce0ba3e`, `1bf1de2`; net
  `c3889d9`, `db85e2f`, `64ebff1`; platform/audio/input/camera/physics/
  animation `67a93d4`, `3532aaf`, `8cfc8cb`, `60f8102`, `317b83d`,
  `fe7a995`, `fee8565`; VM/prologue `ab6c6fe`, `67e232a`, `a182459`,
  `ecb5b58`, `0165e5e`, `377e6e3`, `66bb2da`, `56fe813`, `925a61a`; docs
  `fbe6ccf`, `433dfff`, `b9fca31`. Post-wave-16 commits are flagged:
  `64ebff1` (and `56fe813`, the wave16 F3 fix) have no QA review yet.
- Added a remainder bullet for the 31 `dd03c84`..`c06b705` commits the
  prior re-audit bullet had not listed individually, grouped by subsystem
  from their logged subjects (platform/render `55716eb`, `53a5f37`,
  `bede7f7`, `e2d6e63`, `b9d8815`, `32ecdb2`, `5628d3b`; core/ECS/math/
  physics `f5608c3`, `b625d17`, `f1598d4`, `9567bf7`, `d5513d3`, `cc4d09a`,
  `d4b6d2a`, `ea37756`; net `3874082`, `80d51eb`, `78d3b2a`;
  prologue/gameplay/input `a582099`, `5f9ef35`, `3117ac8`, `ee0aa25`,
  `cbae37d`, `f91bc3f`, `d43bfe8`; docs `bf6d1e8`, `cabb522`, `de8cccf`,
  `f30eafa`, `f8a9a5f`, `6d676bd`). Subject-level only — no per-commit
  fix is asserted beyond the subject paraphrase. With this, every commit
  in `3da867a..HEAD` (109) appears in Done.

### In flight (rewritten from `git status --short`)

- Snapshot at sync start (HEAD `64ebff1`, before this sync's edits):
  clean tree — no modified, no untracked files (measured).
- Recorded this sync's own two files as uncommitted.
- Recorded everything the previous sync/re-audit listed as in flight has
  landed: sync 4 in `2d9faa4`, the re-audit in `fbe6ccf`, the NG-edge stub
  in `433dfff`, the wave-16 review in `b9fca31`; and that only
  `56fe813`/`64ebff1` post-date the wave-16 review point.

### Session baseline

- HEAD updated to `64ebff1` with subject; range `3da867a..HEAD` stated
  as 109 commits (10 + 67 + 32) with the prior syncs named (`2d9faa4`,
  `fbe6ccf`); date 2026-12-13.
- Test-count policy kept exactly: **1856 passing, 0 failed, 8 ignored
  at `556d0ed`** remains the last *measured full-suite* count; no newer
  count is claimed at `64ebff1`, and "this sync ran no full suite" is
  stated. Wave-16's targeted filters passing is recorded as such, not a
  full-suite count. No count was invented.
- The permitted green form is kept ("Full suite currently passes; no
  newer passing count is claimed here"), attributed as the
  leader-reported result at this sync — not a measurement by this
  documenter — noting both former failing targets are fixed
  (`2209574`/`20fa163` GLB, `00d419b` `prologue_scan`) and the Blocked
  SSAO bullet is unchanged.
- Model-variant bullet left unchanged (still date-stamped 2026-12-09
  and caveated).

### Next (numbering retained 1–27; 4 pruned, 17 PARTIAL updated)

Preamble rewritten: new basis (HEAD `64ebff1`, 32-commit range, the
109-commit reconciliation above), counts **10 RESOLVED / 17 PARTIAL / 0
STILL OPEN / 0 EXTERNAL**, and the wave-16 pointer caveat.

Pruned this sync (headline + all named remainders verified in HEAD code;
each replaced by a one-line `PRUNED — RESOLVED` stub):

- Item 1 GLB residuals — `9ccfa18`: uri-less buffer `!= 0` rejected at
  load (`crates/asset/src/loader.rs:491-497`, test `:1008`), buffer-0
  length normalized to the payload (`:409-415`, test `:1036`), BIN
  tail/`end == binary_len` boundary pinned (`:1050,1074`); buffer-0-with-
  `uri` loads from the supplied bytes (`:982`). External `uri` buffers
  are still never fetched, now as documented policy (`:726-728`).
- Item 2 net TOFU L6 — `c3889d9`: `admit_hello` emits `(0, Failed(..))`
  in report mode for derived-id-0 (`crates/net/src/session.rs:1640-1648`),
  id-collision (`:1650-1655`) and table-full (`:1667-1672`) drops.
- Item 4 GL state restore — `365bd3c`: complete `FrameState` capture
  before the first GL mutation and `RestoreGuard` restore on every exit
  (`crates/render/src/gpu_deferred.rs:2338-2345`), element buffer bound 0
  for the frame and captured in `VertexArrayState` (`:2350`, `:6199,6232`),
  cascade setup inside the guard (`:2352-2358`), `with_depth_readback`
  RAII restore incl. panic (`:6135-6140`), checked point-face reads
  (`:3247-3252`).
- Item 6 VM W3 — `ab6c6fe`: `validate_snapshot` rejects `Frames(0)` and
  non-finite/non-positive `Seconds` (`crates/gameplay/src/script.rs:2158-2175`,
  test `:3828`) and accepts the saturated counter (`:2086-2088`, test
  `:3871`; live counter saturates at `:1661`).

PARTIAL items updated (named fixes verified at HEAD; untraced remainders
kept queued, not asserted open or closed):

- Item 7 vehicle: unchanged Low; `vehicles.rs` untouched in range
  (per-file log), refs refreshed (`append_wheels`/`wheel_mesh`
  `:956,968`, odometer `:371`).
- Item 10 HUD: fractional wanted (`app.rs:1431` `wanted_display()`),
  headshot markers (`:1437`), anchor/source/difference validation in
  `push_blip` (`:1346-1356`) by `67e232a`; command-text reuse and revised
  allocation claim (`ecb5b58`; `ui.rs:898`, `hud.rs:3-7`). Remaining:
  `qa-hud.md` F-06/F-09–F-19 + wave2 F8 untraced.
- Item 11 CSM: F3/F8 by `52d78a4` (all three generator replacements
  mirrored from source, `shader.rs:2376-2398`; independent hard-coded
  program/stage list `:2313-2373`). Remaining: CSM-5/CSM-8–17 untraced.
- Item 12 net: cookie challenge + per-source buckets (`64ebff1`;
  `session.rs:1393-1404,1411-1419,1503`), rate limit/baseline observability
  (`db85e2f`). Remaining: cookie off by default (`:1398-1400`), legacy
  `handle` shares the default-source bucket (`:1498`), L5 jumps now
  observable/resyncable but still ignored (`snapshot.rs:305-313`, test
  `:919`), no production `BaselineHistory` caller, qa-net3/latch/fuzz
  remainders untraced.
- Item 13 VM lows: spec decisions unchanged by `ab6c6fe` (VM2-10
  `script.rs:29-31`, VM2-12 `:1266` re-verified; VM2-06/09/11/13/14 refs
  not refreshed this sync).
- Item 14 RAGE/GTA: M7 dedup + shared output budget and exact index
  width by `c707399` (`rsc7.rs:547-563,707-713,885-907`, test `:2202`).
  Remaining: qa-rage-reader2 F4–F14 + GTA remainder untraced; wave-16 F8
  flaky timing pin Low.
- Item 16 water: unchanged untraced remainder (range `render.rs` touches
  are overlay/sampler only, per `git log --stat`).
- Item 17 animation: F14 production `PedAnimator` (`a182459`;
  `prologue/src/actors.rs:100,334-359`), spine/neck required
  (`gta_rig.rs:24-26`, test `:315`). Remaining: report mediums/lows
  untraced; wave-16 F6 doc overpromise Low.
- Item 19 camera: orbit-escape recheck (`60f8102`;
  `crates/world/src/camera.rs:234-241`, tests `:516,546`), rail release
  fade (`prologue/src/camera.rs:644`, test `:1655`). Remaining:
  qa-camera C09–C18 untraced.
- Item 20 audio: checked ids (`67a93d4`; `audio_system.rs:153,208,396,873`),
  paused-radio resume (`prologue/src/audio.rs:987-997`, test `:1373`).
  Remaining: master-bus/audio-v2 lows untraced.
- Item 21 mission/weapons: L1 unified switch (`0165e5e`;
  `mission.rs:1810-1825`). Remaining: report lows untraced.
- Item 22 foundations: M1 clip defect fixed (`3532aaf`;
  `window.rs:365-403,1167-1215`, tests `:4238,4258`); narrow remainder
  `unsafe impl Send + Sync` still present (`:437-438`). Remaining:
  untraced remainders + wave-16 F9 cloth allocation Low.
- Item 23 render: M3 read-only `Light` (`a611c00`; `light.rs:50-95`),
  M4 float-space bone clamp (`pbr_pipeline.rs:63`, test `:510`), M5
  `non_negative` caps `+inf` (`:189`, test `:528`), detail scalars
  sanitized on consume (`gpu_deferred.rs:943-961,2562`). Remaining: L7
  no asset authoring traced, wave-16 F4/F5/F7 Lows, soft/TAA/render-final
  leftovers untraced.
- Item 24 terrain: `317b83d`/`377e6e3` noted subject/stat only; F6–F14
  remainder untraced.
- Item 25 input: exact look split + zero-frame budget (`8cfc8cb`;
  `app.rs:438,1629-1632`, tests `:2150,2162,2192`), device-scoped
  modifiers (`input_system.rs:536,547`). Remaining: rebinding/input
  reports untraced.
- Item 26 world: L3 incumbency (`10a5146`; `smart_streamer.rs:25-30,258`,
  test `:456`). Remaining: population/nav/RPF-IO/YCD lows untraced.
- Item 27 lower queue: unchanged — `main.rs`/`smoke.rs`/`ycd.rs`/
  `convert_gta_xml.rs`/plugin JS all untouched in `c06b705..HEAD`
  (per-file log this sync).

Already-pruned items 3, 5, 8, 9, 15, 18 left as stubs (item 8's
`e1e86b4`/`433dfff` fix landed in this range and its stub was already in
the tree).

- **Blocked section left unchanged** — byte-identical suffix verified
  below; no verified update arose (`64ebff1` does not touch its subjects).

## Could not verify / left untouched

- **No test suite or benchmark was run.** The 1856 figure is carried
  only as the measured `556d0ed` count. "The full suite currently
  passes" is the leader/task claim at this sync (tasked form), not a
  measurement by this documenter; wave-16's targeted passes were not
  converted into a full-suite claim.
- **Post-wave-16 commits have no QA review** — `56fe813` (TAA preference)
  and `64ebff1` (cookie/per-source buckets) landed after `b9fca31`.
  Their Done entries paraphrase subjects/stats; the fixes cited in Next
  rest on HEAD code reads (cookie opt-in `:1393-1404`, per-source
  admission `:1418ff`, non-finite-`now` guard `:1413-1419`, TAA persist
  gate `app.rs:236-255`), not on a wave verdict.
- **Wave-16 findings are pointer-only.** F1/F2 are treated as fixed by
  `64ebff1` on HEAD-code evidence; F3 by `56fe813`; F4/F5/F6/F7/F8/F9
  are carried as Low remainders in items 23/17/14/22 without independent
  re-tracing beyond the cited lines. Live-GL behaviour (item 4 capture/
  restore) is reasoned from code; no GL context was exercised.
- **Observed discrepancy, left untouched:** `script.rs:3788` still
  contains a test named `saturated_instruction_counter_snapshot_is_rejected`
  (VM2-07) alongside the new `saturated_instruction_counter_snapshot_restores`
  (`:3871`). Item 6's prune rests on the `validate_snapshot` code
  (`:2086-2088,2158-2175`) and the `:3828` test, not on the older test's
  name; reconciling that test is source-owner work, out of scope here.
- **Most re-audit items were not re-traced line-by-line** (qa-hud/CSM/
  net3/rage-reader/GTA/water/animation/camera/master-bus/mission-weapons/
  math-platform/world-physics/soft-deferred/TAA/render-final/terrain/
  rebinding/population/nav/YCD report remainders). They stay queued as
  PARTIAL re-audits, not asserted open — except the items/fixes explicitly
  rechecked at HEAD above. Item 13's VM2-06/09/11/13/14 line refs were
  carried without refresh (only VM2-10/12 re-verified).
- **`README.md`/`BENCHMARKS.md`/`COMPARISON.md`** are outside this
  ownership and were not pre-empted, even where reports flag them.

## Verification performed after editing

- Range sizes measured: `git rev-list --count 3da867a..HEAD` = 109,
  `c06b705..HEAD` = 32; every one of the 109 short hashes appears in the
  edited ROADMAP (scripted check, none missing).
- Scripted check of the edited ROADMAP: 307 unique backticked 7-hex
  hashes, 0 unresolved against `git rev-parse --verify <hash>^{commit}`;
  Next numbering reads back as a sequential 1–27 list with exactly 10
  `PRUNED` stubs (items 1, 2, 3, 4, 5, 6, 8, 9, 15, 18).
- Blocked section: suffix from `## Blocked or out of scope` to EOF is
  byte-identical between `HEAD:docs/ROADMAP.md` and the edited file
  (scripted comparison: identical).
- Grep for `1856` confirms the only full-suite count is the `556d0ed`
  attribution plus the explicit no-newer-count statements.
- `git status --short` after editing: only this sync's two files
  (`M docs/ROADMAP.md`, `?? docs/reviews/roadmap-sync-5.md`).
