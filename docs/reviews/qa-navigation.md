# QA Review — Navigation upgrade (`crates/world/src/navigation.rs`, commit 37fd6fc)

Read-only adversarial review. No source modified. Probes were run from an external
crate in `%TEMP%\opencode\navqa` using only the public API of `ow-world`, with an
independent Dijkstra oracle (dense-sampled geometry checks for smoothed
segments), plus the in-tree test suite.

Baseline test runs:

- `cargo test -p ow-world` — **82 passed, 0 failed** (includes the 17 navigation tests).
- Probe: 240 randomized hierarchical/plain cost-equality queries vs oracle — **0 failures**,
  max |Δcost| = 7.6e-6 (f32 noise); 200 randomized portal queries vs oracle — **0 failures**.

Line numbers refer to `crates/world/src/navigation.rs` at HEAD (unchanged since 37fd6fc).

---

## Findings summary

| # | Severity | Title | Key lines |
|---|----------|-------|-----------|
| F1 | **High** | Reused scratch returns `None` after grid-size growth — generation reset collides with stale stamps | 827–843 (triggered via 66–70, 339, 381) |
| F2 | Medium | NaN world position / NaN origin maps to cell (0,0); `find_path` returns a path with NaN points and NaN length | 207–219, 355–369 |
| F3 | Medium-low | `find_path` exact-endpoint substitution breaks the walkable-segment invariant on the first/last segment (pre-existing) | 355–369 |
| F4 | Medium-low | Unchecked `width * height` overflows: debug panic at construction, release silently builds a corrupt grid | 104, 149 |
| F5 | Low | Latent: hierarchical mode + portals would be inadmissible/inconsistent — safety relies solely on the caller-side guard | 397–423, 495–516 |
| F6 | Low | "Exact/optimal" A* is epsilon-tolerant: absolute 1e-5/1e-6 cut-offs + closed nodes never reopen | 448–456, 486, 504, 620 |
| F7 | Low | Portal cost `+inf`/`NaN`/`<= 0` silently becomes the cheapest admissible cost | 304–318 |
| F8 | Low | Smoothing-cap docs overstate the identity boundary and the linear-cost claim | 11–14, 39–42, 715–741 |
| F9 | Low | Test gaps: portal-endpoint test never checks `points`; scratch tests are same-size only (misses F1) | 1043–1054, 1110–1141 |
| F10 | Low | Thread-local `RefCell` borrow held across the whole query — reentrancy would panic (no callback exists today) | 339, 380–382 |
| F11 | Low | `nearest_walkable` radius cast wraps for huge radii; scan is O(radius²) with no clamp | 233–260 |

---

## F1 — High — Scratch generation reset on growth corrupts reused scratch (TLS included)

**Lines:** `NavScratch::begin` 827–843; exposed by the new thread-local wrappers 66–70, 339, 380–382.

`begin()` grows the flat arrays when a *larger* grid arrives and resets
`self.generation = 0` (line 833), so the new query runs with generation **1**.
But `seen`/`closed` for the previously used prefix keep their old stamps —
including `1` from the very first query ever run on that scratch. The new
search therefore treats stale cells as already seen/closed: most commonly the
start cell itself is "closed" (stamp 1), gets popped and skipped at line 448,
the heap drains, and the query returns `None` for a reachable goal. This code
is pre-existing, but 37fd6fc made it reachable: before, every wrapper call
allocated a fresh scratch (generation always started at 0 over zeroed arrays).

**Evidence** (probe `growth`, explicit scratch — identical via thread-local):

```
small 4x4 first:                 Some((4.2426405, 4))
same scratch then large 10x10:   None            <-- BUG
fresh scratch large 10x10:       Some((12.727921, 10))
tls small:                       Some(4.2426405)
tls large after small:           None            <-- BUG
two small 8x8 queries, then grow to 20x20: None   <-- BUG
threads: 4/4 threads (Some(4.24), None) for 4x4 -> 16x16
```

Note the trigger needs a prior *searched* query on the smaller grid (any
successful or exhausted search stamps the start cell); shrinking afterwards is
fine, which is why the same-size in-tree tests (1110–1141) pass. Any engine use
that runs the convenience wrappers across grids of increasing size (e.g.
streamed districts, a small test grid before the real one) silently loses
paths. The only in-repo caller today (`src/bin/benchmark.rs:2810–2818`, single
512×512 grid) is unaffected.

**Fix:** don't reset the generation on growth — just increment (the wrap-to-0
handling at 837–841 already re-zeroes correctly):

