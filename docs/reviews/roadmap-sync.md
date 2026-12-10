# Roadmap / docs sync — HEAD `8cfc977` (2026-12-10)

Docs-only sync by the Ferge swarm documenter. No source, tests, Cargo files,
`docs/agent-dispatch.md`, `docs/design/`, or other `docs/reviews/` files were
edited. No git mutation, no deletions, no benchmark or test-suite run was
performed for this sync (see "Could not verify" below).

Method: read `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`,
`docs/reviews/doc-drift.md`, `docs/reviews/backlog-consolidated.md`;
`git log -1`, `git log --oneline 90fcf58..HEAD` (52 commits),
`git log --oneline 556d0ed..HEAD`, `git show --stat` for the post-`556d0ed`
fixes, `git status --short` / `git diff --stat`, and targeted `git grep`
(code at HEAD where the working tree is dirty) / reads of the cited lines.

## Files changed

- `docs/ROADMAP.md` — Done, In flight, Session baseline, Next (below).
- `README.md` — controls, `ferge-prologue` run command, crate lines,
  point-shadow and production-AEAD claims, historical-benchmark labeling,
  test-count attribution.
- `BENCHMARKS.md` — historical-run labeling, retracted `<1 ns` rows deleted,
  point-shadow and GL-context failure claims corrected.
- `COMPARISON.md` — external-deps row, public-function figure dropped,
  audio/navigation/scripting/networking rows and §3.6–3.9 prose corrected.
- `docs/reviews/roadmap-sync.md` — this report (new file).

## Important discrepancy found during reconciliation

The task listed NAV-F1, the RPF binary path, the async streamer, inventory,
post-parity and HUD extras as unmapped items to add to Next. Checking HEAD
`8cfc977` (the backlog snapshot is `556d0ed`) shows three of those clusters
were **already fixed after the backlog snapshot**, so they are recorded as
Done (with residuals left in Next) rather than as open Next items:

- NAV-F1 — `90bc65a` "restore scratch generations, exact endpoints and bounded
  navigation edges" (`crates/world/src/navigation.rs`): generation no longer
  reset on growth, NaN endpoint guards, `checked_mul` grid sizing, exact
  endpoints — verified in `git show 90bc65a` and current HEAD code.
- RPF binary path (RPF-IO-F1/F3/F8) — `8cfc977` bounds binary inflate by the
  TOC `uncompressed_size`, rejects encrypted binary entries
  (`ensure_binary_unencrypted`) and validates TOC payload extents before
  allocation (`checked_payload_end`) — verified in `git show 8cfc977`.
- HUD extras core wiring — `aee0af8` wires `HudExtras` into production
  (`prologue/src/app.rs:771-774` draw, `:1171-1184` feed); residuals (empty
  blips, integer wanted, no headshot flag) remain in Next item 4.
- Inventory ghost-discharge — partly mitigated by `f1f3552` (release clears a
  buffered press in `try_fire`; `sync_trigger` added at
  `prologue/src/weapons.rs:602`), but `switch_to_inner`
  (`weapons.rs:850-872`) still does not resync trigger state; residual in
  Next item 3.

The async streamer (ASYNC-F1/F2) and post-parity (POST-PARITY-F1) defects are
still present at the cited lines in HEAD code (see below) and are Next
items 1–2.

## `docs/ROADMAP.md`

### Done

- Added the two formerly in-flight items with real hashes: parallel
  rasterizer `48ccce2`; Prologue app loop/rebinding `01d6d32` + `a33282f`;
  integration tests `2e60246` (subjects from `git log 90fcf58..HEAD`).
- Added a post-`90fcf58` resync bullet (`47a5dc5`..`556d0ed`): CSM
  `4ae81cc`/`888aab1`/`556d0ed`, net auth v2 `5aad55e`, zombie sessions
  `52873b8`, RAGE `c559880`, asset pipeline `2177434`, water `0ddbd84`,
  state machine/ped `8381677`/`e61d360` asserted in `dc1005c`, camera
  `c57e311`, master bus `bbbe58e`/`a1ff76f`, math/platform
  `12e291d`/`e710259`, population `61b265c`, HUD minimap `76df370`, resize
  `fd064f2`, GPU detail/wrinkle `26d1d6d`/`ca9445e`, software post stack
  `03aae71`, inventory library `c52e163`, IK `601cb72`. Each hash/subject was
  read from `git log`; grouping follows `doc-drift.md` row 2, rechecked
  against the log.
