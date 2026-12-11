# QA — terrain-ground integration (ce022aa)

Adversarial review of commit `ce022aa` ("ground actors and collision queries on a
level heightfield derived from the floor geometry"): `prologue/src/{level,
level_data,collision,actors}.rs`. Review performed at HEAD `69ac385` (terrain code
unchanged since `ce022aa`).

Method: source audit at every site the commit touched, plus an external probe
binary (built in `%TEMP%\terrain-probe`, path-dependencies on `ferge-prologue` /
`ow-physics`, no repo files modified) exercising each hypothesis against the
public API and against `ow_physics::Heightfield::raycast` as oracle. Probe IDs
(P1…) below refer to that harness.

Existing suites (all green, run as instructed):

- `cargo test -p ferge-prologue --lib` — 213 passed (incl. the 5 terrain tests).
- `cargo test -p ferge-prologue --test level_tests --test mission_tests` — 11 + 7 passed.

Severity key: **HIGH** = wrong gameplay outcome when triggered; **MEDIUM** =
wrong outcome in plausible configurations / latent API traps; **LOW** =
pathological inputs, load-time cost, or robustness footguns.

---

## F1 (HIGH) — Single-valued max() heightfield + unconditional lift teleports actors standing under an upper floor

- **Where:** `prologue/src/level.rs:433-440` (sample = max Floor top, else 0.0),
  `prologue/src/collision.rs:567-577` (terrain lift in `resolve_axes`),
  `prologue/src/collision.rs:918-927` (`point_in_solid`), `collision.rs:960-964`
  (`resolve_spawn`).
- **Evidence (P1):** street Floor top 0 under a deck Floor top 3 at the same XZ.
  `terrain_height(0,0)=Some(3.0)`; a capsule standing on the street at y=0 with
  `delta=ZERO` comes back at `feet.y=3.0, grounded=true` — teleported through
  the deck. `point_in_solid(0,1,0)=true` anywhere under the deck. Note the
  probes disagree with each other at the same point: `ground_height(p,0.5)=Some(0.0)`
  (Y-filtered) vs `ground_height(x,z)=Some(3.0)` (unfiltered).
- **Evidence (P6):** the lift is not even gated on falling: a capsule below the
  surface jumping up (`delta.y=+0.5`, still below h=3 afterwards) is snapped to
  `feet.y=3.0` mid-jump. And the lift runs *after* the collider Y-pass, so it
  undoes a head-bump: ceiling bottom=2.0 over terrain h=1.0 → `hit_ceiling=true`
  but feet end at y=1.0 with the capsule (height 1.8) spanning the ceiling slab.
- **Why it matters:** any bridge, mezzanine, stairwell landing, basement
  ceiling, or roof deck over walkable space breaks: actors under it teleport on
  top, spawns pop up a storey, `point_in_solid` books the whole under-space as
  solid. The current procedural map is single-storey with same-height
  overlapping floors (interior 0 over street 0), so it is masked today; the
  Blender pipeline (`level_data.rs:96-98` rebuilds from authored colliders) has
  no such guarantee.
- **Fix:** treat terrain like the collider floors in the Y-pass instead of an
  unconditional positional lift: land on `h` only when the capsule *crossed* it
  this step (previous feet ≥ h−ε ≥ new feet, or feet within step distance below
  h), mirroring the collider condition at `collision.rs:554`. Keep the
  depenetration lift only for shallow penetration. Longer term, a
  single-valued field cannot represent stacked floors; document that limit on
  `Level::terrain` or move to per-column level lists.

## F2 (HIGH) — Terrain raycast treats "below the surface" as solid: t=0 self-hit for any origin at/under the surface

- **Where:** `prologue/src/collision.rs:725-776` (`raycast_terrain`), esp.
  `:749` `inside = |p| height_at(p).is_some_and(|h| p.y <= h)` and the
  `t=0` iteration at `:751-771`.
- **Evidence (P7):** flat field h=2. Origin **on** the surface (y=2)→RIGHT:
  prologue returns `Some(t=0.0)`, `ow_physics` triangle raycast returns `None`.
  Origin **below** (y=1)→RIGHT and →LEFT (away): both `Some(t=0.0)` at the
  muzzle. Origin 1 cm above: correctly `None`. **Evidence (P1):** a horizontal
  ray at y=1 under a deck (h=3) is trapped at t=0 in both directions — LOS and
  weapon rays under any overhang/bridge never leave the volume.
- **Why it matters:** `has_los` (`weapons.rs:920-931`), camera clamp
  (`camera.rs:134,181`) and weapon fire (`weapons.rs:693`) all consume
  `raycast_level`. An eye/muzzle/camera pivot at or below the sampled surface —
  under-deck sightlines, grazing ground-hugging shots, actors snapped onto a
  phantom ramp whose neighbour sample is higher — instantaneously blinds
  whoever casts. The `<='` also makes an exactly-on-surface horizontal ray a
  permanent self-hit.
