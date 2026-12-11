# README sync — HEAD `2209574` (2026-12-11)

Documenter sync by the Ferge swarm. Exclusive ownership honoured: only
`README.md` and this report (`docs/reviews/readme-sync.md`) were written by
this sync. No source, Cargo file, other doc, `BENCHMARKS.md`, `COMPARISON.md`
or chart was edited. No mutating git command and no deletion were performed.

Status at sync start: clean tree at HEAD `2209574`
(`fix(asset): validate buffer 0 against the BIN chunk actually present`).
During the sync, concurrent owners modified `prologue/src/assets.rs` and
`prologue/src/render.rs` and added untracked review files; those diffs are
not this sync's and were not touched (`git status --short` at report time:
`M README.md`, `M prologue/src/assets.rs`, `M prologue/src/render.rs`, plus
other owners' untracked review reports).

Method: read `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`,
`docs/reviews/roadmap-sync-2.md` and `docs/reviews/doc-drift.md`; refreshed
the crate lines, Tests bullets and feature list from ROADMAP's Done section
(up to `8285ef5`) and verified every post-roadmap claim added for
`d0dc81e`..`2209574` directly against code at HEAD with targeted greps/reads
and `git show --stat` per commit. `cargo test --workspace -- --list` was run
once (see Test count below); no full test suite and no benchmark was run by
this sync.

## Files changed

- `README.md` — crate-responsibility table, Build & Verify note, Controls
  paragraph, Tests header/bullets, and the numbered feature list (items
  1–3, 5–9, 12, 14–16, 19 refreshed; new item 20 for Input). Benchmark
  figures, charts and the historical-run disclaimers were not changed.
- `docs/reviews/readme-sync.md` — this report (new file).

## Test count

- Kept **1856** as the last measured full-suite count at `556d0ed`
  (ROADMAP Session baseline; `19d622c`). README now also states, in the
  permitted form only, "The full suite currently passes; no newer passing
  count is claimed here." That green claim is the leader-run result stated
  in the tasking (52 test binaries ok, 0 failed) — it is not a count from
  this sync and is not presented as one.
- Measurement actually performed here: `cargo test --workspace -- --list`
  listed **2289** test entries at HEAD `2209574`; independently,
  `git grep -h "#[test]" -- "*.rs"` counts 2285 attributes and
  `#[ignore` counts 8. These are *listed/attribute* counts, not passing
  counts, so neither was put into README as a passing figure.

## Corrections, with evidence

### Crate-responsibility lines (`README.md` Crates table)

- `ow-math`: added matrix `inverse` and quaternion `from_euler`/`to_euler`
  (`ee7b138`, `88a10d6`). Evidence: `crates/math/src/mat.rs:163`
  (`inverse`), `crates/math/src/quat.rs:25,51` (euler pair), ROADMAP Done
  "Math/platform additions/fixes".
- `ow-input`: replaced the one-line "deadzone mapping & actions" with edge
  detection, accumulated mouse delta, cross-device bindings, radial dead
  zone, focus-loss release, axis cancellation, analog bindings/modifiers/
  device scoping/public feed API, rebinding with conflict handling, opt-in
  sub-frame tap latching and modifier-chord taps (`57828b0`, `5688c3a`,
  `c8ceefa`, `596775a`, `a2d57a3`, `36f5576`). Evidence: commit subjects/
  stats for each hash; `crates/input/src/input_system.rs:52`
  (`set_latch_sub_frame_taps`), `crates/input/src/action.rs:591`
  (`rebind_action`), `:707` (`binding_overrides`, the INI-persistence seam).
- `ow-render`: added orthographic cascade fitting, edge-aware SSAO wording,
  parallel software rasterizer and the GL top-left fill rule (`48ccce2`,
  `a797657`, `8dd98aa`, `45e3984`). Evidence: `crates/render/src/
  shadow_map.rs:509` (`fit_cascades_orthographic`), `deferred.rs:4246`
  ("edge-aware AO"), `rasterizer.rs:1448-1476` and `deferred.rs:2336-2364`
  (top-left fill rule, landed in `8dd98aa`/`45e3984`).
