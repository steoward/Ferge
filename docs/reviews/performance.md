> **superseded snapshot - kept for the record.** Snapshot date: 2026-12-09.
> Archived in `12b4583` (parent/base `2027c33`). The findings below describe
> the review-time tree and are **no longer current** at HEAD `f5608c3`
> (mapping verified 2026-12-12 against current code; evidence in
> `docs/reviews/snapshot-banners.md`). Do not act on the line references below
> without checking this table. Original text is unchanged below this banner.
>
> | Finding (original numbering) | Status at `f5608c3` | Fixing commit(s) |
> |---|---|---|
> | 1. Animation sampling allocates per track/bone/frame | Fixed | `ffc87cd` (allocation-free sampling, `sample_into`); `5873037` (in-place `partition_point` segment search) |
> | 2. Software deferred spawns ~13 scoped thread batches/frame | Fixed (2026-12-20) | `0c29a45` cached `worker_bands()`; `bdfda42` adds the process-wide band pool (`crates/render/src/deferred.rs:708-710`, pin `:9930`) and bands the cube faces instead of spawning scoped threads |
> | 3. Software rasterizer per-mesh allocation + per-fragment waste | Fixed | `660616e` (scratch reuse, fused depth test, incremental edges); `48ccce2` (span rasterization, specialized sampler) |
> | 4. Renderer getters deep-clone meshes/lights under lock | Fixed | `bb7cd78` (borrowed accessors, short stats lock); `1b0b1df` (deferred/raster passes migrated) |
> | 5. Prologue dynamic geometry (normal matrix, fallback meshes, retarget alloc) | Fixed (2026-12-20) | `fcbbba9` hoisted normal matrix; `cbae37d` skips retarget allocation on a miss; `6b0f304` makes `gun_mesh()` a `OnceLock` template (`prologue/src/actors.rs:638-642`) and caches the fallback humanoid per palette (`actors.rs:683-688`) |
> | 6. GPU deferred CPU overhead (uniform lookup, `format!`, VAO, bone palette) | Fixed (2026-12-20) | `7716d20` (uniform locations resolved once; one reused bone-palette scratch buffer, `gpu_deferred.rs:4424`); `5af194f` skips repeated vertex-layout rebinds and `c6172b0` adds the integration pin (`crates/render/src/gpu_deferred.rs:13983`) |
> | 7. Prologue collision/LOS full collider scans | Fixed | `71ab6ee` (spatial collider index, LOS memoisation, single-pass capsule) |
> | 8. HUD/UI rebuilt from scratch every frame | Fixed (2026-12-20) | `8dbbe24` (cached HUD layout); `8cc115c` (HUD allocation reuse); `2bb52bc` (pause cache); `d0ca3d6` batches a text run into one draw from a reused buffer (`prologue/src/hud.rs:253-261`, pin `:3734`) |
> | 9. `PhysicsWorld` O(n²), unwired `SpatialHash`, linear dedup, EPA allocation | Fixed (2026-12-20) | `673b29c` (broadphase wired into `PhysicsWorld`); `f3795cb` (deterministic broadphase); `602dc0e` reuses the EPA expansion scratch (`crates/physics/src/gjk.rs:679-690`, pin `:2366`) |
> | 10. Streaming managers rebuild + sort every frame | Fixed (2026-12-20) | `bb7cd78` (texture-streamer focus skip, cached VRAM accounting, eviction cursor); `79ca64f` reuses the desired-set/sort scratch and skips the sort when its input is unchanged (`crates/world/src/streaming.rs:321-327,611-628`, pin `:1652`) |
> | Also-ran: navigation wrappers allocate full-grid `NavScratch` | Fixed | `37fd6fc` (thread-local reusable scratch) |
> | Also-ran: RPF reader unbuffered, per-lookup copies/clones | Fixed | `90fcf58` (buffered RPF I/O, allocation-free hashed path lookup) |
> | Also-ran: `read_many` polls with 1 ms sleeps, streamer per batch | Fixed (2026-12-20) | Underlying streamer is condvar-based (`a8668f7`, `640c795`; `fe7a995` drains on the completion condvar); `40ee216` shares one process-wide read pool (`prologue/src/assets.rs:1957-1964`, pin `:3229`) instead of spawning a streamer per batch |
> | Also-ran: particle build / skinning APIs allocate per call | Closed as by-design (2026-12-20) | `e061616` (particles `build_vertices_into`). Neither wrapper has a production caller: `git grep -n 'build_vertices()'` matches tests only, and `apply_skinning`'s only non-test caller is the benchmark (`src/bin/benchmark.rs:5750`). Both stay as documented allocating conveniences (`#[must_use]`) over the allocation-free out-parameter paths |
> | Also-ran: cloth collision is particles × colliders | Fixed (2026-12-20) | `fe7a995`/`888917f` (union broadphase, reused scratch); `f1b187a` adds the per-collider grid index (`crates/physics/src/cloth.rs:701,978`, pin `:1883`) |
> | Also-ran: BMP export writes 3 bytes per pixel call | Fixed (2026-12-20) | `888917f` writes one reused BGR row per row (`crates/render/src/rasterizer.rs:233-243`, pin `:2348`); already recorded fixed in `performance-reaudit.md:67,260-266` |
>
> **2026-12-20 refresh (W27-05):** rows 5, 8, 10 and the BMP also-ran were re-checked at HEAD `41298f9` and are marked fixed above; their earlier "still open" verdicts were correct at `f5608c3`, and the original review text below this banner is unchanged. No benchmark was run - the evidence is code structure (commits and `file:line` pins), so timing stays unmeasurable. The other rows' statuses are untouched.
>
> **2026-12-20 refresh (W28-04):** rows 2, 6, 9, 22 and 24 were re-checked at `7899178` (re-grepped at `314990c`) and are marked fixed above; their earlier "still open" verdicts were correct at `f5608c3`/`41298f9`, and the original review text below this banner is unchanged. Row 23 stays open - W28-15 (`particle-skinning-alloc-audit`) owns its disposition. No benchmark was run - the evidence is code structure (commits and `file:line` pins), so timing stays unmeasurable.
>
> **2026-12-20 disposition (W28-15):** row 23 is closed as by-design. `ParticleSystem::build_vertices` (`crates/render/src/particles.rs:557`) has no non-test caller, and `apply_skinning` (`crates/animation/src/skinning.rs:261`) has one non-test caller, the benchmark (`src/bin/benchmark.rs:5750`); both are thin allocating wrappers over the allocation-free `_into`/out-parameter forms, now documented as such and marked `#[must_use]`. A counting-allocator pin in `skinning.rs` measures the wrapper at exactly 2 heap allocations and the preallocated out-parameter path at 0; `render`'s test binary now shares one counting allocator (`crates/render/src/test_alloc.rs`), so the particle pin counts real heap allocations too: `build_vertices` allocates exactly one output buffer and `build_vertices_into` allocates zero in steady state over 16 calls while reusing its buffer. No benchmark was run.

