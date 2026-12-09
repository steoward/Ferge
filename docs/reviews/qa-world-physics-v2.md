# Adversarial QA v2 — world / physics (commit `59897c5`)

Scope reviewed (unchanged in the working tree at review time):

- `crates/physics/src/broadphase.rs`
- `crates/physics/src/heightfield.rs`
- `crates/physics/src/world.rs` (+ `body.rs` damping change)
- `crates/world/src/streaming.rs`
- `crates/world/src/terrain.rs`
- `crates/world/src/water.rs`

No source files were modified. The only file written by this review is this report.

## Method

- Baseline: `cargo test -p ow-world -p ow-physics` — **92 passed, 0 failed**
  (50 physics + 42 world). All findings below are therefore *coverage gaps*
  in the shipped tests, not failing shipped tests.
- A scratch probe crate was built under
  `%TEMP%\opencode\qa-world-physics-v2` (single binary, section argument:
  `plane|rays|box|streaming|solver|hash|water|terrain`, `overflow-checks=true`)
  depending on the repo crates by path. Every numeric claim below is probe
  output unless marked “code inspection”.
- Heightfield raycast was re-checked three ways: (a) a directed grid sweep at
  large world offsets (the original QA-03 conditions), (b) miss-rays just
  outside the footprint and just beyond `max_distance`, (c) fuzz against an
  independent `f64` Möller–Trumbore brute force over all triangles (no
  epsilon), including on-surface origins, grid-line origins and horizontal
  (face-parallel) directions.
- Box contacts were fuzzed against an independent `f64` SAT oracle over *all*
  triangles (13 axes, no absolute-length skip) at unit, tiny and large scales,
  plus a dense-sampling oracle for the buried-box fallback.
- `SpatialHash::candidate_pairs` was fuzzed against `brute_force_pairs`
  (200 random scenes, mixed normal/large bodies).
- Terrain LOD was fuzzed against an independent decimated-triangle oracle in
  `f64` (resolutions 2..=40 × Medium/Low/Impostor).

Severity: **High** = wrong results on plausible inputs; **Medium** = wrong
results on edge/extreme/config-dependent inputs or significant perf/API
regressions; **Low** = robustness at extreme scales, misleading contracts.

## Findings summary

| ID | Sev | Area | One-line |
|----|-----|------|----------|
| V2-01 | High | Heightfield raycast | Far-edge sample rays still miss at large world offsets (103/820 edge rays); interior grid rays fixed |
| V2-02 | Low | Heightfield epsilon | `ray_triangle` eps creates hits up to 1e-5·cell outside the footprint; `height_at` extends 1e-3·cell past the edge (terrain disagrees) |
| V2-03 | Medium | Heightfield sphere | Sphere-below-surface fix picks a sideways normal/penetration on steep slopes near triangle edges |
| V2-04 | Medium | Heightfield box | Buried-box fallback penetration wrong in ~48% of entirely-below cases (both directions) |
| V2-05 | Low | Heightfield box SAT | Absolute `1e-8` axis skip → false positives at cell ≤1e-9 (817/8000 vs f64 oracle) |
| V2-06 | Low | Heightfield box | Contact `point` is the triangle point closest to the box *centre*, often outside the footprint (1626/20000 trials) |
| V2-07 | Medium | SpatialHash | i128 span product overflows → debug panic / release hang for saturating AABBs |
| V2-08 | Medium | Plane broadphase | Every plane is paired with every body every substep: 10 planes made a 2000-body step ~5× slower (debug) |
| V2-09 | Medium | Solver | Position iterations re-apply the *same* penetration: ≥6 iterations overshoot and eject bodies |
| V2-10 | Medium | Solver substeps | Global min-extent coupling (295× slowdown from one distant 1 mm collider); 512-cap still tunnels at ≥20 km/s in probe geometry |
| V2-11 | Medium | Solver events | Collision callbacks fire once per substep: 1024 events for one corner in one step with a tiny collider present |
| V2-12 | Medium | Solver sleep | Sleeping bodies never wake on impact; they are immovable walls that stop fast attackers dead |
| V2-13 | Medium | Streaming eviction | Eviction protects the *predicted-focus* chunk, not the camera chunk → hole under a moving camera, load/evict every frame |
| V2-14 | Low | Streaming order | Equidistant load priority is hash-order random (16/14 split over 30 fresh managers) |
| V2-15 | Medium | Water waves | NaN/∞ wave & flow directions, non-finite positions, and huge finite amplitude×slope still produce NaN/zero normals |
| V2-16 | Low | Water buoyancy | Cap formula under/overflows: NaN for r ≤1e-20 and r ≥1e13, wrong for r =1e-15 |
| V2-17 | Low | Water shore | NaN depth (NaN terrain height) silently classifies as `Inland` |
| V2-18 | Low | Solver robustness | Public `inv_mass = NaN` bypasses all solver guards and poisons velocity |
| V2-19 | Low | Streaming budget | `current_memory_bytes +=` overflows (panic in debug) on absurd chunk sizes |
| V2-20 | Low | SpatialHash query | `query()` order for large bodies is HashMap-random across instances |
| V2-21 | Low | SpatialHash inputs | `Aabb::new` discards a NaN endpoint into a phantom finite box; large-path pairs ids never inserted |
| V2-22 | Low | Heightfield normals | Triangle normals are non-unit (cell ≤1e-12) or the zero vector (height diff ~1e38) |
| V2-23 | Low | Public-field bypass | QA-21 only half-fixed: pub fields still allow `resolution=0` panics and NaN heights post-construction |
| V2-24 | Low | Terrain normals | Chunk-local border normals still seam (slope 7 vs 9); streamer border normal depends on neighbour residency |

