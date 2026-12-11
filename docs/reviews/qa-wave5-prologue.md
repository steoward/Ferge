# QA wave-5 (prologue) — review of `85babc0..00d419b`

Read-only review at task baseline HEAD `00d419b`. This report is the only
file written. Line references are to the committed tree at `00d419b`
(verified with `git show HEAD:<path>` where the working tree was being
edited concurrently by other agents — see External failures).

## Scope and method

Source range: `git log --oneline 85babc0..HEAD` (7 commits). Commits that
touch `prologue/` (in scope) plus the tasked world deep-dive:

| Commit | Subject (short) | Files | Disposition |
|---|---|---|---|
| `82ff5f6` | fix(audio): reconcile the radio flag with the live voice table | `crates/audio/src/audio_system.rs`, `prologue/src/audio.rs` | **In scope (prologue)** — reviewed |
| `52ac738` | fix(world): sanitize time, weather and orbit-camera inputs | `crates/world/src/camera.rs`, `crates/world/src/environment.rs` | **Tasked deep-dive** — reviewed |
| `8cc115c` | fix(prologue-hud): exact star clipping, one finite policy and allocation reuse | `prologue/src/hud.rs` | **In scope (prologue)** — deep-dived |
| `00d419b` | fix(asset): report NG encryption for ciphertext archives and skip them in the scan | `crates/asset/src/rpf.rs`, `tests/prologue_scan.rs` | Out of scope: no `prologue/` or `docs/` path (`tests/` is not `prologue/`) |
| `98b959d` | asset-tool GTA XML converter | `crates/asset/src/bin/convert_gta_xml.rs` | Out of scope |
| `b675a5c` | render unprojection / w=0 / tangent scratch | `crates/render/src/*` | Out of scope |
| `8fd3f5b` | feat(net): persistable TOFU pins, reportable HELLO failures | `crates/net/src/*`, `crates/platform/src/settings.rs` | Out of scope as code; used only as superseding evidence for ROADMAP staleness |

Docs commits in `85babc0..HEAD`: **none** (verified with
`git log --name-only 85babc0..HEAD`). Pure-docs claims checking therefore
falls to the documentation-state audit below, which also covers the docs
sync commit `3957221` that landed just after the ROADMAP baseline hash.

Every finding gives `file:line`, severity, concrete evidence (failing
input / wrong invariant / regression risk) and a minimal fix.

## Test evidence (targeted runs only)

| Run | Result |
|---|---|
| `cargo test -p ferge-prologue --lib hud::` | **43 passed, 0 failed** (output: `test result: ok. 43 passed`) |
| `cargo test -p ow-world --lib -- camera environment` | **21 passed, 0 failed** (exit 0; 10 camera + 8 environment + 3 streaming tests matched the filters) |
| `cargo test -p ow-audio --lib -- is_sound_playing` | **2 passed, 0 failed** (exit 0) |
| `cargo test -p ferge-prologue --lib -- radio` | **Blocked — external failure** (see below); not a HEAD result |

No workspace-wide suite was run (per task scope). The 1856-test figure in
the docs is therefore **not** re-verified here.

### External failures (not HEAD defects)

1. **Concurrent swarm edits in the shared tree.** During this review
   other agents committed `8285ef5` (net varint, out of scope; HEAD
   advanced `00d419b` → `8285ef5`) and left uncommitted edits in
   `prologue/src/app.rs`, `prologue/src/mission.rs` and `docs/ROADMAP.md`.
   The `ferge-prologue` radio-filter run failed to compile against that
   *working tree* with `error[E0425]: cannot find function
   minimap_anchor / mission_blips` at working-tree `prologue/src/app.rs:775-776`.
   Verified absent at HEAD: `git show HEAD:prologue/src/app.rs` contains
   neither symbol and still has `blips: &[]` at line 866. The prologue
   radio tests added by `82ff5f6` were therefore **not executed** in this
   review; the underlying `ow-audio` tests passed (above). The earlier
   `hud::` run (43 passed) completed before the `app.rs` edit landed.
2. Cargo artifact/package-cache lock waits from parallel builds were
   observed; all targeted runs that completed did so with exit 0
   (the first `hud::` invocation's wrapper reported exit 1 from the
   PowerShell pipeline despite the `43 passed; 0 failed` result line).

## Findings

Counts: **Critical 0 · High 0 · Medium 3 · Low 9 · Info 2** (Medium
includes the documentation finding D-01).

### Medium