```rust
if self.g.len() < cells {
    self.g.resize(cells, 0.0);
    self.came.resize(cells, usize::MAX);
    self.seen.resize(cells, 0);
    self.closed.resize(cells, 0);
    // generation must NOT reset: existing stamps must stay != next generation
}
```

Add regression tests: explicit scratch small→large and TLS `find_path_cells`
small→large (both currently return `None`).

## F2 — Medium — NaN inputs map to cell (0,0) and produce NaN paths

**Lines:** `cell_at` 207–219; substitution/length 355–369; origin accepted verbatim in `new` 96–115.

`fx < 0.0` is false for NaN, and `NaN.floor() as usize` saturates to 0, so a NaN
coordinate silently becomes cell 0 instead of `None`. `find_path` then happily
returns a path whose first point and total length are NaN.

**Evidence** (probe `edges`):

```
cell_at(NaN x) = Some((0, 0))
find_path((NaN,0,0.5), (9.5,0,0.5)) = Some((cost 9.0, length NaN, first point (NaN, 0, 0.5)))
cell_at(NaN z) = Some((0, 0))   ... same shape
NaN origin: cell_at(world_of(2,2)) = Some((0, 2));  cell_at((0.5,0,0.5)) = Some((0, 0))
```

(`±inf` and 1e30 correctly return `None`.) A NaN agent position fed back into
steering would poison it permanently — precisely the failure mode the recent
input-sanitization fixes elsewhere in this codebase removed.

**Fix:** reject non-finite components in `cell_at` (`if !fx.is_finite() || !fz.is_finite() { return None; }`)
and sanitize `origin` in `new` the same way `cell_size` already is
(non-finite → `Vec3::ZERO`). Regression tests: `cell_at(NaN) == None`, `find_path(NaN, _) == None`.

## F3 — Medium-low — Exact endpoint substitution can route the first/last segment through a blocked cell

**Lines:** `find_path_with` 355–369 (pre-existing, unchanged by 37fd6fc).

Smoothing validates segments between cell *centres*. Afterwards the first/last
points are replaced with the caller's exact position inside the start/goal
cell. The shifted segment was never re-validated and can cut through the
interior of an adjacent blocked cell.

**Evidence** (probe `endpointgeo`: 3000 seeds × random 12×12 grids, random exact
start point inside its cell; dense sampling of every returned segment):
8 paths with a blocked-interior first segment in the first ~410 seeds, e.g.
seed 45: exact start `(3.78, 4.12)` → next point `(4.5, 6.5)` passes through
blocked cell `(4,4)` at t=0.30, while the corridor correctly goes
`(3,4)→(3,5)→(4,6)`. All hits so far are segment 0; the goal-end substitution
(360–364) is the identical construction and has the identical flaw by symmetry.

**Fix:** keep the start/goal cell centre as an extra waypoint
(`[exact, centre(start_cell), …]` / `[…, centre(goal_cell), exact]`) — the
exact→centre segment stays inside one walkable cell — or fall back to the
centre point when the shifted segment fails a supercover/dense-sampling check.

## F4 — Medium-low — Unchecked `width * height` overflows (release builds a corrupt grid)

**Lines:** 104 (`let count = width * height`), 149 (`cell_count`), 153 (`index`).

Debug: `NavGrid::new(1<<32, 1<<32, …)` panics with "attempt to multiply with
overflow" at line 104 (probe `huge-dims`, exit 101). Release: the product wraps
to 0, construction "succeeds" with `width = height = 4294967296`, `cell_count() = 0`
and empty vectors, and the first query panics with index-out-of-bounds at line
169. Reaching this needs absurd dimensions, but fail-fast at construction beats
a delayed panic in release.

**Fix:** `let count = width.checked_mul(height).expect("NavGrid cell count overflow");`
in `new`, and store the count (or checked-mul in `cell_count`).

## F5 — Low (latent) — Cluster heuristic is inadmissible if ever combined with portals

**Lines:** guard at 397–399; trusting `find_path_cells_impl` at 401–423; portal expansion 495–516; cluster graph 631–689.

On the public path this is safe: `use_hierarchy()` returns false whenever
`portals` is non-empty, so `cluster_h` is `None` for portal grids. But the
safety lives entirely in the one caller. `find_path_cells_impl(..., hierarchical: true)`
respects the flag blindly, and portal edges consume `cluster_h` (508–509).
The cluster graph models only grid adjacency (631–689), so with a portal
shortcut across a wall, `cluster_dist` at the portal source reflects the long
way around (or ∞) while the true remaining cost is the cheap portal — the
heuristic overestimates (inadmissible) and is inconsistent across the portal
edge: portal cost is only clamped to ≥ the *octile* endpoint distance
(269–272, 311–314), which says nothing about the cluster distance. A* both
prunes and terminates on first goal pop, so costs could come back suboptimal.
Unreachable through today's public API; a trap for the next caller.