---

## Verification of the 22 claimed fixes (QA-01…QA-22 from `qa-world-physics.md`)

| QA | Verdict | Evidence |
|----|---------|----------|
| QA-01 planes | **Fixed** (cost: V2-08) | Far/below/tilted scenes now contact; probe: no duplicate pairs (2 planes × 8 substeps = 16 corner events, exactly 2/substep), plane–plane correctly yields no contact. residual: public `RigidBody::get_aabb` still returns the fake plane slab (`body.rs:133-143`) for external callers. |
| QA-02 LOD strip | **Fixed** | Independent oracle, res 2..=40 × all LODs: worst error 2.1e-5 (f32 rounding). Continuity sweep through partial-strip boundaries: max jump 0.005 per 0.001 step (pure slope), no discontinuity. |
| QA-03 grid rays | **Partial** (V2-01, V2-02) | Interior grid/sample rays at offsets up to ±100: **0/1440 misses** (was ~13%). Far-edge sample rays: **103/820 miss**. |
| QA-04 queued teleport | **Fixed** | Shipped test + probe re-register-while-queued (state `Queued→Unloaded`, reload charges exactly the new size). |
| QA-05 re-register leak | **Fixed** | Resident and queued replacement both verified; accounting returns to exactly one charge. |
| QA-06 eviction determinism | **Fixed at zero velocity; partial overall** (V2-13, V2-14) | Zero-velocity survivor deterministic (`[0]` in all trials). With velocity, the *predicted* chunk survives instead of the camera chunk. |
| QA-07 box last-row peaks | **Fixed for intersecting boxes** (V2-04 for buried) | f64 SAT oracle at unit scale: 3884 agree, 0 false pos/neg, 0 penetration mismatches /8000. |
| QA-08 one surface | **Fixed** | Terrain and heightfield now share the triangle surface (shipped cross-test passes). Residual: `TerrainChunk::normal_at` is still a smoothed central difference while `Heightfield::normal_at` is a face normal — different normals on the same surface (see V2-24). |
| QA-09 sphere below | **Partial** (V2-03) | Flat-ground case fixed (normal up, pen 1.5). Steep-slope/edge case still wrong. |
| QA-10 steep box | **Fixed at normal scales** (V2-05 tiny) | Shipped steep scene: pen 1100.5, normal UP. Unit/large SAT oracle perfect. |
| QA-11 solver immovables | **Fixed** (V2-12, V2-18) | Static-with-mass and sleeping bodies no longer move positionally; separating overlaps depenetrate (shipped tests). New interaction: sleepers never wake (V2-12). |
| QA-12 i64 cells | **Fixed for tested ranges** (V2-07) | ±1e11/1e12 queries work, neighbours saturate. All-axis saturating spans overflow i128. |
| QA-13 huge AABBs | **Fixed except saturating span** (V2-07) | Single-axis huge AABB (cells=0, query hit, pairs correct). All-axis ±1e30 panics. |
| QA-14 water waves | **Mostly fixed** (V2-15) | Degenerate length/NaN/∞ amplitude/vertical directions/large-time phase all verified calm/precise. Direction *components* NaN/∞, non-finite positions, and huge finite slope remain. |
| QA-15 buoyancy cap | **Fixed at normal scales** (V2-16) | r=1e-6…1e12 exact (0.15625 at centre+0.5r). r=1e-15 wrong, r≤1e-20 / ≥1e13 NaN. |
| QA-16 shoreline | **Fixed** (V2-17) | Boundary table and invalid widths verified. NaN depth fallthrough remains. |
| QA-17 tunnelling/friction/dead config/determinism/dt | **Mostly fixed** (V2-09…V2-12, V2-18) | Friction works; restitution exact in probe (0/0.5/1 → vel.y 0/2.5/5.0, no iteration compounding); `max_bodies` panics at limit; iterations wired (but V2-09); pair order sorted; `dt` inf/NaN/0/negative and `time_step=0` verified no-hang. Tunnelling caught at 600/2000/6000 m/s, tunnels at 20000 m/s (cap, V2-10). Damping change verified frame-independent (1×1/60 vs 60×1/3600 both → vx 5.000). Huge finite `dt=1e6` does not hang (512 substeps; damping zeroes velocity each substep, body effectively frozen — finite but physically meaningless). |
| QA-18 border normals / LOD pop / streamer LOD | **Partial** (V2-24) | Streamer cross-chunk normal correct when both chunks resident (slope 8). Chunk-local normals still seam; LOD popping retained by design (documented `terrain.rs:234-238`) with `height_at_current_lod` added; `TerrainStreamer::height_at_lod` still takes a caller tier (`terrain.rs:392-398`). |
| QA-19 centre-distance hole | **Fixed** | Distance-to-bounds (incl. shipped 2000 m sector test). Caveat: eviction can still leave the camera chunk unresident under velocity (V2-13). |
| QA-20 hash edge inputs | **Fixed** (V2-21) | Negative half extents normalized; literal non-finite AABBs rejected; `candidates_checked` counts unique pairs (probe stats=3 for 2 large + 1 small); `remove` frees the query mark. `Aabb::new` NaN-endpoint phantom remains. |
| QA-21 non-finite heights | **Partial** (V2-23) | Constructors reject NaN/∞ heights (both crates). Pub-field construction/mutation bypass remains. |
| QA-22 raycast scale/coplanar/unit | **Partial** (V2-22) | Relative det epsilon: tiny cells hit (1e-6…1e-12). Literal non-unit directions normalized (distance in world units). Coplanar rays still miss — now documented (`heightfield.rs:192-193`; probe: horizontal ray at ground height → `None`). Tiny-cell *normals* non-unit (V2-22). |