- **Fix:** find surface *crossings*, not volume membership: use the triangle
  surface raycast (`ow_physics::Heightfield::raycast`, DDA over cells) clipped
  to the footprint box (O(1) clip, no full `bounds()` scan — precompute/cache
  the bounds at `set_terrain` if needed). If marching is kept, require a
  genuine outside→inside transition and never report t=0 for an origin that
  starts inside.

## F3 (HIGH) — Uncovered samples default to 0.0: phantom ground plane over every void, gap, and off-footprint area

- **Where:** `prologue/src/level.rs:440` (`h.filter(|v| v.is_finite()).unwrap_or(0.0)`),
  amplified by `:407-415` (square grid over `max(span_x, span_z)`).
- **Evidence (P2):** one 2×2 m floor (top 2) in procedural-sized bounds.
  `terrain_height(50,50)=Some(0.0)` where nothing exists;
  `ground_below((50,5,50),0.5)=Some(0.0)`; `point_in_solid(50,-1,50)=true`;
  an actor over the void integrates down onto y=0. "No floor" is
  indistinguishable from "floor at y=0" because `Heightfield` has no validity
  mask and `Heightfield::new` asserts all heights finite
  (`crates/physics/src/heightfield.rs:54-57`), so 0.0 is the only available
  filler.
- **Evidence (P3, procedural):** the 400×460 m bounds produce a 461² field,
  cell 1.0, extent 460 — covering x to **260** although `bounds_max.x=200`
  and the snow-floor collider ends at x=220. `terrain_height(250,0)=Some(0.0)`:
  60 m of invisible walkable floor past the world edge. The strip z∈(54,60]
  (no floor collider; street floor ends at z=54) is likewise `Some(0.0)`.
  The shorter axis always overshoots by `|span_x − span_z|` (a 100×1000 m
  level would invent 900 m of phantom floor).
- **Evidence (P3, edges):** because samples are point-sampled then
  triangle-interpolated, every floor edge becomes a 1-cell ramp into the
  phantom: entrance steps read 0.208 vs true 0.32 at z=−5.35 (≈11 cm error,
  worst sampled point), kerb edge gives h=0.09 at x=16.5 where the true top
  is 0.0 (actor floats ~9 cm past the kerb). Holes/gaps smaller than a cell
  or falling between nodes are simply filled.
- **Why it matters:** gaps (pits, stairwell openings, missing floors in
  authored levels) silently become y=0 ground with ramped edges; anything
  below y=0 inside the footprint is "solid" and anything walking there is
  lifted/snapped to 0. On the procedural map the giant snow floor
  (`level.rs:914-917`) tiles almost everything, which is why this shipped
  unnoticed.
- **Fix:** carry validity. Options: add a mask/sentinel to `Heightfield`
  (e.g. NaN heights + `height_at→None` propagation, relaxing the assert), or
  keep a parallel validity grid in `Level`. Uncovered samples must make
  `terrain_height` return `None`, and edge interpolation must not manufacture
  ramps (treat mixed cells conservatively). Also use per-axis extents (or
  clip the square field to `bounds_max`) to kill the overshoot strip.

## F4 (MEDIUM) — Horizontal moves are checked against terrain only at the pre-move XZ: steep steps embed the capsule for a frame (or indefinitely)

