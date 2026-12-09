# Adversarial QA — world / physics (commit `673b29c`)

Scope reviewed:

- `crates/world/src/terrain.rs`
- `crates/world/src/water.rs`
- `crates/world/src/streaming.rs`
- `crates/physics/src/heightfield.rs`
- `crates/physics/src/world.rs`
- `crates/physics/src/broadphase.rs`

Supporting files were read only where the reviewed code delegates to them
(`body.rs` `get_aabb`/`set_mass`/`apply_impulse`, `raycast.rs`, `math/src/vec.rs`).
No source files were modified. The six target files are unchanged since
`673b29c` at the time of review (`git diff 673b29c` empty for them).

## Method

- Baseline: `cargo test -p ow-world -p ow-physics` — **54 passed, 0 failed**
  (27 physics + 27 world). All findings below are therefore *coverage gaps*
  in the shipped tests, not failing shipped tests.
- A scratch probe crate was built under `%TEMP%\opencode\qa-world-physics`
  (bins `qa-world-physics`, `probe2`, `probe3`, `probe4`) depending on the
  repo crates by path. Every numeric claim below is output from those probes
  unless marked “code inspection”.
- Heightfield raycast was fuzzed against an independent brute-force loop over
  all triangles (3,000 rays: random origins inside/outside/above/below,
  axis-aligned, diagonal, grid-line, on-surface, `max_distance` variants).
- `PhysicsWorld` broadphase was compared scene-by-scene against the analytic
  narrowphase (`collide_bodies`) via collision callbacks, and
  `SpatialHash::candidate_pairs` against `brute_force_pairs` on an adversarial
  AABB set (touching faces/corners, duplicates, nested, ±1e11 coordinates,
  inverted and NaN AABBs).
- The body slab was churn-fuzzed through the public API (20,000
  create/destroy/double-destroy ops against a model set).

Severity: **Critical** = core invariant broken on plausible inputs;
**High** = wrong results on plausible inputs; **Medium** = wrong results on
edge/extreme/config-dependent inputs; **Low** = robustness, misleading
stats/API, mostly-unreachable paths.

## Findings summary

| ID | Severity | Area | One-line |
|----|----------|------|----------|
| QA-01 | Critical | PhysicsWorld planes | Infinite planes invisible to broadphase outside a fake finite AABB — bodies fall through the ground |
| QA-02 | High | Terrain LOD | `height_at_lod` freezes for the last partial strip when `(resolution-1) % stride != 0`; edge samples never reached |
| QA-03 | High | Heightfield raycast | Rays exactly on grid lines / sample points / footprint edges miss (~13% at cell=0.1 in sweep) |
| QA-04 | High | Streaming | Queued chunks load after the camera teleports away (phantom residency) |
| QA-05 | High | Streaming | Re-registering a resident chunk leaks its memory accounting forever, then double-counts |
| QA-06 | High | Streaming | Memory-budget eviction picks survivors by hash order; the chunk under the camera survives only 14/30 trials |
| QA-07 | High | Heightfield box | `box_contact` misses peaks on the last sample row/column (and edge breakpoints generally) |
| QA-08 | High | Terrain/Heightfield | Bilinear `height_at` and triangle raycast/sphere use *different surfaces* inside a cell |
| QA-09 | Medium | Heightfield sphere | Sphere centre below the surface gets a downward normal (pushed deeper) |
| QA-10 | Medium | Heightfield box | Steep-slope contacts discarded (`ny <= 1e-4`) or penetration under-reported by ~1000× |
| QA-11 | Medium | PhysicsWorld solver | Static (mass set) and sleeping bodies are moved positionally; separating penetrators are never depenetrated |
| QA-12 | Medium | SpatialHash | Huge coordinates saturate `i32` cells; `query` panics (debug) / wraps (release) at `i32::MAX` neighbours |
| QA-13 | Medium | SpatialHash | Inserting a huge AABB enumerates every covered cell (hang/OOM, re-done every step for planes) |
| QA-14 | Medium | Water waves | `wave_length <= 0`/NaN silently becomes 1e-4 (horizontal normals, aliasing); NaN/∞ amplitude poisons normals; non-horizontal directions mishandled; phase precision collapses at large `t` |
| QA-15 | Medium | Water buoyancy | Linear depth fraction ≠ spherical-cap volume fraction (≤0.094 error); NaN radius panics; ∞ radius → NaN; step discontinuity at tiny radius |
| QA-16 | Medium | Water shore | Negative/zero/NaN/∞ `shoreline_width` produces inverted/unreachable zones; exact-boundary classification is surprising |
| QA-17 | Medium | PhysicsWorld | No swept collision (tunnelling), no friction, dead `max_bodies`/iteration config, nondeterministic pair order, `dt` edge cases incl. analytic infinite loop for `dt=inf` / `time_step=0` |
| QA-18 | Medium | Terrain | One-sided normals at chunk borders disagree with the neighbour chunk; LOD switches pop by metres; `height_at_lod` on the streamer ignores the chunk's current LOD |
| QA-19 | Medium | Streaming | Residency/LOD by chunk *centre* only: camera inside a large chunk can have no resident terrain at all |
| QA-20 | Low | SpatialHash | Inverted AABBs (via `from_center_half` with negative half) are invisible to `candidate_pairs`; NaN AABBs teleport to cell 0; `candidates_checked` overcounts; `query_marks` never shrinks on `remove` |
| QA-21 | Low | Terrain/Heightfield | Non-finite heights silently ignored by `bounds()` yet poison queries; public fields bypass all constructor validation |
| QA-22 | Low | Heightfield raycast | Absolute Möller `det` epsilon makes cell ≤3e-5 unraycastable; coplanar grazing rays never hit; non-unit literal `Ray` direction measures distance in `t` units |