- Added a post-`556d0ed` bullet (`19d622c`..`8cfc977`): navigation `90bc65a`,
  RPF `8cfc977`, asset/YCD `8d49bb7`/`daf1667`/`b87e440`, physics `f3795cb`,
  input latching `596775a`, net fail-closed `b886f03`, audio `cf07146`,
  animation `ca0e581`, math tests `300724c`/`a8baa9b`, render
  `a7109ce`/`7443854`, HUD wiring `aee0af8` (partial), mission/inventory
  `f1f3552` (partial), camera docs `d4b69e6`, fade tests
  `9702a27`/`ca85487`, baseline record `19d622c`. `git show --stat` was used
  for `8cfc977`, `90bc65a`, `aee0af8`, `f1f3552`, `a7109ce`, `7443854`,
  `f3795cb`, `596775a`, `b886f03`.

### In flight (rewritten)

- Replaced the stale `90fcf58` list with the current tree at HEAD `8cfc977`
  (`git status --short` before this sync): modified
  `crates/asset/src/gta.rs`, `crates/asset/src/ptfx.rs`,
  `crates/gameplay/src/handling.rs`, `crates/gameplay/src/script.rs`,
  `docs/agent-dispatch.md`, `prologue/src/render.rs`; untracked `.opencode/`,
  `docs/design/`, `backlog-consolidated.md`, `doc-drift.md` and 27
  `docs/reviews/qa-*.md` (counted with
  `git status --short -- docs/reviews/qa-*.md`). No diff contents are claimed
  beyond filenames.
- Noted a clean clone loads neither the routing plugin nor the QA/design
  files until committed.

### Session baseline

- HEAD updated to `8cfc977` with its subject (`git log -1`); range
  `90fcf58..HEAD` stated as 52 commits (measured); previous sync `47a5dc5`
  and baseline record `19d622c` from `git log -- docs/ROADMAP.md`.
- Test baseline kept exactly as measured: **1856 passing, 0 failed,
  8 ignored at `556d0ed`**. Explicitly states no newer count is claimed at
  `8cfc977` and this sync ran no full suite.
- Model-variant bullet date-stamped (2026-12-09 session) and caveated as
  environment state with no tracked OpenCode config to verify against
  (`doc-drift.md` row 18); no availability is asserted as current fact.

### Next (ranked)

- Added a re-audit preamble and inserted the unmapped High clusters at
  items 1–4, renumbering the old 1–16 queue to 5–21 (bottom-up edits, then
  read back to verify sequence 1–21):
  1. Async streamer ASYNC-F1/F2 still present —
     `crates/asset/src/async_streamer.rs:276-288` (`wait` holds the
     completions mutex), `:304-313` (`shutdown(&mut self)`); read directly.
  2. Post-parity POST-PARITY-F1/F2/F3/F6 —
     `crates/render/src/deferred.rs:2489-2492` (`nearest_texel`), use at
     `:2520-2524` and composite `:1672-1678`, alpha overwrite `:1728`;
     read directly; `7443854` touched only zero-size cube tolerance in this
     file (`git show --stat`).
  3. Inventory residual — `prologue/src/weapons.rs:850-872`
     `switch_to_inner` has no trigger resync (read), `:602` `sync_trigger`
     and release-clear from `f1f3552` (`git show f1f3552`); single-`Weapon`
     mission field `prologue/src/mission.rs:157` and no `Inventory` in
     `mission.rs`/`app.rs` (`git grep`).
  4. HUD extras residual — wired in `aee0af8` (`git show aee0af8`) but
     `prologue/src/app.rs:862` `blips: &[]`, `:1174` integer `wanted_exact`,
     `:1182` `hits.hit(false)` (read).
  20. World re-audit remainders — NAV/RPF headlines Done (`90bc65a`,
      `8cfc977`, see discrepancy above); population F11/F12/F16/F18 and
      navigation/RPF lows phrased as re-audit items, not asserted open.