#### M-01 — "Steady HUD allocates nothing per frame" is false; command-buffer text still clones every frame
- Where: `prologue/src/hud.rs:3-7` (new claim in `8cc115c`),
  `prologue/src/hud.rs:1302-1316`, `prologue/src/hud.rs:1355-1365`;
  evidence in `prologue/src/ui.rs:605-610`, `prologue/src/ui.rs:891-896`,
  `prologue/src/ui.rs:903-911`, `prologue/src/ui.rs:2583-2590`.
- Evidence: `8cc115c` correctly stops building fresh panel `String`s
  (`fill_panels`, `prologue/src/hud.rs:1303-1316`) and the retained trees
  are cached. But every frame still runs `layout_trees_into` →
  `place()`, which for each `Widget::Label` pushes
  `UiCommand::Text { text: text.clone(), .. }` (`prologue/src/ui.rs:891-892`;
  `UiCommand::Text` owns a `String`, `prologue/src/ui.rs:605-610`) and for
  each `Paragraph` allocates a fresh `Vec<String>` via
  `wrap_text(...) -> Vec<String>` (`prologue/src/ui.rs:90`,
  `prologue/src/ui.rs:905`). `commands.clear()` at
  `prologue/src/ui.rs:2584` drops those owned strings each frame, so a
  cache-hit frame still heap-allocates per non-empty label (~8 labels in
  `hud_trees_for_viewport`, `prologue/src/ui.rs:2381-2492`) plus paragraph
  lines. The added test (`prologue/src/hud.rs:3075-3113`) only proves the
  panel strings keep capacity; it cannot detect the command clones.
  The pre-commit doc honestly caveated panel-string allocation; the new
  text ("so a steady HUD allocates nothing per frame",
  `prologue/src/hud.rs:5-7`) overclaims.
- Regression risk: none functionally (output identical), but the perf
  claim that names the commit ("allocation reuse") will mislead future
  perf work and benchmarking (cf. BENCHMARKS claims audited elsewhere).
- Minimal fix: either (a) correct the module doc to "panel strings are
  reused; retained command text is still cloned per layout", or
  (b) make `UiCommand::Text/TextRight/TextCentered` borrow
  (`Cow<'_, str>` with a lifetime on the command buffer) — larger change.

#### M-02 — Orbit camera pulled *inside* geometry when the pivot starts inside a collider (`52ac738`)
- Where: `crates/world/src/camera.rs:376-378` (`Some(tmin.max(0.0))`),
  consumed at `crates/world/src/camera.rs:211-218`.
- Evidence: the old slab code returned the box *exit* distance when the
  origin was inside (`Some(if tmin < 0.0 { tmax } else { tmin })`), i.e.
  the camera sat at the far face — outside the box. The new code returns
  entry `0`, so `resolve_collision_distance` clamps to `min_distance`.
  Concrete input (the commit's own test shape,
  `crates/world/src/camera.rs:423-436`): pivot at origin inside
  `AABB[-2..2]³`, `target_distance=6`, `min_distance=0.8` → resolves to
  `0.8`, which is still *inside* the box along the ray. For any collider
  thicker than `min_distance` that contains the pivot (e.g. the player
  backed into a trigger/solid volume), the camera now remains embedded in
  geometry for as long as the pivot stays inside, directly contradicting
  the documented invariant ("ensuring the camera remains strictly
  outside geometric boundaries", `COMPARISON.md:86`).
- Regression risk: latent — no in-tree production caller passes a
  pivot-containing collider (showcase wall is behind the pivot,
  `src/main.rs:213-214`; `tests/world_and_simulation_tests.rs:204-207`
  likewise), but this is a library-semantics change from "exit face" to
  "pull to minimum" made under a sanitisation commit subject.
- Minimal fix: restore exit-distance semantics when the origin is inside
  (`tmin < 0.0 < tmax` → return `tmax`, still capped by the caller), or
  explicitly document/test the pull-in choice and adjust the
  "strictly outside" claim.

#### D-01 — Living ROADMAP baseline is wholly stale: still claims HEAD `8cfc977`, 38 commits behind
- Where: `docs/ROADMAP.md:164-182`, `docs/ROADMAP.md:184-217`,
  `docs/ROADMAP.md:225-399`; secondarily `README.md:177`, `README.md:206-208`.
- Evidence: `docs/ROADMAP.md:164` reads "Post-`556d0ed` wave to HEAD
  (`19d622c`..`8cfc977`)"; `:207-209` claims HEAD `8cfc977` and a
  "52-commit range" for `90fcf58..HEAD`. At task HEAD `00d419b`,
  `git log --oneline 8cfc977..HEAD` is **38 commits** and
  `90fcf58..HEAD` is **90 commits**. Every "Next (ranked)" item was
  "re-audited 2026-12-10 against HEAD `8cfc977`" (`docs/ROADMAP.md:225`)
  and several High headlines have since merged (full claim-by-claim
  table below). Because the Next list is the planning queue, stale
  "still open High" items (async streamer, post-stack parity, Script-VM,
  vehicle v2, water) misdirect the next wave.
- Minimal fix: re-sync ROADMAP to `00d419b` (add the `8cfc977..00d419b`
  Done bullet, rewrite In flight from a fresh `git status`, re-audit or
  retire Next items 1, 2, 5–10, 12–21 as mapped below, and record that
  no new full-suite count was measured).

### Low

#### L-01 — Finite policy not applied to speed/status/time text in the touched draw paths
- Where: `prologue/src/hud.rs:1724-1726`, `prologue/src/hud.rs:1736-1742`,
  `prologue/src/hud.rs:1868-1877`, `prologue/src/hud.rs:226-231`
  (vs the policy doc at `prologue/src/hud.rs:257-269`).
- Evidence: `draw_speedo` computes
  `(h.speed_kmh / 240.0).clamp(0.0, 1.0)` — `f32::clamp` returns NaN for
  NaN input, so `speed_kmh = NaN` yields a NaN gauge sweep and needle
  (GL vertices discarded; text casts NaN→0). `draw_status` formats
  `h.fps` with `{:.0}` unguarded (`fps = NaN` → literally "NaN FPS").
  `write_time` does `secs.max(0.0) as u32`: `elapsed = +∞` saturates to
  `u32::MAX`, printing `71582788:15` (11 glyphs, overflows the status
  line). `8cc115c` rewrote exactly these paths for buffer reuse
  without sanitising the inputs, under a commit titled "one finite
  policy". Cosmetic only — no panic (clamp bounds are constants; casts
  saturate).
