# Snapshot banners — mapping evidence

Date: 2026-12-12. HEAD at verification: `f5608c3`
("fix(physics): exact GJK/EPA contacts, true box depth and finite capsule math").

Both documents below are dated snapshots (reviewer date 2026-12-09, archived
in `12b4583`, parent/base `2027c33`). A banner with a finding → fixing-commit
mapping was added at the top of each; the original finding text underneath is
unchanged. This file is the evidence record for those banners.

## Method

- Every cited commit hash was verified with `git show` (subject checked, and
  `git show --stat`/diff inspected where the subject alone was not conclusive):
  41 hashes, all resolve.
- Where the commit subject was not conclusive (e.g. a fix landed inside a
  broader feature commit), the fix was additionally verified in the current
  code at HEAD `f5608c3`; the `file:line` evidence below is from that check.
- Several mapped fixes landed on parallel branches on 2026-12-09 and were
  already ancestors of the archive commit `12b4583`; the snapshot text
  describes the review-time tree, which is why it predates them.
- Status vocabulary: **Fixed** = the finding no longer holds at HEAD;
  **Partial** = a named fixing commit landed but a stated residual still holds
  ("still open in part" in the banners); **Still open** = no fixing commit for
  the core claim. No tests or benchmarks were run for this mapping (read-only
  documentation task; the GL parity harness additionally needs a GL context).
- Counts: performance.md — 16 findings: 6 Fixed, 7 Partial, 3 Still open.
  render-parity.md — 17 findings (positives 1.5 and §4 excluded): 12 Fixed,
  5 Partial, 0 Still open. Overall: 18 Fixed, 12 Partial, 3 Still open.

## `docs/reviews/performance.md`