Verified clean (no defect found): `candidate_pairs` ≡ brute force on
200 randomized mixed scenes (0 mismatches, incl. large–large pairs);
restitution/friction solver behaviour at sane parameters; 3-sphere stack
settles (residual penetration ≈0.02–0.03, no jitter growth over 300 steps);
plane pairing has no missed pairs (every non-plane collider body is paired)
and no duplicate pairs (dedup + planes never enter the hash); `max_distance`
is honoured (no hit beyond it in directed tests — the `max_t` epsilon at
`heightfield.rs:277` cannot produce one because `ray_triangle` gates
`t ≤ max_distance` at `:555` first).

---

## V2-01 — High — Far-edge heightfield rays still miss at large offsets

**Where:** `crates/physics/src/heightfield.rs:164-175` (cumulative corner
construction), `:212-233` (single starting cell), `:546-553` (barycentric eps).

The QA-03 fix added a fixed barycentric epsilon (`1e-5`) and expanded the
slab AABB by `1e-3·cell`, but kept the DDA visiting exactly one cell column
for axis-aligned rays (the “also test neighbouring cells” half of the
original recommendation was not implemented). At large `|origin|` the f32
rounding of a far-edge sample coordinate exceeds the epsilon:
probe `origin=(-100, 50)`, cell `0.1`, ray at `(ox+k·0.1, oz+7·0.1)` misses
for every k, while an `f64` brute force hits at 5.0. Root cause: cell
corners are built cumulatively (`x1 = x0 + cell_size`, `:165-168`) whereas
callers compute `origin + k·cell_size`; at coordinate ~100 one ULP is
7.6e-6 ≈ 7.6e-5·cell > the 1e-5 epsilon.

Evidence (20 origins, res 8, cell 0.1, sample + offset rays, interior only):
**edge rays 103/820 miss (12.6%), interior rays 0/1440 miss.** All printed
examples are far-edge (`kz=7`). The shipped regression test
(`heightfield.rs:819-840`) uses `origin=ZERO`, where the same rounding is
~100× smaller than the epsilon — which is why it passes.

Related fuzz note: against an exact `f64` oracle, adversarial fuzz
(on-surface, grid-line, horizontal origins/directions) still shows
~1–3% classification/distance disagreements, dominated by `t≈0` hits at
on-surface origins (e.g. cell=1 trial 34: DDA `t=0`, exact oracle 2.03 —
the origin lies on a neighbouring triangle’s edge plane within eps). The
directed sweep above is the clean, above-terrain evidence.

**Fix:** make the tolerance coordinate-aware — e.g. run the DDA start-cell
computation and `ray_triangle` offsets in `f64` relative to the field
origin, and/or expand the starting cell to neighbours whenever the ray’s
constant coordinate is within `ulp(max|coord|)/cell · k` of a cell boundary.
Regression: sweep origins at ±100 and ±10000, cells 0.1/1/10, asserting
*far-edge* sample rays hit.

## V2-02 — Low — Epsilon now creates false hits just outside the footprint