---

## QA-01 — Critical — Infinite plane bodies fall through PhysicsWorld broadphase

**Where:** `crates/physics/src/world.rs:197-210` (`broad_phase`),
`crates/physics/src/world.rs:340-380` (`plane_contact`),
supporting `crates/physics/src/body.rs:129-139` (`get_aabb` for `Plane`).

`collide_bodies` treats a plane as an infinite half-space, but `broad_phase`
only generates candidate pairs from `RigidBody::get_aabb()`. For a plane that
returns a finite fake slab: centre `n * distance`, extents fixed
`(1000, 1, 1000)` regardless of normal orientation. A penetrating body whose
AABB does not overlap that slab (deep below the plane, >1000 away in XZ, or
anywhere along a tilted plane outside the ±1 band) is never paired, so
`plane_contact` is never called.

Evidence (probe, `gravity_scale=0` so only contact forces could move the body):

| Scene | Result |
|-------|--------|
| Static plane `y=0`, sphere r=0.5 at `y=-5` (fully below) | 10 steps: `y` unchanged, **0 events** |
| Plane `y=0`, sphere r=1 at `(2000, -0.5, 0)` penetrating | **0 events** |
| Plane `y=0`, sphere at `(500, -0.5, 0)` (inside fake slab) | control: 10 events, sphere pushed to `y=0.83` |
| Tilted plane `normal=(1,0,0) d=0`, sphere at `(-0.5, 100, 0)` penetrating | **0 events**, position unchanged |

Why shipped tests miss it: `world.rs:498-526`
(`broadphase_driven_world_matches_brute_force`) computes expected contacts by
calling `collide_bodies` on *all* pairs, bypassing the AABB filter — it would
catch this only if one of its 5 seeds placed a penetrating body outside the
fake slab (test bodies are within ±6 and the test plane is at `y=-2`, slab
`y∈[-3,-1]`, so penetrating bodies there mostly overlap the slab).

**Fix:** exclude `Plane` bodies from the spatial-hash AABB path entirely:
in `broad_phase`, collect planes separately and pair every plane with every
non-plane body (or implement plane-aware candidate generation:
a body is a plane candidate iff `support_radius - signed_distance > 0`).
Do not rely on `get_aabb()` for planes. Regression tests: the four scenes
above, plus a tilted plane with a body far along the plane.

## QA-02 — High — Terrain LOD sampling freezes the last partial strip

**Where:** `crates/world/src/terrain.rs:193-228`, esp. `:204` and `:208-213`.

```rust
let max_sample = (self.resolution - 1) / stride;   // integer division
let gx = (x / step).min(max_sample as f32);
...
let fx = gx - ix as f32;
```

When `(resolution - 1) % stride != 0`, the last decimated sample is at
`max_sample * stride < resolution - 1`. Every `x` beyond it is clamped to
`gx = max_sample`, `fx = 0`, so the height is pinned at that sample and the
final samples of the chunk are unreachable. The intended partial interval
(`ix1 = min((ix+1)*stride, resolution-1)` at `:217`) is never interpolated
across because `fx` is computed against the full stride.

Evidence (`h = x`, cell=10): res=9 (divisible) is exact everywhere; res=6
Medium/Low: `x=45,49,50 → 40` (High: 45/49/50); res=10 Medium/Low:
`x=85,89,90 → 80` (High: 85/89/90). At the chunk's right/top edge the LOD
height is simply the wrong sample — a guaranteed seam/terrace at every such
chunk border, for any resolution whose `(res-1)` is not divisible by the
stride (e.g. the very common 65, 129 are safe; 64, 100, 256-sample chunks
without the +1 convention are not).

**Fix:** interpolate over the *actual* last interval width:
`fx = (x/step - ix) * stride / (ix1_sample - ix*stride)` (in sample units),
and do not clamp `gx` to `max_sample` before flooring. Add parametrized
tests for resolutions 2..=17 × all LODs asserting edge/corner samples are
exact and `h=x` is reproduced.

## QA-03 — High — Heightfield raycast misses rays on grid lines / edges / sample points

**Where:** `crates/physics/src/heightfield.rs:172-265` (DDA),
`:184-189` (starting cell), `:491-520` (`ray_triangle`, no barycentric epsilon).

Two compounding causes:

1. `ray_triangle` accepts `u ∈ [0,1]`, `v ≥ 0`, `u+v ≤ 1` with **no epsilon**.
   A ray exactly on a grid line/sample point has exact barycentric
   coordinates 0 or 1 in exact arithmetic, but in `f32` the computed `u`/`v`
   lands a few ULPs outside depending on operand order (corner coordinates
   are built cumulatively, `x0 + cell_size`, at `:142-152`; callers naturally
   compute `origin + k*cell_size`).
2. For an axis-aligned ray the DDA visits exactly **one** cell column
   (`step = 0` at `:191-204`). If that cell's triangle rejects the point,
   neighbouring cells sharing the edge/vertex — which a brute-force loop
   would find — are never tested.

Evidence:

- Fuzz vs brute force (3,000 rays): **4 mismatches, all `DDA=None` vs
  brute=`Some`**, all vertical-down rays exactly on the footprint edge or a
  grid line, e.g. trial 336: flat field, cell 0.1, origin
  `(-3.0921936, 3.8927479)`, ray at `(origin.x, origin.z+0.2)` →
  brute hit at distance 0.46244, `raycast` → `None`.