| Finding | Status | Fixing commit(s) (verified with `git show`) | Evidence at HEAD `f5608c3` |
|---|---|---|---|
| 1. Animation allocation | Fixed | `ffc87cd` "allocation-free sampling"; `5873037` (partition_point refinement, diff inspected) | `crates/animation/src/track.rs:58-72` segment search is in-place `partition_point` (line 70), no key-time `Vec`; `crates/animation/src/clip.rs:151-180` `sample_into` is the allocation-free path; `prologue/src/skinned.rs:181-187,466-472` persistent scratch buffers, reused at `skinned.rs:1095` |
| 2. Deferred thread batches | Partial | `0c29a45` (cached bands; `-S "static BANDS"` origin) | Bands cached: `crates/render/src/deferred.rs:488-497`. Residual: no persistent pool — `deferred.rs:502-519` documents scoped threads by design, 4 `thread::scope` sites remain; point cube still rasterizes 6 faces via `rasterize_shadow` per face at `deferred.rs:1223-1225` |
| 3. Rasterizer allocation/waste | Fixed | `660616e` "scratch reuse, fused depth test, specialized texturing and incremental edges"; `48ccce2` "span rasterization … parallel row strips (3x)" | `crates/render/src/rasterizer.rs:402` scratch field, `494-497` take/clear/reuse per mesh; reuse pinned by test at `rasterizer.rs:2457` (`test_draw_mesh_reuses_scratch_buffer`) |
| 4. Renderer getter clones | Fixed | `bb7cd78` "borrowed renderer accessors, short stats lock …"; `1b0b1df` "migrate deferred and raster passes to borrowed renderer accessors" | `crates/render/src/renderer.rs:142-163` `for_each_mesh`/`with_meshes`, `209-230` light equivalents, stats lock scoped to a block at `renderer.rs:241-248`; `get_all_meshes()`/`get_all_lights()` now called only from tests (`renderer.rs:386,413`, repo-wide grep) |
| 5. Prologue dynamic geometry | Partial | `fcbbba9` (subject includes "hoist the normal matrix"); `cbae37d` "skip the retarget allocation on a miss" (diff inspected) | Fixed parts: `prologue/src/geom.rs:266-270` normal matrix computed once per mesh; `prologue/src/assets.rs:694-707` texture list built only after the miss early-out (test `assets.rs:1606`). Residual: `gun_mesh()` rebuilt per aiming actor (`prologue/src/actors.rs:383,408-416`); `wheel_mesh()` rebuilt per wheel (`prologue/src/vehicles.rs:832,885`) |
| 6. GPU deferred CPU overhead | Partial | `7716d20` (subject includes "cache uniform locations"; diff inspected for palette) | Fixed parts: `crates/render/src/gpu_deferred.rs:1110-1118` locations resolved once; per-light `format!` only inside `resolve` (`gpu_deferred.rs:1294-1339`), not per frame; one bone-palette scratch outside the object loop (`gpu_deferred.rs:2248`, `5374-5380`). Residual: `bind_vertex_layout` still binds 8 attributes per object (`gpu_deferred.rs:2315` call, `5718-5751` body) — no per-mesh VAO |
| 7. Collision/LOS scans | Fixed | `71ab6ee` "spatial collider index, LOS memoisation and single-pass capsule resolution" | `prologue/src/collision.rs:7-12` bucketed XZ index contract, cached grid + scratch at `collision.rs:341-347`; LOS memoisation cache at `prologue/src/actors.rs:568,614-625` |
| 8. HUD/UI rebuild | Partial | `8dbbe24` "cached HUD layout"; `8cc115c` "allocation reuse"; `2bb52bc` "pause cache trust" | Fixed parts: retained HUD/panels reuse strings at `prologue/src/hud.rs:1270-1316`; reused command buffer at `prologue/src/ui.rs:2582-2589`; pause cache at `prologue/src/app.rs:715,1456-1462`. Residual: `char_at` still does one `glBegin/glEnd` per glyph (`prologue/src/hud.rs:173-197`) |
| 9. PhysicsWorld O(n²) | Partial | `673b29c` "wire spatial-hash broadphase into PhysicsWorld"; `f3795cb` "deterministic broadphase" | Fixed parts: `crates/physics/src/world.rs:127,370-374` builds/inserts `SpatialHash` and uses `candidate_pairs`; O(1) generation-stamp dedup at `crates/physics/src/broadphase.rs:249-310`. Residual: EPA still allocates `Vec`s per expansion (`crates/physics/src/gjk.rs:683,771-790`; `f5608c3` rewrote EPA for exactness, not allocation) |
| 10. Streaming managers | Partial | `bb7cd78` (subject includes "streamer focus skip and cached VRAM accounting") | Fixed part (texture streamer): cached `resident_bytes` (`crates/render/src/texture_streamer.rs:266-268`), static-focus skip (`texture_streamer.rs:343-353`), single-sort eviction cursor (`texture_streamer.rs:481-507`). Residual (`StreamingManager`): fresh `HashMap` + sort + two `length()` distances per chunk per update, no static-camera skip (`crates/world/src/streaming.rs:171-178,249-280`) |
| Also-ran: navigation scratch | Fixed | `37fd6fc` "scratch reuse" | `crates/world/src/navigation.rs:24-26` thread-local `NavScratch` contract; wrappers at `navigation.rs:360-372` borrow it (fresh default only on re-entrant borrow failure, line 366) |
| Also-ran: RPF reader | Fixed | `90fcf58` "buffered RPF I/O, allocation-free hashed path lookup" (diff inspected) | `crates/asset/src/rpf.rs:19,326-334` 1 MiB `BufReader`; hash-keyed `path_map` with in-place normalized lookups (`rpf.rs:633` `lookup_index`, hash helper added by `90fcf58`) |
| Also-ran: `read_many` polling | Still open | Underlying only: `a8668f7` / `640c795` (condvar streamer, `crates/asset/src/async_streamer.rs:201-203,489-517`) | Caller unchanged: one `AsyncStreamer` per batch and a 1 ms sleep-poll loop at `prologue/src/assets.rs:1232,1247-1261`, despite `AsyncStreamer::wait` existing (`async_streamer.rs:498`) |
| Also-ran: particles/skinning allocation | Partial | `e061616` "reusable buffers" (`-S build_vertices_into` origin) | Particles fixed: `crates/render/src/particles.rs:403-418` `build_vertices_into`, reuse test at `particles.rs:793`. Residual: allocating `compute_skinning_matrices`/`apply_skinning` remain at `crates/animation/src/skinning.rs:123-132,204-215` (only test callers now); hot path uses the out-parameter variants (`skinning.rs:145,177`; `prologue/src/skinned.rs:1095`) |
| Also-ran: cloth collision | Still open | `b625d17` (cloth correctness/substep clamp only — subject and stat verified) | Nested particles × colliders loop remains at `crates/physics/src/cloth.rs:315-333` (loop at 322-326); no grid/bucketing |
| Also-ran: BMP export | Still open | none | Per-pixel `writer.write_all(&[b, g, r])` remains at `crates/render/src/rasterizer.rs:206` (now via `BufWriter` at line 170, which pre-dates the snapshot; bulk pattern exists in `save_ppm` at line 150) |

## `docs/reviews/render-parity.md`