# Performance review: engine hot paths

Reviewer: Muse Ember subagent (read-only), 2026-12-09.
No benchmarks exist in the tree (`cargo bench` has nothing to run); frame numbers
cited below come from BENCHMARKS.md and are labelled as such. The default
Prologue path is GPU-deferred with CPU skinning (`app.rs:73-74`).

## Top findings (ranked by expected impact)

1. **Animation sampling allocates per track, per bone, per frame** -
   `Vec<f32>` of key times collected on every `sample` (`track.rs:138,200,262`),
   a full locals `Vec` per clip sample (`clip.rs:114`), plus layered/retarget
   scratch vectors (`prologue/src/skinned.rs:691-811,960,1104`). ~10^4-10^5 small
   allocations/second on the default path. Fix: binary-search keys directly;
   add `sample_into`; reuse scratch buffers.
2. **Software deferred spawns ~13 scoped thread batches per frame** and each band
   re-traverses the whole scene, re-projecting every triangle
   (`deferred.rs:383-390,481,707,953,1391...`); point shadows rasterize the scene
   6x serially. Fix: persistent pool, cache `worker_bands()`, pre-project and bin
   triangles once, hoist per-light constants.
3. **Software rasterizer per-mesh heap allocation + per-fragment waste** -
   transformed-vertex `Vec` per mesh per call (`rasterizer.rs:384`), double depth
   test (649 + 709), per-fragment normalize/powf, four format-branching texel
   fetches per bilinear sample, non-incremental edge functions.