- Systematic sweep (flat field, origins uniform in ±100, down rays at every
  sample point, ray coords computed as `origin + k*cell`):
  cell=0.1 → **663/5000 misses (13.3%)**; interior grid-line rays
  **253/2500 (10.1%)**; cumulative-coordinate variant 759/5000.
  Cell=1 and cell=10: 0/5000 (error scales with ULP/cell).
- Reproduction at the trial-336 origin: all 9 sample-point rays of a 3×3,
  cell=0.1 flat field miss.

This is the common case for gameplay rays snapped to terrain samples
(placement, ground snapping, AI LOS at cell centres).

**Fix:** (a) accept a small barycentric epsilon in `ray_triangle`
(e.g. `u ∈ [-1e-6, 1+1e-6]`, `v ≥ -1e-6`, `u+v ≤ 1+1e-6`) and clamp;
(b) when the ray start (or the ray's constant coordinate) lies on a cell
boundary within epsilon, also test the neighbouring cell(s). Regression:
exact sample-point/grid-line down rays across many origins and cell sizes
must match brute force.

## QA-04 — High — Queued chunks load even after leaving the streaming radius

**Where:** `crates/world/src/streaming.rs:242-278`.

`update` only unloads chunks in `active_sectors` (`:267-275`). A chunk in
`Queued` (load requested, per-frame budget exhausted) is never cancelled when
it leaves the desired set, and `process_load_queue` (`:285-303`) loaded it
unconditionally on a later frame.

Evidence: `max_loading_per_frame=1`, two chunks; frame 1 near camera loads
chunk 0, chunk 1 stays `Queued`. Frame 2 camera teleports to `(100000, …)`:
resident = `[SectorId(1,0)]`, and `height_at` inside chunk 1 returns `Some`
— phantom terrain 100 km from the camera for a frame (and its memory is
charged; see QA-05 for accounting interaction).

**Fix:** in the out-of-range sweep, also dequeue/cancel `Queued` (and any
future `Loading`) chunks, or re-check “still desired” inside
`process_load_queue` before transitioning. Test the teleport scenario.

## QA-05 — High — Re-registering a resident chunk permanently corrupts memory accounting

**Where:** `crates/world/src/streaming.rs:173-175` (`register_chunk`),
`:306-318` (`unload_chunk`); `crates/world/src/terrain.rs:250-263`.

`StreamingManager::register_chunk` is a bare `HashMap::insert`. If the
replaced chunk was resident, its bytes stay in
`budget.current_memory_bytes`, `active_sectors` still contains the id, but
the new chunk is `Unloaded` — an inconsistent triple. `unload_chunk` then
refuses to subtract (`is_resident()` is false → `saturating_sub` skipped),
so the leak is permanent for that id; reloading charges the same bytes a
second time.

Evidence: chunk of 92 bytes loaded → `current=92, active=1`. Re-register
same id → `current=92, active=1, is_resident=false`. Next update reloads →
**`current=184` for one resident 92-byte chunk**. Repeated hot-reload of
terrain (the obvious use of `register_chunk`) monotonically inflates the
budget until `enforce_memory_budget` evicts everything, forever.

**Fix:** in `register_chunk`, if an existing chunk with the id is resident,
unload it first (subtract memory, remove from `active_sectors`) — or reject
replacement of resident chunks. Regression: register→load→re-register→load
must account exactly one chunk's bytes, and eviction must return the budget
to 0.

## QA-06 — High — Budget eviction keeps an arbitrary chunk (hash order), often evicting the one under the camera

**Where:** `crates/world/src/streaming.rs:320-345`.

Candidates are collected from the `HashSet<SectorId>` and sorted only by
`last_accessed_frame`. But every desired chunk is stamped with the *same*
frame in `update` (`:245`), so ties are broken by hash-set iteration order —
despite the doc comment claiming “least-recently-accessed … furthest from
focus”. Distance is computed in `update` (`desired_sectors`) but discarded
before eviction.

Evidence: budget fits exactly 1 of 3 chunks, camera over chunk 0's centre
(chunk 1 centre 200 m away, chunk 2 400 m away), 30 fresh streamers:
nearest chunk survived **14/30**, chunk 1 **6/30**, chunk 2 **10/30**.
Consequences: a hole under the player, plus frame-to-frame thrash (evicted
chunk re-queues next frame, may evict a different one).

**Fix:** sort eviction candidates by `(last_accessed_frame asc, distance to
focus desc)` using the distances already computed in `update`; never evict
the chunk containing the focus point while others exist. Regression:
budget-fits-1 scene must deterministically keep the nearest chunk.

## QA-07 — High — `box_contact` misses terrain peaks on the last row/column (and edge breakpoints)

**Where:** `crates/physics/src/heightfield.rs:361-435`, esp. `:396-404`.

The contact search samples only (a) the 4 clipped footprint corners and
(b) grid vertices `ix0..=ix1`, `iz0..=iz1` — but `cell_span` returns *cell*
indices, so the sample column `ix1+1` and row `iz1+1` are never tested as
interior vertices. Footprint-edge × grid-line breakpoints are also never
sampled, so a ridge whose only in-footprint extremes are such points is
invisible.

Evidence: 3×3 field, cell=1, all heights 0 except sample `(ix=2, iz=1) = 10`.
Box centre `(1,4,1)` half `(1,1,1)` (footprint `[0,2]²`, bottom `y=3`):
`height_at(2,1)=10`, downward raycast at `(2,1)` hits `y=10`, yet
`box_contact` → **`None`**. A box can be driven through the peak.

**Fix:** iterate samples `ix0..=min(ix1+1, resolution-1)` (same for z),
add edge-breakpoint samples (footprint edges crossed with every grid line),
or — preferably, for consistency with QA-08 — do a real box-vs-triangle
test over the cells in the span, as `sphere_contact` does. Regression:
peak on last row, last column, and mid-edge breakpoint cases.

## QA-08 — High — Bilinear height and triangle raycast describe different surfaces

**Where:** bilinear `height_at`: `terrain.rs:96-129`,
`heightfield.rs:76-100`; triangles: `heightfield.rs:156-159`
(cell split along the `p10–p01` diagonal); `box_contact` uses the bilinear
path (`:415-422`), `sphere_contact`/raycast use triangles.

A bilinear patch equals its two triangles only if
`h11 = h10 + h01 − h00`. Otherwise the two APIs disagree by an amount
proportional to that second difference — unbounded for spiky cells.

Evidence: single cell `heights=[0,0,0,100]`, cell=1:

| (x,z) | `height_at` | raycast down to |
|-------|-------------|-----------------|
| (0.25,0.25) | 6.25 | 0.0 |
| (0.50,0.50) | 25.0 | 0.0 |
| (0.75,0.25) | 18.75 | 0.0 |
| (0.75,0.75) | 56.25 | 50.0 |

Anything mixing `TerrainChunk::height_at` (placement, gameplay queries) with
`Heightfield` raycast/sphere collision (physics) will hover or sink by
metres on such cells, and `TerrainStreamer::height_at` vs a render mesh
built from triangles has the same problem.

**Fix:** pick one surface definition and use it everywhere. Cheapest:
make `height_at`/`normal_at` evaluate the same two triangles (including
chunk LOD variants in `terrain.rs`). Add a property test: for random height
grids, a downward raycast at `(x,z)` must return `y ≈ height_at(x,z)`.

## QA-09 — Medium — Sphere below the surface gets an inverted normal

**Where:** `crates/physics/src/heightfield.rs:337-342`.

```rust
let normal = if dist > 1e-6 { delta / dist } else { triangle_normal(...) };
```

`delta = centre − closest_point`. For a sphere whose centre has crossed
below the surface (tunnelling, spawn-in-terrain, fast fall), `delta` points
*down*, so the contact normal points into the ground and
`penetration = radius − dist` shrinks as the sphere gets deeper.

Evidence: flat field `y=0`, sphere centre `(2,-0.5,2)`, r=1 →
contact `{point:(2,0,2), normal:(0,-1,0), penetration:0.5}`. A consumer
resolving along `normal` pushes the sphere further down/out the bottom;
the normal also flips discontinuously (centre exactly on surface → up,
penetration 1.0) — see probe: `y=0 → normal (0,1,0) pen 1.0`.

**Fix:** orient the normal into the triangle-normal hemisphere
(`if delta·tri_normal < 0 { -delta/dist }` or just use the triangle normal),
and define penetration from *signed* distance along that normal
(`radius − signed_dist`) so a buried centre reports the distance needed to
exit upward. Test centres above, on, and below the surface and on steep
slopes.

## QA-10 — Medium — Steep-slope box contacts are dropped or under-resolved by ~1000×

**Where:** `crates/physics/src/heightfield.rs:418-427`.

`consider_box_sample` silently returns when `normal.y <= 1e-4`, and
otherwise reports `penetration = vertical_overlap * normal.y`.

Evidence:

- Slope `dx=10000` per cell, box bottom at `y=4000` over footprint
  `x∈[0,1]` where terrain reaches 10000 → `box_contact = None`
  (sample at `x=1` has `ny≈1e-4`, discarded), while `sphere_contact`
  finds the same slope fine.
- Slope `dx=1000`, bottom 400 → contact reported with
  `penetration = 0.6` against a 600-unit vertical overlap. Moving the box
  along the normal by 0.6 (the usual resolution) recovers ~0.0006 of the
  overlap; stairs/cliffs are effectively climbable/tunnelable by boxes.

**Fix:** compute box-vs-triangle penetration properly (minimum translation
along the triangle normal between the box and the triangle, handling
near-vertical triangles as side contacts instead of discarding them).
At minimum, do not drop `ny≈0` samples silently.

## QA-11 — Medium — Solver moves static/sleeping bodies positionally; separating overlaps never resolve

**Where:** `crates/physics/src/world.rs:235-271`, esp. `:253-269`.

Two distinct defects in `resolve_contacts`:

1. **Positional correction ignores body type and sleep.**
   `apply_impulse` correctly refuses non-`Dynamic`/sleeping bodies
   (`body.rs:68-73`), but `:264`/`:268` mutate `position` directly, gated
   only by the `inv_mass` share. Constructor-made static/kinematic bodies
   have `inv_mass=0`, which masks this — the shipped test
   (`world.rs:546`) therefore passes vacuously. But `set_mass` does not
   check body type (`body.rs:56-59`), and `body_type`/`inv_mass` are
   public fields.
   Evidence: static sphere with `set_mass(1.0)` overlapped by a dynamic
   sphere → static sphere moved `(0,0,0) → (-0.10065, 0, 0)` in one step.
   Sleeping dynamic sphere penetrating a plane: `y=-0.5 → -0.202` while
   `is_sleeping` stays `true` and velocity stays zero — it teleports
   without waking.
2. **Separating-but-penetrating pairs get no correction.**
   `if vel_along_normal > 0.0 { continue; }` (`:254-256`) skips *both* the
   impulse and the positional correction. Spawned/teleported overlaps
   moving apart stay embedded until gravity happens to reverse them.
   Evidence: sphere r=1 at `y=0.1`, `velocity.y=+2`, `gravity_scale=0` —
   after 3 steps `y=0.198`, bottom still at `-0.802` (penetrating), the
   only motion being free velocity integration.

**Fix:** gate positional correction on `body_type == Dynamic && !is_sleeping`
(and derive effective inverse mass from body type in the solver, not from
the raw field); apply positional correction regardless of separating
velocity (gate only the impulse term on closing velocity). Regressions:
static-with-mass, sleeping body, spawned-overlap-moving-away.

## QA-12 — Medium — Spatial-hash cell coordinates saturate at `i32`; `query` overflow at huge coordinates

**Where:** `crates/physics/src/broadphase.rs:112-118`, `:186-193`.

`(p * inverse_cell_size).floor() as i32` saturates for
`|coord| > i32::MAX * cell_size`. All sufficiently huge positive
coordinates collapse into cell `i32::MAX` (likewise `MIN` negative). In
`candidate_pairs` this is rescued by the `overlaps` re-check (verified:
disjoint bodies at `x=3e10`/`4e10`, cell=10, correctly produce no pair),
but `query` then computes `c.0 + dx` with `c.0 = i32::MAX`:
**panic in debug builds** (`attempt to add with overflow`), and in release
builds it wraps to `i32::MIN`, aliasing the negative-huge cell.

Evidence: `SpatialHash::new(1.0)`, insert AABB at `x=3e9`,
`query((3e9,0,0))` → `catch_unwind` = `Err` (panic). Direct neighbours are
also silently wrong far beyond ±2.1e9·cell.

**Fix:** use `i64` cell coordinates as hash keys internally (or saturating
neighbour addition clamped to the valid range, plus rejection of
non-finite/huge inputs). Regression: insert/query/candidate-pairs at
±1e11 and ±1e12.

## QA-13 — Medium — Huge AABBs make `SpatialHash::insert` enumerate billions of cells

**Where:** `crates/physics/src/broadphase.rs:133-145`;
rebuild-per-step at `crates/physics/src/world.rs:205-209`.

`insert` loops over every cell in the AABB's cell range on all 3 axes, with
no large-object fallback. Cost is cubic in `span/cell_size`. A span of
2e6 with cell 10 is ~8e15 cell visits — effectively a hang/OOM. This is
reachable in normal use: every `Plane` body inserts its fake
2000×2×2000 slab (`body.rs:129-139`); with `PhysicsConfig.broadphase_grid_size
= 0.01` (public config) that is `(2e5)² × 200` cells — and `broad_phase`
clears and re-inserts *all* bodies on every substep of every `step`.

**Fix:** keep oversized AABBs in a separate large-object list tested
against all grid bodies (standard spatial-hash practice), and/or cap cells
per insert with a brute-force fallback. This also removes the per-step
plane rebuild cost when combined with QA-01's fix. (Not executed as a probe
— it hangs by construction; the arithmetic above is the evidence.)