- `ow-audio`: added Doppler explicitly and non-finite play-position
  rejection (`9bb46f7`, `6948a46`, `0102509`). Evidence: ROADMAP Done
  Audio bullet; `git show --stat 0102509` (`audio_system.rs`, `master_bus.rs`).
- `ow-asset`: added GLB buffer-0-vs-BIN-chunk validation (`2209574`),
  hostile-input hardening (`eb95f91`), bounded inflate / encrypted-entry
  rejection / NG-encryption reporting, buffered I/O and RPF resync
  (`ddcf60b`, `8cfc977`, `00d419b`, `eff3218`), BC1/BC2/BC3/BC7 textures,
  vehicle/ped assembly with GLB export, PTFX decoding, `.ycd` header
  parser, and the condvar async streamer with concurrent shutdown
  (`640c795`). Evidence: `crates/asset/src/loader.rs:480-489`
  (`available = buffer.byte_length.max(binary_len)` for uri-less buffer 0;
  the Mixamo short-declared-length case is named in the comment),
  `crates/asset/src/lib.rs:14-29,53-88` (module surface), `async_streamer.rs`
  module doc (condvar shutdown) and `:340-347` (read panic recovered as an
  `Err` completion). No claim is made about glTF `byteStride` handling,
  which ROADMAP still lists as open (Next item 5 at `8285ef5`).
- `ow-gameplay`: added gear-aware drive / implicit wheel spin / capped
  suspension (`211a54a`), retained VM waits, exact int/float comparisons
  and validated snapshots (`9f982ad`), behavior trees, grid A*, cloth/rope
  and versioned save slots (`9f3579b`). Evidence: commit subjects/stats;
  ROADMAP Done paragraphs for Animation/Simulation/Post-`8cfc977` waves.
  Wording stays at the headline level: ROADMAP Next item 6 records VM
  wait *residuals* (restore into a live fiber, `run()` honouring waits),
  so README does not claim every wait path is closed.
- `ow-world`: added camera-first eviction/deterministic load order
  (`41aefc3`), orbit-rig pivot-inside-collider exit (`71c2e26`), and
  lane/car-following traffic with ped avoidance and intersection
  reservations (`4931779`). Evidence: `crates/world/src/camera.rs` diff in
  `71c2e26`; `crates/world/src/population.rs:3-4,60` (lane/car-following,
  ped-avoidance distance).
- `ow-net`: added persistable shared TOFU pins with atomic first-use pin
  decision (`8fd3f5b`, `245d128`) and non-minimal varint rejection
  (`8285ef5`). Evidence: `crates/net/src/auth.rs:229-249`
  (`check_and_store` under one lock), `:251-269` (persisted pin form;
  corrupt pins fail closed), `crates/platform/src/settings.rs:96-99,283-290`
  (opaque pin text encoded losslessly).
- `ow-platform`: added panic-safe `parallel_for` (`12e291d`, `e710259`),
  atomic settings writes, frame pacing and XInput. Evidence: commit
  subjects; ROADMAP Done math/platform lines.

### Build & Verify and Controls

- `ferge-prologue` run line: now states GPU deferred is the default and
  that the forward path needs the cargo separator `` `-- --forward` ``.
  Evidence: `prologue/src/main.rs:86-87` (`--gpu-deferred`/`--forward`
  set `gpu_deferred`), `prologue/src/app.rs:84` (`gpu_deferred: true`
  default), bin at `prologue/Cargo.toml:13-15` (unchanged, existing
  README ref verified). The `ferge` showcase and `benchmark` bin commands
  were checked to exist (`src/main.rs`, `src/bin/benchmark.rs`) and left
  as they were.
