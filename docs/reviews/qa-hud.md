# Adversarial QA — HUD widgets (commit 012dc89)

Scope: `prologue/src/hud.rs` as merged in 012dc89 (damage vignette, hit markers,
wanted-star fills/pulse, minimap projection, ammo gauge), plus the retained-panel
path it sits on (`prologue/src/ui.rs` HUD panels/cache), the production wiring in
`prologue/src/app.rs`, and the yaw convention in `actors.rs`/`camera.rs`.

Method: full read of `hud.rs`; grep for every caller of `draw_with_extras`,
`HudExtras`, `HitMarkers`, `AmmoGauge`, `wanted_exact`; numeric spot-checks of the
layout/geometry formulas at boundary viewports (50×40, 100×100, 120×80, 200×…, 1e20
offsets). No source modified.

Tests: `cargo test -p ferge-prologue --lib` → **328 passed, 0 failed**
(`hud`-filtered run: 26 passed). All findings below are in behaviour the current
tests either do not cover or actively enshrine (noted per finding).

Severity counts: **High 3 · Medium 6 · Medium-Low 2 · Low 8** (19 findings).

---

## High

### F-01 — Extras widgets are unwired in production; hit markers / ammo gauge / fractional stars are dead code

- **Where:** `prologue/src/hud.rs:957-960` (`draw`), `:967-1031` (`draw_with_extras`);
  only production caller `prologue/src/app.rs:729` (`hud::draw(&state)`).
- **Evidence:** Repo-wide, `draw_with_extras` has **no caller** outside `hud.rs`.
  `draw()` constructs a throwaway `HudExtras::default()` per call, so
  `extras.hits` is always empty-and-discarded, `extras.ammo` always `None`, and
  `wanted_exact` always `None`. Consequences in the shipped path:
  - Hit markers can never appear (nothing calls `HitMarkers::hit` outside tests;
    no mission event carries hit/headshot info to the HUD).
  - Ammo gauge (text/bar/rings) can never appear.
  - Fractional wanted levels can never appear: `plan.h.wanted` is `u32`
    (`mission.rs:140` checkpoint `wanted: u32`), `star_fill` only ever receives
    integers, so half-stars are unreachable even transiently.
  - `HudExtras::damage` is never fed (vignette works only via the health watcher).
  - Separately, minimap blips are hard-wired empty: `prologue/src/app.rs:814`
    `blips: &[]`, so the new rim-clamp projection is also production-dead.
  - `HudState` carries no magazine *capacity*, so the gauge cannot even be fed
    from `HudState` (`weapon.spec().magazine` exists in mission code, unused here).
- **Fix:** Own a `HudExtras` in `App`, feed it per frame (real `dt`, hits from the
  shooting resolution incl. headshot flag, ammo from `weapon.spec()` + reload
  timer, blips from mission markers), and call `draw_with_extras`. Until then the
  doc claim at `hud.rs:852-854` ("the app can keep one of these across frames")
  describes an integration that does not exist — either wire it or mark the API
  as staged/not-yet-integrated.

### F-02 — Minimap: three incompatible direction conventions (blips, cone, arrow, north)

- **Where:** `hud.rs:675-680` (`project_offset`), `:702-706` (`north`),
  `:709-716` (`player_arrow`, always up), `:1309` (facing cone), `:1314`
  (blips); production yaw source `app.rs:770-774`.