| Finding | Status | Fixing commit(s) (verified with `git show`) | Evidence at HEAD `f5608c3` |
|---|---|---|---|
| 1.1 MAE pass-by-not-running | Fixed | `8484f04` (subject states both halves) | Panic on requested-but-unavailable GPU: `src/bin/benchmark.rs:752-757`; discoverable ignored test `gpu_deferred_parity` at `benchmark.rs:1588-1595` (origin `8484f04` via `-S`) |
| 1.2 Excluding comparison mask | Fixed | `8484f04`; refinements `182e6a9` "without relaxing thresholds", `c543f6b` "bound surface exclusions" | Coverage + alpha asserts: `src/bin/benchmark.rs:1165-1194`; focused-scene equivalent in `ParityMetrics::failures` at `benchmark.rs:1913-1945` plus bounded-exclusion failures at `1978-1985` |
| 1.3 Unasserted diagnostics | Fixed | `8484f04` (diff inspected: p95/edge/interior/max-diff/cube asserts added) | Base asserts `benchmark.rs:1187-1194`; edge MAE / interior MAE / interior max-diff asserts at `benchmark.rs:1958-1977`; cube-depth probe follows at `benchmark.rs:1210` |
| 1.4 Feature-avoiding scene | Fixed | `508cd69` "focused parity scenes for textures, non-uniform scale, SSAO, second casting light and fog" | Scene list at `src/bin/benchmark.rs:3009-3017`, header rationale at `1598-1606`. Residual note: skinned scene still skipped, explicitly documented (`benchmark.rs:3000-3006`) — software path has no skinning |
| 1.5 Positive | No action | — | Not counted as a finding |
| 2.1 Cube bound as 2D | Fixed | `7716d20` (diff inspected: `bind_unit(5, …)` → `bind_cube_unit(5, …)`) | `crates/render/src/gpu_deferred.rs:5514-5519` `bind_cube_unit` binds `GL_TEXTURE_CUBE_MAP`; call site with explanatory comment at `gpu_deferred.rs:2604-2606` |
| 2.2 GL state restore | Partial | `72f1b65` "restore GL state …"; `dd211c2` "restore the caller's GL state"; `32ecdb2` "capture and restore the caller's vertex array state" | Guard restores cull + VAO attribute state: `gpu_deferred.rs:2093-2109`, dropped at `2493`. Residual (also recorded in `docs/reviews/qa-wave3-render-asset.md:59-61`): framebuffer/viewport/program/texture-unit state is overwritten and left as the deferred pipeline's own (`gpu_deferred.rs:2465-2488`); cascade-target setup runs before the guard |
| 2.3 Readback helpers | Fixed | `72f1b65` | `gpu_deferred.rs:5457-5470` `with_read_framebuffer` saves/restores read FBO + `GL_READ_BUFFER` (comment cites "qa-render-parity 2.3"); `5475-5506` depth readback restores read/draw FBOs + read buffer |
| 2.4 `glGetError` / blit / VAO | Partial | `72f1b65` (`-S take_gl_error` / `-S can_blit_depth` origin); `dd211c2` | Error reporting + blit guard: `gpu_deferred.rs:2437-2464`, `3031-3038`. Residual: still no VAO — client-array drawing via the caller's/default VAO is the documented contract (`gpu_deferred.rs:16-27`) |
| 3.1 Spot double-model | Fixed | `7716d20` | Sampling shader multiplies spot VP by world point once: `gpu_deferred.rs:372`; host uploads the plain VP at `gpu_deferred.rs:2581-2586` and the caster shader applies `u_model` once (`gpu_deferred.rs:700-706`, host loop `2172-2175`) |
| 3.2 Shadow-index mismatch | Fixed | `7716d20` (`-S u_spot_shadow_index` origin); `0c29a45` "shadow ownership" (software) | GPU: index uniforms at `gpu_deferred.rs:2578-2580,2599-2601`, gated in shader at `534,560`; point `cast_shadows` field at `gpu_deferred.rs:910-918`; spot selection via caster mask at `3188-3191` (no `cast_shadows` field on `GpuSpotLight`, `922-930`, by design). Software: `shadow_owner` gating at `crates/render/src/deferred.rs:1501,1527,1545-1547`, assignment at `1908-1915` |
| 3.3 PCF/bias/offset divergence | Fixed | `9213033` "exact cube PCF … GPU-aligned" | Directional: both paths 1.5-texel taps, `lit/9` (`gpu_deferred.rs:461-468`; `crates/render/src/deferred.rs:286-313`). Normal offset `world + normal * 0.02` on all GPU light types (`gpu_deferred.rs:518,535,560`) and software (`deferred.rs:1502,1528`) |
| 3.4 Cascades API-only | Fixed | `585eaae` (software), `a386bf4` (GPU array), `556d0ed` (Prologue wiring) | Software selection at `crates/render/src/deferred.rs:692,780-807`; GPU cascade uniforms at `gpu_deferred.rs:1356-1388`; Prologue fits and passes cascades at `prologue/src/render.rs:1034-1043,1208` |
| 3.5 Point PCF approximation | Fixed (parity) | `9213033` | Approximation retained but identical in both paths: GPU `gpu_deferred.rs:437-449`, software mirror `crates/render/src/deferred.rs:350-396` (same 0.004 step, helper-axis switch, centre depth, ≥5/9 majority) |
| §4 Positive | No action | — | Not counted as a finding |
| 4.2 Resource-lifetime items | Partial | `7716d20` (resolve-once); `a0b501b` + `88d23a7` (uniform audits); `cbae37d` (Prologue context-lifetime ordering, diff inspected) | Fixed parts: no per-frame `format!` (see 6/3.2 above); audit asserts at `crates/render/src/gpu_deferred.rs:4378` (via `a0b501b`/`88d23a7` in `shader.rs`); Prologue declares `window` last + explicit `shutdown()` (`cbae37d` diff, `prologue/src/app.rs`). Residual: silent `-1` location sets remain (`gpu_deferred.rs:1113,1120-1148`); most `glGen*` unchecked (e.g. `gpu_deferred.rs:1646,1680,1788`; only `5482` and cascade FBOs at `2886` check); no `glValidateProgram` anywhere (grep: zero hits in `gpu_deferred.rs`); `GpuDeferred`/`GlResources` `Drop` still issues GL calls unconditionally (`gpu_deferred.rs:3413-3430,5167-5199`) — safety now rests on caller drop order |
| 5.1 Specular-as-surface | Partial | `bacf659` "carry detail/wrinkle maps to the deferred material …" | Deferred ranged path now leaves the surface slot unset with the rationale documented: `prologue/src/render.rs:1693-1713` (`surface: 0` at 1706), pinned by test at `render.rs:2626-2656` (assert at 2639-2640). Residual: GTA specular is still converted to a packed-surface convention on ingest (`prologue/src/assets.rs:133-141`) and consumed as a scalar by the forward path (`prologue/src/render.rs:1840,1855`), so forward/deferred specular semantics still differ by design |
| 5.2 `resize()` | Fixed | `fd064f2` (resize wiring); `605ad3f` "transactional resize" (`-S commit_resize` origin, stat verified) | `prologue/src/render.rs:945-984`: `GpuDeferred::new` rebuild attempted first, new size committed only on success, old pipeline kept on failure |
| 5.3 Material disagreement / sun-only / bind-pose casters | Partial | `bacf659` + `a25cffd` (detail/wrinkle both paths); sun-only already outdated at snapshot (`8fee401` spot GPU, Dec 8) | Detail/wrinkle reach both paths (`prologue/src/render.rs:1693-1701` deferred, `1808-1855` forward). Deferred is not sun-only: point/spot uploads at `gpu_deferred.rs:2543-2577`, software at `deferred.rs:1501-1547`. Residual: shadow-caster loops draw `object.vertices` with the model matrix only (no bones) at `gpu_deferred.rs:2168-2182,2209-2221`, and `SHADOW_VERTEX` has no skinning (`gpu_deferred.rs:700-707`) — skinned casters still use the bind pose |

