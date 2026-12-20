# Performance snapshot re-audit - open hot-path rows at HEAD

Independent re-audit of every row of `docs/reviews/performance.md` that its
superseded-snapshot banner still marks **open** (`:11,14,15,17,18,19,23` and the
also-rans at `:22,24,25`). Read-only: no source file was modified, only this
report was written. This is a trace, not a benchmark - no number below is
claimed without a recorded run.

- **HEAD at audit:** `6da5f90` ("docs: the YCD and converter rows are closed").
  HEAD moved while the audit ran (`c6a393d` -> `6da5f90`, docs-only commits);
  line numbers can drift again, so every finding below also names its symbol
  or test.
- **Method:** read the row, read the cited code at HEAD (`git grep -n ...
  HEAD` / `git show HEAD:...` for any file another package was editing), then
  `git blame -L` the line to recover the fixing commit. Nothing was judged from
  the old review text alone.
- **Working tree:** other packages were editing files while this ran
  (at audit time: `crates/asset/src/async_streamer.rs`, `crates/audio/src/audio_system.rs`,
  `crates/platform/src/settings.rs`, `crates/render/src/gpu_deferred.rs`,
  `prologue/src/app.rs`, `prologue/src/geom.rs`, `prologue/src/menu.rs`,
  `prologue/src/render.rs`). Every citation was verified against HEAD, not
  against those in-progress edits.
- **No GTA V comparison is made here**, and none may be derived from this
  document. The rows below are allocation counts and code structure, not
  frame-rate claims.
- **Out of scope:** rows the banner already marks *Fixed* (1, 3, 4, 7, the
  navigation and RPF also-rans) are not re-traced; the package names only the
  open rows. The GPU smoke was not run.

## Method and limits

**No benchmark was run.** The documented benchmark figures
(`BENCHMARKS.md`) are historical frame times from other revisions, and the
rows here are per-frame allocation/thread-spawn questions that a frame-time
number cannot attribute. On a shared, concurrently building host any timing
would be noise, so every row is marked **unmeasurable** in the timing sense and
is traced structurally instead. The benchmark record is another package's file
(W26-11, `docs/reviews/wave-26-cpu-benchmark.md`).

**One test was run**, because `ow-physics` was clean and already built:

```
cargo test -p ow-physics -j 2 broadphase_steady_state_does_not_reallocate
-> 1 passed; 0 failed; 0 ignored; 152 filtered out
```

All other pins below are static evidence (test present in the shipped suite,
blamed to the fixing commit), not observed pass/fail. Prologue pins were not run
because `prologue/` carried other packages' in-progress edits, so a result would
not be attributable to this package.

Counts: **10 open rows re-audited - 1 FIXED, 9 STILL OPEN (in part), 0
SUPERSEDED, 0 NOT REPRODUCIBLE.** "Still open (in part)" means at least one
named item of the row is fixed and at least one is still present at HEAD.

| # | Row (performance.md) | Verdict at HEAD | Primary evidence |
|---|---|---|---|
| 2 | Software deferred spawns ~13 scoped thread batches/frame | STILL OPEN (in part) | cached `worker_bands` `deferred.rs:660-669`; scoped spawn `:679-697`; serial cube faces `:1645-1647` |
| 5 | Prologue dynamic geometry | STILL OPEN (in part) | fixed `geom.rs:285`, `assets.rs:1342-1351`, `vehicles.rs:25-28,1301-1315`; open `actors.rs:515,606,631` |
| 6 | GPU deferred CPU overhead | STILL OPEN (in part) | uniform cache `window.rs:3126,3434`; palette scratch `gpu_deferred.rs:4180,13179-13185`; per-object layout `:4471-4485` |
| 8 | HUD/UI rebuilt from scratch every frame | STILL OPEN (in part) | HUD tree cache `hud.rs:1743-1745,1894-1897`; pause cache `app.rs:2723-2749`; per-glyph `glBegin` `hud.rs:185-202` |
| 9 | `PhysicsWorld` O(n²), unwired `SpatialHash`, linear dedup, EPA allocation | STILL OPEN (in part) | broadphase wired `world.rs:414-418`; generation dedup `broadphase.rs:255-280`; EPA allocs `gjk.rs:795-796,814` |
| 10 | Streaming managers rebuild + sort every frame | STILL OPEN (in part) | focus skip `texture_streamer.rs:390-400`; `StreamingManager::update` still allocates+sorts `streaming.rs:561-592` |
| 22 | `read_many` polls with 1 ms sleeps, streamer per batch | STILL OPEN (in part) | condvar wait `assets.rs:1962-1982` (`fe7a995`); `AsyncStreamer::new` per call `:1948` |
| 23 | Particle build / skinning APIs allocate per call | STILL OPEN (in part) | `build_vertices_into` `particles.rs:544-560`; `apply_skinning` still allocates `skinning.rs:261-272` |
| 24 | Cloth collision is particles x colliders | STILL OPEN (in part) | union broadphase + reused scratch `cloth.rs:317-418` (`fe7a995`, `888917f`); inner collider scan `:377-416` remains |
| 25 | BMP export writes 3 bytes per pixel call | FIXED | row-buffered write `rasterizer.rs:233-243` (`888917f`); pin `:2348` |