**Fix:** enforce inside the impl, not just at the call site:
`let hierarchical = hierarchical && self.portals.is_empty();`
plus an internal test driving `impl(..., true)` on a portal grid vs plain.

## F6 — Low — "Exact/optimal" A* is epsilon-tolerant; closed nodes never reopen

**Lines:** update cut-off 486, 504 (`tentative + 1.0e-5 < g`); cluster Dijkstra cut-off 620 (`1.0e-6`); closed-skip 448–456.

Improvements ≤1e-5 are discarded, and an improved `g` for an already-closed
node is recorded (487–491) but its re-pushed heap entry is skipped as closed
(448–449) — successors never benefit. Cluster distances can likewise sit up to
~1e-6/hop above the true coarse optimum, a formal (tiny) inadmissibility. At
normal scales this is noise — the 240-query oracle run's worst |Δcost| was
7.6e-6 — but the absolute epsilons don't scale: with `cell_size = 1e-3` a step
costs ~1e-3 and 1e-5 discards 1% refinements; with huge `cell_size`, f32
rounding in the octile heuristic (521–526) can exceed 1e-5 and break
consistency outright. Docs claim A* "remains exact"/"optimal" (20, 528–530).

**Fix:** scale-aware epsilon (relative to step cost) or drop it and allow
reopening closed nodes on strictly better `g`; at minimum document the tolerance.

## F7 — Low — Portal cost `+inf` / `NaN` / `<= 0` silently becomes the minimum cost

**Lines:** `portal_cost` 304–318, esp. 312–316.

Any non-finite or non-positive requested cost falls back to
`min_cost.max(cell_size)` — the cheapest admissible portal. Probe `portals`,
wall at x=5, portal (4,5)→(6,5), walk-in/out = 4:

```
req=inf  -> total cost 6.0   req=NaN -> 6.0
req=0    -> total cost 6.0   req=-3  -> 6.0    (all = min_cost 2 + 4)
```

`+inf` is the surprising one: a caller asking for a near-impassable link gets
the cheapest one. (Finite-but-too-small costs being raised to the octile
floor is documented at 269–272 and is fine.)

**Fix:** decide and document: reject non-finite/≤0 requests (ignore the link),
or map `+inf` to `f32::MAX`. Silence is the bug.

## F8 — Low — Smoothing-cap documentation overstates identity range and linearity

**Lines:** module doc 11–14, cap doc 39–42, `smooth_indices` 715–741.

Two inaccuracies, no correctness impact (validity verified below):

1. **Identity boundary.** "Corridors shorter than the cap smooth exactly as
   before" — actually per-anchor identity holds while the uncapped reach is
   within 65 indices (64 successful probes land on anchor+65; the next probe,
   which would fail or end the corridor, is never needed). Probe `smoothing`,
   open row: len 66 → 2 points (identical); len 67 → 3 points
   `[0.5, 65.5, 66.5]` vs uncapped 2. So identity extends *past* the stated
   range (66-cell corridor) and the real threshold is reach-span ≤ 65, not
   corridor length ≤ 64.
2. **"Linear / O(n)" claim.** Probes per anchor are bounded (64), but each
   probe costs O(line length) in Bresenham steps; a portal-heavy corridor
   (repeated long jumps) costs O(n · cap · grid-span) worst-case. The claim
   holds (with a ~cap-sized constant) only for grid-step corridors.

**Fix:** reword both docs; optionally budget Bresenham steps instead of probes.

## F9 — Low — Tests don't pin the behaviours their names claim

**Lines:** portal smoothing test 1043–1054; scratch tests 1110–1141; hierarchy test 1060–1093.

- `portal_smoothing_keeps_both_endpoints` asserts only that the *cells* contain
  both endpoints — never that `points` does. (Behaviour itself is correct:
  probe points for the wall case are `[(2,5),(4,5),(6,5),(8,5)]`.)
- Scratch-reuse and TLS tests reuse a single grid size, so they cannot catch
  F1 (growth). Ascending-size reuse is the regression test needed.
- Hierarchy equality is one hand-built maze; the randomized oracle property
  (240 queries in this review, 0 failures) belongs in-tree as a seeded test.

**Fix:** assert on `points` cells in the portal test; add small→large scratch
and TLS tests; add a seeded random cost-equality test (hier vs plain/Dijkstra).

## F10 — Low (latent) — Thread-local borrow held across the query; reentrancy would panic