4. **Renderer getters deep-clone meshes/lights under lock every frame** -
   `get_all_meshes` clones every vertex of every mesh (`renderer.rs:134`) from
   `SoftwareRasterPass` and deferred pass code; `stats.write()` held across all
   passes. Fix: borrowed iteration, short-lived guards.
5. **Prologue dynamic geometry** - inverse-transpose normal matrix recomputed
   per vertex (`geom.rs:266-317`); fallback SUV/humanoid/gun meshes rebuilt with
   fresh allocations every frame (`vehicles.rs:174`, `actors.rs:288-298,379-412`);
   `retarget_actor` allocates before its early-out (`assets.rs:614-625`).
6. **GPU deferred CPU overhead** - uniform lookup through a locked
   `HashMap<String,i32>` per set (`window.rs:2708`), `format!` per light per
   frame, vertex layout re-bound up to 9x per object, large bone palette
   allocated per object (`gpu_deferred.rs:1123,1211-1299,2008-2041`).
7. **Prologue collision/LOS: full collider scans per actor per axis** - 4 full
   scans in `move_capsule`/ground and a per-frame LOS scan per cop
   (`prologue/src/collision.rs:59-177,191-223`, `actors.rs:211,543,668`); the ray
   inverse is recomputed per collider. Fix: static XZ bucket grid; merge passes;
   hoist the inverse; rate-limit LOS.
8. **HUD/UI rebuilt from scratch every frame** - `HudPanels` strings cloned,
   ~15 widgets with `format!`, fresh command `Vec` with cloned label text
   (`hud.rs:270-284`, `ui.rs:1180-1291`), pause screen rebuilt and deep-compared
   each frame (`app.rs:458-476`), one `glBegin/glEnd` per glyph.
9. **PhysicsWorld is O(n^2) with a stub narrowphase** - pair-all-bodies with two
   hash lookups per pair (`world.rs:129-160`, default 10,000 bodies) while the real
   `SpatialHash` broadphase is unwired; `SpatialHash::query` dedups linearly
   (`broadphase.rs:162-179`); EPA allocates per iteration with O(R^2) edge search
   (`gjk.rs:730-759`).
10. **Streaming managers rebuild + sort maps every frame** -
    `StreamingManager::update` allocates a HashMap and sorts all sectors even when
    the camera is static, with two sqrt per chunk (`streaming.rs:218-240`);
    `TextureStreamer` clones a whole texture to compute a byte delta and
    re-sorts all textures on every eviction (`texture_streamer.rs:245-330`).

## Also-rans
- Navigation convenience wrappers allocate a full-grid `NavScratch` per query
  (`navigation.rs:196-240`) - use `find_path_with`.
- RPF reader is unbuffered with per-lookup lowercase copies and entry clones
  (`rpf.rs:372-428`).
- `read_many` polls with 1 ms sleeps and spawns a streamer per batch
  (`assets.rs:1064,1080-1095`).
- Particle vertex build and skinning convenience APIs allocate per call
  (`particles.rs:266`, `skinning.rs:123,204`) - add `*_into` variants.
- Cloth collision is particles x colliders per iteration (`cloth.rs:257-301`).
- BMP export writes 3 bytes per pixel call (`rasterizer.rs:180-211`).

## Suggested order
1. Animation allocations (mechanical, default path).
2. Deferred/rasterizer plumbing (persistent pool, borrowed meshes).
3. Prologue geometry caching.
4. GPU uniform/VAO caching.
5. Collision grid, HUD caching.
6. Physics broadphase and streaming hardening.