**Where:** `heightfield.rs:18` (`TRIANGLE_EPSILON=1e-5`), `:546-553`,
`:91-102` (`cell_coords` epsilon), `:215-217` (AABB expansion).

Down-rays placed outside the footprint by a fraction of a cell (cell=1):
1e-6 → 4/4 hit, 5e-6 → 4/4 hit, 1e-5 → 3/4 hit, ≥2e-5 → 0/4. These are
false hits on miss-rays, bounded by 1e-5·cell (1 cm at cell=1000). Separately,
`height_at` returns the edge height for points up to 1e-3·cell *outside*
the footprint (`heightfield.rs:91`), while `TerrainChunk::contains_xz`
(`terrain.rs:91-97`) returns `None` for the same points — the two surfaces
now disagree exactly where the heightfield is most permissive. Probe:
`height_at(-0.0005, 1.5)=Some(2.0)` vs terrain `None` (cell=1).

**Fix:** document both tolerance bands explicitly, or (preferred after
V2-01) shrink them once neighbour-cell testing exists; align `height_at`’s
outside tolerance with `TerrainChunk`.

## V2-03 — Medium — Sphere-below-surface normal/penetration wrong near edges on steep slopes

**Where:** `heightfield.rs:386-408`.

For a centre behind the surface the code flips `delta/dist` into the
triangle-normal hemisphere and sets `penetration = radius − signed` with
`signed = −dist`, i.e. `pen = r + dist`. It then selects the candidate with
the *largest* penetration across all triangles — so a neighbouring triangle
whose closest point is a far edge point (large `dist` along the surface)
beats the true closest triangle.

Evidence: field `y=1000x` (cell 1), sphere centre `(1.2, 1199.5, 1.5)`, r=1
(centre 0.0005 behind the plane). Expected: normal ≈ (−1, 0.001, 0),
penetration ≈ 1.0005. Actual: `normal=(-0.0007,-0.001,-1.0)`,
`penetration=1.699`, point `(1.1995, 1199.499, 0.8005)`. Moving the sphere
along the returned normal never exits the plane. The flat-ground shipped
test passes because there the flipped edge candidates are not worse than
the true one by enough to matter — the selection rule itself is unsound
for buried centres.

**Fix:** for centres behind the plane, use the triangle normal and the
*signed plane distance* (`pen = r − (c−closest)·tri_normal`), and select
candidates by that signed penetration (equivalently: prefer the triangle
minimizing plane distance when buried), not by edge distance.

## V2-04 — Medium — Buried-box fallback penetration is unreliable

**Where:** `heightfield.rs:446-475`, esp. `:452-455`.

When no triangle SAT-intersects (box entirely below the surface), the
fallback takes `highest` over (a) samples `ix0..=ix1.min(res-1)` — these are
*cell* indices used as *sample* indices, so the sample at the footprint’s
left/bottom cell origin (outside the footprint) is included while the
`ix1+1`/`iz1+1` sample column/row inside the footprint is excluded — and
(b) only the four footprint corners, missing interior vertices and
edge×triangle breakpoints. This is QA-07’s sampling bug reincarnated in the
fallback.

Evidence (20,000 random boxes; 6,195 entirely-below by dense sampling):
penetration disagrees with the dense-sampled footprint maximum by >5% in
**2,971/6,195 (48%)** cases. Definitive under-reports (returned pen below
the dense-sample lower bound on the true max): trial 0 pen 4.951 vs ≥6.141
expected. Over-reports are also produced (trial 5: 9.145 vs ~7.26 sampled),
consistent with out-of-footprint samples being included. No entirely-below
case was missed outright (0 misses) — the contact exists, its depth is wrong.

**Fix:** compute the maximum over the footprint exactly: clip each
triangle’s XZ polygon to the footprint rectangle and take the maximum
height over the clipped polygon vertices (barycentric height), over all
triangles in the span.

## V2-05 — Low — SAT axis skip is absolute, not scale-relative

**Where:** `heightfield.rs:613-616` (`if len < 1.0e-8 { return true; }`).

`test_sat_axis` skips any axis shorter than 1e-8 in absolute terms. For
cell=1e-9 the triangle normal has length ~1e-18 and every cross axis
|edge|~1e-9 — all skipped, leaving only the 3 box axes. F64-oracle fuzz
(8,000 random scenes per scale): unit and large(1000) scales perfect
(3884 agree, 0 FP/FN); cell=1e-9 and 1e-12 each produce **817 false-positive
contacts** (box separated only along the triangle normal/cross axes).
Impact requires cell ≲1e-4 (normal length = area ≳ cell²), so severity is
Low, but it is the same absolute-epsilon class QA-22 fixed for raycast.

**Fix:** skip only on a scale-relative test (e.g. compare squared length
against the operand magnitudes, or normalize in `f64`).

## V2-06 — Low — Box contact point can lie outside the box footprint

**Where:** `heightfield.rs:597-601` (`point: closest_point_on_triangle(center, …)`).