## QA-14 — Medium — Water wave parameters: silent clamping, NaN/∞ poisoning, direction and precision issues

**Where:** `crates/world/src/water.rs:90-113`.

1. **Degenerate `wave_length` silently becomes 1e-4.**
   `along / self.wave_length.max(1e-4)` (`:94`, `:106`): for `0`, negative,
   `1e-9`, and also `NaN` (Rust `f32::max` discards NaN) the effective
   wavelength is 0.0001. Probe (amp=1): all of `0, -5, 1e-9, 1e-4, NaN` give
   identical results, with a **horizontal** normal
   `(-1.0, 1.59e-5, 0)` at the origin and a surface oscillating every
   0.1 mm (pure aliasing at any gameplay scale). A misconfigured/NaN length
   looks like violent chop instead of calm water or an error.
2. **NaN/∞ amplitude poisons outputs non-finitely.**
   `amp=NaN` → height `NaN`, normal `(NaN, 1, NaN)`;
   `amp=∞` → height `NaN` (∞·sin), normal **`(-inf, 1, NaN)`**
   (`slope * dir.z = ∞ * 0 = NaN`, then `Vec3::normalize` returns the
   unnormalized vector because `length()` is NaN, `math/vec.rs:96-103`).
   Callers doing physics with this normal ingest infinities.