- Controls paragraph: line ref updated `prologue/src/app.rs:1009-1019` →
  `:1009-1045`. Evidence: `handle_hotkeys` doc at `app.rs:1009-1011` and
  key reads at `:1016-1019` (`0x72`=F3 cap, `0x73`=F4 dead zone,
  `0x74`=F5 save, `0x78`=F9 load) with edge bookkeeping through `:1045`.
  Still-accurate claims re-verified, not re-edited in substance: no `0x4D`
  (M) binding anywhere in `prologue/src` (grep: no matches), Story/Sandbox
  is the `last_mode` settings preference (`app.rs:1054,1090,1487`).
- **False claim removed:** "Progress is autosaved on exit." Code states the
  opposite for settings (`app.rs:383-386`: persisted where they change,
  not on exit, with the reason given in the comment), and no autosave
  exists anywhere in `prologue/src` (grep `autosav`: only the old README
  line matched). Replaced with the verified behaviour: settings persist
  where they change; F5 writes the active per-mode quick-save slot
  (`app.rs:1048-1052`, `quick_save` → `write_slot`).

### Tests bullets

- Header: kept the 1856-at-`556d0ed` wording verbatim and appended only
  "The full suite currently passes; no newer passing count is claimed
  here." (leader-run state, per tasking).
- World & Simulation: camera-first eviction/deterministic load (`41aefc3`),
  pivot-inside-collider exit (`71c2e26`), gear-aware transmission /
  implicit wheel spin / capped suspension (`211a54a`), VM wait retention,
  exact comparisons and snapshot validation (`9f982ad`).
- Asset & Archive Pipeline: bounded binary inflate + TOC extent validation
  + encrypted rejection (`8cfc977`), NG reporting + scan skip (`00d419b`),
  RPF resync/backslash edges (`eff3218`), GLB short-declared-length case
  (`2209574`, `loader.rs:480-489`), hostile-input hardening (`eb95f91`),
  `.ycd` count-mismatch (`70e8920`), PTFX anchored-scalar demotion
  (`12a17d9`), GTA assembly fuzz pin (`a344530`), async streamer concurrent
  shutdown/panic-safe workers (`640c795`; `async_streamer.rs:338-347`).
- Render & Texture Streamer: top-left fill-rule shared-edge ownership in
  the parallel rasterizer (`8dd98aa`) and software G-buffer (`45e3984`;
  `rasterizer.rs:1448ff`, `deferred.rs:2336ff`), projection-overflow
  rejection (`55f559e`), exact non-pow2 texels / GPU-mirrored bloom /
  alpha-preserving post (`96558ca`), orthographic cascade fitting
  (`a797657`), cascade/copy uniform audits (`88d23a7`).
- Audio: fresh occlusion rays with finite listener (`5043b29`, prologue
  audio), non-finite play-position rejection (`0102509`), radio-flag
  reconciliation (`82ff5f6`).
- Navigation & Effects: scratch generation restore, NaN-endpoint guards,
  checked grid sizing (`90bc65a`); camera-facing particle billboards
  (`e061616`) and stable back-to-front prologue quad ordering (`19b7b61`).
- Sessions & AEAD: persistable TOFU pins + reportable HELLO failures
  (`8fd3f5b`), atomic first-use pin + lossless persistence (`245d128`;
  `auth.rs:239-249`, `settings.rs:283-290,1021-1044` corrupt-pin tests),
  non-minimal varint rejection (`8285ef5`).
- **New Input bullet** (there was none): edges/mouse delta, cross-device
  bindings, radial dead zone, focus loss, axis cancellation, analog/
  modifier/device-scoped bindings, rebinding + INI persistence, sub-frame
  tap latching, modifier-chord taps, one-shot tap release
  (`57828b0`, `5688c3a`, `c8ceefa`, `596775a`, `a2d57a3`, `36f5576`), plus
  prologue pad-merge sanitisation (`8b31fe9`).
- UI layer: exact HUD star clipping (`8cc115c`) and minimap blips fed from
  the live mission (`4f9eaed`; `prologue/src/app.rs:783-785` builds
  `mission_blips(...)`, `:1192` defines it, tests at `:2117,2206`).