The returned point is the triangle point closest to the box *centre*, not a
point of the box–triangle contact. In 1,626/20,000 random trials the point’s
XZ lies outside the box footprint (e.g. point z=1.639 for a box spanning
z∈[1.70,1.96]). Consumers placing friction, effects or damage at `point`
get wrong locations. The doc (`heightfield.rs:23`) says only “closest point
on the heightfield surface”, which is accurate but invites misuse.

**Fix:** return an actual contact point (e.g. the triangle point clamped
into the box, or the deepest point of the triangle inside the box), or
document centre-closest semantics at the field definition.

## V2-07 — Medium — SpatialHash span product overflows i128 (panic / release hang)

**Where:** `broadphase.rs:180-185`.

`cell_count = span_x · span_y · span_z` in `i128`. Each span can reach
2^64 (cell indices saturate at `i64::MIN/MAX`, `broadphase.rs:146-158`), so
the product reaches 2^192 — overflowing `i128`. Probe: insert
`Aabb::new(splat(-1e30), splat(1e30))` at cell_size=1 → panic
“attempt to multiply with overflow” at `broadphase.rs:181` (debug). In
release the product wraps (2^192 mod 2^128 = 0), `cell_count > 1024` is
false, and `insert` proceeds to enumerate `i64::MIN..=i64::MAX` on x —
an effective hang/OOM, i.e. QA-13 returns for this corner. Reachable with
tiny `broadphase_grid_size` (public config) and merely large-span AABBs,
not only ±1e30 coordinates. Single-axis saturating spans work correctly
(large-object path, verified).

**Fix:** early-out per axis (`if span_x > MAX || span_y > MAX || span_z > MAX → large`,
valid since other spans are ≥1) and/or `saturating_mul`.

## V2-08 — Medium — Plane broadphase is O(planes × bodies) per substep

**Where:** `crates/physics/src/world.rs:256-289`.

Correctness verified (no missed pairs — every non-plane collider body is
paired; no duplicates — planes never enter the hash and the final
sort/dedup is belt-and-braces; plane–plane pairs are correctly absent since
`plane_contact` returns `None` for them). The cost is the concern: pairs are
generated for *every* body regardless of signed distance, then sorted, then
narrowphased, on every substep. Debug timing, 2,000 far-apart bodies,
5 steps: 0 planes 30.0 ms, 1 plane 41.1 ms, 10 planes 145.2 ms
(per-step 6.0 / 8.2 / 29.0 ms). Adaptive substepping (V2-10) multiplies
this directly.

**Fix:** filter inline during `broad_phase` with the same support-radius /
signed-distance test `plane_contact` uses (pair only if
`support_radius − signed > −margin`), retaining the O(P·N) scan but
dropping sort/narrowphase/event work for the (typical) non-penetrating
majority; longer-term, bucket bodies by signed distance per plane axis.

## V2-09 — Medium — Position iterations overshoot: same penetration applied N times

**Where:** `world.rs:314-325`, `:383-409`.

`solve_position_contact` applies `0.2·(pen−0.01)` of the *stale* contact
penetration on every iteration; the penetration is never recomputed from
current positions. Total correction is therefore linear in the iteration
count, not convergent. Probe (sphere r=1 at y=0.1, pen 0.9, exit at y=1.0):
iterations 1/3/5/8/20/100 → y = 0.278 / 0.634 / 0.990 / 1.524 / 3.660 /
17.900. Default (3) is safe; ≥6 ejects the body past the surface. (Velocity
iterations do not have this problem — the `nv > 0` guard makes
restitution exact in probe.) Note the probe first tripped on
`RigidBody::integrate` putting a zero-velocity body to sleep
(`body.rs:105-107`) before the solver — with `sleep_threshold=0` the
overshoot is exact and linear.

**Fix:** recompute penetration per iteration from the bodies’ current
positions, or distribute a fixed total (e.g. decay factor 0.8^k with the
residual recomputed), and clamp the total correction to the penetration.

## V2-10 — Medium — Adaptive substeps: global coupling cost + cap tunnelling

**Where:** `world.rs:14` (`MAX_SUBSTEPS=512`), `:189-199`, `:220-244`.

Two issues with the anti-tunnelling scheme:

1. **Global coupling.** `min_collider_extent()` takes the smallest collider
   extent over *all* bodies (including static, sleeping and distant ones),
   and `sub_steps` is global. Probe: one dynamic attacker (speed 10) plus
   one distant static r=0.001 sphere at (10000,10000,0) changed 20 steps
   from 122 µs to 36.2 ms (**~295×**) in debug — a decorative tiny collider
   anywhere taxes the whole world whenever anything moves fast.