3. **Non-horizontal directions are silently mangled.**
   `wave_phase` normalizes the 3D direction then uses only x/z (`:92-93`):
   `wave_direction = UP` or `ZERO` yields a spatially uniform,
   time-varying height (surface pumping up/down everywhere) with an up
   normal — presumably not intended. `flow_velocity` is documented
   “Horizontal velocity” (`:110`) but returns the full 3D direction:
   `river(UP, speed 3).flow_velocity() = (0,3,0)`;
   `(1,1,0)` at speed 3 gives `(2.12, 2.12, 0)` — vertical current from
   both constructors' inputs.
4. **Phase precision collapses at large time.**
   Phase is computed in `f32` as `… * TAU − time * wave_speed * TAU`
   (`:94`). At `t=1e7` the phase is ~6.3e7 rad; adjacent samples 0.4 apart
   (wavelength 8, amp 0.5; true max |Δh| ≈ 0.157) showed |Δh| up to
   **0.545** — the wave field degenerates into noise in any long-running
   session.

For sane parameters the height/normal pair is consistent (normal slope is
the analytic derivative; existing test `water.rs:196-209` covers the sign).

**Fix:** validate/sanitize in constructors and at query entry: finite
`level/amplitude`, amplitude clamped ≥ 0 (or `abs`), `wave_length` finite
and ≥ a sane minimum (else treat as calm), wave/flow directions projected
to XZ and renormalized once (define zero-direction behaviour), and compute
phase with `fract()` period-wrapping in `f64`:
`sin(TAU * (along/L − speed*t))` evaluated as `fract` first. Regressions:
the table above; height continuity at `t=1e7`; normal always finite/unit.