---

## Rows

### 2 - Software deferred spawns ~13 scoped thread batches per frame - STILL OPEN (in part)

Fixed: `worker_bands()` is cached in a `OnceLock` (`crates/render/src/deferred.rs:660-669`,
`0c29a45`), so `available_parallelism()` is not re-queried.

Still present at HEAD:

- `parallel_bands` still creates a fresh `std::thread::scope` and spawns one
  scoped thread per band on every call (`deferred.rs:679-697`); there is no
  persistent pool ("without a global pool", `:674-678`). `worker_bands().min(...)`
  is consulted at 13 per-frame sites (`:1566,1820,2164,2337,2358,2389,2409,
  2436,2459,2480,3917,3956,3991`), plus the explicit scopes at `:691,1573,
  1849,2481`.
- The point-light cube still rasterises its six faces serially, one
  `rasterize_shadow` call after another (`deferred.rs:1645-1647`).
- Each shadow band still re-traverses the whole scene through
  `for_each_shadow_object` and re-projects every triangle (`deferred.rs:1577-1600`);
  no pre-projected/binned triangle cache exists in the file.

Routing: no package in `wave-26-triage.md` covers this; the file has no wave-26
owner. Follow-up for the Lead if the deferred CPU cost matters.

### 5 - Prologue dynamic geometry (normal matrix, fallback meshes, retarget alloc) - STILL OPEN (in part)

Fixed at HEAD:

- The inverse-transpose normal matrix is computed once per mesh in
  `append_transformed` (`prologue/src/geom.rs:283-285`, `fcbbba9`).
- `retarget_actor` builds its texture list only after the miss-path early-out
  and reuses `material_scratch` (`prologue/src/assets.rs:1342-1352`, `ed634dba`).
- The fallback SUV body is a `OnceLock` template (`prologue/src/vehicles.rs:25-28`,
  `b3c1a09`) and the wheel mesh is cached per drawn radius
  (`vehicles.rs:1292-1315`, `2ea13bb`).

Still present at HEAD:

- `gun_mesh()` is rebuilt for every aiming actor every frame:
  `let gun = gun_mesh();` (`prologue/src/actors.rs:606`) with the builder at
  `:631-639` returning a fresh `MeshBuf`.
- The dead-actor fallback humanoid is rebuilt per draw:
  `crate::geom::build_fallback_humanoid([...])` (`actors.rs:515-525`).
  `build_body` is the per-actor-per-frame fallback path (`prologue/src/mission.rs:3326`).

Routing: no wave-26 package covers `actors.rs`; `prologue/src/geom.rs` is
another package's file this wave, so the residual is a follow-up.

### 6 - GPU deferred CPU overhead (uniform lookup, `format!`, VAO, bone palette) - STILL OPEN (in part)

Fixed at HEAD:

- Uniform locations are resolved once per program and looked up through a
  cache: `uniform_cache` (`crates/platform/src/window.rs:3126`) behind
  `get_uniform_location` (`:3434`), and the lighting/geometry uniform structs
  resolve their locations at setup (`crates/render/src/gpu_deferred.rs:2472-2500`),
  so the per-light `format!` calls run once, not per frame (`7716d20`).
- The bone palette uses one scratch buffer for the whole frame: one
  `Vec<f32>` per frame (`gpu_deferred.rs:4180`), cleared and reserved in
  `pack_bone_palette_into` (`:13179-13185`) and reused for every object at
  `:4226,4250`.

Still present at HEAD:

- The vertex layout is still re-bound per object: `bind_vertex_layout` is
  called for every draw inside `draw_object_arrays`
  (`gpu_deferred.rs:4471-4485`), which runs per object at `:4269` and `:4551`
  (overlay at `:9809`). The layout body re-enables and re-points 8 vertex
  arrays plus the 4 instance columns when instancing (`:13572-13607`).

Routing: `gpu_deferred.rs` is owned this wave by W26-18 (`gl-object-lifecycle`),
which does not cover vertex-layout rebinding. No other wave-26 package does.

### 8 - HUD/UI rebuilt from scratch every frame - STILL OPEN (in part)

Fixed at HEAD:

- The retained HUD trees and the command vector are cached and reused:
  `HudTreeCache` (`prologue/src/ui.rs:3216`), `trees` (`:3232`),
  `layout_trees_into` (`:3251`), `draw_commands` (`:3291`), driven from
  `prologue/src/hud.rs:1743-1745,1894-1897` (`8cc115c`).
- The pause screen is rebuilt only when its fingerprint or viewport changes:
  `sync_pause_screen` / `pause_key` (`prologue/src/app.rs:2723-2749`),
  `pause_cache_hit` (`:4455-4461`), pin
  `pause_cache_is_only_trusted_while_the_pause_screen_is_on_the_stack`
  (`:5811`) (`2bb52bc`).

Still present at HEAD:

- One `glBegin/glEnd` pair per glyph: `char_at` issues its own
  `glBegin(GL_QUADS)` ... `glEnd()` (`prologue/src/hud.rs:185-202`) and `text`
  calls it per character (`:204-210`). The other `glBegin` sites in the file
  (`:107,118,129,137,158,172,2104,2373,2410,3013,3028`) batch by primitive,
  not by glyph.

Routing: no wave-26 package covers `hud.rs`; follow-up (batch glyph quads into
one buffer per text run).

### 9 - `PhysicsWorld` O(n²), unwired `SpatialHash`, linear dedup, EPA allocation - STILL OPEN (in part)

Fixed at HEAD:

- `SpatialHash` is wired into `PhysicsWorld`: `broadphase.clear()/insert` and
  `candidate_pairs` (`crates/physics/src/world.rs:414-418`, `673b29c`),
  deterministic ordering (`f3795cb`).
- Query dedup is generation-based, not linear: `query_generation` /
  `query_marks` (`crates/physics/src/broadphase.rs:147-148`, used `:255-280`).

Still present at HEAD:

- EPA still allocates per expansion: `kept`/`removed` `Vec`s
  (`crates/physics/src/gjk.rs:795-796`) and a `boundary` `Vec` (`:814`) inside
  `Polytope::expand`, with an O(removed²) shared-edge scan (`:817-821`) and an
  O(boundary²) `boundary.contains` (`:820`). These lines date to the initial
  physics import; no later commit replaced them (the `f5608c3` GJK/EPA
  correctness fix did not touch the allocation scheme).

Routing: no wave-26 package covers `gjk.rs`; follow-up (reuse scratch polytope
buffers / index-based boundary).

### 10 - Streaming managers rebuild + sort every frame - STILL OPEN (in part)

Fixed in `TextureStreamer`:

- Static-focus early-out skips the whole rebuild when nothing moved and no
  work is queued (`crates/render/src/texture_streamer.rs:390-400`).
- Eviction ordering reuses scratch storage and a cursor
  (`texture_streamer.rs:298-304,446-452`), and VRAM accounting is cached
  (`resident_bytes` map, `:287`) (`bb7cd78`, `b3c1a09`).