2. **Cap tunnelling (comment overclaims).** The comment at `:190-192`
   claims tunnelling is prevented, but `min(…,512)` (`:198`) breaks the
   guarantee: probe wall (half-x 0.05 at x=5) vs sphere r=0.1 — caught at
   600/2000/6000 m/s, **tunnels at 20000 m/s (final x=331) and 60000 m/s
   (x=995)**. For thinner geometry (wall half 0.005, sphere r=0.01) the
   cap binds already around ~900 m/s by the same arithmetic
   (per-substep displacement 0.033 > interaction width 0.03).

Also note `max_dynamic_speed()` is sampled once at step start; velocities
gained mid-step (gravity over a large caller `dt`, impulses) are not
accounted — bounded by the `dt/time_step` floor in normal use.

**Fix:** per-body (or per-pair sweep) substepping: bound displacement for
each mover against the geometry it can actually reach (swept-AABB
broadphase is the principled version), exclude irrelevant tiny/static
extents from the global minimum, and document the residual speed limit
implied by the cap.

## V2-11 — Medium — Collision events multiply with substeps

**Where:** `world.rs:201-215` (events accumulate across substeps, dispatched
once at the end; contacts/events cleared at `:214-215`, so
`get_contacts()`/`get_collision_events()` are always empty after `step`).

Probe: sphere driven into a two-plane corner at (−300,−300) m/s generated
**16 events in one step** (8 adaptive substeps × 2 planes). Adding one
distant r=0.001 static sphere (forcing 512 substeps) generated **1024
events** for the same physical corner touch. Any consumer counting events
for damage/sound/gameplay triggers is charged per substep, invisibly.
(Pre-existing accumulation semantics; the new adaptive substepping
amplifies it by up to 512×.)

**Fix:** deduplicate events per body pair per `step` (keep the deepest
contact), or expose the substep index and document per-substep semantics;
decide whether the post-step clearing of `get_contacts()` is intended.

## V2-12 — Medium — Sleeping bodies never wake on impact

**Where:** `world.rs:426-432` (`effective_inv_mass` = 0 when sleeping);
`body.rs:68-73` (impulse gate), `:105-107` (sleep entry);
`wake_up` (`body.rs:110-112`) is never called anywhere in the physics crate.

Since QA-11’s fix, a sleeping body is a perfect static wall: probe —
attacker at (−3,0,0) with vx=10 vs sleeping sphere at origin: after 60
steps the sleeper is unchanged and still asleep, the attacker has stopped
dead at x=−1.946 with velocity 0 (and a residual 0.054 overlap frozen in,
because it then falls asleep itself). Shooting a sleeping crate, dropping
a boulder on a sleeping stack, or a chain collision can never wake anything.
Before the fix sleepers were (buggily) shoved positionally; now they are
inert scenery.

**Fix:** wake a sleeping body when a contact’s closing speed / impulse
exceeds a threshold (before solving that contact), so impact propagates
through sleeping islands.

## V2-13 — Medium — Streaming eviction protects predicted focus, not the camera

**Where:** `streaming.rs:241-263` (focus = camera + velocity·anticipation;
`focus_distances` stores `min(dist_camera, dist_focus)`), `:366-401`
(containment tested against `last_focus_point` = predicted focus).

QA-06’s fix (“never evict the chunk containing the focus”) is implemented
against the *predicted* point, while distances used for ordering are the
min(camera, focus) distances — two different notions in one sort. Probe
(budget fits 1 of 3 chunks, camera over chunk 0, anticipation 10 s,
velocity 20 m/s → focus over chunk 2): survivor is chunk 2 in 6/6 trials;
chunk 0 then ends every subsequent frame `Unloaded` (loaded and evicted
within the same `update`, since `process_load_queue` at `:310` runs before
`enforce_memory_budget` at `:313`) — a permanent terrain hole under a
moving camera plus a wasted load/evict cycle per frame. Zero-velocity
behaviour is correct/deterministic (survivor `[0]`).

**Fix:** protect the camera-containing chunk first (then predicted-focus),
and store one consistent distance (to the camera, or to the focus) for
eviction ordering.

## V2-14 — Low — Load priority ties are hash-order random

**Where:** `streaming.rs:266-272` (requests collected from a `HashMap`,
sorted by distance only).

Two chunks equidistant from the camera (bounds distance 50 each), load
budget 1/frame: over 30 fresh managers the first loaded chunk split
**16 / 14** between the two ids. Eviction got a `SectorId` tiebreak
(`streaming.rs:393`); load ordering did not.

**Fix:** sort by `(distance, SectorId)`.

## V2-15 — Medium — Water sanitization gaps: directions, positions, huge slopes

**Where:** `water.rs:104-136` (`wave_params`), `:140-146` (`wave_phase`),
`:155-163` (`surface_normal`), `:167-179` (`flow_velocity`).