## QA-15 — Medium — Buoyancy factor is a linear fraction, panics on NaN radius

**Where:** `crates/world/src/water.rs:125-137`.

The doc promises “Fraction (0..=1) of a sphere … below the water surface”,
but the code returns linear submerged-depth fraction
`(surface − bottom) / (2r)`. For a sphere the volume fraction is the
spherical-cap formula; they agree only at 0, 0.5, 1:

| centre_y (r=1, surface 0) | code | spherical cap volume |
|---|---|---|
| −0.5 | 0.7500 | 0.8438 |
| +0.5 | 0.2500 | 0.1562 |

Error up to ≈0.094 of full displacement (buoyancy force error ~9%).

Robustness holes in the same function:

- `radius = NaN` → **panics** (`clamp(0.0, 2.0*NaN)` violates `f32::clamp`
  bounds precondition) — confirmed via `catch_unwind`.
- `radius = ∞` → returns `NaN` (`∞/∞`).
- Tiny-radius branch (`r ≤ 1e-6`, `:131-133`) is discontinuous: centre
  exactly at the surface → 0, 1e-9 below → 1.0.
- Surface is evaluated only at the centre XZ (`:130`): for a large sphere
  on short waves the factor ignores variation across the diameter
  (acceptable simplification if documented; currently undocumented).

**Fix:** implement the cap formula
`π h² (r − h/3) / (4/3 π r³)` with `h` clamped; guard non-finite/zero
radius before any `clamp` (fall back to the point test); remove the
`1e-6` discontinuity (the linear/cap formula is fine for `r>0`, only
`r==0` needs the point test). Tests: cap table, NaN/∞ radius no-panic.

## QA-16 — Medium — Shore classification breaks for zero/negative/NaN/∞ widths; boundaries off-spec

**Where:** `crates/world/src/water.rs:139-153`.

The chained comparisons assume `shoreline_width` is finite and positive.
Probe table (level 0, calm; `th` = terrain height, depth = −th):

| width | th=-10 (deep) | th=-2 | th=0 (at level) | th=1 | th=2 | th=10 |
|-------|---------------|-------|------------------|------|------|-------|
| 2 | Underwater | Shoreline (depth == width) | **Beach** | Beach | **Inland** (depth == −width) | Inland |
| 0 | Underwater | Underwater | **Inland** | Inland | Inland | Inland (**Beach unreachable**) |
| −2 | Underwater | Underwater | Underwater | **Underwater** (above water!) | Inland | Inland |
| NaN | **Shoreline** (depth 10!) | Shoreline | Inland | Inland | Inland | Inland |
| ∞ | Shoreline | Shoreline | Beach | Beach | Beach | **Beach** (mountaintop) |

Also note at the default width, terrain exactly at the waterline
classifies as `Beach` while `is_submerged` is false — defensible, but the
`depth == ±width` endpoints falling to the *outer* zone on the land side
and *inner* zone on the water side should be specified and tested.

**Fix:** sanitize width (`effective = if width.is_finite() && width > 0.0
{ width } else { 0.0 }` or document/assert), define boundary inclusivity
explicitly (e.g. `depth >= width → Underwater`, `depth >= 0 → Shoreline`,
`depth > -width → Beach`), and add a boundary table test at `-w, 0, +w` for
widths `0, 2, -1, NaN, ∞`.

## QA-17 — Medium — PhysicsWorld: tunnelling, dead friction/config, nondeterminism, `dt` edges

**Where:** `crates/physics/src/world.rs:142-147, 168-187, 235-271`;
`crates/physics/src/broadphase.rs:214-252`;
supporting `body.rs:82-93` (integration).

1. **No swept collision → tunnelling.** `step` integrates full velocity
   displacement (`body.rs:92`) *before* `broad_phase` builds AABBs from
   post-move positions; the spatial hash has no swept-AABB path despite its
   doc mentioning “neighbour cells for swept shapes” (`broadphase.rs:5`).
   Evidence: sphere r=0.1 at speed 600 m/s vs static wall (half-x 0.05) at
   `x=5`, one `1/60` step → `x=10.0`, **0 events** (jumped clean over).
2. **Friction is computed but never applied.** `Contact.friction` is filled
   in (`world.rs:378, 415`) but `resolve_contacts` applies only the normal
   impulse from restitution. Evidence: plane friction=1, sphere friction=1,
   `vx=10` → after one step `vx=9.9` (exactly the 1% linear damping),
   `vy=0`. Ground contact is frictionless regardless of settings.
3. **Dead config.** `max_bodies` is never read (grep: only definition at
   `:18,29`); `velocity_iterations`/`position_iterations` likewise unused
   (single sequential pass). Evidence: `max_bodies=1`, create 5 bodies →
   `body_count()=5`.
4. **Nondeterministic contact order.** `candidate_pairs` iterates the
   `HashMap` cell keys (`broadphase.rs:221-222`) and returns pairs in hash
   order; `resolve_contacts` is sequential and order-dependent for stacks.
   Evidence: 20 identical worlds (30 overlapping spheres, one step) →
   **20 distinct callback orderings**. Replays/netplay determinism and
   stack settling vary run to run.
5. **`step(dt)` edge cases (`:169-172`).** `dt ≤ 0` or `NaN` →
   `sub_steps = 0` → silent no-op (verified: position/velocity unchanged
   for `-1`, `0`, `NaN`). `dt = ∞` or `config.time_step = 0` →
   `(dt/ts).ceil() as usize` saturates to `usize::MAX` → **infinite loop**
   (code inspection; not executed). Negative `time_step` similarly
   misbehaves silently.