Still present at HEAD:

- `StreamingManager::update` still allocates a `HashMap` of every desired
  sector and collects+sort it every call (`crates/world/src/streaming.rs:561-592`),
  even with a static camera; each chunk still pays two `distance_to_bounds`
  calls (`:567-568`).

Routing: no wave-26 package covers `crates/world/src/streaming.rs`; follow-up
(reuse the map/vec, skip when the focus key is unchanged).

### 22 - `read_many` polls with 1 ms sleeps, streamer per batch - STILL OPEN (in part)

Fixed: the drain now parks on the streamer's completion condvar instead of
sleeping 1 ms (`prologue/src/assets.rs:1962-1982`, `fe7a995`), with the
regression pin `read_many_blocks_on_completions_for_a_single_worker_burst`
(`assets.rs:3020`).

Still present: one `AsyncStreamer` is created per `read_many` call
(`assets.rs:1948`), and `AsyncStreamer::new` eagerly spawns its worker threads
(`crates/asset/src/async_streamer.rs:395-439`). The two production callers
(`assets.rs:1206,1717`) are load-time, not per-frame.

Routing: no wave-26 package; low priority unless a caller turns into a hot
loop.

### 23 - Particle build / skinning APIs allocate per call - STILL OPEN (in part)

Fixed: the particle path has out-parameter builders
`build_vertices_into` (`crates/render/src/particles.rs:544`) and
`build_instances_into` (`:575`) (`e061616`), and the production deferred pass
uses `build_instances_into` (`crates/render/src/deferred.rs:2206-2211`).

Still present: the allocating wrappers remain -
`build_vertices` (`particles.rs:557-560`), `build_instances` (`:587-599`),
`build_quad_vertices` (`:604-607`), `apply_skinning`
(`crates/animation/src/skinning.rs:261-272`) and `compute_skinning_matrices`
(`:137-146`). The out-parameter skinning variants exist (`:149,168,219`) and
production uses them (`prologue/src/skinned.rs:1202,1208`); the wrappers are
documented as convenience (`skinning.rs:260`, `particles.rs:555`) and are used
by tests and the benchmark (`src/bin/benchmark.rs:5747`).

Routing: no wave-26 package; this is API cleanup only, not a hot-path defect
(the hot path is already allocation-free).

### 24 - Cloth collision is particles x colliders - STILL OPEN (in part)

Fixed: `Cloth::collide` expands each finite collider once into a reused
`expanded_colliders` scratch buffer with a union-AABB broadphase
(`crates/physics/src/cloth.rs:317-376`, `fe7a995`; scratch reuse `888917f`), so
a particle outside the union skips the whole scan. The no-realloc pin
`broadphase_steady_state_does_not_reallocate` (`:1005`) was observed passing;
the storage-reuse pin (`:922`) is named only.

Still present: for a particle inside the union, the inner loop still tests
every expanded collider (`cloth.rs:377-416`) - the union is one box for the
whole collider set, not a per-collider index.

Routing: no wave-26 package; follow-up (grid or per-collider bounds test).

### 25 - BMP export writes 3 bytes per pixel call - FIXED

`FrameBuffer::save_bmp` now fills one reusable BGR row and writes it once per
row through the `BufWriter` (`crates/render/src/rasterizer.rs:233-243`,
`888917f`; `fe7a995` had already stopped the per-pixel writes). Pin:
`bmp_export_is_byte_identical_to_the_per_pixel_encoding`
(`rasterizer.rs:2348`) - named, **not executed** in this audit.

---

## Cross-scope notes for the Lead

- **ROADMAP pointer:** nothing to update. At HEAD `docs/ROADMAP.md` no longer
  points at `performance.md` as a current item: the last wording change was
  `fbe6ccf`, and the roadmap sweep `3429932` (2026-12-19) rewrote the stale
  rows. `git grep -in performance HEAD -- docs/ROADMAP.md` now returns only
  the standing no-GTA-V-claim rule `:109`, the Done note `:160-163` and the
  cloth note `:1067`. This package therefore makes no ROADMAP edit.