The sanitizer checks `dir_len < 1e-6` but not finiteness: `wave_direction`
NaN or ∞ gives `dir_len` NaN/∞ (both pass `< 1e-6` = false), direction
becomes NaN, and `surface_height = NaN`, `surface_normal = (NaN, 1, NaN)`.
`flow_direction` NaN/∞ → `flow_velocity = (NaN, 0, 0)`. Non-finite `pos`
(∞/NaN) → height NaN (`f64::fract(∞)` is NaN), normal NaN. Huge *finite*
amplitude: amp=1e30, length=1e-3 → slope ~6e33, `normalize()` length
overflows to ∞, normal collapses to the **zero vector** `(−0, 0, −0)`;
amp=1e38, length=8 → slope overflows to ∞, normal `(−inf, 1, NaN)`.
All reproduced by probe; the original QA-14 cases (NaN/∞ amplitude,
degenerate length, vertical directions, large-time phase) are fixed.

**Fix:** treat non-finite direction components as degenerate (calm/zero
flow); sanitize `pos` (or document finite-only); compute the normal with a
slope clamped in `f64` (or divide the unnormalized normal by its max
component before normalizing) so finite inputs always yield a finite unit
normal.

## V2-16 — Low — Buoyancy cap formula is not scale-safe

**Where:** `water.rs:196-205`.

`h²(3r−h)/(4r³)` in `f32` under/overflows: r=1e-15 → half-submerged returns
0.333 (expect 0.5), centre+0.5r returns 0 (expect 0.15625); r=1e-20/1e-30
→ NaN (0/0); r=1e13/1e20/1e30 → NaN (∞/∞). Correct and exact for
1e-6…1e12 (probe). The dimensionless value only needs `t = h/(2r)`:
fraction `= t²(3−2t)`.

**Fix:** compute via the normalized `t` (in `f64` for the
`(surface−centre)/r` ratio), clamp `t` to [0,1].

## V2-17 — Low — NaN shoreline depth falls through to `Inland`

**Where:** `water.rs:213-229` (chain of `>`/`>=` comparisons), `:182-189`.

`terrain_height = NaN` → depth NaN → every comparison false → `Inland`.
Everything else about QA-16 (boundaries at ±width, zero/negative/NaN/∞
widths) verified fixed.

**Fix:** explicit non-finite depth guard with documented zone.

## V2-18 — Low — NaN `inv_mass` (public field) poisons solver velocity

**Where:** `world.rs:426-432` (raw `inv_mass` returned for awake dynamics),
`:342-363` (NaN comparisons bypass `<= 0` guards → impulse NaN applied).

`set_mass` sanitizes, but `inv_mass` is a pub field: probe with
`inv_mass = NaN` on a dynamic sphere hitting a plane → velocity `(NaN,NaN,NaN)`
after one step (position survived this step only because
`f32::max(NaN, 0) = 0` in the positional term). Negative `inv_mass` is
handled accidentally (sums ≤0 return early).

**Fix:** `effective_inv_mass` returns 0 for non-finite or negative values.

## V2-19 — Low — Streaming memory accounting can overflow

**Where:** `streaming.rs:335` (`current_memory_bytes += chunk.memory_size_bytes`).

Two chunks of `usize::MAX` bytes → panic “attempt to add with overflow” at
`streaming.rs:335` in debug (probe); release wraps the budget to a small
number and eviction logic then misbehaves silently. Unload already uses
`saturating_sub` (`:352-355`).

**Fix:** `saturating_add`.

## V2-20 — Low — `SpatialHash::query` order nondeterministic for large bodies

**Where:** `broadphase.rs:269-281` (iterates `large_bodies` HashMap).

`candidate_pairs` was sorted (QA-17), but `query` appends large bodies in
HashMap iteration order: three fresh hashes with large ids {10,20,30,40,50}
returned `[20,40,50,10,30]`, `[50,40,10,30,20]`, `[40,20,30,10,50]`.
`PhysicsWorld` does not use `query`, so impact is limited to direct
`SpatialHash` consumers who assumed determinism.

**Fix:** sort the large-body findings (or store large bodies in a
`BTreeMap`).

## V2-21 — Low — SpatialHash input-contract inconsistencies

**Where:** `broadphase.rs:51-56` (`Aabb::new`), `:171-176` (`insert`),
`:327-346` (large-object pairing).

1. `Aabb::new(Vec3::new(NaN,0,0), Vec3::ONE)` discards the NaN endpoint via
   `f32::min/max` semantics, producing the finite phantom box x∈[1,1];
   `insert`’s finite check (`:173`) runs *before* normalization (`:176`)
   but after the caller’s `Aabb::new`, so this phantom is accepted and
   queryable (probe: body 9 found at (1,0,0)). A literal NaN struct is
   rejected — the two construction paths disagree.
2. The large-object path pairs a large body with any id present in the
   caller’s `aabbs` map even if that id was never inserted into the hash
   (probe: never-inserted id 4 produced pairs `(1,4),(2,4)`), while the
   cell path cannot. Contract is undocumented.