- Minimal fix: `let frac = sanitize_unit(h.speed_kmh / 240.0)` for the
  gauge; guard `fps` with `finite_or`-style `0.0` fallback; in
  `write_time`, treat non-finite `secs` as `0.0`.

#### L-02 — Geometry extents still leak ±∞ under the "one finite policy"
- Where: `prologue/src/hud.rs:570-572` (`hit_marker_segments`:
  `gap.max(0.0)`, `len.max(0.0)`), `prologue/src/hud.rs:983-984`
  (`RingArc::from_top` radii), `prologue/src/hud.rs:1073-1074`
  (`AmmoGauge::bar` w/h).
- Evidence: `sanitize_unit` is applied to all *fractions*, but extents
  use only `.max(0.0)`: `f32::max(∞, 0.0) = ∞`, so e.g.
  `hit_marker_segments(0.0, 0.0, f32::INFINITY, 1.0)` returns segments
  at ±∞ instead of finite values (NaN does collapse to 0 via `max`).
  Unreachable from the HUD draw path today (callers pass
  `crosshair_gap`, which is finite-guarded at
  `prologue/src/hud.rs:1426-1433`, and `tick_len`, `prologue/src/hud.rs:466-472`),
  so this is policy-completeness, not a live visual bug.
- Minimal fix: add `fn finite_extent(v: f32) -> f32` (non-finite → 0,
  else `max(0.0)`) — the same shape as `sanitize_extent`
  (`prologue/src/hud.rs:804-810`) — and use it in the three places.

#### L-03 — `reuse_optional_string` drops the allocation it promises to keep
- Where: `prologue/src/hud.rs:1294-1300` vs doc at
  `prologue/src/hud.rs:1302-1303`.
- Evidence: `None => *slot = None` frees the `objective_sub` buffer.
  Sequence `Some(..) → None → Some(..)` (objective subtitle toggling at a
  checkpoint boundary) allocates a fresh `String` on the next `Some`,
  contradicting `fill_panels`' "no allocation once the buffers fit".
  One allocation per toggle (not per frame unless the caller flickers),
  hence Low.
- Minimal fix: keep the spare allocation in a thread-local scratch
  `Option<String>` outside `HudPanels` and move it back on `Some`
  (using `Some("")` in panels would wrongly render an empty paragraph
  spacer, `prologue/src/ui.rs:2398-2405`).

#### L-04 — Camera `rotate` can store NaN yaw on overflow (`52ac738`)
- Where: `crates/world/src/camera.rs:113-124` (line 121).
- Evidence: `self.yaw = (yaw + delta_yaw).rem_euclid(TAU)` with finite
  but huge operands, e.g. pub field `yaw = 3e38` and
  `rotate(3e38, 0.0)`: the sum overflows to `+∞` and
  `∞.rem_euclid(TAU)` is NaN. `effective_yaw`
  (`crates/world/src/camera.rs:127-133`) masks it in all internal math
  and the next `rotate` self-heals via `finite_or`, but the public
  invariant "yaw is finite/bounded" the commit set out to establish is
  violated between calls. The added test only covers `1e7`
  (`crates/world/src/camera.rs:394-396`).