- **Where:** `prologue/src/collision.rs:567-577` (terrain check before X/Z
  passes at `:579-630`), `:483-484` (ground snap window).
- **Evidence (P4):** ramp rising 3 m/cell. Capsule at (0,30,0) moving +0.5 X
  with `delta.y=0` → feet stay (0.5, 30.0, 0) while terrain there is 31.5:
  `point_in_solid(feet)=true`, `res.ground=None` (rise 1.5 > the 0.7 snap
  window of `ground_height(feet+0.2, 0.5)`), `grounded=false`. `Actor::
  integrate` likewise leaves the actor embedded underground. The shipped test
  `slope_is_walkable_and_has_a_tilted_normal` (collision.rs:1421-1424)
  enshrines the embedded result (`cap.feet.y == 5.0` while ground reports
  5.25) and only passes for actors because `integrate` snaps afterwards.
- **Related:** the terrain sample is a point test at `feet.x/z` — capsule
  radius (0.35) is ignored, unlike the collider passes. Edge behaviour is
  thus a coin flip across a 1-cell boundary, and there is no slope/step limit
  at all: `ground_normal` (`level.rs:384-386`) has **no production caller**
  (only the collision test), so a near-vertical sampled facade is climbed by
  teleport-lift (see F1) rather than blocked.
- **Fix:** re-check terrain after the X and Z passes (or iterate Y→X→Z→lift
  once more), widen the integrate snap window to the per-frame rise, and
  sample the footprint (centre + leading edge) — or explicitly gate lifts by
  `ground_normal.y` for a maximum walkable slope.

## F5 (MEDIUM) — "Grounded"/ground-snap probes have no lower bound: airborne actors report grounded and snap to distant floors

- **Where:** `prologue/src/collision.rs:480-484` (0.08 grounded probe, 0.5
  ground probe from `feet+0.2`), `:666-689` (`cmax.y <= from.y + step` with no
  `>= from.y − drop` term), `prologue/src/actors.rs:212-214`
  (`feet.y = g` unconditionally).
- **Evidence (P5):** flat terrain h=0, capsule 9.9 m up falling `delta.y=−0.1`
  → `grounded=true, ground=Some(0.0)`. An `Actor` at y=10 with `vel.y=−9`
  integrates one frame to **y=0** (teleport). An actor with `vel.y=0` walking
  off a 3 m ledge snaps 3→0 in one frame, no fall. `ground_below((0,10,0),0.08)
  = Some(0.0)`.
- **Attribution:** this mechanism **predates** `ce022aa` verbatim (verified in
  `ce022aa^`: same 0.08 probe, same `feet.y = g`); the test oracle
  `ground_below_reference` encodes it, so the suite cannot catch it. The
  terrain commit's contribution is coverage: the probe now fires over the
  whole footprint including phantom-0 voids (F3) and sampled cliff edges,
  where previously only collider tops counted. Live impact path: the player
  controller (`mission.rs:1027-1040`) zeroes `vel.y` whenever
  `res.grounded && vel.y < 0` — with the probe reporting grounded at any
  altitude, accumulated gravity is reset every falling frame, capping descent
  at ~0.33 m/s (gravity-per-frame × dt) after jumps/drops.
- **Fix:** give the near-ground checks a window below the feet (e.g. accept
  top only if `from.y − 0.08 ≤ top ≤ from.y + step` for the grounded probe;
  snap in `integrate` only when `|g − feet.y|` is within step-up/step-down
  limits). Keep the unbounded `ground_below` query for callers that
  deliberately probe deep, but stop using it for groundedness.

## F6 (MEDIUM, latent) — `raycast_level` mixes distance units for non-unit directions

- **Where:** `prologue/src/collision.rs:703-716` vs `:725-735,770` and
  `:780-803`.
- **Evidence (P9):** wall collider at x∈[7,9] vs terrain face at x≈1.33
  (origin x=−5). Unit dir → terrain hit `t=6.33` at x=1.33. Raw dir (10,0,0)
  → collider hit `t=1.2` at x=7.0 wins: collider `t` is in dir-parameter
  units (point = origin + dir·t ≈ 12 m travelled), terrain `t` is world
  metres (raycast_terrain normalizes at :735); the comparison at :709 mixes
  them, and raw-dir `max_dist` likewise means different ranges for the two
  halves. Pre-commit, everything lived in parameter space consistently; the
  terrain half introduced the inconsistency.