- Marked old items STILL OPEN where verified untouched (item 7 script VM —
  HEAD `crates/gameplay/src/script.rs:1381-1385,1744` via `git grep HEAD`;
  item 12 vehicle — no merged fix since `b681aec`, `handling.rs`
  modified-uncommitted), and RESYNCED/PARTLY RESYNCED with fixing hashes for
  items 5, 6, 8, 9, 10, 11, 13, 14, 15, 16, 19. For each, the body was trimmed
  to the named remainder (original fixed findings removed from the open
  list), e.g. CSM-1–CSM-4, RAGE F1–F3, net F1 zombies, GPU detail/wrinkle in
  item 21 (former "only `u_surface_map`" claim superseded by
  `26d1d6d`/`ca9445e`). Item 6 keeps NET-AUTH-F1/F2 with backlog evidence
  `crates/net/src/auth.rs:247,285`, `crates/net/src/crypto.rs:27-31`,
  `auth.rs:106-143` (from `backlog-consolidated.md` Top 20; not re-proven
  line-by-line in this sync beyond the Top-20 listing).
- Item 17 (render residuals) gained a re-audit note only
  (`48ccce2`, `a7109ce` DrawRestore at `crates/render/src/rasterizer.rs:513`);
  its F-items were not individually re-judged.
- **Blocked section left byte-identical** — verified: `git diff` contains no
  Blocked/NG-word changes, and the section still starts at the expected
  heading with the `0x0FEFFFFF` evidence intact.

## `README.md`

- Controls: `F6` → `F3` cycle frame cap, added `F4` dead-zone cycle, removed
  the `M` hotkey claim. Evidence: `prologue/src/app.rs:1009-1019`
  (`0x72`=F3, `0x73`=F4, `0x74`=F5, `0x78`=F9); `git grep "0x4D"` in
  `prologue/src` returns nothing; mode is `last_mode`/preference
  (`app.rs` `mode_preference`/`game_mode`, HEAD grep).
- Build & Verify: added `cargo run --bin ferge-prologue` (+ `--forward`
  note: `--forward` at `prologue/src/main.rs:73`) and clarified `--bin ferge`
  is the root showcase. Bin evidence: `prologue/Cargo.toml:13-15`. Also added
  a `ferge-prologue` workspace note after the crate table.
- Point shadows: "(point lights cast no shadows)" replaced with cube shadows
  for the first casting point light. Evidence:
  `crates/render/src/gpu_deferred.rs:315` `u_point_shadow_cube`, `:876`
  `cast_shadows`, `:1731` cube bind (`git grep`).
- GL-context failure: "prints unavailable and returns" replaced with explicit
  `benchmark gpu` panics. Evidence: `src/bin/benchmark.rs:755-757`
  (`panic!("GPU benchmark was requested but … is unavailable…")`), default
  suite skip at `:760`.
- Production AEAD: "No production cipher is hand-rolled; a vetted library
  plugs into the seam" replaced with shipped RustCrypto constructors.
  Evidence: `crates/net/src/rustcrypto.rs:28,101`
  (`ChaCha20Poly1305Aead`, `X25519KeyExchange`), `:13` chacha import,
  `crates/net/src/secure.rs:31-34` `SecureSession`/`SecureSessionTable`,
  deps `crates/net/Cargo.toml:9-14`, test-only `TestAead` at
  `crates/net/src/session.rs:1240`.
- Crate responsibility lines refreshed for `ow-render` (CSM/point-cube/TAA/
  detail-wrinkle), `ow-audio` (stealing/occlusion/reverb/master bus),
  `ow-animation` (layered state machine/morphs), `ow-asset` (RAGE reader,
  bounded RPF), `ow-gameplay` (script VM), `ow-world` (hierarchical
  nav/portals), `ow-net` (AIMD, production AEAD, auth v2). Grounds: ROADMAP
  Done commits cited above plus `crates/audio/src/lib.rs:15-19` exports,
  `crates/world/src/navigation.rs:17,292` portals,
  `crates/gameplay/src/script.rs` HEAD `:1234` `ScriptVm`,
  `crates/net/src/transport.rs:10` AIMD.
- Subsystem 1 (RPF): throughput figures labeled historical 2026-12-07 values
  instead of current claims; subsystem 7 now names the script VM as well as
  fibers.