**Lines:** `NAV_SCRATCH` 66–70; borrows at 339 and 380–382.

`scratch.borrow_mut()` is held for the entire search. There is **no** user
callback anywhere in the query path today (no closure parameters in
`find_path*`/`smooth_indices`/`line_walkable`), so a nested query on the same
thread cannot be triggered through the public API — this is latent, not live.
But if a future cost/on-expand hook reenters `find_path`, the inner call panics
with "already mutably borrowed" instead of degrading. (Calling from a
thread_local destructor during teardown would likewise panic in `.with()`.)

**Fix when hooks appear:** `try_borrow_mut()` with a fresh local `NavScratch`
fallback on contention; document the non-reentrancy until then.

## F11 — Low — `nearest_walkable` radius handling (`as isize` wrap, quadratic scan)

**Lines:** 233–260, esp. 241 (`1..=max_radius as isize`).

`max_radius > isize::MAX as usize` wraps negative → empty range → spurious
`None`; moderate-but-large radii cost O(radius²) cell probes with no clamp to
grid size. The only in-tree caller passes 4 (352–353), so this is public-API
robustness only.

**Fix:** clamp/saturate the radius to `max(width, height)` with a checked cast.

---

## Verified — no defect found

- **Hierarchical admissibility/consistency (portal-free).** Cluster edge weight
  is the minimum crossing step in either direction (678–681), so any fine path's
  crossing steps sum to ≥ the corresponding coarse path (intra-cluster travel
  only adds cost); `cluster_dist` is a true lower bound, consistent across
  boundary edges, and `max(octile, cluster)` of two consistent heuristics stays
  consistent (531–551). The ∞ fallback (420–422, 543–547) is safe: a fine edge
  from a finite cluster into an ∞ cluster would itself create the missing
  cluster edge. Empirically: 240 seeded queries (sizes 64×64…37×129 incl.
  off-by-one cluster boundaries, densities 0–38%, costs 1/2/4/8, cell sizes
  0.37/1/2.5) matched an independent Dijkstra oracle exactly (worst Δ 7.6e-6),
  reachability always agreed, and dense-sampled smoothed geometry never entered
  a blocked cell.
- **Cluster cache invalidation.** Every mutator touches the version on actual
  change (`set_blocked` 172–180, `set_cost` 184–197, portals 273–297), and the
  cache key (589–593) is `(version, width, height)`. Probe `cache` on an 80×80
  hierarchical grid, one reused scratch: open gap → 60.0, reclose → 104.02443,
  `set_cost(41,·)=8` → 111.02443 — all oracle-exact. Clones share the version
  initially but diverge correctly on mutation (untouched clone 104.02443 vs
  oracle; mutated clone 76.56857 vs oracle 76.568565). Portal add/clear on a
  sealed large grid: None → 60.0 → None → 60.0 after opening, all correct.
  (Key omits `cell_size` — only theoretical: distinct grids get distinct
  versions, clones share `cell_size`, and wrap needs 2^64 mutations.)
- **Portal routing.** 200 seeded random grids with up to 6 mixed
  bidirectional/one-way portals vs oracle: 0 failures (costs, reachability,
  corridor-cost recomputation, segment validity). One-way direction respected
  (L→R Some(6.0), R→L None); a destination blocked after `add_portal` is not
  used (None); positive clamped costs + generation-stamped closed set make
  cycles harmless. Smoothed points keep both portal endpoints in the wall
  cases probed; any skipped endpoint is via a line-of-sight segment instead.
- **Smoothing cap validity.** Above the cap the output is still valid: every
  emitted segment is either LOS-probed or a single corridor step (718–741);
  open-row len 200 → 5 points with endpoints preserved; detour-corridor and
  randomized geometry checks clean. The cap only ever *shortens reach*.
- **Scratch reuse (same size) and threads.** Same-size reuse is stable
  (generation increments; existing test 1110–1141 valid). Per-thread TLS does
  not interfere across threads (4-thread probe deterministic apart from F1,
  which fires identically in each thread). Trade-off noted: buffers never
  shrink, so a thread retains its largest grid's arrays — documented intent
  (826), acceptable.
- **Endpoints/unreachable/zero-size.** Unreachable and OOB endpoints return
  `None` without panicking; blocked endpoints snap within radius 4 in
  `find_path` (353) and return `None` in `find_path_cells` by design. Zero
  dimensions clamp to 1 (97–98: 0×0 → 1×1, queryable) and non-finite/≤0
  `cell_size` becomes 1.0 (99–103) — verified; infallible-constructor
  sanitisation, worth a doc line but not a defect.