- Deferred Rendering: top-left fill-rule G-buffer ownership (`45e3984`),
  orthographic cascade fitting (`a797657`), exact non-pow2 texel mapping
  (`96558ca`).
- Native Runtime: lossless persisted-pin handling in settings (`245d128`)
  and bounded prologue CLI dimensions (`a7fba75`; `prologue/src/main.rs:
  139-145` caps `--width`/`--height` at `MAX_WINDOW_DIM`).

### Feature list (RAGE-Equivalent Subsystems)

- Item 1 (RPF/streamer): bounded inflate/TOC-extent + NG reporting
  (`8cfc977`, `00d419b`), buffered I/O + hashed lookup (`90fcf58`), reader
  resync (`eff3218`), GLB buffer-0 validation (`2209574`), condvar streamer
  (`640c795`). The historical throughput parenthetical (240.5 MB/s,
  83,428 FPS) is byte-preserved — benchmark figures are another owner's.
- Item 2 (streaming): camera-first eviction + deterministic load order
  (`41aefc3`).
- Item 3 (vehicles): gear-aware drive / implicit wheel spin / capped
  suspension (`211a54a`, `crates/gameplay/src/handling.rs`).
- Item 5 (orbit camera): pivot-inside-collider padded exit (`71c2e26`).
- Item 6 (traffic): lane-keeping/car-following, ped avoidance,
  intersection reservations (`4931779`, fixes `61b265c`).
- Item 7 (script VM): waits retained across handoff, exact int/float
  comparisons, validated snapshots (`9f982ad`) — headline wording only;
  see the residual caveat under `ow-gameplay` above.
- Item 8 (audio): Doppler, occlusion, reverb zones/voice stealing, buses
  and master bus EQ/compressor/limiter (`9bb46f7`, `6948a46`, `bbbe58e`,
  `a1ff76f`), non-finite position rejection (`0102509`), radio-flag
  reconciliation (`82ff5f6`). The `waveOut` backend sentence is unchanged.
- Item 9 (navigation): hierarchical A*/portals/smoothing (`37fd6fc`) plus
  scratch generation restore, NaN guards, checked grid sizing (`90bc65a`).
- Item 12 (jobs): panic-safe `parallel_for` (`ee7b138`, `12e291d`,
  `e710259`).
- Item 14 (transport): AIMD + SACK fast retransmit + pacing (`d459d81`;
  `crates/net/src/transport.rs:10-12,372,611`), fail-closed seq/crypto
  (`b886f03`), sequence latch only when needed (`3d6a0a0`), non-minimal
  varint rejection (`8285ef5`).
- Item 15 (sessions/AEAD): zombie-session rejection (`52873b8`),
  persistable TOFU pins (`8fd3f5b`), atomic first-use pin + lossless
  persistence (`245d128`). Existing `secure.rs:31-34` ref re-verified
  (type aliases at `crates/net/src/secure.rs:31,34`).
- Item 16 (deferred): cascades wired into the GPU path (`556d0ed`) with
  orthographic fitting (`a797657`); line ref `gpu_deferred.rs:315` →
  `:334` (sampler declaration now at `crates/render/src/gpu_deferred.rs:
  334`; cube bound as `GL_TEXTURE_CUBE_MAP` at `:1768`); top-left fill
  rule (`8dd98aa`, `45e3984`); exact non-pow2 texel / GPU-mirrored bloom /
  alpha-preserving post (`96558ca`); GPU path draws through the default
  VAO rather than binding its own (`dd211c2`; `gpu_deferred.rs:16-19`
  module doc, diff removes the owned VAO). Wording deliberately does
  **not** claim a complete GL caller-state restore: the surviving guard
  restores cull state, and ROADMAP Next item 4 (at `8285ef5`) still lists
  the broader restore as incomplete — `dd211c2`'s diff was read and does
  not broaden the saved-state set beyond dropping the VAO swap. MAE
  figures (0.0065 / 0.02) and the `benchmark gpu` panic ref
  (`src/bin/benchmark.rs:755-757`, re-read: panic at `:757` inside the
  `unavailable` closure, explicit-filter logic at `:108-115`) are
  unchanged.