- **Evidence:** Worked example at `yaw = π/2`, using the game's own forward
  definition `forward(yaw) = (sin yaw, cos yaw)` in (x,z)
  (`prologue/src/actors.rs:1086-1088`; camera look dir identical,
  `camera.rs:667`), i.e. facing **east (+X)**:
  - `project_offset(east)` = `(dx·cos − dz·sin, dx·sin + dz·cos)` = `(0, +1)` →
    a blip straight ahead plots **below** centre.
  - `player_arrow` always points **up**.
  - Facing cone centre angle `-yaw_deg − 90 = -180°` → direction `(−1, 0)`, **left**.
  - `north(π/2)` = `(sin, −cos)` = `(+1, 0)` → **right**; but facing east, world
    north (−Z) is on the player's **left** in a player-up map.
  So ahead-plot (down), arrow (up) and cone (left) are three different directions.
  Root cause is twofold:
  1. *Internal:* `project_offset`+arrow+`north` are mutually consistent only
     under an assumed forward of `(−sin yaw, −cos yaw)`; the cone at `:1309`
     draws that same vector in *unrotated screen* coordinates, so in the rotating
     (player-up) frame the cone disagrees with the arrow by exactly `yaw`
     (90° at π/2, 180° at π). This commit changed the arrow from the old rotating
     wedge (which matched the cone) to always-up (`player_arrow`) but left the
     cone rotating — the divergence is exposed/introduced here. In a player-up
     frame the cone centre should be constant (up).
  2. *vs production:* the caller passes actor/car yaw (`app.rs:770-774`), whose
     forward is `(+sin, +cos)` — antipodal to the HUD's assumed `(−sin, −cos)`
     (corroborated by `heading_deg = (−yaw)` at `app.rs:812`, also now dead:
     no draw code reads `heading_deg` after the compass letter was removed).
  The existing tests enshrine the HUD convention blindly: `hud.rs:1903-1906`
  asserts east→down at π/2 and `:1946-1948` asserts north→right at π/2, with no
  test relating projection to the game's forward vector.
- **Fix:** Pick one convention. If the map is player-up: cone centre fixed at up;
  ensure `project_offset(forward(yaw), yaw) == (0,-1)` (sign fix in
  `project_offset` or negate/flip yaw at the `HudState` boundary) and
  `north()` consistent with it. Add a regression test
  `project_offset(actor_forward(yaw)) == up` for several yaws, plus a cone/arrow
  alignment test. (The road strip in F-08 has the same disease.)

### F-03 — `RingArc::from_top` actually starts at the bottom and sweeps counter-clockwise

- **Where:** `hud.rs:733-747` (`RingArc::from_top`), `ring()` at `:143-152`;
  screen space is y-down (`begin_2d`, `render.rs:1106-1114`; `ortho2d`,
  `hud.rs:1596-1598`).
- **Evidence:** `start_deg = 90°` gives `sin = +1` → `cy + r`, i.e. the **bottom**
  of the dial in y-down screen space (every other HUD element treats −y as up,
  e.g. cone `-90°`, arrow `y − 9`). With `sweep = −360·fraction`, a 25% arc runs
  bottom → right (south-east quadrant) instead of the documented "top, sweeping
  clockwise" (top → right, north-east quadrant). The two coincide only at
  fraction 0.5 (right half) and 1.0 (full turn) — exactly the fractions the tests
  assert numerically (`hud.rs:1994-2003` asserts `start_deg == 90`, `sweep −180/−90`
  without ever checking a quadrant). Net effect: magazine/reload rings show the
  wrong quadrant for every partial value except ½/full, and the reload ring also
  disagrees with the reload *bar* in the same gauge, which grows left→right
  (`hud.rs:1155-1163`).
- **Fix:** `start_deg = -90.0`, `sweep_deg = +360.0 * fraction` (increasing angle
  in y-down space is visually clockwise: top → right → bottom). Update tests to
  assert endpoint quadrants (e.g. fraction 0.25 endpoints at top and right).

---

## Medium

### F-04 — Wanted stars duplicate the retained panel text, and fractional stars exist only during the 0.6 s pulse

- **Where:** `hud.rs:985-991` (retained panels always drawn), `:1009-1016`
  (flash gated on pulse), `:1091-1105` (`draw_wanted_flash`);
  retained wanted text `ui.rs:2407-2429` (`"* * *"` in red, scale 1.4).