**Fix:** (1) swept AABB (union of start/end AABBs) in `broad_phase` or CCD
for fast bodies; (2) tangential friction impulse clamped by `μ·j`;
(3) enforce `max_bodies` (checked constructor/API) and wire or remove the
iteration counts; (4) sort candidate pairs by `(lo, hi)` before narrowphase;
(5) validate `dt`/`time_step` finite and positive, clamp substeps to a
sane maximum. Regressions for each (the `dt=∞` test needs a bounded-substeps
assertion rather than actually looping).

## QA-18 — Medium — Terrain border normal seams, LOD popping, streamer LOD API trap

**Where:** `crates/world/src/terrain.rs:133-159` (normal),
`:193-228` (LOD heights), `:293-322` (streamer queries).

1. **Border normals disagree between neighbours.** `normal_at` clamps its
   central-difference stencil to the chunk, becoming one-sided at borders.
   With a globally consistent field `h=x²` (cell=1), at the shared border
   `x=4`: chunk A normal `(-0.990, 0.141, 0)` (backward slope 7), chunk B
   normal `(-0.994, 0.110, 0)` (forward slope 9); the true slope is 8
   (normal ≈ `(-0.992, 0.124, 0)`). Every chunk border gets a lighting/
   physics normal seam even when heights match perfectly. (Same pattern in
   `heightfield.rs:103-121` across separate heightfields.)
2. **LOD switches pop without blending.** Decimation with no geomorphing:
   a single spike sample `(2,2)=10` on a 9×9 field reads 10 at High/Medium
   but **0 at Low/Impostor** at the same world point. Worse, along a chunk
   border two adjacent chunks at different tiers (normal under
   centre-distance LOD, QA-19) give different heights at the *same* XZ —
   a 10-unit crack at that border point in the probe.
3. **`TerrainStreamer::height_at_lod` ignores the chunk's current LOD.**
   It takes a caller-supplied `lod` for all chunks (`terrain.rs:317-322`).
   Probe: chunk whose `lod_of` is `Medium` happily returns full-detail
   height for `height_at_lod(pos, High)`. Callers mixing rendered LOD with
   this query get inconsistent gameplay heights near LOD boundaries.