## Anything that could not be verified

- **Execution**: no test suite, benchmark, or GL run was executed for this
  mapping. "Fixed" means the cited commit landed and the current code at
  `f5608c3` no longer exhibits the finding (file:line evidence above), not
  that a benchmark re-measured the improvement. The parity harness
  (`8484f04`) needs a live GL context; it was not run headless.
- **5.1 forward specular semantics** could not be fully settled from code
  alone: the ingest conversion (`prologue/src/assets.rs:133-141`) rewrites
  channels into the packed-surface convention, while the forward shader reads
  `.r` as a scalar intensity. Whether the converted `.r` is the intended
  forward input is a content/intent question, hence Partial rather than Fixed.
- **Perf 2 / 6 residuals are cost claims without fresh measurements**:
  scoped-thread spawning and per-object vertex-layout binding are visible in
  code (`deferred.rs:519`, `gpu_deferred.rs:5718`), but their present-day
  frame cost was not benchmarked.
- **Base-commit ambiguity**: the snapshots were archived in `12b4583`
  whose parent is `2027c33`, but several fixes were already ancestors of
  `12b4583` via parallel branches merged on 2026-12-09 (verified for
  `ffc87cd`, `7716d20`, `673b29c`, `71ab6ee`, `8dbbe24`, `fcbbba9` with
  `git merge-base --is-ancestor`). The banners therefore cite the archive
  commit and its parent as the base, and the mapping (not the base) is the
  authoritative statement of what fixed each finding.
- Line numbers are at HEAD `f5608c3` as read on 2026-12-12; concurrent work
  in other files may shift them afterwards.
