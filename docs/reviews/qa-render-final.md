# Adversarial QA — final merged render work (0c29a45, 660616e, 7716d20)

Scope: `crates/render/src/deferred.rs`, `particles.rs`, `rasterizer.rs`, `gpu_deferred.rs`
at HEAD (7716d20). The four files were verified clean against HEAD during the review
(`git diff HEAD` empty for all four). Note: the working tree contains other agents'
uncommitted WIP (`renderer.rs`, `texture_streamer.rs`, `ow-net`, …); `ow-render`
tests below ran on that tree, but the four reviewed files are exactly the merged
commits. `cargo check --bin benchmark` currently fails in unrelated dirty `ow-net`
code (`ReliableChannel::remove_pending`, uncommitted `transport.rs` changes) — not
attributable to these commits; benchmark's `gpu_deferred` usage was verified by
inspection (all struct fields present, `..GpuLighting::new(..)` functional update).

## Test evidence (re-run)

- `cargo test -p ow-render` — **64 passed, 0 failed, 2 ignored** (both GPU tests).
- `cargo test -p ow-render -- --ignored` — **2 passed** (`taa_resolves_jittered_frames`,
  `lighting_samples_the_point_shadow_cube`). Finite exit-code noise from PowerShell
  stderr wrapping only; test binaries report `ok`.
- `cargo check -p ow-render -p ferge-prologue` — passes. `cargo clippy -p ow-render
  --all-targets` — no warnings in touched files (only pre-existing `texture_streamer.rs`).
- Public-API diff vs 57828b0 for the four files: **additions only**, no removals
  (`bone_palette_texels` retained alongside new `pack_bone_palette_into`).

## Verified fixes

### TAA (`gpu_deferred.rs`)
- History ping-pong is feedback-free: resolve writes `taa_framebuffers[target]`
  (`target = 1-history`, :1830) while sampling `taa_textures[history]` on unit 1
  (:1842). First enabled frame uses weight 0 (`:1853-1855`), so the garbage/identity
  initial state (`taa_prev_view_projection = IDENTITY`, :1329) is never sampled;
  `prev_view_projection` is overwritten at end of that resolve (:1860).
- Jitter/previous-VP pairing is correct: jitter for frame *n* is taken from
  `taa_frame` at render start (:1397-1398), `resolve_taa` increments it (:1861)
  and stores the *jittered* VP actually rendered (:1402-1403 → :1860), which is
  exactly the VP the next frame reprojects through.
- Jitter is applied only where it belongs: geometry pass uses
  `render_projection` (:1402, :1554); shadow passes are world-space light POVs and
  correctly stay unjittered; lighting/SSAO operate on world positions (jitter-
  invariant except screen taps, intended); bloom/post/FXAA consume the resolved
  texture (`color_source`, :1746-1752). Halton jitter ∈ [-0.5, 0.5) px, 8 distinct
  samples (`taa_jitter` :2092-2095; `jittered_projection` :2102-2117, tested for
  perspective + ortho).
- Disocclusion: background (`position.a < 0.5`) bypasses history (:551), behind-
  camera/out-of-frustum falls back to current (:553-555), history clamped to the
  current frame's 3×3 AABB (:541-556). Standard AABB limitations remain (edge
  tinting near silhouettes) but no unbounded ghosting path found.