- `crates/render/src/gpu_deferred.rs` is owned this wave by W26-18; row 6's
  residual is not its scope.
- The benchmark record is W26-11's file; this audit claims no timing numbers.
- Rows 2, 5, 6, 8, 9, 10, 22, 23 and 24 have no wave-26 owner. They are real but
  low-priority residuals; the Lead decides whether to schedule them.

## Explicit limits

- No benchmark run and no timing claim: the rows are structural, the host is
  shared, and the tree was dirty. Only the cloth no-realloc pin was executed.
- Pins are named as static evidence unless marked observed; prologue pins were
  not run because `prologue/` was being edited by other packages.
- HEAD moved during the audit; every finding names its symbol or test next to
  the line range so it can be re-located after the next commit.

---

## 2026-12-20 addendum - four rows have since closed (W27-05)

Dated re-check at HEAD `41298f9`. The audit above is kept verbatim: its
"STILL OPEN (in part)" verdicts were correct at `6da5f90`, and this addendum
supersedes four of them without rewriting them. No benchmark was run for this
addendum either, so timing stays **unmeasurable** exactly as stated in
"Method and limits" - the evidence is code structure, not frame numbers.

| # | Row (performance.md) | Verdict at `41298f9` | Evidence |
|---|---|---|---|
| 5 | Prologue dynamic geometry | FIXED | `gun_mesh()` is a `OnceLock` template (`prologue/src/actors.rs:638-642`, `6b0f304`); the fallback humanoid is cached per palette (`actors.rs:683-688`, `6b0f304`) |
| 8 | HUD/UI rebuilt from scratch every frame | FIXED | one `GL_QUADS` draw per text run from a reused buffer (`prologue/src/hud.rs:253-261`, `d0ca3d6`); pin `batching_turns_one_draw_per_glyph_into_one_per_run` (`hud.rs:3734`) |
| 10 | Streaming managers rebuild + sort every frame | FIXED | desired-set/sort scratch reused and the sort skipped when its input is unchanged (`crates/world/src/streaming.rs:321-327,611-628`, `79ca64f`); pin `steady_state_updates_do_not_allocate` (`streaming.rs:1652`) |
| 25 | BMP export writes 3 bytes per pixel call | FIXED (already recorded above, `:67,260-266`) | one reused BGR row per row (`crates/render/src/rasterizer.rs:233-243`, `888917f`); pin `bmp_export_is_byte_identical_to_the_per_pixel_encoding` (`rasterizer.rs:2348`) |

Still open at `41298f9`, with current line numbers (the older numbers above
have drifted):

| # | Row | Verdict | Current evidence |
|---|---|---|---|
| 2 | Software deferred spawns ~13 scoped thread batches/frame | STILL OPEN (in part) | cached `worker_bands` `crates/render/src/deferred.rs:660-669`; scoped spawn `:679-697`; six cube faces serial `:1648-1650` |
| 6 | GPU deferred CPU overhead | STILL OPEN (in part) | uniform cache `crates/platform/src/window.rs:3151,3459`; palette scratch `gpu_deferred.rs:4424,4470`; per-object `bind_vertex_layout` `:4725,4736` (body `:15223`) |
| 9 | `PhysicsWorld` O(n²), unwired `SpatialHash`, linear dedup, EPA allocation | STILL OPEN (in part) | broadphase wired `crates/physics/src/world.rs:414-418`; generation dedup `SpatialHash::query` `broadphase.rs:255` (`query_marks` `:274`); EPA `kept`/`removed` `gjk.rs:795-796`, `boundary` `:814`, shared-edge/boundary scans `:817,820` |
| 22 | `read_many` polls with 1 ms sleeps, streamer per batch | STILL OPEN (in part) | condvar wait `prologue/src/assets.rs:1962-1980`, pin `:3020`; `AsyncStreamer::new` per call `:1948` |
| 23 | Particle build / skinning APIs allocate per call | STILL OPEN (in part) | `build_vertices_into` `crates/render/src/particles.rs:544`; allocating wrappers `:557-560`; `apply_skinning` `crates/animation/src/skinning.rs:261-272` |
| 24 | Cloth collision is particles x colliders | STILL OPEN (in part) | lane-mask scan `crates/physics/src/cloth.rs:570-608` (`a16fb3f`), but the union AABB is still the only broadphase (`:393-432`) and there is no per-collider index; scalar scan `:549-559`, lane retest `:588-606` |

