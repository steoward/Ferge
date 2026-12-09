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