**Fix:** (1) compute border normals from a cross-chunk stencil (neighbour
samples via `TerrainStreamer`) or document chunk-local normals and use
per-triangle normals consistently; (2) morph/skirt LOD transitions, and
keep physics on the full-resolution heightfield (already the structure —
state it in docs and don't feed `height_at_lod` into collision);
(3) add `height_at_current_lod(pos)` resolving `lod_of` per chunk, and
mark the explicit-LOD variant as a low-level helper.

## QA-19 — Medium — Centre-distance streaming leaves holes under the camera for large sectors

**Where:** `crates/world/src/streaming.rs:199-231`.

Desired LOD/residency is decided by distance to the chunk **centre** only.
If `sector_size` is comparable to the streaming radii, a chunk containing
the camera can be entirely outside `max_streaming_radius`.

Evidence: sector 2000, `max_streaming_radius=1400`; camera at `(10,10)` is
*inside* sector (0,0) but its centre `(1000,1000)` is 1400.1 away →
resident = `[]`, `height_at` → `None`. At `(100,100)` (centre distance
1272) the same chunk suddenly loads. The threshold falls inside the chunk
rather than at its boundary, so terrain pops in/out under the player when
moving near sector corners.

**Fix:** measure distance to the chunk AABB (closest point) for
residency/LOD tiering; centre distance is fine only as a load-priority
ordering. Regression: camera anywhere inside a chunk ⇒ chunk resident
(assuming budget), for sector sizes spanning the radii.

## QA-20 — Low — SpatialHash edge inputs: inverted/NaN AABBs, inflated stats, mark leak

**Where:** `crates/physics/src/broadphase.rs:44-56, 121-168, 214-258`.

1. **Inverted AABBs are invisible.** `Aabb::new` normalizes, but
   `from_center_half` (`:51-56`) with a negative half-extent produces
   `min > max`; struct-literal construction can too (fields are pub).
   `insert` then iterates `min..=max` = empty range (`:137-139`) — the body
   counts in `body_count()` but occupies no cells.
   Evidence: adversarial set vs `brute_force_pairs` — `candidate_pairs`
   matches brute force **except** pairs involving a literal inverted AABB
   (`(1,8)`, `(4,8)` missing), because `Aabb::overlaps` (`:67-74`) treats
   the inverted box as overlapping while the hash never stores it.
2. **NaN AABBs teleport to cell 0.** `cell_of(NaN) = 0` (cast), so a NaN
   AABB (`from_center_half` with NaN centre) is returned by `query(origin)`
   (`[42]` in probe) despite existing nowhere; `candidate_pairs` correctly
   filters it via `overlaps`. Query consumers that trust the result ingest
   a phantom body.
3. **`candidates_checked` overcounts.** It increments per shared-cell
   encounter *before* dedup (`:236-237`): two bodies sharing 8 cells report
   `candidates_checked=8, pairs_found=1`. The stat purports to measure
   narrowphase work (`:29-33`) but counts cell incidences.
4. **`query_marks` grows monotonically.** `remove` (`:149-160`) does not
   erase the body's generation mark; only `clear` (`:166`) or the 2³² wrap
   path (`:178-183`) does. A long-lived hash serving churning ids leaks one
   map entry per id ever queried.

The generation-stamped dedup itself is otherwise **correct**: wrap handling
clears marks and restarts at generation 1 (`:177-184`), `clear` resets both
marks and generation (`:162-168`), repeated queries and
remove/reinsert behave (existing tests `broadphase.rs:294-325` pass; no
dedup failure reproduced other than the overflow in QA-12).

**Fix:** normalize in `from_center_half` (abs half extents) and in `insert`
(swap min/max if inverted, or debug-assert); reject/skip non-finite bounds
in `insert`; increment `candidates_checked` after the `seen` insert;
erase the mark in `remove`.

## QA-21 — Low — Non-finite heights and public-field bypass

**Where:** `crates/world/src/terrain.rs:37-58, 162-174`;
`crates/physics/src/heightfield.rs:40-54, 124-139`.

Constructors assert resolution/length/cell-size but accept NaN/∞ heights.
`bounds()` uses `f32::min/max` accumulation, which *discards* NaN samples:
a 2×2 chunk with heights `[NaN,0,0,0]` reports bounds `y∈[0,0]` while
`height_at((0,0)) = NaN` and `normal_at` returns `(NaN, 1, NaN)`
(normalize of a NaN-length vector returns it unchanged). The chunk streams
in normally (finite centre) and then poisons any consumer query with NaNs.

Separately, all fields are `pub`, so struct-literal construction bypasses
every assert (e.g. `resolution=0` makes `lod_stride`'s
`resolution - 1` underflow). This is an API-robustness issue rather than a
logic bug: consider private fields + validated constructors, and finite
checks on heights in `new`.

## QA-22 — Low — Raycast scale/coplanar/unit-direction caveats

**Where:** `crates/physics/src/heightfield.rs:496-498, 511-512`;
`crates/physics/src/raycast.rs:10-27`.

1. **Absolute determinant epsilon breaks tiny cells.** `det.abs() < 1e-9`
   is not scale-invariant: for a flat field the determinant is ~cell².
   Probe: cell=1e-3 hits; **cell=3e-5 and below never hit** (det ≈ 9e-10
   and less), for any ray. (Brute force with the same threshold agrees —
   the *threshold* is the bug, shared by both paths.)
2. **Coplanar rays never hit.** A ray travelling exactly in a triangle's
   plane (e.g. horizontal ray at surface height along flat ground) returns
   `None` in both DDA and brute force (Möller det ≈ 0). Parity holds, but
   ground-skimming rays at terrain height will miss; document or add a
   coplanar fallback.
3. **Non-unit literal directions measure `max_distance` in t-units.**
   `Ray::new` normalizes, but the pub fields allow
   `Ray{direction:(0,-2,0), max_distance:15}` where the reported
   “distance” is 5.0 for a 10-unit fall. Low risk; document that
   `direction` must be unit, or normalize in `raycast`.

**Fix for (1):** relative epsilon, e.g.
`det.abs() <= 1e-12 * |edge1| * |edge2|` (sine-of-angle test), with a
tiny-cell (1e-6) regression.

---

## Areas verified with no defect found

- **`candidate_pairs` ≡ brute force (modulo QA-20.1):** adversarial set with
  touching faces/corners, exact duplicates, nested boxes, ±1e11 coordinates,
  and saturated-cell disjoint pairs produced identical pair sets; touching
  at faces/edges/corners is correctly treated as overlapping on both sides.
- **DDA traversal correctness away from boundaries:** 3,000-ray fuzz found
  no mismatches other than the grid-line class in QA-03. Axis-aligned,
  45° corner-crossing, from-below, starting-on-surface, zero-direction,
  outside-footprint, and exact-`max_distance` (inclusive) rays all match
  brute force; rays starting inside/below the field behave (normal flips).
- **Body slab:** 20,000-op churn fuzz (create/destroy/double-destroy)
  matches a model set exactly; destroyed ids are never reused (monotonic
  `next_body_id`), freed slots are recycled without duplicating ids, and
  double-destroy cannot double-free a slot (`world.rs:85-91` guard).
  Residual theoretical issue: `next_body_id += 1` (`world.rs:144`) panics
  (debug) / wraps and reuses live ids in `BodySlab::insert` after 2³²
  creates — practically unreachable, noted for completeness. A checked /
  saturating increment with an assert would close it.
- **SpatialHash generation dedup:** neighbour-cell dedup, repeated queries,
  remove/clear behaviour are correct (see QA-20 for the leak/overflow edges
  around it, not the dedup logic itself).
- **Sphere vs heightfield on slopes:** closest-point contacts on a slope
  produce upward normals with sane penetration; the defects are the
  below-surface case (QA-09) and steep *box* handling (QA-10).
- **Water sane-parameter behaviour:** surface normal is the analytic
  derivative of `surface_height` (sign, tilt, continuity over time for
  ordinary lengths/speeds); `is_submerged` at exactly depth 0 is `false`
  consistently with `water_depth`.
- **Shipped test suites:** all 54 tests in `ow-world`/`ow-physics` pass,
  including the broadphase-vs-brute-force scene test (whose plane coverage
  gap is described in QA-01).

## Suggested fix order

1. QA-01 (planes), QA-02 (LOD edge), QA-03 (grid-line rays),
   QA-07 (box peaks), QA-08 (single surface definition),
   QA-04/QA-05/QA-06 (streaming lifecycle/accounting/eviction).
2. QA-09/QA-10/QA-11 (contact correctness), QA-19 (centre-distance hole).
3. QA-12/QA-13/QA-20 (spatial-hash robustness), QA-14/QA-15/QA-16 (water
   parameter validation), QA-17 (swept/friction/determinism/`dt` guards).
4. QA-18 (border normals/LOD morphing), QA-21/QA-22 (validation/epsilons).

All probes referenced above were run from the scratch crate in
`%TEMP%\opencode\qa-world-physics` against the unmodified repo sources.