- Benchmark presentation: throughput numbers removed from the three mermaid
  node labels (RSC7 extractor, streamer, framebuffer) and a historical-figures
  notice added above the Visual Performance Benchmarks section. No new
  measurement is claimed; the side-by-side table values are covered by that
  notice rather than deleted.
- Tests: 1856 count now attributed to `556d0ed` (also in Build & Verify);
  "eight of nine" replaced with the verified shape — 11 `#[test]`s in
  `tests/rage_real_assets.rs` (lines 92–477, `git grep` on HEAD), asset tests
  skip-pass with explicit logging (`tests/rage_real_assets.rs:35-76`
  `SkipLog`). Audio/Navigation/Sessions/Deferred test bullets extended for
  master bus, portals/hierarchy, auth v2/AIMD, CSM/point-cube/TAA/detail maps.

## `BENCHMARKS.md`

- Added a historical-run notice after the Subject-A disclaimer: §1–§5 and §7
  figures are historical ( §7 = 2026-12-07), not re-measured at `8cfc977`,
  predate `48ccce2`/`03aae71`/`556d0ed`/`ca9445e`, and conflict between
  sections; no new measurements claimed.
- Deleted the two §4.1 Mat4/Transform "`< 1 ns/op`" rows (retracted in §7.1
  itself: "invalid (0 ms)") and replaced them with a retraction note citing
  the historical §7 values (5.87 / 18.11 ns/op) as historical.
- §7 retitled "Historical Release Run (2026-12-07) — not current at HEAD";
  "raw output of the current tree" wording removed; test-count pointer now
  gives the `556d0ed` attribution.
- GPU paragraph: "prints unavailable and returns" → explicit `benchmark gpu`
  panics (`src/bin/benchmark.rs:755-757`, default suite skips at `:760`);
  "point-light shadows are not [implemented]" → point cube shadows for the
  first casting point light (`gpu_deferred.rs:315,876,1731`). MAE/frame
  figures in that paragraph explicitly marked historical.

## `COMPARISON.md`

- §1 deps row: "1 (`parking_lot`) + std" replaced with the actual external
  set. Evidence: `crates/asset/Cargo.toml:9` `miniz_oxide`,
  `crates/platform/Cargo.toml:9-13` `parking_lot`/`crossbeam`/`winapi`,
  `crates/net/Cargo.toml:9-14` `chacha20poly1305`/`getrandom`/`hkdf`/`sha2`/
  `x25519-dalek` (all read; internal `ow-*` path deps excluded as stated).
- §1 functions row: "680+ public functions" dropped as a fixed figure
  (no stale replacement number stated; readers are pointed at
  `git grep -h "pub fn "` — a count taken during this sync was not frozen
  into the doc because it changes with every commit).
- §2 audio row + §3.7: occlusion, reverb zones, voice stealing and master
  bus now stated as implemented; radio corrected — the Prologue synthesizes a
  radio loop (`prologue/src/audio.rs:249` `radio_loop`, `:940-949`
  `start_radio`). Evidence: `crates/audio/src/lib.rs:15-19` exports
  (`MasterBus`, `occlusion_effect`, `ReverbZone`), commits `9bb46f7`
  (ROADMAP Done) / `6948a46`.
- §2 navigation row + §3.8: "not yet a polygon navmesh with off-mesh links"
  replaced with hierarchical grid + portals
  (`crates/world/src/navigation.rs:17` off-mesh doc, `:292` `add_portal`);
  the cell-layer (not baked-polygon) distinction is kept.
- §2 scripting row + §3.6: `ScriptVm` bytecode VM added alongside fibers
  (HEAD `crates/gameplay/src/script.rs:1234` `pub struct ScriptVm` via
  `git grep HEAD`; working-tree line is 1251 because `script.rs` is
  modified-uncommitted — HEAD numbering used deliberately).
- §2 networking row + §3.9: production ChaCha20-Poly1305/X25519 stated
  (`secure.rs:31-34`, `rustcrypto.rs:28,101`), auth v2 and AIMD added
  (`crates/net/src/transport.rs:10`); "tests use an insecure implementation"
  narrowed to the test-only `TestAead` (`session.rs:1240`).