- Minimal fix: wrap operands separately,
  `(yaw.rem_euclid(TAU) + delta_yaw.rem_euclid(TAU)).rem_euclid(TAU)`,
  or fall back to `0.0` when the result is non-finite.

#### L-05 — Vehicle-mode base capture/restore silently overwrites manual tuning (`52ac738`)
- Where: `crates/world/src/camera.rs:246-265`.
- Evidence: on the exit frame `else if last_mode == Vehicle` unconditionally
  restores `vehicle_base_distance/fov`. A caller that sets
  `mode = Character` **and** `target_distance = 9.0` in the same frame
  before `update()` has the new value overwritten with the stale base.
  (Old code did nothing on exit, preserving the manual value; the new
  leak fix trades one surprise for another.) Mode flips
  Vehicle→Character→Vehicle with no intervening `update()` likewise
  miss re-capture. Also `speed_factor` falls back to 0 when
  `speed_kmh` overflows to ∞ (finite velocity `1e38` × 3.6), where the
  old clamp gave full factor 1. No in-tree production caller uses
  `ow-world` Vehicle mode (the prologue uses its own camera,
  `prologue/src/camera.rs:805`), hence Low.
- Minimal fix: document that `target_distance`/`fov_degrees` are owned
  by the rig while/just after Vehicle mode, or add a `set_mode()`
  that captures at transition time instead of inside `update()`.

#### L-06 — Camera pivot sums can still overflow to ∞; `compute_ideal_position` pivot is unsanitised
- Where: `crates/world/src/camera.rs:161-164`, `crates/world/src/camera.rs:168-181`
  (line 180), consumed at `crates/world/src/camera.rs:291-300`.
- Evidence: each field is finite-checked individually, but
  `target_position = (3e38, 0, 0)` with `height_offset = 3e38` (both
  finite) sums to `+∞` in `compute_pivot`; `compute_ideal_position`
  then returns ∞/NaN coordinates and the position smoother at
  `crates/world/src/camera.rs:296-300` can write ∞ (or NaN via `∞ * 0`
  when the blend is 0) into `current_position`. Direct calls to
  `compute_ideal_position(Vec3::NAN, ..)` also return NaN — the
  "finite for hostile orientation" test
  (`crates/world/src/camera.rs:414-421`) only passes because it routes
  through `compute_pivot()`. `compute_view_matrix` eventually masks
  this with its zero fallback (`crates/world/src/camera.rs:317-328`),
  so impact is a snapped-to-origin view, not a crash. Unrealistic
  coordinates only.
- Minimal fix: finite-check the *sum* in `compute_pivot` (fall back to
  the sanitised target) and finite-check `pivot` in
  `compute_ideal_position` (fall back to `Vec3::ZERO`).

#### L-07 — View-matrix up-vector switch pops at the pole threshold (`52ac738`)
- Where: `crates/world/src/camera.rs:331-338`.
- Evidence: when `|forward · UP| > 0.999` (≈2.6° from vertical) the up
  vector flips from `UP` to `FORWARD` in one step, rolling the image
  discontinuously where the old code degenerated. Default pitch limits
  (±80°, `sin = 0.985`) never reach the threshold, so this needs
  `max_pitch ≳ 87.4°` to trigger — finite and safe, but a visible pop
  instead of a smooth roll.
- Minimal fix: acceptable as-is if documented; a smoother fix derives
  the up vector from yaw (`right × forward`) near the poles.

#### L-08 — `TimeOfDay::total_seconds` remains unsanitised after `52ac738`
- Where: `crates/world/src/environment.rs:68-70`.
- Evidence: `advance`/`normalized` now sanitise (`:43-91`), but the
  public `total_seconds()` still returns raw `hours*3600 + …`:
  `hours = NaN` → NaN, `hours = -1.0` → negative, `hours = f32::MAX`
  → `+∞` in f32. Any external consumer using the accessor to drive
  scheduling re-imports exactly the hostile values the commit removed
  from the other paths.
- Minimal fix: compute in f64 like `normalized()` and clamp/Remap to
  `[0, 86400)`, or document it as raw.