- Toggling: `set_taa_enabled` on change only (:1350-1356) resets
  `has_history` + frame counter, so re-enable restarts cleanly; same-value calls
  are no-ops (won't wipe history if a caller sets it every frame).

### Point/spot shadow selection (`gpu_deferred.rs`, `deferred.rs`)
- Cube binding fixed: `bind_cube_unit(5, …)` binds `GL_TEXTURE_CUBE_MAP`
  (:2975-2978, used :1722). Pre-fix code used `bind_unit(5, …)` (2D target) —
  confirmed in `7716d20^` — so `samplerCube` previously read the wrong target.
- Owner semantics correct: `u_point_shadow_index`/`u_spot_shadow_index` default -1
  (`map_or(-1, …)`, :1694-1696, :1715-1717); shader samples only when
  `i == index` (:388, :414), so -1 ⇒ factor 1.0 for every light. First *casting*
  light owns the single map: `point_shadow_light_index` (:2065-2067),
  `spot_shadow_light_index` over the casters slice (:2070-2072; short casters
  slice ⇒ trailing lights treated non-casting, fail-safe). Per-light biases are
  indexed by the owner (`:1703-1709`, `:1734-1740`). Software mirror
  `prepare_lights` assigns owners the same way (`deferred.rs:1169-1212`) and gates
  every shadow sample on `cast_shadows && shadow_owner` (:872, :898, :916-918).
- Spot double-model fixed: pre-fix set `u_light_mvp = spot_vp * model` *and*
  `u_model` (shader applies both). Now light VP passed raw with model separate
  (:1475-1478, matching directional :1433-1435 and point :1516-1517).
- Per-light attenuation preserved for non-owners: point `falloff²·point_shadow`
  (:391), spot `falloff²·cone·spot_shadow` (:415), mirrored in software
  (:881, :907). CPU helper `point_light_attenuation` (:2147-2153) matches shader
  incl. radius cut-off. Face matrices recomputed identically for render (:1494)
  and lighting upload (:1729-1733); GLSL `cube_face_index` (:286-295) matches
  `cube_face_for_direction` (:2018-2033) incl. tie-breaking.

### Software detail/wrinkle (`deferred.rs`)
- UVs are perspective-correct (`raster_triangle` inv-w interpolation, :1557-1575)
  before `sample_material_detail` (:797). Property-type handling is explicit:
  Vec4/Vec3 for albedo, Vec3/Vec4 for wrinkle, Vec2/Float for scale, Float/Int
  for strength (:1257-1287); mismatches fall back to neutral (see F8 for the one
  exception). Albedo clamped to [0,1] per channel (:1319-1327, tested).
- `perturb_normal` Gram-Schmidt TBN (:1360-1370) with degenerate-tangent fallback
  (:1361-1369); zero tangents cannot NaN (ow-math `normalize` returns self for
  zero). Wrinkle component clamp (:1371-1378) and blended-length guard (:1380-1385)
  are sound. Zero/near-zero wrinkle early-outs at :1356/:1376.

### SSAO parity
Formulas match exactly: GPU `ambient_occlusion` (:341-354) vs software `ssao`
(:1870-1892) — 8 taps, 3-texel ring, `0.001 < d < 0.6`, `max(0, dot-0.1)`,
`clamp(1-0.12·occ, 0.4, 1.0)`, edge-clamped sampling on both (GL `CLAMP_TO_EDGE`
vs index clamp :1878-1883). AO multiplies the fully accumulated colour on both
paths (GPU per-term `:374`/`392`/`416`/`427`/`429`; SW `:963-965`). Residual
difference is sub-texel rounding only (GPU nearest-filter taps vs SW `round`).

### Particles (`particles.rs`)
- Stable ordering: `sort_by` (stable in std) with `total_cmp` (:187-189) —
  deterministic even for NaN/Inf depths; material-major, depth-descending;
  grouping by consecutive material after sort (:409-417) correctly merges the
  same material across systems and emits no empty batches.
- Expired culling: `live_particles` (:353-355) feeds all three new builders;
  4 vertices per instance (`expand` :156-167), counts verified by tests.

### Rasterizer (`rasterizer.rs`)
- **Exact-match re-run passes**: `test_optimized_rasterizer_matches_reference_on_random_triangles`
  (36 configs × 5 triangles, all shading/cull modes, compares colour + depth +
  stats) and `test_specialized_bilinear_sampler_matches_texture_sampler`
  (200 textures × 50 samples incl. RGBA16F, empty and truncated data) both green.
- Specialized sampler mirrors `Texture::get_pixel_vec4` for **every** format:
  RGBA8/RGB8/R8 specialised (:1053-1097), everything else (RG8, all float/depth/BC
  formats) → `Constant`/ONE (:958-985), exactly like the reference `_ => ONE`
  arm (`material.rs:221`). Coordinate math identical (`bilinear_coords` :1035-1051
  vs `material.rs:243-255`).
- `DepthTest::None` semantics preserved in the fused loop: always passes, writes
  colour, **skips depth write** (:768-772, :818-820) — identical to
  `FrameBuffer::set_pixel` (:113-127). `Always` writes depth on both paths.
- Incremental edges: accumulator resets per row from the span start in f64
  (:727-738), increments unconditionally before any `continue`, cast to f32 per
  pixel — no cross-row drift. Scratch `mem::take`/restore (:418, :472) cannot be
  re-entered (no callbacks under `&mut self`).

## Findings

### F1 — Medium (perf): shadow-owner search ignores the 4-light shader cap
`gpu_deferred.rs:2065-2072` searches the *entire* light slice, but uploads and the
shader loop cap at `MAX_POINT_LIGHTS`/`MAX_SPOT_LIGHTS` (=4, :52-56, :1663-1664,
:1677-1678, loop breaks :376-378/:395-397). If the first casting light sits at
index ≥ 4, the pipeline still renders the full 6-face cube pass (:1493-1529) or
512² spot pass (:1462-1489) every frame for a light that is never sampled —
up to 6 wasted scene draws. No wrong pixels (index ≥ 4 never equals loop `i`).
**Fix:** search `lights.iter().take(MAX_POINT_LIGHTS)` (and casters truncated to
`MAX_SPOT_LIGHTS`) in both index helpers.

### F2 — Low: TAA state silently lost on pipeline recreation / resize
`GpuDeferred` has no resize API (immutable `width`/`height`); `new()` always
starts with `taa_enabled = false` (:1325). The only resize path — Prologue
recreating the pipeline (`prologue/src/render.rs:485-509`) — therefore silently
disables TAA if it was on. Latent today (no production caller enables TAA; see F4
in "dead code"), but an API trap. **Fix:** document, or expose the flag so callers
can restore it after recreation.

### F3 — Low: full-res TAA history always allocated while TAA is off
Two RGBA16F full-resolution targets are created unconditionally (:1249-1252)
(~33 MB at 1080p) although TAA defaults off and is enabled by no production path.
**Fix:** allocate lazily on first `set_taa_enabled(true)` (with graceful fallback
if allocation fails), free on disable if memory matters.

### F4 — Low: jittered projection is not exposed to forward-overlay callers
TAA jitters privately; there is no accessor for the current jitter/VP
(`taa_frame` is private :994; pub `taa_jitter(frame)` can't be synced reliably).
Prologue draws ground shadows/water/particles *after* the deferred pass with the
unjittered `proj` (`prologue/src/render.rs:671-680`) against a depth blit taken
from the jittered G-buffer (`gpu_deferred.rs:1792-1805`) — up to 0.5 px
misalignment if TAA were enabled. **Fix:** expose `current_jitter()` /
`jittered_projection()` pair, or document that overlays must not be mixed.

### F5 — Low: fixed 0.02 normal offset for all shadow types, both paths
`world + normal * 0.02` at GPU :372/:389/:414 and SW :873/:899/:920. At Prologue
scale (shadow texel ≈0.4 m) the offset is ≪1 texel so acne relies entirely on
bias; at centimetre scales it exceeds geometry and leaks light. Parity is kept,
and back-face acne is moot (shade() returns 0 for `n_dot_l ≤ 0`), but the offset
should scale with texel size / receiver distance. **Fix:** derive offset from
shadow-map texel world size per light type. (Related nit: point-shadow PCF tap
offset 0.004 rad, :314, is below one 256-face texel (~0.006 rad), so taps mostly
hit the same texel — harmless but near-useless.)

### F6 — Low: non-finite texels poison software pixels (no panic)
`clamp01` (:1302-1305) passes NaN through (`f32::clamp` returns NaN for NaN
input); NaN wrinkle/strength sail past the `< 1e-8` / `<= 0.0` guards
(:1356, :1376, :1381 — all false for NaN) into a NaN G-buffer normal. Impact is
confined (tone-map LUT rescues the index via `max(0.0)`; presentation stores NaN
in `final_target`), but there is no sanitisation. Only reachable via API-set
properties (no production setters exist). **Fix:** map non-finite texel/strength
to neutral in `sample_material_detail`.

### F7 — Low: `DETAIL_SCALE_PROPERTY` is a dead knob; grid fetch is fragile
`sample_material_detail` scales UVs (:1317) then fetches a 1×1 grid (:1321), which
returns texel[0] for *any* UV (NaN/Inf included, via saturating casts) — the scale
has zero observable effect (documented as single-texel design :1309-1311, but the
pub constant implies function). `sample_texel_grid` also indexes
`texels[y*width+x]` (:1299) with no length check; safe only because the sole
caller passes a matching 1×1 slice. **Fix:** either wire a real texture grid or
drop/rename the scale property; add a `len >= width*height` guard.

### F8 — Low: wrinkle robustness details (`deferred.rs:1332-1334`, `:1361-1369`)
(a) A mistyped `wrinkle_strength` (e.g. Vec2) silently defaults to **full 1.0**
strength instead of neutral. (b) The degenerate-tangent fallback inserts raw
`RIGHT`/`FORWARD` unorthogonalised (:1362-1366) — magnitude-safe (cross ≥0.14)
but TBN is skewed in those texels. Cosmetic only. **Fix:** default mistyped
strength to 0.0 when a wrinkle normal is present; orthogonalise fallback.

### F9 — Low (coverage): rasterizer equivalence gaps
The exact-match test never sets `DepthTest::{Less,Always,None}` (framebuffer
stays default `LessEqual`, :2338-2340), never enables combined wireframe+filled
(`wireframe` field), bypasses near-plane clipping (calls `rasterize_triangle`
directly :2379), and keeps clip coords within ~±2.5× screen (`random_vertex`
:2278-2304). The fused `None` path is correct by inspection (see Verified) but
untested. **Fix:** add depth-mode × extreme-coord (w→0.001, |ndc|≫1) cases to the
equivalence test.

### F10 — Low/pre-existing: "bit-identical" edge claim is empirical at extremes
The f64-difference→f32 cast (:727-735) is a double rounding vs the reference's
direct f32 subtraction (:2044-2046); a 1-ulp divergence near halfway cases is
theoretically possible. Probe: 0 mismatches vs direct evaluation in 10k random
cases at scales up to 1e18, plus per-row reset — practical risk negligible.
At truly extreme coords both paths share the same garbage-in behaviour (NaN
screen coords pass the `w < -1e-5` test, `inv_w <= 0.0` is false for NaN; with
`DepthTest::Always` a NaN depth can be written and poison the buffer — identical
in the reference via `set_pixel`). Not a regression. **Fix (optional):** reject
non-finite screen coords after `to_screen`.

### F11 — Low: `draw_mesh` scratch/texture restore is not panic-safe
`mem::take` of scratch (:418) and textures (:436-437) are restored only on the
normal path (:470-472). A panic mid-draw (e.g. a hand-built `FrameBuffer` with
short buffers — fields are pub) silently clears `active_texture`/`active_normal_map`.
No reentrancy hazard exists. **Fix:** restore in a drop guard.

### F12 — Low/pre-existing: GL state leak — `GL_CULL_FACE` left disabled
Shadow/geometry passes disable culling (:1423, :1537) and the epilogue restores
FBO/viewport/depth/blend (:1806-1820) but never culling. Callers' forward passes
(Prologue enabled back-culling at `render.rs:455`) then draw double-sided.
Present before these commits. **Fix:** save/restore cull state (or re-enable).

### F13 — Low/pre-existing: directional PCF softness parity gap
GPU directional returns `lit/9` soft PCF (:338); software `is_lit` majority-votes
to binary (:254) for all types. Spot/point *do* match (majority ≥5/9 both sides:
GPU :259/:319, SW :254). Predates these commits. **Fix (backlog):** align SW
directional to fractional return or GPU to majority.

### F14 — Low: spot FOV from unclamped cosine (`gpu_deferred.rs:1452`)
`2*acos(outer_cos)` with `outer_cos ∉ [-1,1]` yields NaN, which `clamp` passes
through into a NaN perspective matrix (shader then samples `texture(NaN)` —
undefined, likely occluded). Software derives cosines from degrees (safe).
**Fix:** clamp the cosine to [-1, 1] before `acos`.

### F15 — Low (dead/unwired API surface)
- Particle instancing (`build_instances`, `batch_instances`,
  `build_quad_vertices`, `ParticleInstance::expand`) has **zero production
  callers** (tests only). `expand()` quads lie in the world XY plane (:161), not
  camera-facing — accurate as a reference, misleading if used as billboards; no
  index-buffer helper is provided (winding must be derived from BL,BR,TL,TR order).
- `alive_count()` (:237-239) returns pool length incl. manually-expired entries
  and legacy `build_vertices` (:341-350) doesn't filter `is_alive` (new builders
  do) — pre-existing, masked because `advance()` retains only live (:337).
- Detail/wrinkle property constants have no production setters.
- Stale comment `deferred.rs:1168` still says "matching the GPU shader's `i == 0`
  checks" — the GPU now uses owner-index uniforms; semantics match, text doesn't.

## Bottom line

All three commits' headline fixes verified correct and regression-free in the
covered envelopes: TAA ping-pong/jitter/clamp, cube-map target binding, spot
double-model removal, owner-indexed point/spot shadows with preserved per-light
attenuation, software shadow ownership, GPU-aligned SSAO, stable particle
batching, and the rasterizer optimisation (exact-match re-run green, all texture
formats, `DepthTest::None` colour-only writes, scratch reuse). No high-severity
correctness defects found. The actionable items are F1 (wasted shadow passes when
the caster is beyond the 4-light cap), the TAA API gaps F2–F4, and the coverage
gaps F9–F11.