**Fix:** propagate NaN in `Aabb::new` (or document the discarding);
require large-path partners to be present in the hash, or document that
the caller’s map is authoritative.

## V2-22 — Low — Triangle normals collapse at extreme scales

**Where:** `heightfield.rs:652-654`, `:559`; supporting
`crates/math/src/vec.rs:92-103` (`length_squared` under/overflows, then
`normalize` returns the input unchanged or divides by ∞).

Probe: flat field cell=1e-12 → `normal_at` = `(0, 1e-24, 0)` (length 0);
cell=1e-20 → `(0, 1e-40, 0)`. Heights `[0,1e38,0,1e38]`, cell=1 →
normal `(−0, 0, 0)`. Hits register correctly at these scales (QA-22’s
det-epsilon fix works); the normals consumers receive do not.

**Fix:** scale-tolerant normalize for cross products (divide by the
largest component first, or compute in `f64`).

## V2-23 — Low — QA-21 public-field bypass remains

**Where:** `heightfield.rs:33-43`, `terrain.rs:24-34` (all fields `pub`).

Constructors now reject non-finite heights (verified), but struct literals
and post-construction mutation bypass everything: probe —
`Heightfield{resolution:0,…}.extent()` panics (subtract overflow,
`heightfield.rs:77`); `TerrainChunk{resolution:0,…}.lod_stride()` panics
(`terrain.rs:201`); mutating `heights[0]=NaN` after construction gives
finite `bounds()` (min/max discard NaN) with `height_at = Some(NaN)`.

**Fix:** private fields with accessors, or defensive clamps in
`extent`/`sample`/`lod_stride` and NaN guards in `bounds`/`height_at`.

## V2-24 — Low — Terrain border normals: chunk-local seam, residency-dependent streamer normal

**Where:** `terrain.rs:144-170` (chunk-local one-sided normal, unchanged),
`:347-379` (streamer cross-chunk normal).

Probe (global `h=x²`, slope 8 at the border x=4): chunk A local normal has
slope 7 `(−0.990, 0.141, 0)`, chunk B local slope 9 `(−0.994, 0.110, 0)` —
the original QA-18 seam, still present for direct `TerrainChunk::normal_at`
users. The streamer normal is correct (slope 8) only while *both* chunks
are resident; with the neighbour not yet streamed it falls back to the
one-sided slope-7 normal, so border normals change when neighbours
load/evict.

**Fix:** document `TerrainChunk::normal_at` as intra-chunk only (and steer
border queries to the streamer), or accept neighbour-aware stencils in the
chunk API.

---

## Areas verified with no defect found

- **`candidate_pairs` ≡ brute force:** 200 randomized scenes (mixed
  normal/large, touching and nested boxes) — 0 mismatches; large–large
  pairs generated once (seen-set), stats count unique pairs.
- **Box SAT (normal scales):** independent f64 oracle — 0 false
  positives/negatives and 0 penetration mismatches at unit and ×1000
  scales (8,000 trials each); shipped steep-slope and last-row-peak cases
  pass with sane normals.
- **Terrain LOD:** independent oracle worst error 2.1e-5 over
  res 2..=40 × 3 LODs × 300 samples; no freeze/discontinuity at partial
  strips (height, if not normal, is continuous).
- **Solver sane-parameter behaviour:** restitution exact (no iteration
  compounding), friction slows tangential motion, 3-stack settles without
  jitter growth, damping frame-rate independent, `dt`/time-step guards
  never hang.
- **Streaming lifecycle:** teleport cancels queued *and* active chunks;
  re-register (queued or resident) accounts exactly once; NaN camera and
  ∞ velocity inputs do not panic `update`.
- **Water sane parameters:** height/normal analytic consistency, phase
  precision at t=1e7, degenerate-length/amplitude calm fallback, and the
  full shoreline boundary table behave as documented.
- **Plane broadphase correctness:** no missed pairs, no duplicate pairs,
  plane–plane correctly produces nothing (see V2-08 for cost only).

## Suggested fix order

1. V2-01 (far-edge rays), V2-03 (sphere-below steep), V2-04 (buried box),
   V2-07 (i128 overflow) — correctness panics/wrong contacts.
2. V2-09 (iteration overshoot), V2-13 (eviction hole), V2-12 (sleep wake),
   V2-15 (water sanitization) — config/intent-level wrong behaviour.
3. V2-08/V2-10/V2-11 (plane/substep/event costs) — performance and event
   semantics, best redesigned together (swept/per-body substepping).
4. V2-02, V2-05, V2-06, V2-14, V2-16…V2-24 — scale/tolerance/contract
   hardening.

All probes referenced above were run from the scratch crate in
`%TEMP%\opencode\qa-world-physics-v2` against the unmodified repo sources.