#### L-09 — Paused radio bed spawns a second voice on `start_radio` (`82ff5f6`, latent)
- Where: `prologue/src/audio.rs:988-1009`; liveness definition at
  `crates/audio/src/audio_system.rs:656-660` (`is_playing`, paused ∉ playing).
- Evidence: `start_radio` treats "not playing" as "absent" and calls
  `play_looping_sound_on`, which always starts a *new* voice
  (`crates/audio/src/audio_system.rs:226-233`). Sequence:
  `start_radio()` → (holder of the shared `Arc<AudioSystem>` pauses the
  bed) → `start_radio()` returns `true` with **two** voices for
  `radio_id` (one paused, one playing); a later external resume stacks
  two looping beds. No in-tree production caller pauses the radio
  (`pause_sound` has no production caller and `Audio::system` is
  private), so this is latent API inconsistency introduced by the
  reconcile-by-liveness change, not a live defect.
- Minimal fix: if `voice_ids_for_sound(radio_id)` is non-empty but none
  is playing, resume the existing voice instead of starting a new one
  (distinguishing paused from stopped-but-not-yet-reclaimed, which the
  cap-0 test at `prologue/src/audio.rs:1632-1651` depends on).

### Info (behaviour changes verified correct, noted for the record)

#### I-01 — `wanted_exact = +∞` now shows five stars instead of falling back to the integer level
- Where: `prologue/src/hud.rs:1414-1423` (change in `8cc115c`;
  previously `filter(is_finite)` fell back to `h.wanted`).
- Evidence: `wanted=1`, `wanted_exact=Some(f32::INFINITY)` → level 5.0
  (five full stars) vs 1 star before. This is the documented "one
  finite policy" alignment with `star_fill` and is covered by the test
  at `prologue/src/hud.rs:3116-3138`; the production feeder only ever
  supplies `mission.wanted as f32` (`prologue/src/app.rs:1165` at HEAD),
  so it is unreachable in-game. Noted because it is a silent semantic
  break for direct `HudExtras` callers.

#### I-02 — Minimap road corridor rewritten inside the HUD commit (not in its subject)
- Where: `prologue/src/hud.rs:1755-1779`, drawn at
  `prologue/src/hud.rs:1792-1799` (change in `8cc115c`).
- Evidence: the old strip (world −X, `* 0.5` scale, painting over the
  rim) is replaced by a world −Z corridor in the blip frame, width
  doubled (half-width 12·scale, no 0.5 factor), length capped to the
  disc. At yaw 0 the road now extends screen-down (behind the player)
  instead of screen-left. Verified consistent with blip projection by
  `minimap_road_follows_the_corridor_and_stays_inside_the_disc`
  (`prologue/src/hud.rs:3026-3071`, passing). Direction is correct
  relative to the blip math; flagged only because a road-geometry
  change shipped under a "star clipping / finite policy / allocation"
  subject with no roadmap mention.

## Deep-dive notes — HUD allocation reuse & finite policy (`8cc115c`)

What is correct:

- **Star clipping is exact.** `clip_triangle_left`
  (`prologue/src/hud.rs:1531-1551`) is a proper Sutherland–Hodgman
  half-plane clip; output count ≤ 4 by construction (≤3 inside vertices
  + ≤2 crossings), fan triangulation at `prologue/src/hud.rs:1584-1588`
  is valid for the convex result, and vertices exactly on the split
  produce harmless zero-area duplicates (no division by zero: crossing
  edges have distinct x). The exact-area test passes
  (`prologue/src/hud.rs:3152-3206`). The old vertex-clamp + fill-snapping
  distorted straddling triangles; `fill=0.5` still splits at the centre
  (`prologue/src/hud.rs:1566`), which is a true half by the star's
  vertical symmetry. `fill=NaN` now returns before `glBegin`
  (`prologue/src/hud.rs:1558-1564`) instead of emitting NaN vertices.
- **Panel-string reuse works as tested** for the common steady case
  (`prologue/src/hud.rs:1286-1316`, test `prologue/src/hud.rs:3075-3113`):
  identical/shorter text keeps the allocation; `wanted` is forced to 0
  (`prologue/src/hud.rs:1313-1314`) so the retained panel cannot fight
  the star row. The nested `HUD_PANELS` → `RETAINED_HUD` borrow
  (`prologue/src/hud.rs:1355-1365`) is safe in-tree: the GL text path
  never re-borrows either cell. `SCRATCH_TEXT` reuse between speedo and
  status (`prologue/src/hud.rs:1736-1742`, `:1868-1877`) is sequential,
  not reentrant.