- **Live risk today: none found** — every production caller normalizes:
  `weapons.rs:662-671,926`, `camera.rs:133,180`, `audio.rs:400`. Still a trap
  for the next caller, and the public doc at `collision.rs:702` doesn't state
  a unit-dir precondition.
- **Fix:** normalize `dir` once at `raycast_level` entry (as
  `ow_physics::Heightfield::raycast` does) and pass the normalized dir to
  both halves, or document+debug_assert unit length.

## F7 (MEDIUM) — Fingerprint samples only 3 of N² heights: direct terrain writes leave the LOS cache stale

- **Where:** `prologue/src/collision.rs:364-380` (mixes `terrain_revision`,
  origin, resolution, cell_size, and `heights[0]`, `heights[last/2]`,
  `heights[last]`), `prologue/src/actors.rs:553-568` (cop LOS cache keyed on
  `level_collision_revision`).
- **Evidence (P10b):** flat field; prime revision (rev=1, ray clear). Directly
  write a wall into the ray path (rows 10–11, ix≥13 — none of indices
  0/220/440): revision **unchanged** (still 1), fresh raycast now blocked at
  t≈7.33, but a cached cop LOS answer keyed on the revision remains "clear".
  For the procedural field (461² = 212,521 samples) the guard covers
  0.0014 % of the data. The comment at :360-363 claims the samples "guard
  against a stale revision after a direct field write" — they guard three
  addresses only. (`terrain` and `heights` are `pub`, and `terrain_height`
  reads live fields, so movement/ground probes see direct writes immediately
  while LOS/cached queries don't — the worst split.)
- **What does work:** mutation through `Level::set_terrain` bumps
  `terrain_revision` (:389-392) → fingerprint → grid rebuild → LOS revision
  bump (existing test `cop_los_cache_tracks_terrain_changes` passes), and the
  vault-door collider tag flip (`mission.rs:1532-1534`) invalidates via the
  tag mix at `collision.rs:357` (probe P11: revision changed; existing test
  `vault_door_tag_flip_invalidates_the_index_revision` passes).
- **Fix:** compute a full terrain signature once per replacement (O(N²) in
  `set_terrain`/`rebuild_terrain`, stored on `Level`, mixed O(1) per query),
  instead of 3 sampled heights per query. Longer term, make the fields
  private so the revision cannot be bypassed.

## F8 (MEDIUM) — Half-cell marching misses thin terrain features

- **Where:** `prologue/src/collision.rs:748` (`step = (cell*0.5).clamp(0.1, 1.0)`),
  `:749-774`.
- **Evidence (P8):** single-cell ridge (one sample column h=3 amid 0), diagonal
  rays swept over 60 heights: marching missed **9/60 (15 %)** of rays that the
  triangle raycast hits. A crossing narrower than the step (near a spike apex,
  cell corners, and — with the 0.1 m clamp floor — any feature when
  `cell_size ≪ 0.2`, where one march step spans many cells) falls entirely
  between samples; bisection only refine a bracket that was detected.
- **Fix:** same as F2 — triangle-accurate raycast. Marching at half-cell is a
  heuristic with no error bound for adversarial geometry; LOS through a
  sampled crest is exactly where it will be noticed.

## F9 (LOW-MEDIUM) — Finite-range terrain raycast never clips to the footprint; huge `max_dist` hangs forever (f32 step stall)

- **Where:** `prologue/src/collision.rs:739-747` (footprint clip only on the
  infinite-range path), `:751-774` (`t += step` in f32).
- **Evidence (perf probe):** origin 1000 m outside the footprint pointing
  across it: `max_dist=1e3` → 17 µs; `1e6` → 9.2 ms (2M steps marching through
  empty space past the field). `max_dist=1e8` **never returned** — the probe
  process had to be killed after ~10 minutes. Mechanism: at t ≈ 2²³ with
  step 0.5 (the procedural cell=1 case), f32 spacing is 1.0 and `t += 0.5`
  rounds back to `t` — the loop makes no progress. Stall onset ≈
  `step × 2²³` (≈8.4e6 m for step 0.5; ≈0.84e6 m for the 0.1 clamp).
- **Live risk today: low** — production ranges are ≤ ~120 m (weapons/LOS/
  camera). But it is a one-argument hang for any future caller, and the
  missing clip wastes O(range/step) on every miss that overshoots the field.
- **Fix:** always clip `limit` to footprint-AABB entry + diagonal (the
  infinite-path trick at :742-746, but with an O(1) footprint box instead of
  scanning `bounds()`), and/or step by integer counter (`t = i as f32 * step`).

## F10 (LOW) — Spawn path: terrain lift applied once, after solid push-out; (x,z) probe blind to Solid floors

- **Where:** `prologue/src/collision.rs:931-966` (`resolve_spawn`: 4× solid
  XZ push loop, then a single terrain Y-lift at :960-964 with no re-check),
  `prologue/src/actors.rs:827-831` (`spawn_cops`), `prologue/src/level.rs:581-584`.
- **Evidence (P13):** Solid-only platform (top y=1), CopSpawn marker at y=0:
  `ground_height(0,−10)` (x,z form) = `None` while
  `ground_height(p,1.0)` = `Some(1.0)`; `spawn_cops` keeps marker Y (cop ends
  at y=0.02) — and `resolve_spawn` first shoves the cop's XZ **out of the
  platform footprint** (to z=10.35) because the point is "inside" the solid
  box. The terrain lift in `resolve_spawn` can likewise raise a point into a
  solid that overlaps vertically after the XZ push; nothing re-validates.
  `spawn_cops` then re-snaps with `ground_height(x,z)` — a second,
  terrain-only assignment that silently does nothing when terrain is `None`
  or the point is off-footprint (marker Y wins by default).
- **Fix:** fold the terrain lift into the resolve loop (re-run solid checks
  after lifting), and in `spawn_cops` fall back to the point-form probe
  (`ground_height(feet, 0.5)`) when the (x,z) form returns `None`.

## F11 (LOW) — `GroundProbe` dual semantics under one name

- **Where:** `prologue/src/level.rs:350-355, 565-585`.
- **Evidence:** `ground_height(Vec3, step)` = highest collider-or-terrain top
  at/below `y+step` (all tags, no lower bound); `ground_height(x, z)` =
  terrain-only surface, ignoring colliders, Y, and any window. P1/P13 show
  the two forms returning different answers (0.0 vs 3.0; None vs 1.0) at the
  same XZ. Types prevent accidental mixing, but the names invite wrong-form
  call sites (the (x,z) form's only production caller is `spawn_cops`).
- **Fix:** drop the `(f32,f32)` impl (call `terrain_height` directly, as P13's
  cop code already effectively wants) or rename it. At minimum, the doc
  warning should move from the trait to the method name.

## F12 (LOW) — `rebuild_terrain` bounds pathologies: garbage terrain for NaN/inverted bounds; debug panic / release wrap for astronomical spans

- **Where:** `prologue/src/level.rs:407-415`.
- **Evidence (P14):** NaN `bounds_min.x` → span `.max(1.0)` yields 1.0,
  origin NaN: terrain is `Some` but every query returns `None` (silent dead
  terrain instead of `None` + warning). Inverted bounds likewise produce a
  misplaced 2×2 field. Span 1e20: **debug build panics** (`as usize` saturates
  to `usize::MAX`, `+ 1` overflows — caught in probe); release wraps to
  resolution 2 with `cell_size=1e20`. 20 km span clamps to res 1025 /
  cell 19.53 m with no diagnostic — sub-20 m features vanish from the field.
- **Fix:** validate bounds (finite, min<max) and fall back to `set_terrain(None)`
  with a log; clamp in float space before casting
  (`(span/CELL).min(MAX_RESOLUTION as f32)`) and use `saturating_add`;
  log when the resolution clamp engages.

## F13 (LOW) — `rebuild_terrain` cost is O(res² × floors); memory cap does not bound time

- **Where:** `prologue/src/level.rs:418-442`.
- **Evidence (perf probe, release):** res 1025 × 300 floors = 315M inner
  iterations in 250 ms. Scaling is linear in floor count (3000 floors ⇒ ~2.5 s
  release, far worse in debug/dev builds where levels are usually iterated).
  The `MAX_RESOLUTION` guard bounds memory (≤1025² f32 ≈ 4.2 MB — fine) but
  not work; a Blender level with many small Floor boxes pays samples×floors
  regardless of locality.
- **Fix:** rasterize per-floor (compute each floor's sample-index range and
  paint its rectangle, tracking max) — O(res² + Σ floor area).

## F14 (LOW) — Stored NaN heights poison normals and spawns (pub fields bypass `Heightfield::new`'s assert)

- **Where:** `crates/physics/src/heightfield.rs:46-64` (assert), fields `pub`
  at `:36-42`; `prologue/src/level.rs:283`; `prologue/src/actors.rs:829-831`.
- **Evidence (P12):** direct-write `heights[center]=NaN` → `terrain_height =
  Some(NaN)`, `ground_normal = Some(NaN, 1, NaN)`, and `spawn_cops` assigns
  `feet.y = NaN` (the (x,z) form has no finiteness filter, unlike the
  `≤ y+step` comparisons elsewhere which NaN simply fails). NaN *query
  coordinates* behave correctly (`None`) — only stored NaN heights break.
- **Fix:** validate in `set_terrain` (one O(N²) finite check at replacement
  time, or the stored-hash from F7) and/or guard the `spawn_cops` assignment
  with `is_finite()`.

---

## Verified good (probed, no defect)

- **Vault-door invalidation:** mission flip Door→Floor (`mission.rs:1533`)
  changes the fingerprint (tag mixed at `collision.rs:357`) ⇒ grid rebuild +
  LOS revision bump (P11). Terrain is *not* rebuilt on the flip, so the door
  top (3.6) correctly never enters the heightfield (terrain at the door stays
  the interior floor 0.0). Mirror hazard, for the record: flipping a *Floor*
  to another tag without `rebuild_terrain` leaves its sampled heights in
  place — ground probes keep returning the dead floor (P11, first half:
  after Floor→Door, `ground_below` still `Some(0.0)` via terrain). Any future
  runtime Floor removal must call `rebuild_terrain`.
- **`set_terrain` invalidation:** revision bump ⇒ fingerprint change ⇒ LOS
  cache death (existing test passes; mechanism confirmed P10 sampled-index
  half).
- **Empty / floorless levels:** `rebuild_terrain` → `terrain=None`, collider
  fallback intact (P13). Single tiny floor still builds a full-bounds field
  (wasteful + F3 phantom, not a crash).
- **Non-finite floor tops** from assets are filtered to 0.0 instead of
  tripping `Heightfield::new`'s assert (`level.rs:440`) — no panic, though
  the value is indistinguishable from the phantom plane (F3).
- **Raycast parity on flat ground:** terrain and collider hits at identical
  t resolve to the collider (strict `<` at `collision.rs:709`); downward and
  unit-dir cases match `ow_physics` (P7 above-surface cases).
- **Procedural flat-ground parity:** heightfield matches collider floors on
  the street points the shipped test checks; worst sampled-edge error found
  ≈0.11 m at the entrance steps (P3) — cosmetic on the current map, but it is
  the F3 edge-ramp effect, not sampling noise.

## Pre-existing adjacent notes (not introduced by ce022aa)

- `Level::ground_height_with_step` (`level.rs:358-375`) counts **Door** tops
  as ground (no tag filter) — verbatim from the parent commit. Filtered in
  practice by the step window; note the opened vault door becomes a Floor
  with top 3.6, still window-filtered.
- `raycast_candidates` (`collision.rs:780-803`) slab-tests *all* tags, so the
  opened vault door (now Floor) still blocks LOS/fire rays — also pre-existing;
  the terrain commit neither caused nor fixed it, but any "door now walkable"
  expectation should be checked against raycast behaviour separately.
- The airborne-grounded/snap mechanism (F5) and point-only footprint tests
  predate the commit; terrain widened their coverage to the whole footprint.