New counts: **10 rows re-audited - 4 FIXED (5, 8, 10, 25), 6 STILL OPEN
(in part) (2, 6, 9, 22, 23, 24).**

---

## 2026-12-20 addendum - five more rows closed (W28-04, at `7899178`)

Dated re-check at `7899178` (the wave-27 end), re-grepped at the wave-28 HEAD
`314990c` when this note was written. Both audit sections above are kept
verbatim: their "STILL OPEN (in part)" verdicts were correct at `6da5f90` and
`41298f9`, and this addendum supersedes five of them without rewriting them.
No benchmark was run for this addendum either, so timing stays **unmeasurable**
exactly as stated in "Method and limits" - the evidence is code structure
(a commit plus a `file:line` pin), not frame numbers. Line numbers can drift
again, so every pin below also names its symbol or test.

| # | Row (performance.md) | Verdict at `7899178` | Fixing commit | Pin (re-grepped at `314990c`) |
|---|---|---|---|---|
| 2 | Software deferred spawns ~13 scoped thread batches/frame | FIXED | `bdfda42` | `band_pool()` is a process-wide `OnceLock<BandPool>` (`crates/render/src/deferred.rs:708-710`); `parallel_chunks` dispatches bands through `band_pool().run` (`:990`, tiny jobs inline at `:987`) and no `std::thread::scope`/`thread::spawn` remains in the file; pin `parallel_bands_reuses_pool_workers_and_keeps_the_split` (`deferred.rs:9930`) |
| 6 | GPU deferred CPU overhead (uniform lookup, `format!`, VAO, bone palette) | FIXED | `5af194f`, `c6172b0` | `VertexLayoutCache` skips repeated vertex-layout rebinds (`crates/render/src/gpu_deferred.rs:15595`); pin `vertex_layout_cache_skips_repeats_and_rewrites_changes` (`:13983`); the frame's bone palette is one scratch `Vec` (`:4424`), packed per object at `:4476` |
| 9 | `PhysicsWorld` O(n²), unwired `SpatialHash`, linear dedup, EPA allocation | FIXED | `602dc0e` | `Polytope` keeps its expansion scratch (`kept`, `removed`, `edges`, `sorted_edges`, `accepted`) as fields reused by `expand` (`crates/physics/src/gjk.rs:679-690,795`); pin `steady_state_expand_reuses_scratch_without_allocating` (`:2366`) |
| 22 | `read_many` polls with 1 ms sleeps, streamer per batch | FIXED | `40ee216` | one process-wide read pool behind `OnceLock` (`prologue/src/assets.rs:1957-1964`), used by `read_many` (`:1930-1931`); pin `read_many_reuses_the_process_wide_streamer` (`:3229`) |
| 24 | Cloth collision is particles x colliders | FIXED | `f1b187a` | `collide_inner` routes through the per-collider grid index (`crates/physics/src/cloth.rs:701,796`, `scan_colliders_indexed` `:978`); pin `collider_index_reduces_candidate_tests_on_a_wide_sparse_set` (`:1883`) |

Still open at `7899178`:

| # | Row | Verdict | Current evidence |
|---|---|---|---|
| 23 | Particle build / skinning APIs allocate per call | STILL OPEN (in part) | out-parameter builders exist (`crates/render/src/particles.rs:544,575`), but the allocating wrappers remain (`:557-561`), as does `apply_skinning` (`crates/animation/src/skinning.rs:261-272`); W28-15 (`particle-skinning-alloc-audit`) owns the disposition |

Counts for the six rows this addendum touches: **6 rows - 5 FIXED (2, 6, 9,
22, 24), 1 STILL OPEN (in part) (23).** Rows 5, 8, 10 and 25 keep the verdicts
recorded in the `41298f9` addendum; no row from either table above is deleted.