- §2 rendering row: cascaded shadows, spot/point-cube shadows, TAA and
  detail/wrinkle maps added (evidence as in README point-shadow item plus
  `556d0ed`/`ca9445e` in the log; cascade wiring also at
  `prologue/src/render.rs` `with_cascades` lineage — not re-grepped this sync).
- §4 runtime line now distinguishes `ferge` showcase from `ferge-prologue`
  (`prologue/Cargo.toml:13-15`).

## Could not verify / left untouched

- **No test suite or benchmark was run.** The 1856 figure is carried only as
  the `556d0ed` measurement (`19d622c`); `#[test]` counts seen during the sync
  were not converted into passing counts anywhere.
- **Chart SVGs** under `docs/charts/` still embed the historical numbers.
  They are outside this sync's ownership; the prose in README/BENCHMARKS now
  labels those figures historical, but the SVG internals were not edited.
- **Arabic translations** (`docs/readme/README_ar.md`, `BENCHMARKS_ar.md`,
  `COMPARISON_ar.md`, …) are outside ownership and still carry the old claims
  (e.g. the COMPARISON_ar deps row) — flagged here for their owner.
- **`docs/reviews/performance.md` / `render-parity.md` superseded-snapshot
  banners** suggested in `doc-drift.md` rows 15–16 are in files outside this
  ownership and were not pre-empted, beyond pruning the ROADMAP queue items
  that referenced them as current (Next item 16 now says re-audit).
- **`docs/agent-dispatch.md` OpenCode-runtime section** (`doc-drift.md` row
  17) is outside ownership and was not touched; ROADMAP In flight records
  only that `docs/agent-dispatch.md` is modified-uncommitted and `.opencode/`
  untracked.
- **Modified-uncommitted diffs** (`gta.rs`, `ptfx.rs`, `handling.rs`,
  `script.rs`, `prologue/src/render.rs`) were not reviewed line-by-line;
  HEAD (committed) line numbers are cited for `script.rs` VM evidence, and
  water/render items say "re-audit against merged HEAD" accordingly.
- **QA remainders phrased as "re-audit"** (CSM lows, state-machine/ped lows,
  camera C09–C18, master-bus/audio lows, terrain-integration, render-final
  F-items, population/navigation/RPF lows, `qa-ycd.md` remainder) were not
  individually re-proven open or fixed in this sync; they are queued as
  re-audit work against the named fixing commits rather than asserted as
  open defects. Items asserted still-open are only those rechecked against
  HEAD code above (async streamer, post-parity, inventory/HUD residuals,
  script VM HEAD lines, vehicle v2 untouched-at-HEAD).
- **NET-AUTH-F1/F2 line evidence** is carried from
  `backlog-consolidated.md` Top 20 (`auth.rs:247,285`, `crypto.rs:27-31`,
  `auth.rs:106-143`); the auth files were not re-read line-by-line here.
- **Model-variant availability** could not be verified from any tracked
  config (none exists in-tree); the ROADMAP bullet is date-stamped session
  history only.
- Working-tree churn from concurrent owners continued during the sync
  (diffstats for their files changed between reads); all "modified" claims
  in ROADMAP/In flight refer to the file set at HEAD `8cfc977` as listed,
  not to stable diff contents.

## Verification performed after editing

- `git status --short` / `git diff --stat`: this sync touched only
  `README.md`, `BENCHMARKS.md`, `COMPARISON.md`, `docs/ROADMAP.md` and added
  this report; all other modified/untracked entries pre-date the sync
  (other owners' work).
- Grep of the edited docs for the stale strings (`F6` cycle frame cap,
  "point lights cast no shadows", "point-light shadows are not",
  "prints unavailable", "No production cipher", "remain unimplemented",
  "not yet a polygon", "680+", "1 (`parking_lot`) + std", "eight of nine"):
  no matches remain in README/BENCHMARKS/COMPARISON. (BENCHMARKS retains the
  quoted `< 1 ns/op` only inside the retraction note.)
- ROADMAP Blocked section: no diff hunks touch it; NG/`0x0FEFFFFF` evidence
  intact.
- ROADMAP Next numbering read back as a sequential 1–21 list with Blocked
  following item 21.
- `git log --oneline 90fcf58..HEAD | Measure-Object -Line` = 52, matching
  the baseline statement; untracked `qa-*.md` count = 27, matching In flight.