- Item 19 (UI): minimap blips now fed from the live mission (`4f9eaed`);
  the "specialised immediate drawing" wording is kept because only the
  blip *feed* changed (`app.rs:783-785,1192`), not the drawing path.
  No claim is added about wanted-star fractional values or headshot hit
  markers, which ROADMAP Next item 10 still records as production-feed
  residuals at `8285ef5`.
- **New item 20 (Input, Rebinding & Tap Latching)** holding the input
  hashes above. Appended at the end so items 1–19 keep their numbers.

## Left untouched, and why

- **All benchmark figures and charts** (README Visual Performance /
  Side-by-Side sections, item 1's historical parenthetical, item 16's MAE
  values, `BENCHMARKS.md`, `docs/charts/*`): another owner's per tasking.
  No figure was re-measured, deleted or "refreshed"; the existing
  historical-run disclaimers stay.
- **`COMPARISON.md`, `docs/ROADMAP.md`, all source and Cargo files:** outside
  this sync's ownership. Note ROADMAP's Done/Session-baseline still stop
  at `8285ef5`; the post-roadmap commits cited above (`4f9eaed`, `71c2e26`,
  `245d128`, `dd211c2`, `8dd98aa`, `45e3984`, `88d23a7`, `8b31fe9`,
  `a7fba75`, `7e61973`, `2209574`, etc.) were verified directly against
  code/commit stats instead, and ROADMAP itself was not edited to match.
- **Test-count number:** kept at the measured 1856 (`556d0ed`); the
  2289-entry list count from `-- --list` is an inventory figure, not a
  passing count (see Test count above).
- "`(0 warnings)`" comments in Build & Verify: bin names/flags were
  verified against `Cargo.toml`/`main.rs`/`benchmark.rs`, but warning
  counts were not re-measured (no build/clippy run by this sync; the
  tree was also under concurrent edits), so those inherited comments
  were neither endorsed nor altered.
- Crate rows `ow-core`, `ow-memory`, `ow-ecs`, `ow-physics`,
  `ow-animation` and feature items 4, 10, 11, 13, 17, 18: re-read against
  ROADMAP Done; their one-line claims already match Done (e.g. animation
  layered masks/IK/morphs, physics GJK/EPA + cloth/rope) and no post-
  `8285ef5` commit changes them, so they were left byte-identical rather
  than churned.
- The mermaid pipeline diagram, Engine Architecture box, Legal notice and
  GTA/Blender sections: outside the mandated refresh areas and verified
  consistent where they touch the edited claims (e.g. `rage_real_assets`
  "11 tests" note and `prologue_scan` skip wording already match
  `tests/rage_real_assets.rs` / `tests/prologue_scan.rs` behaviour
  described in the count note; not re-edited).

## Verification performed

- Hash audit: all 59 unique backticked 7-hex hashes in the edited README
  resolve via `git rev-parse --verify` (0 unresolved); each newly cited
  hash was additionally checked with `git show --stat`/`git log` subject
  against the claim it now supports.
- Line-ref audit: the four file:line refs in README were re-read at HEAD —
  `prologue/Cargo.toml:13-15` (bin, unchanged), `app.rs` controls (above),
  `crates/net/src/secure.rs:31-34` (unchanged), `gpu_deferred.rs:315`
  corrected to `:334`, `benchmark.rs:755-757` still exact.
- Controls grep: `0x72/0x73/0x74/0x78` in `prologue/src/app.rs:1016-1019`;
  `0x4D` absent from `prologue/src`; `autosav` matches only the removed
  README sentence.
- `git diff --stat -- README.md` on this sync's side touches only
  `README.md`; other modified/untracked entries at report time belong to
  concurrent owners (listed at the top) and were not touched.
- Markdown sanity: feature list still numbers 1–20 sequentially; crate
  table rows intact; no benchmark number string changed (verified by
  reading the item 1/16 diff hunks).