- **Finite-policy changes that are improvements:** infinite wanted
  levels clamp consistently between `star_fill` and `observe`
  (`prologue/src/hud.rs:666-685`, `:750-756`); non-finite ages expire
  (`prologue/src/hud.rs:453-463`); `sanitize_extent` stops ∞ viewports
  leaking into layouts (`prologue/src/hud.rs:804-810`).

Residuals are L-01/L-02/L-03/I-01 above plus M-01 (the reuse claim
stops at the panel layer; the command layer still clones).

## Deep-dive notes — world orbit camera & environment (`52ac738`)

What is correct (all 18 new unit tests pass, see Test evidence):

- `rotate` ignores non-finite deltas atomically and `pitch_bounds`
  (`crates/world/src/camera.rs:21-31`) removes the `clamp(min > max)`
  panic class for reversed/non-finite pitch limits.
- Yaw accumulation is bounded (`rem_euclid(TAU)`), fixing f32 precision
  loss at large yaw (subject to L-04).
- `dt` is clamped to `[0, 1]` before every smoother
  (`crates/world/src/camera.rs:231-235`); with the default dampings > 1
  this is behaviour-identical for hitches, and negative/NaN steps freeze
  instead of rewinding — a deliberate, tested change.
- `intersect_ray_box` (`crates/world/src/camera.rs:343-379`) fixes the
  `0 * ∞ = NaN` slab bug for rays parallel to an axis with the origin
  on the slab plane (test `crates/world/src/camera.rs:461-473`).
- Vehicle exit no longer leaks the last speed's distance/FOV in the
  simple enter→exit sequence (test `crates/world/src/camera.rs:500-515`);
  residual overwrite edge is L-05. Note travel values also changed:
  default base 4.5 + 3·factor replaces the old hard-coded 6.0 + 3·factor
  (`crates/world/src/camera.rs:259`), i.e. 1.5 m closer at all speeds on
  a default rig — consistent with the leak fix's intent, undocumented
  in the subject line.
- Environment: `advance` is O(1) via f64 (`crates/world/src/environment.rs:43-66`),
  backwards steps wrap through midnight (documented semantics change,
  `:37-42`), `normalized()` is range-safe (`:74-91`), weather
  transitions complete under degenerate durations (`:282-356`) and
  wetness stays in `[0,1]` (`:355`). Residual is L-08 (+∞ `dt` with a
  huge finite `time_scale` wraps to an arbitrary finite time rather
  than being ignored — finite and in-range, so harmless).

## Documentation audit — every stale claim in the living roadmap

Baseline: committed `docs/ROADMAP.md` at `00d419b` (the same file
content is in `8285ef5`; a further working-tree edit by another agent
existed at final check and is not relied on). "Superseded by" cites
commits in `8cfc977..00d419b` (38 commits). Items whose substance was
re-verified at HEAD are marked **still true**.

### Baseline / In flight / session block

| # | Claim (file:line) | Status at `00d419b` |
|---|---|---|
| D-a | "wave to HEAD (`19d622c`..`8cfc977`)" — `docs/ROADMAP.md:164` | **Stale.** HEAD is `00d419b`; 38 commits (`8cfc977..HEAD`) undocumented in Done. |
| D-b | "verified … at HEAD `8cfc977`, 2026-12-10" — `docs/ROADMAP.md:186-187` | **Stale** (hash and date of verification). |
| D-c | Modified-not-merged list: `gta.rs`, `ptfx.rs`, `handling.rs`, `script.rs`, `agent-dispatch.md`, `prologue/src/render.rs` — `docs/ROADMAP.md:189-194` | **All stale.** Tree was clean for all six at review start; superseded by `6ab91df`/`12a17d9`/`eb95f91` (asset), `211a54a` (handling), `9f982ad` (script), `4e12fd2` (`docs/agent-dispatch.md` + plugin), `605ad3f` (render.rs). (Other agents' later uncommitted edits are external, see Test evidence.) |
| D-d | Untracked: `.opencode/`, `docs/design/`, backlog + doc-drift + "**27** untracked `qa-*.md`" with enumeration ending `wave1-merges` — `docs/ROADMAP.md:195-203` | **Stale in part.** `.opencode/` is tracked since `4e12fd2`, falsifying "A clean clone therefore does not load the routing plugin" (`:202-203`). QA reports now number **31** (`wave2-merges`, `wave3-core`, `wave3-render-asset`, `wave4-merges` missing from the list). `docs/design/`, `backlog-consolidated.md`, `doc-drift.md` remain untracked — that part still true. |
| D-e | "HEAD `8cfc977` … `90fcf58..HEAD` is the 52-commit range" — `docs/ROADMAP.md:207-211` | **Stale.** HEAD `00d419b`; range is 90 commits. |
| D-f | "Last measured full suite: 1856 passing … at `556d0ed` … No newer passing count is claimed at `8cfc977`" — `docs/ROADMAP.md:212-217`; same figure `README.md:177`, `README.md:206-208` | **Stale by omission.** Historically accurate for `556d0ed`, but now 38 commits and one full re-sync old with no measured count at HEAD; README's caveat sentence is correct but the headline figure is presented as current. (This review's targeted runs are not a full suite.) |
| D-g | Model-variants session note (2026-12-09) — `docs/ROADMAP.md:218-221` | Dated environment note; the doc itself caveats it is unverifiable in-repo. Not a code claim; refresh or drop on next sync. |
| D-h | "Re-audited 2026-12-10 against HEAD `8cfc977`" — `docs/ROADMAP.md:225` | **Stale** — frame for all of Next below. |