- **Evidence:** Both representations are on screen simultaneously during a pulse:
  red `"*"` text inside the retained money/police panel (top-right, panel spans
  roughly y=18..84 at scale heights `7·scale`) and a gold star row directly below
  it (origin y=96, centres y=108). Worse, the star row is gated by
  `stars.pulse() > 0.001` (`:1014`), so a *steady* fractional level (e.g. 2.5 with
  no recent change) shows **no half star at all** once the pulse decays — the
  retained text (integer, from the separate `h.wanted: u32`) is the only display,
  and its rounding vs `wanted_exact` is unspecified (truncate → `"**"` while the
  flash showed 2½ during the pulse; round → `"***"` disagreeing with it). The
  headline "fractional fills" feature is therefore a 0.6 s transient that vanishes
  from the steady-state HUD.
- **Fix:** Single source of truth: derive the retained wanted display from the
  same exact level (same rounding rule), suppress the retained `"*"` text while
  star graphics are shown (or vice-versa), and draw the star row whenever
  level > 0 — not only while pulsing. Pulse should modulate scale, not visibility.

### F-05 — Wanted row does not stay on screen on narrow/short viewports

- **Where:** `hud.rs:615-620` (`origin_for_viewport`), layout `:623-636`.
- **Evidence:** `x = (vw − 118).max(8)` clamps only the left edge; the last star
  centre is at `origin.x + 88` with radius `1.4·7 = 9.8` (13.2 while pulsing).
  - vw=100: origin x=8, centres 16…96, right edge ≈106–109 → 5th star clipped.
  - vw=50 (the test's own case, `hud.rs:1886-1889` asserts only `.x == 8`):
    centres 16…96 on a 50 px window — stars 3 and 4 are entirely off-screen.
  - `y = 96.0` is hardcoded and ignores `viewport.y`: at vh=40 (test case) star
    centres at y=108 are entirely below the viewport.
  Fitting the row needs `origin.x ≤ vw − 109` and `y ≤ vh − ~22`; below
  vw≈117 the 20 px spacing cannot fit at all and spacing/scale must shrink.
- **Fix:** Clamp both axes against the full row extent, and scale spacing down
  (or allow a compressed row) when `vw < 118`. Extend the test to assert every
  star disc lies inside the viewport for 50×40, 100×100, 1280×720.

### F-06 — Animation state lives in a thread-local that is never reset; `draw()` advances it by a fixed step per call

- **Where:** `hud.rs:897-907` (`HUD_ANIM` thread-local), `:957-960` (`draw`),
  `:999-1008` (observe calls); `DamageWatcher::reset` at `:382-386` has no
  caller in the draw path.
- **Evidence:**
  - `DamageWatcher.last_health` and `WantedStars.last_level/pulse` persist across
    missions, restarts and resizes with no reset hook reachable from the app.
    First frame of a new mission therefore compares against the previous
    mission's last health/level (spurious spawn flash if starting health < last
    sample; spurious wanted pulse, including the empty-star flash of F-12, when
    level drops to a new mission's 0). Restarting via checkpoint relies only on
    heal-direction luck.
  - `draw()` fabricates `dt = FIXED_DT` (1/60) every call (`:877`, `:888-894`),
    so all fades/pulses advance **per draw call, not per elapsed second**: the
    0.42 s vignette lasts 0.42·(60/rate) s wall-clock (0.175 s at 144 draws/s,
    0.84 s at 30). Calling `draw_with_extras` twice in a frame double-ages hits
    and double-decays pulse/vignette (no frame dedup).
  - State is split-brain: vignette/wanted anims are thread-local, hits/ammo are
    caller-owned `HudExtras` (`:856-868`) — two `HudExtras` instances share the
    pulse/vignette but not the hits.
- **Fix:** Move `DamageWatcher`/`WantedStars` into `HudExtras` (caller-owned,
  consistent with hits), pass real elapsed `dt` from the app, and expose/call a
  reset on mission/checkpoint restart. If the thread-local is kept, add
  `reset_hud_animations()` and call it at stage transitions.

### F-07 — Minimap anchor/radius are never clamped: tiny and zero viewports put the map off-screen

- **Where:** `hud.rs:661-669` (`MinimapLayout::for_viewport`), draw `:1279-1285`.
- **Evidence:** `center = (104, vh − 104)`, `radius = 78` unconditionally.
  vh=100 → centre y=−4 (disc −82…74, centre off-screen); vh=0 → centre y=−104,
  entire disc above the viewport; vw<104 → centre x=104 is off the right edge.
  (At vh=0, `begin_2d(0, vh)` in `render.rs:1110` also divides by zero in the
  ortho matrix — the whole draw path has an implicit finite-positive-viewport
  precondition that nothing checks.) Test coverage only uses 1280×720
  (`hud.rs:1896`).
- **Fix:** Derive `radius = min(78, (min(vw,vh) − 2·MARGIN)/2).max(0)` and clamp
  the centre into `[margin+radius, vw−margin−radius] × […]`; early-out in
  `draw_with_extras` when the viewport is non-finite or ≤ 0.

### F-08 — Minimap road strip is perpendicular to its stated corridor and overflows the disc

- **Where:** `hud.rs:1291-1306` (retained legacy code, not routed through the new
  `project_offset`).
- **Evidence:** At yaw=0 the corners `(lx, lz) ∈ [−10.2..10.2] × [0..204]` map via
  `wx = −lz, wz = lx` to a **horizontal** strip extending from the centre to
  `cx − 102` (at 1280×720: x=2…104, y±5.1) — perpendicular to the "-Z corridor"
  of the comment at `:1291`, and 24 px beyond the r=78 disc edge, painting over
  the rim and the background outside the map (no disc clipping exists). The
  extra `* 0.5` at `:1304` also makes road features run at 0.425 px/m while blips
  use 0.85 px/m (`:1287`), so a blip on the drawn road would not sit on it.
  This code predates the commit but is now inconsistent with the projection
  helper the commit introduced three screens above it.
- **Fix:** Build the road quad with `project_offset` from explicit world-space
  corner offsets, shorten it to the disc (or stencil/clip to the circle), and
  use the same px/m scale as blips.

### F-09 — Rim clamping collapses huge finite offsets to the centre, and inf offsets to NaN

- **Where:** `hud.rs:684-692` (`clamp_to_disc`), using `Vec2::length`
  (`crates/math/src/vec.rs:16-18`, `sqrt(x²+y²)`).
- **Evidence:** For a finite-but-huge offset such as a blip at world x=1e20
  (components ≈8.5e19 after the 0.85 scale): `x²` overflows f32 → `length = inf`
  → factor `limit/inf = 0` → `offset * 0 = (0,0)` → the blip teleports to the
  **centre**, bearing completely lost — precisely the far-away case rim-pinning
  exists for. For an infinite component the same path yields `inf * 0 = NaN`
  position (fed to GL). NaN yaw/world/player similarly flows through
  `project_offset` (`:675-680`, no sanitisation) into `clamp_to_disc`, whose
  `length <= limit` comparisons are all false for NaN, producing a NaN point.
- **Fix:** Compute length overflow-safely (scale by max-|component| first, or in
  f64), and handle non-finite offsets by direction-from-signs → rim point;
  sanitise yaw/scale/world inputs (non-finite → treat offset as zero/skip blip).

---

## Medium-Low

### F-10 — Damage watcher: any nonzero health loss kicks ≥0.2 (DoT/jitter saturates the vignette); kick is faded in the same frame

- **Where:** `hud.rs:367-380` (`observe`), constants `:357-359`.
- **Evidence:** `(lost / 20).clamp(MIN_KICK=0.2, 1.0)` fires for *any* `lost > 0`
  with no epsilon. Continuous tiny damage (1 hp/s DoT → 0.0167 hp/frame at 60 Hz)
  kicks +0.2/frame against a fade of `dt/0.42 ≈ 0.04`/frame → intensity pins at
  1.0 and the screen sits at full red for trivial damage; sub-ULP health jitter
  from regeneration rounding does the same. Also, `observe` kicks **then** fades
  by the full `dt` (`:374-379`): a hit observed with a lag-spike `dt` (0.5 s hitch)
  is kicked and completely faded within the same call — the flash never renders.
  Tests dodge both by calling `observe(..., 0.0)` (`hud.rs:1711-1713`).
  (Basic behaviour is correct: first sample primes, healing never kicks, NaN
  health preserves `last_health` — see Verified.)
- **Fix:** Ignore losses below a small epsilon (or accumulate sub-threshold loss
  before kicking); fade-then-kick ordering, or clamp the fade applied on the
  kicking frame.

### F-11 — Ammo layout overlaps itself on narrow/short windows (ring over bar/text, text over bar, offscreen ring)

- **Where:** `hud.rs:836-847` (`AmmoLayout::for_viewport`), `:1142-1150`
  (RELOADING text), draw order `:1152-1190`.
- **Evidence:** Test-sized window 120×80 (`hud.rs:2013-2018`, which asserts only
  `bar.x/y/w` and `ring_center.x ≥ 8`): bar = x8…112 @ y8, ring centre (80, 11)
  r=14 spans y −3…25 (top clipped) and x 66…94 — the ring sits **on top of the
  bar and the ammo text line**, and "RELOADING" at text.x+72 = 80…134 runs off
  the right edge. vw=200: bar 8…188, ring centre x=160 lies inside the bar span;
  ring (drawn last) paints over the bar. Ring-centre clamping uses `.max(8.0)`
  but the ring radius is 14, so for vw<54 (and vh<102 vertically via
  `bar_y + 3`) the ring itself extends off-screen. For vh<120, `text.y` clamps
  to 8 while `bar_y` is 8…26, so the text baseline lands on the bar.
- **Fix:** Lay out with mutual constraints: reserve ring width when computing
  `bar_w`, clamp ring centre to `[r+8, vw−r−8] × [r+8, vh−r−8]`, clamp
  RELOADING text inside the viewport, and stack ring above bar on narrow widths.

---

## Low

### F-12 — Wanted pulse triggers are fragile: NaN retriggers, jitter pins, slow drift escapes, level 0 flashes grey stars

- **Where:** `hud.rs:581-599` (`observe`/`update`), `:639-645` (`sanitize_wanted`),
  `:1014-1016` + `:1091-1105` (flash draw).
- **Evidence:**
  - NaN/∞ level sanitises to **0** (not "ignore"): one glitch frame sets
    `last_level = 0` + pulses, and the next valid frame pulses again — double
    pulse and a frame of empty stars. (Contrast `DamageWatcher`, which correctly
    preserves state on non-finite health, `:368-370`.)
  - Change threshold `> 1e-4` is compared against the *previous frame's* level
    (which is updated every call), so a level drifting 5e-5/frame crosses star
    boundaries forever without ever pulsing; conversely a level jittering
    ±2e-4 around a value restarts the pulse to 1.0 every frame, pinning filled
    stars at 1.35× scale permanently.
  - Dropping to level 0 pulses and draws five **empty grey** stars for 0.6 s
    (fills all 0, background drawn at `:1094-1100`) exactly when wanted clears.
- **Fix:** Ignore non-finite levels (preserve `last_level`); compare against the
  level at last pulse (anchored hysteresis) instead of last frame; suppress the
  flash when no star is filled.

### F-13 — Vignette rendering: double-quadratic falloff, dead max-band clamp, corner double-blending, unclamped `bands_at` scale

- **Where:** `hud.rs:310-342` (`alpha`/`band_width`/`bands_at`), draw `:1064-1078`.
- **Evidence:**
  - Band width is proportional to `alpha() = intensity²`, and colour alpha is
    also ∝ `intensity²`; perceived edge strength therefore falls as
    `intensity⁴` (at half-fade, intensity 0.5 → band ¼ width, colour α 0.11).
    The doc (`:249-251`) describes a single quadratic falloff; the band
    test only exercises intensity 1.0 (`hud.rs:1686-1692`), where α=1 masks this.
  - `MAX_BAND_SHARE = 0.35` (`:265`) can never bind: width ≤ short·0.18·1.0.
  - Corners are drawn twice (full-width top/bottom bands plus full-height
    side bands, then again for the inner falloff): at peak, corner effective
    alpha ≈ 1−(1−0.45)²(1−0.20)² ≈ 0.81 vs ≈0.56 mid-edge — visible hot squares
    at the corners.
  - `bands_at(scale)` does not clamp `w` to the viewport: the public
    `bands_at(vp, 3.0)` yields bands taller than the screen (negative origins).
    In-tree callers use 1.0/0.5, so this is latent.
- **Fix:** Drive band width from `intensity` (linear) if one quadratic stage is
  intended; remove or make reachable the max-band clamp; inset side bands by
  `w` vertically (or vice-versa) to avoid double-drawn corners; clamp `w` in
  `bands_at` to `min(vw, vh)`.

### F-14 — Hit markers: slot-order drawing, fixed gap vs crosshair spread, drawn while crosshair hidden

- **Where:** `hud.rs:472-474` (`iter`), `:1081-1088` (draw), vs crosshair
  `hud.rs:1048-1062`.
- **Evidence:** `iter()` yields slot order, not age order: after the ring wraps,
  the newest marker (slot 0) is drawn *first* and an older marker in slot 3 is
  drawn on top of it (same centre/gap — only headshot length/colour differ), so
  freshness priority is inverted for coincident ticks. Gap is hardcoded 9.0
  while the crosshair gap is `5 + spread·16` (10–17.5 in the app's
  aim/hip values), so at hip spread the hit X sits well inside the crosshair
  arms rather than on them; and markers draw even when `show_crosshair` is
   false (cutscene) since `:1013` is unconditional. Tick width (2.4/1.8) is
  hardcoded in the draw fn while length/colour live on the pure struct —
  two places to keep the headshot variant consistent.
- **Fix:** Iterate from `next` backwards (newest last/on top) or sort by age at
  draw; pass the crosshair gap; gate on `show_crosshair`; move width onto
  `HitMarker` next to `tick_len`/`color`.

### F-15 — Star-shape fill clipping is vertex-clamping: exact for the fills used, wrong for arbitrary fractions

- **Where:** `hud.rs:1109-1135` (`draw_star_shape`).
- **Evidence:** Clipping is done by `x.min(split)` per vertex (`:1131`), which
  distorts any fan triangle straddling the split (the clamped vertex leaves the
  triangle, painting outside the silhouette near the split edge). For the fills
  the code actually produces this happens to be exact: `star_fill` yields only
  {0, 0.5, 1}, and at 0.5 the split passes through the centre vertex with every
  fan triangle having its other vertices on one side or on the axis (star point
  up, 36° fan steps) — verified. But the function's contract reads as continuous
  (`fill` clamped 0…1 at `:1113`); e.g. fill 0.75 on the `(centre, outer@−18°,
  inner@18°)` triangle paints a false quad along the split.
- **Fix:** Either document/restrict `fill ∈ {0, 0.5, 1}` (assert), or implement
  proper per-triangle Sutherland–Hodgman clipping against the split line.

### F-16 — `AmmoGauge.reload` is a pub field: direct assignment bypasses clamping and desyncs bar vs ring

- **Where:** `hud.rs:757-763` (pub fields), `:776-783` (clamping builder),
  `:1155-1163` (bar uses raw field), `:807-810` + `:734-738` (ring re-sanitises).
- **Evidence:** `gauge.reload = Some(f32::NAN)` → bar overlay width
  `track.w * NaN.clamp(0,1)` = NaN rect to GL, while the ring treats it as 0.
  `Some(∞)` → bar full (clamp→1), ring empty (non-finite→0). The builder
  `reloading()` clamps correctly; the pub field makes that optional. (Same
  pattern risk: pub `magazine/capacity` are handled safely by
  `magazine_fraction` clamping at `:789-795`.)
- **Fix:** Make `reload` private with an accessor, or sanitise once
  (`reload_progress()` helper) and use it for both bar and ring.

### F-17 — Per-frame allocations in the "reused" path; header claim does not hold for the new code

- **Where:** `hud.rs:1-5` (module doc), `:797-799` (`AmmoGauge::text`),
  `:1141` (call site), `:969-981` (retained panels construction);
  inherited: `ui.rs:2586`.
- **Evidence:** The header promises "Nothing here allocates per frame except the
  formatted `String`s, which are reused." The gauge's `text()` allocates a fresh
  `String` every frame it is drawn (`format!` at `:798`, called at `:1141`) —
  not reused anywhere. `draw_with_extras` also allocates `objective`/`weapon`
  `to_string()`s every frame *before* the cache check (`:970`, `:976`), so the
  retained cache only saves tree rebuilding, not the string/key work, and
  `layout_trees_into` allocates a fresh `Vec` per tree per frame (`ui.rs:2586`)
  regardless of cache hits. The pure helpers themselves (vignette bands, hit
  ring, wanted layout, minimap projection) are allocation-free — verified.
- **Fix:** Reuse a buffer for gauge text (or format into a small stack buffer);
  long-term, let `HudPanelsKey`/trees borrow `&str` fields instead of owning
  `String`s rebuilt per frame; hoist the interactive `Vec` out of
  `layout_trees_into`'s per-tree loop.

### F-18 — Non-finite sanitisation policy is inconsistent across helpers

- **Where:** `kick`/`raise_to` `hud.rs:275-292`; `update`s `:296-300`, `:452-462`,
  `:595-599`; `sanitize_wanted` `:639-645`; `RingArc::from_top` `:734-738`;
  `HudExtras::dt` `:888-894`.
- **Evidence:** +∞ means four different things: ignored-as-zero-amount
  (`kick(∞)` no-op, but finite 99 clamps to full), freeze (`update(∞)` ignored,
  pulse/vignette never clear), zero (`star_fill(∞) = 0`, `RingArc` fraction ∞→0
  — an overflowing wanted/reload reads as *empty*, not full), and
  advance-by-fixed-step (`HudExtras.dt = ∞` falls back to 1/60, so animations
  move when every pure helper would freeze; negative `dt` likewise *advances*
  via the fallback while pure `update(-1)` correctly freezes — the latter is
  documented at `:865-866`, the ∞ case is not spelled out). `raise_to(∞)` is
  ignored while `raise_to(99.0)` clamps to 1.
- **Fix:** One documented policy: finite → clamp; +∞ → clamp-to-max for magnitudes
  (wanted, fractions, damage); NaN → preserve state; dt ∞ → treat as "clear"
  consistently in both pure and extras paths.

### F-19 — Minimap/HUD API traps: relative-vs-absolute blips, unknown kinds, `wanted_exact` bypasses the end-screen rule

- **Where:** `hud.rs:694-698` (`blip`, "absolute world position") vs
  `hud.rs:937` (`HudState.blips`, "relative to the player") and `:1314` (draw
  feeds relative offsets with `Vec2::ZERO`); kinds `:1316-1321`;
  `wanted_stars` contract `:229-237` vs extras override `:1005-1006`, `:1009`.
- **Evidence:** `MinimapLayout::blip(world, player, …)` subtracts `player`,
  but `HudState.blips` are already player-relative — a caller wiring blips
  through the convenient `blip()` helper double-subtracts and corrupts bearings.
  Any unknown kind byte (≠0/1/2) silently renders as a red enemy. And
  `extras.wanted_exact` overrides the "no stars on end screens" contract of
  `wanted_stars(playing, …)` (`:229-230`): `draw_with_extras` has no playing
  gate, so stale `wanted_exact` keeps flashing stars after the retained panel
  has correctly hidden them (F-04's path). The retained path itself is
  consistent here — the app folds `playing` into `h.wanted` (`app.rs:800`) and
  the cache key includes `wanted` (`ui.rs:2510`), so no stale retained trees.
- **Fix:** Name the frames explicitly (`blip_at_relative_offset` vs
  `blip_at_world`), document the kind enum (or use a typed enum), and gate
  `wanted_exact` through the same playing filter (or fold it into `HudState`).

---

## Verified good (checked, no finding)

- **Vignette state machine basics:** kick clamps to [0,1] and ignores non-finite
  (`hud.rs:275-283`); fade never goes negative or rewinds (`:296-300`); quadratic
  `alpha()` and `color()` clamp (`:310-318`); zero/negative viewport → zero bands
  (`:321-342`); healing never kicks, first health sample primes without kicking,
  NaN health preserves the last sample (`:367-380`, tests `:1705-1724`). Tests
  for these pass.
- **Hit-marker geometry:** the four ticks are exactly mirror/rotation symmetric
  (`hud.rs:501-530` — all four pairs checked); negative gap/len clamp to points;
  alpha is continuous at expiry (hits 0 exactly as `age` reaches `LIFETIME`,
  `:401-407`); the round-robin replacement order is correct FIFO even with
  expiry holes (the *draw* order is the issue, F-14, not replacement).
- **Half-star clipping for fills actually produced** {0, ½, 1} is exact under
  the vertex-clamp (F-15) — no notches in the half star.
- **Finite blip rim-clamping** preserves bearing exactly (scalar multiply,
  `hud.rs:684-692`; zero offset is safe) and the objective ring stays inside the
  disc at the rim (70 + 6.5 < 78).
- **Ammo fractions:** `magazine_fraction` clamps over-capacity, zero capacity → 0
  (`:789-795`, with the cosmetic text contradiction noted in F-11's area);
  builder `reloading()` clamps finite/NaN correctly (`:776-783`); bar fill uses
  the clamped fraction (`:813-820`).
- **Wanted pulse basics:** same-level (≥1e-4) does not restart, decay is linear
  over `PULSE_SECONDS`, empty stars don't scale (`:581-612`) — the edge cases
  are F-12, not the core math.
- **Allocation:** vignette bands, hit ring, wanted layout (`from_fn` array),
  minimap projection/clamp use only fixed-size arrays — no per-frame allocation
  (the exceptions are F-17).
- **Retained cache correctness:** `HudPanelsKey` covers every panel field plus
  viewport bits (`ui.rs:2500-2541`); extras are immediate-mode and redrawn every
  frame, so nothing extra can go stale in the cache. `DefaultHasher::new()` is
  deterministic, so cache keys are stable across frames.

## Test-gap summary

The 328-test suite passes, but for this commit the tests are almost entirely
pure-helper tests with dt=0 and a single 1280×720 viewport. Missing coverage
that would have caught the above: ring-arc endpoint quadrants (F-03 tests assert
the wrong `start_deg`); projection vs game-forward and cone-vs-arrow alignment
(F-02 tests assert the convention, not the contract); viewport-fit assertions
for wanted/minimap/ammo at small sizes (F-05/F-07/F-11 tests assert only the
clamped origin/component they chose to fix); steady-state fractional wanted
display and retained/extras disagreement (F-04); any `draw_with_extras` /
`HUD_ANIM` integration or reset test (F-01/F-06 — the draw path is untested);
extreme-input tests for `clamp_to_disc` beyond the zero vector (F-09);
kick-then-fade ordering (F-10 tests use dt=0); NaN-level observe (F-12).