### Next (ranked) items — claim by claim

| Item (file:line) | Roadmap claim | Status at `00d419b` |
|---|---|---|
| 1 — `docs/ROADMAP.md:232-238` | Async streamer **High**: `wait` holds mutex; `shutdown(&mut self)` can never run with parked `wait` (`async_streamer.rs:276-313`) | **Superseded headline.** `640c795` rewrote it: now `wait(&self)` :498, `wait_timeout(&self)` :517, `shutdown(&self)` :563 (`crates/asset/src/async_streamer.rs`). F3/F4/F6 need re-audit; line refs dead. |
| 2 — `docs/ROADMAP.md:239-244` | Post-stack parity **High**: bright-pass wrong texel (`deferred.rs:2489-2492`), alpha destroyed (`:1728`) | **Superseded headline.** `96558ca` "exact non-pow2 texel mapping, GPU-mirrored bloom and alpha-preserving post". F3/F6 re-audit remains. |
| 3 — `docs/ROADMAP.md:245-252` | Inventory residual: `sync_trigger` :602, `switch_to_inner` :850-872, single `Weapon` `mission.rs:157` | **Still true at HEAD** — re-verified: `prologue/src/weapons.rs:602`, `:850`, `prologue/src/mission.rs:157` unchanged. Only the global re-audit date is stale. |
| 4 — `docs/ROADMAP.md:253-259` | HUD residual: blips `&[]` `app.rs:862`; `wanted_exact` cast `app.rs:1174`; no headshot flag `app.rs:1177-1184` | **Substance still true, lines stale.** At HEAD: `blips: &[]` `prologue/src/app.rs:866`, cast `prologue/src/app.rs:1165`, `hits.hit(false)` `prologue/src/app.rs:1173`. (Post-HEADfile edits by another agent began wiring blips — external, not in `00d419b`.) |
| 5 — `docs/ROADMAP.md:260-267` | CSM residuals vs `4ae81cc`/`888aab1`/`556d0ed`, backlog Top 20 @ `556d0ed` | **Partly superseded.** `a797657` (orthographic cascade fitting, finite slice math) and `72f1b65` (multi-cascade mirror) postdate the audit; CSM-5–17 still need the stated re-audit. |
| 6 — `docs/ROADMAP.md:268-281` | NET-AUTH-F2: TOFU pins "unpersistable/split-brain" (`auth.rs:106-143`) | **F2 superseded.** `8fd3f5b` adds shared persistable `TofuStore` (`crates/net/src/auth.rs`, `to_persisted`/`from_persisted`). F1 still true: "Known gap: no production Ed25519 identity" `crates/net/src/auth.rs:19-22` (roadmap line refs :247,285 dead). |
| 7 — `docs/ROADMAP.md:282-289` | Script-VM "**STILL OPEN at HEAD** (no merged VM fix since `90fcf58`; `script.rs` modified-uncommitted`; evidence `:1381-1385,1744`)" | **False at HEAD.** `9f982ad` (retain waits, exact comparisons, snapshot validation; `script.rs` +811 lines) merges the headline fixes; VM2-04/05 remainder needs re-audit, line refs dead. |
| 8 — `docs/ROADMAP.md:290-297` | RAGE/GTA residuals; `gta.rs` modified-uncommitted | **Modified claim false.** `eb95f91` (hardening), `a344530` (GTA assembly tests), `eff3218`, `70e8920` landed after. F4–F14 remainder re-audit still valid. |
| 9 — `docs/ROADMAP.md:298-304` | Asset pipeline: `gta.rs`/`ptfx.rs` modified-uncommitted; ptfx #1–2 mediums open | **Headlines superseded.** `6ab91df` + `12a17d9` address the PTFX curve-demotion items; ped #5–6/#8 re-audit remains. |
| 10 — `docs/ROADMAP.md:305-315` | Water: foam `render.rs:165-172,390-398`, resize `:665-690`, file modified-uncommitted | **Superseded headline.** `605ad3f` (split shore fields, transactional resize, triangle foam, stable TBN; render.rs +629 lines). Line refs dead. |
| 11 — `docs/ROADMAP.md:316-324` | Animation/ped-animator lows re-audit | **Baseline stale only.** No animation-subject commit in `8cfc977..00d419b`; queue remains as written. |
| 12 — `docs/ROADMAP.md:325-331` | Vehicle v2 "**STILL OPEN** … `handling.rs` modified-uncommitted; no merged fix since `b681aec`" | **False at HEAD.** `211a54a` (implicit wheel spin, capped suspension, gear-aware drive) merges; `85babc0` bounds prologue handling reads. V01–V10 need re-audit against it. |
| 13 — `docs/ROADMAP.md:332-338` | Prologue camera lows incl. C08 production callers, vs `c57e311`/`d4b69e6` | **Partly superseded.** `668bcf9` (drop stopped rail immediately) addresses a rail item. Note `52ac738` is the *different* `ow-world` orbit rig, not this item's `prologue/src/camera.rs`. |
| 14 — `docs/ROADMAP.md:339-345` | Master-bus/audio lows vs `bbbe58e`/`cf07146` | **Baseline stale.** `0102509` (non-finite play positions), `5043b29` (finite listener, fresh occlusion, radio priority), `82ff5f6` (radio flag) since landed; AV2/F5–F10 remainder re-audit. |
| 15 — `docs/ROADMAP.md:346-351` | Mission/weapons lows vs `f1f3552` | **Partly superseded.** `33fba0f` (checkpoint stats reset on load, recoil re-base after vehicle) addresses named items; remainder re-audit valid. |
| 16 — `docs/ROADMAP.md:352-361` | Foundations/world-physics remainders (F3–F15, V2-03+) | **Partly superseded.** `5e70b6f` (checked id allocation), `64e6dd0` (edge tolerance cap, AABB pre-scan cache), `41aefc3` (deterministic streaming load order) address named items; perf also-rans untouched. |
| 17 — `docs/ROADMAP.md:362-372` | Render leftovers incl. F11 panic-safe restore, F12 `GL_CULL_FACE` leak | **Several superseded.** `72f1b65` (restore GL state, depth-blit guard), `55f559e` (projection overflow, wireframe clip), `b675a5c` (unprojection invert, w=0), `96558ca` (post). TAA-05/07/08/10 have no TAA commit in range — still queued. |
| 18 — `docs/ROADMAP.md:373-377` | Terrain-integration F6–F14 | **Baseline stale; remainder unverified.** `41aefc3` touches terrain/water edges; no commit claims F6–F9. Treat as re-audit debt, not confirmed-open. |
| 19 — `docs/ROADMAP.md:378-382` | Input residuals "verify against `596775a`" | **Baseline superseded.** `a2d57a3` (modifier chords across latched taps) and `36f5576` (one-shot tap release) since landed; F7–F9 re-audit against them. |
| 20 — `docs/ROADMAP.md:383-391` | RPF-IO-F2 seek behaviour still to check vs `90bc65a`/`8cfc977` | **Partly superseded.** `eff3218` (resync RPF position after I/O errors, backslash edges) and `00d419b` (NG archives reported and skipped in scan) landed; population F11/F12/F16/F18 have no population commit — remain queued. |
| 21 — `docs/ROADMAP.md:392-399` | `.ycd` remainder vs `daf1667`/`b87e440`; docs residuals | **Baseline stale.** `70e8920` (report YCD count mismatch when clips recovered) addresses one named edge; RAGE docs reconciled by `9f6af84`. The "former `u_surface_map`-only claim superseded" note (`:397-399`) was already correct. |

Historical snapshots excluded: dated QA reports under `docs/reviews/`
(e.g. `roadmap-sync.md:1`, `qa-wave2-merges.md`) explicitly state their
point-in-time HEAD and are not living claims; they become misleading
only if cited as current state.

## Commits in wider range checked only as superseding evidence

`3957221` (docs sync to `8cfc977`) is the origin of D-01. `9f6af84`
(RAGE format-notes reconciliation) was not defect-reviewed (outside
`85babc0..HEAD`); it is cited solely as landing after the baseline.
No other documents in `docs/` claim HEAD `8cfc977` as living state
(`grep 8cfc977 docs/` hits only ROADMAP.md living lines above and
dated snapshots).
