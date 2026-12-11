# QA — Cascaded shadow maps (commits 7fd052a, 585eaae, a386bf4)

Adversarial, read-only review. No source files modified. Scope:
`crates/render/src/shadow_map.rs` (split/fitting math), `pass.rs` (`ShadowPass`),
`deferred.rs` (585eaae, software per-cascade maps), `gpu_deferred.rs`
(a386bf4, `GL_TEXTURE_2D_ARRAY` path), and the uniform audit in `shader.rs`
(a0b501b) insofar as it covers the derived cascade shader.

## Verification performed

- `cargo test -p ow-render` — **147 passed, 0 failed, 4 ignored**
  (confirmed twice: on the tree as merged, and again at the end of this
  review after unrelated concurrent swarm edits healed; see "Environment
  note" below).
- `cargo test -p ow-render cascade` — 15 passed, 1 ignored.
- All ignored `ow-render` tests (`-- --ignored`): **4 passed** — the cascade
  GPU test, TAA resolve, point-cube sampling, and the rasteriser bench.
- Ignored GPU test on this machine (RX 580):
  `cascade_layers_shadow_only_their_own_depth_range` — **passed**. Printed
  evidence: layer 0 occluder depth 0.7518 with and without the occluder
  (untouched), layer 1: 0.3621 vs floor 0.3810 (expected 0.3621); far receiver
  brightness 1.1155 → 0.2009 with the occluder, near receiver unchanged
  (1.0959 → 1.0959). Also proves on this driver: the `#version 130`
  `sampler2DArray` cascade program compiles, per-layer FBOs complete,
  and the array recreates on count change 2 → 3 → 2.
- Benchmark parity (`cargo test --bin benchmark gpu_deferred_parity --
  --ignored`): **passed** (`test gpu_deferred_parity ... ok`, 9.0 s; e.g.
  fog-scene lighting MAE 0.0003 over 119,878 covered pixels). By inspection
  these scenes exercise only the single-cascade path (finding CSM-4), so
  this validates the legacy path, not CSM parity.

### Environment note

During this review other swarm agents were editing the tree live
(`rasterizer.rs`, then `ow-asset/src/rpf.rs`), transiently breaking builds
and briefly blocking the benchmark run; final runs above are on the healed
tree. The five CSM files above are byte-identical to HEAD throughout
(`git status` clean for them); all line numbers below refer to HEAD.

## Summary

| ID | Severity | Title |
|----|----------|-------|
| CSM-1 | **High** | Software cascade rasteriser drops whole triangles straddling the cascade depth range |
| CSM-2 | Medium | Cascade volume fits the receiver slice only — off-slice / sun-side casters clipped (regression vs single map) |
| CSM-3 | Medium | `ShadowPass::execute` ignores cascade config; `refresh_splits` leaves stale cascades paired with new splits |
| CSM-4 | Medium | No production or benchmark wiring — CSM is unreachable in shipped paths, parity untested |
| CSM-5 | Medium | Shared normalised shadow bias loses ~6× texel-unit safety margin vs single cascade → acne risk |
| CSM-6 | Medium | Uniform audit does not cover the cascade lighting program (host resolve side) |
| CSM-7 | Medium | Uncapped cascade counts: allocation panic in split/fit math; silent GPU truncation beyond 8 |
| CSM-8 | Low-Med | Orthographic cameras silently fitted as a 0.001 rad needle cone |
| CSM-9 | Low | Split seams: no cross-cascade blending, PCF width and bias world-size step at boundaries |
| CSM-10 | Low | `shadow_map_size == 1` breaks the texel-snap enclosure guarantee |
| CSM-11 | Low | Aspect/view sanitisation gaps can still produce NaN view-projections |
| CSM-12 | Low | GPU: cascade program compiled eagerly in `GpuDeferred::new` — compile failure now breaks single-map users |
| CSM-13 | Low | GPU: layer selection mixes `eye` and view-matrix provenance |
| CSM-14 | Low | GPU: fitted map size discarded; snap grid can misalign at the GPU's fixed 1024 |
| CSM-15 | Low | Selector equivalence holds only for monotonic splits; software trusts `Cascade.index` |
| CSM-16 | Low | Perf: software cascaded rasterisation is serial; GPU draws all objects per layer |
| CSM-17 | Low | GL proc loading caches `None` forever via `OnceLock` |
| CSM-18 | Info | Cascade-target deletion order (texture before its FBOs) |

---

## CSM-1 (High) — Software cascaded rasteriser drops straddling triangles

**Where:** `crates/render/src/deferred.rs:1177-1205` (`rasterize_shadow`),
used per cascade at `deferred.rs:1143-1150`; tight depth fit at
`crates/render/src/shadow_map.rs:447-457`.

**Evidence.** `project()` returns `None` when a vertex's normalised light
depth is outside `0.0..=1.0`, and the triangle is skipped unless *all three*
vertices pass:

```rust
if !(0.0..=1.0).contains(&depth) { return None; }   // deferred.rs:1186
...
let (Some(..), Some(..), Some(..)) = (...) else { continue; };  // :1198-1204
```

`raster_depth_triangle` itself clips correctly in screen space (bounding box
clamp, `deferred.rs:2299-2302`) and per pixel in depth (`:2318-2320`) — but
never gets the chance. In the single-map path this was harmless because the
ortho depth range is `radius * 6.0` fitted to the whole scene bounds
(`deferred.rs:965`), so every caster vertex is inside. Cascades fit the
depth range to the slice plus 1.0 world-unit padding
(`shadow_map.rs:447-449`), so *any* large triangle with a vertex more than
~1 unit past the slice along the light direction — a ground plane, a long
wall, a terrain chunk spanning several cascades — is dropped **entirely**
from that cascade even where its interior covers receivers. Result:
light-leak holes in the software path where the GPU path (hardware clipping,
`gpu_deferred.rs:2293-2298` `glDrawElements`) renders the clipped portion.
This is a direct CPU/GPU parity break, and it hits exactly the large
triangles real scenes are made of. The existing software cascade tests use
small quads fully inside one cascade's range
(`deferred.rs:3913-3941`), so nothing catches it.

**Fix.** Clip triangles against the light-space near/far planes (and xy box)
before rasterising — for the affine (orthographic) directional matrices,
screen/depth interpolation is affine in world space, so clip in light-view
space exactly as the geometry rasteriser clips the camera near plane. The
minimal correct change for directional maps: drop the vertex-depth rejection
for ortho light matrices and let the per-pixel depth test (`:2318`) clip;
keep clip-space clipping for the perspective point-cube faces that share
`rasterize_shadow`. Add a regression test: one large triangle straddling a
split plane must still shadow receivers on both sides.

## CSM-2 (Medium) — Cascade volume excludes casters outside the receiver slice

**Where:** `crates/render/src/shadow_map.rs:399-408` (xy radius from slice
sphere), `:420-455` (depth from slice ∩ `scene_bounds`, ± `depth_padding`).

**Evidence.** Both the xy box (bounding sphere of the slice corners) and the
depth range are fitted to the *receiver* slice. Casters that are (a) outside
the slice laterally in light space — e.g. a building just off-screen whose
shadow falls across the frustum edge — or (b) sun-side of the slice by more
than `depth_padding` (default 1.0 world unit, `shadow_map.rs:185`), e.g. a
tall tower top or overhang above the slice, are clipped out of the map
(GPU) or drop their triangles (software, CSM-1) even though they shadow
in-slice receivers. The single-map paths fit to the full scene bounds
(`deferred.rs:955-965`, `gpu_deferred.rs:4173-4185`), so this is a visual
regression versus single cascade precisely at screen edges and around tall
structures. `scene_bounds` only ever *shrinks* the depth range
(`shadow_map.rs:427-445`); nothing expands the volume toward the casters.
(The sphere box does give some incidental xy margin over the slice
cross-section, which mitigates (a) partially.)

**Fix.** Expand the fitted volume toward casters: derive light-space xy and
depth extents from the union of the slice and the scene bounds (or a
configurable caster margin), i.e. use `scene_bounds` to *grow* the sun-side
depth and lateral box rather than only shrink the receiver range; keep the
receiver-slice depth tightening for precision where it is safe.

## CSM-3 (Medium) — `ShadowPass` config/effects are ignored by `execute`; stale cascade/split pairing

**Where:** `crates/render/src/pass.rs:251-258`, `:86-90`, `:162-177`,
`:218-225`; `crates/render/src/gpu_deferred.rs:772-783`;
`crates/render/src/deferred.rs:923-936`.

**Evidence.**

1. `ShadowPass::execute` calls only
   `deferred_frame().render_shadows(renderer, self.shadow_map_size)`. The
   pass's `cascade_count`, `split_lambda`, `scene_bounds`, `depth_padding`
   and `stabilize` — and the cascades fitted by `update_from_camera` — are
   discarded. The software frame refits from camera 0 with its own count
   (default 1, `deferred.rs:803`; set only via `frame.set_cascade_count`,
   `deferred.rs:854-858`). A user following the documented recipe in
   `pass.rs:30-46` gets a single-cascade frame while
   `ShadowPass::cascades()` reports N fitted cascades fitted possibly for a
   different camera than camera 0.
2. `refresh_splits()` (`pass.rs:218-225`) recomputes `cascade_splits` but
   never clears `cascades`. After `set_camera_range` (`:173-177`) or
   `with_split_lambda` (`:86-90`), `cascades()` (stale matrices and stale
   `split_near/split_far` fields) disagrees with `cascade_splits()`.
   `GpuCascade::from_shadow_pass` then zips stale view-projections with the
   *new* splits (`gpu_deferred.rs:778-782`) — mismatched matrix/split
   pairs feeding the GPU layer selection. `set_shadow_map_size` (`:168-170`)
   likewise leaves `texel_world`/snap fits computed for the old size
   (`set_cascade_count` at `:162-166` does clear — the inconsistency is the
   tell).

**Fix.** Clear `cascades` inside `refresh_splits` (single choke point) and
in `set_shadow_map_size`; make `ShadowPass::execute` push its config into
the frame (count/lambda/bounds/padding/stabilize) or delete the misleading
doc promise and name `DeferredFrame::set_cascade_count` as the software
switch.

## CSM-4 (Medium) — CSM is unreachable in shipped paths; parity scenes are single-cascade

**Where:** `prologue/src/render.rs:736-741` (`GpuLighting` built without
`with_cascades`); `src/bin/benchmark.rs:671,924,1220,1933`
(`ShadowPass::new(1024, 1)` everywhere; parity lighting at `:846` etc.
carries no cascades); `crates/render/src/deferred.rs:803` (frame defaults to
1 map).

**Evidence.** Grep for `with_cascades` / `GpuCascade::from_shadow_pass` /
`set_cascade_count` outside `crates/render` tests: no callers. The merged
work is library API only — no shipped scene ever renders a cascade, and the
benchmark's GPU/software parity harness (`benchmark.rs:1946-1960`,
focused scenes `:2697-2704`) compares only the legacy single-map path.
Consequently CPU↔GPU cascade parity (including CSM-1) has no end-to-end
coverage; the only end-to-end cascade test is the GPU-only ignored test.

**Fix.** Wire one cascade scene into the parity harness (software frame
`set_cascade_count(3)` + `ShadowPass` fitted cascades → `GpuCascade`) and
decide the production switch (prologue opt-in). Until then, treat CSM as
opt-in/unshipped.

## CSM-5 (Medium) — Shared normalised bias shrinks ~6× in texel units → acne risk

**Where:** bias default `crates/render/src/light.rs:42` (0.005) and
`gpu_deferred.rs:839`; single-map ortho far `radius * 6.0`
(`deferred.rs:965`, `gpu_deferred.rs:4184`) vs cascade range =
slice light-depth extent + 2·padding (`shadow_map.rs:447-449`, padding
default 1.0 at `:185`); fixed 0.02 world normal offset
(`deferred.rs:1442`, `gpu_deferred.rs:420` via `LIGHTING_FRAGMENT`).

**Evidence (derivation).** Acne safety margin is bias measured in texels:
`bias_texels = bias · depth_range / texel_world`. Single map:
`0.005 · 6R / (2R/1024) ≈ 15.4` texels at 1024. Cascade:
`0.005 · 1024 · range/(2r)`; for a representative frustum both
`range` and `2r` scale with slice size, giving ≈2–3 texels — roughly 5–6×
less margin. Surfaces grazing the light (depth slope ≳2 texel-depths per
texel, where the 1.5-texel PCF step multiplies the error) that were clean
with one cascade can acne with CSM, and the fixed 0.02 normal offset
compensates less and less as far-cascade texels grow (texel_world ≫ 0.02):
it is ~0.25 texel in a near cascade but ~0.02 texel in a far one. No
per-cascade slope- or texel-scaled bias exists on either path (one
`u_shadow_bias` / one `Light::shadow_bias` for all layers,
`deferred.rs:689-697`, `gpu_deferred.rs:2020-2025`).

**Fix.** Scale bias per cascade by `texel_world` (slope-scaled, e.g.
`bias_i = clamp(bias · texel_world_i / texel_world_0)` or a dedicated
texel-units bias), and/or scale the normal offset by texel size. Add a
grazing-angle receiver test comparing single vs cascaded acne.

## CSM-6 (Medium) — Uniform audit does not cover the cascade lighting program

**Where:** `crates/render/src/shader.rs:1532-1570` (`GPU_LIGHTING_SET_UNIFORMS`),
`:1711-1752` (`gpu_deferred_programs` — no cascade entry);
`crates/render/src/gpu_deferred.rs:1122-1135` (`CascadeLightingUniforms::resolve`),
`:883-916` (`UniformLocation(-1)` silently no-ops).

**Evidence.** The audit test that guards every other GPU program validates
only the *base* `LIGHTING_FRAGMENT` literals. The cascade variant is
generated at runtime by string replacement (`gpu_deferred.rs:491-528`), so
its five extra uniforms (`u_cascade_shadow_map`, `u_cascade_light_vp`,
`u_cascade_splits`, `u_cascade_count`, `u_cascade_view_dir`) appear in no
audit list. Partial coverage exists in
`gpu_deferred.rs:3830-3871`, which asserts the generated source *declares*
those names and that the sampled/replaced lines are present — but it
hardcodes the expected name list on the audit side and never checks the host
side: a typo in `CascadeLightingUniforms::resolve` (e.g.
`u_cascade_splits` → `u_cascade_split`) would pass all non-ignored tests
and fail silently at runtime (location −1, uniform stuck at 0 → all depths
select layer 0 with identity-ish splits), visible only if someone runs the
ignored GPU test. The mutations the audit exists to catch are exactly this
class.

**Fix.** Add `GPU_CASCADE_LIGHTING_SET_UNIFORMS` (the base list plus the
5 cascade names; note the variant still declares `u_shadow_map` /
`u_light_view_proj` unused, so the audit must expect them set-or-declared
consistently) and a `gpu_deferred_programs` entry whose fragment
source is `cascade_lighting_fragment()` (needs `pub(crate)` visibility).
Additionally assert resolved locations ≥ 0 for the cascade program in the
ignored GPU test.

## CSM-7 (Medium) — Uncapped cascade counts: panic in fit math, silent GPU truncation

**Where:** `crates/render/src/shadow_map.rs:266-315,368-389` (no clamp;
`Vec::with_capacity(count + 1)` at `:291`), `pass.rs:67,162-166` (no clamp);
contrast caps at `deferred.rs:716-718` (8) and `gpu_deferred.rs:1783`.

**Evidence.**

1. `compute_cascade_splits(.., u32::MAX, ..)` attempts a ~16 GiB capacity
   allocation (capacity-overflow panic/abort); `fit_cascades` has the same
   unbounded loop/capacity. The software frame sanitises to ≤8 before
   fitting (`deferred.rs:727-728`), but the public `ShadowPass`/`fit_cascades`
   path used to build GPU cascades does not.
2. For counts 9…N the GPU silently keeps the first 8 cascades *of an
   N-cascade split scheme* (`gpu_deferred.rs:1783`, upload `:2020`). Their
   last `split_far` is far inside the camera far plane; receivers beyond it
   clamp to layer 7, whose ortho volume does not enclose them, and
   `shadow_factor` returns lit for out-of-volume projections
   (`LIGHTING_FRAGMENT` bounds check, `gpu_deferred.rs:360-362`). Shadows
   degrade/vanish at distance with no warning — truncation of the scheme is
   not equivalent to fitting an 8-cascade scheme.

**Fix.** Clamp cascade counts to `MAX_*_CASCADES` (8) inside
`compute_cascade_splits`/`fit_cascades`/`ShadowPass` (or at minimum a sane
ceiling like 64 with a documented contract), so any count produces a
self-consistent scheme; have `GpuCascade::from_shadow_pass` refit-or-clamp
rather than truncate.

## CSM-8 (Low-Medium) — Orthographic cameras fitted as a needle cone

**Where:** `crates/render/src/camera.rs:65-90` (`new_orthographic` sets
`fov_y = 0.0`, `:78`); `crates/render/src/shadow_map.rs:212-222`
(`from_camera` ignores `camera_type`/ortho bounds), `:331-343` (fov clamped
to ≥ 1e-3 rad).

**Evidence.** For an orthographic camera the slice corners are built from a
0.001 rad perspective cone: cascades become tiny volumes around the view
axis, off-axis receivers fall outside the ortho box and sample as lit.
Nothing documents perspective-only operation or rejects ortho input.

**Fix.** Branch in `CascadeParams::from_camera`/`frustum_slice_corners` for
orthographic cameras (rectangular prism slices from ortho bounds — splits
then subdivide the ortho near..far range), or explicitly document and
`debug_assert` perspective-only.

## CSM-9 (Low) — No cross-cascade blending; visible seam at splits

**Where:** software selection `deferred.rs:689-697`; shader layer pick
`gpu_deferred.rs:500-511`.

**Evidence.** Both paths hard-select one layer/map per receiver. Across a
split, texel_world (hence the 1.5-texel PCF kernel's world width;
`deferred.rs:299-304`, shader `:366`/`:527`) and the world-equivalent bias
(CSM-5) step by the inter-cascade ratio, so penumbra softness and contact
shadow tightness change abruptly along a line at each split distance —
the classic CSM seam. Receivers within the 0.02 normal offset of a split
can also flip layers based on the offset point (selection uses the offset
world position on both paths, consistently).

**Fix.** Blend across a small overlap band around each split (sample both
layers, mix by view-depth distance to the boundary), or accept and document
the seam. At minimum add a visual test scene with receivers straddling a
split.

## CSM-10 (Low) — `shadow_map_size == 1` breaks the snap enclosure proof

**Where:** `crates/render/src/shadow_map.rs:403-414`.

**Evidence.** The radius enlargement `sphere_radius / (1 - 1/map_size)` —
which exactly compensates the ≤ texel/2 centre shift — is skipped when
`map_size <= 1`, but texel snapping is still applied with
`texel = 2·radius/map_size = 2r`. The centre can shift by up to `r` per axis,
putting sphere-boundary corners up to `2r` from the centre in x/y, outside
the `[-r, r]` ortho box the enclosure tests assert (for `map_size ≥ 2` the
math is correct: shift ≤ `radius/map_size` and
`sphere_radius ≤ radius·(1 - 1/map_size)` by construction). A 1×1 cascade
map is degenerate, but the module's central guarantee should not fail by
construction for any accepted config value.

**Fix.** Apply the enlargement for `map_size == 1` as well
(`radius = sphere_radius / (1 - 1/map_size)` → ∞ — instead skip snapping
when `map_size < 2`, or clamp the shift). Add a size-1 enclosure case to
`every_cascade_ortho_volume_encloses_its_frustum_slice`.

## CSM-11 (Low) — Sanitisation gaps: huge aspect / non-finite view still yield NaN matrices

**Where:** `crates/render/src/shadow_map.rs:336-340` (aspect accepted if
finite and > 0, no magnitude clamp — doc at `:322` claims clamping),
`:330` (non-invertible view → identity fallback), `:399-418`.

**Evidence.** `aspect = f32::MAX` is finite, so `half_width` overflows to
∞ at metre-scale distances; corner means then produce NaN centres
(∞ − ∞), the snap guard only checks `texel` finiteness, and the resulting
`view_projection` is NaN — the "sanitized" promise fails for finite-but-
absurd inputs. A non-finite view matrix silently fits cascades around the
origin instead of the camera. Real viewports can't produce aspect ≈ 1e38,
so this is hardening, but adversarial-input robustness is the module's
stated goal (tests at `shadow_map.rs:704-730` cover NaN, not extremes).

**Fix.** Clamp aspect to a sane band (e.g. `1e-3..=1e4`), reject non-finite
view entries explicitly, and assert finiteness of the fitted VP in debug.

## CSM-12 (Low) — Cascade program compile failure now breaks `GpuDeferred::new` for everyone

**Where:** `crates/render/src/gpu_deferred.rs:1318-1325`.

**Evidence.** The cascade fragment program is compiled eagerly at pipeline
creation and its error aborts `new` — including for callers that never use
cascades. The comment claims it "compiles exactly when the single-map shader
does"; that is not a GL guarantee (sampler2DArray indexing with a dynamic
layer, `gpu_deferred.rs:500-511,527`, is a strict superset of the base
shader's requirements). On this machine's RX 580 it compiles and runs (see
verification), but the failure mode should be graceful degradation to the
single-map path — the same philosophy `ensure_cascade_targets` already
applies to allocation failure (`:2321-2325`).

**Fix.** Treat cascade-program creation as optional: on error, disable the
cascade path (flag) instead of failing `new`.

## CSM-13 (Low) — GPU layer selection mixes eye and view-matrix provenance

**Where:** `crates/render/src/gpu_deferred.rs:522` (shader:
`dot(world - u_eye, u_cascade_view_dir)`), `:2027-2035` (forward from the
render `view` matrix), `:2170` (`u_eye` from `GpuLighting.eye`).

**Evidence.** Split distances are fitted from the camera encoded in the
view matrix (`shadow_map.rs:212-222`). The shader measures depth from
`u_eye` instead. If a caller passes an `eye` that is not the position of
the `view` matrix they fitted with (both are independent public inputs),
every boundary shifts by `(eye − cam_pos)·forward` and receivers near splits
sample the wrong layer — lit, or shadowed by a neighbouring cascade's map
at the wrong texel scale. The software path derives both from one matrix
(`deferred.rs:756-762`) and cannot desync. Current callers pass a consistent
pair (prologue `camera.pos`, tests), so this is an API footgun, not a live
bug.

**Fix.** Derive the eye from the inverse of the render `view` matrix inside
`render_with_bounds`, or document/assert `eye == camera position of view`.

## CSM-14 (Low) — GPU discards fitted map size; snap grid can misalign at fixed 1024

**Where:** `crates/render/src/gpu_deferred.rs:760-783` (`GpuCascade` carries
only VP + split_far), `:1422` (`shadow_size` hardcoded 1024), `:2156-2159`
(inv size upload), `:2345-2356` (array allocation).

**Evidence.** Texel snapping is computed against `ShadowPass`'s
`shadow_map_size` (`pass.rs:231`). The GPU always renders at 1024 and never
sees the fitted size. When the ratio is a non-integer (pass size 1000 →
snap step `2r/1000`, GPU texel `2r/1024`), snapped centres are *not* on the
GPU texel grid, reintroducing sub-texel offset error the snapping exists to
remove (shimmer). Power-of-two pass sizes that divide 1024 are fine, which
is why the tests (1024, 512) don't catch it.

**Fix.** Carry the fitted size in `GpuCascade` (or assert equality with the
pipeline's `shadow_size` in `from_shadow_pass`/render debug checks), or
refit/resnap for the GPU size.

## CSM-15 (Low) — Selector equivalence is proven only for monotonic splits; software trusts `Cascade.index`

**Where:** `crates/render/src/shadow_map.rs:479-493` (early-break walk),
`crates/render/src/gpu_deferred.rs:793-801` (counts boundaries ≤ depth),
shader `:500-511` (last satisfying index + 1).

**Evidence.** For monotonic `split_far`s (the fitted case) all three agree,
including exact-boundary ownership (verified by the sweep test at
`gpu_deferred.rs:3777-3804` and boundary unit tests). Off-contract inputs
diverge: with non-monotonic far boundaries the CPU walk breaks at the first
`split_far > depth`, the helper *counts* boundaries ≤ depth, and the shader
takes the *last* satisfying boundary — three different layers. Relatedly,
the software sampler uses the stored field rather than the slice position
as the map index (`deferred.rs:690-697`), so a hand-built/permuted cascade
vec via the public `set_cascades` (`deferred.rs:676-679`, which truncates
but never renumbers) samples the wrong map. Both are invalid-input classes;
the divergence is silent.

**Fix.** Implement all selectors as one `partition_point` upper-bound over
`split_far`; make the software sampler use the returned cascade's position
in the slice. Document/enforce monotonicity at the `GpuCascade` boundary.

## CSM-16 (Low, perf) — Software cascaded rasterisation serial; GPU draws everything per layer

**Where:** `crates/render/src/deferred.rs:1143-1150` → `:1156` (single
thread) vs the single-map banded parallel raster at `:970-1032`;
`crates/render/src/gpu_deferred.rs:2269-2303` (all objects × all layers, no
per-cascade bounds rejection).

**Evidence.** Enabling N cascades multiplies software shadow cost by N
*serially* (the parallel banding of the single path is bypassed), and the
GPU replays the full object list per layer even when an object's bounds
miss the cascade volume entirely. Correctness-neutral, but the merged
feature's cost profile is much worse than the paths it replaces, and nothing
measures it (no cascade benchmark scene, CSM-4).

**Fix.** Reuse the banded parallel raster per cascade (or rasterise all
cascades in one banded pass); cull GPU draws by object bounds vs cascade
light-space box.

## CSM-17 (Low) — GL entry-point loading latches `None` forever

**Where:** `crates/render/src/gpu_deferred.rs:4437-4447`, consumed at
`:2321-2325`.

**Evidence.** `tex_image_3d()`/`framebuffer_texture_layer()` cache their
`Option` in `OnceLock` on first query. If first queried with no current GL
context (proc address null), the cascade path stays disabled for the whole
process even after a context exists. In production the context is current
before first render, so this is a latent trap for tests/headless embedding.

**Fix.** Cache only `Some` results (retry while `None`).

## CSM-18 (Info) — Delete order for cascade targets

**Where:** `crates/render/src/gpu_deferred.rs:4450-4457` (texture deleted
before its framebuffers), same order in the `GlResources` guard
`:2960-2965`.

**Evidence.** Deleting a texture still attached to live FBOs is the fragile
order; Mesa (RX 580 test passes, including 2→3→2 reallocations) tolerates
it. Deleting FBOs first is the portable order.

**Fix.** Swap the loops in `delete_cascade_targets`.

---

## Verified correct (no action)

- **Split computation.** Endpoints exact, monotonic, quantised to
  `1e-4 · range` so sub-quantum far-plane changes don't reshuffle cascades;
  `near == far`, `far < near`, NaN/∞ inputs sanitised to finite results
  (`shadow_map.rs:266-315`, tests `:640-730` pass). Degenerate equal-split
  cascades select consistently (last layer) on CPU and GPU.
- **Ortho enclosure (map ≥ 2).** Sphere-about-mean radius is conservative
  for the convex slice; the `r/(1 − 1/map)` enlargement exactly covers the
  per-axis texel/2 snap shift (proof in CSM-10); base-view and final-view
  light axes coincide (same up/forward from `light_up`), so snapping in base
  coordinates translates correctly. Depth range from actual slice corners
  in the final view, with the `scene_bounds` overlap
  (`shadow_map.rs:436-444`) provably a superset of the true
  slice∩bounds depth range. Tests `every_cascade_ortho_volume…`,
  `huge_scenes_stay_finite…`, `texel_snapping_is_stable…` pass.
- **Boundary ownership.** Exact split distances belong to the *next*
  cascade identically in `select_cascade`, `select_cascade_layer`, and the
  GLSL `cascade_layer` (monotonic case), swept 0…120 step 0.1 in tests.
- **Software clearing.** No-caster frames `ensure_size` (fill 1.0) *all*
  maps and clear fitted cascades (`deferred.rs:1034-1040`); cascaded frames
  resize/ensure before rasterising (`:1144`), so no stale depths survive.
  (Test at `:3535` asserts only map 0 via `Deref` — coverage gap, code is
  correct.)
- **Bit-identical single-cascade software path.** With ≤1 fitted cascades,
  `directional_shadow_factor` is exactly `ShadowMap::directional_factor` on
  map 0 (`deferred.rs:753-755`); the single-map raster body is unchanged
  apart from the added cascade bookkeeping. The GPU single path likewise
  binds the original program/texture (`gpu_deferred.rs:2036-2044`).
- **GPU transactional resize.** New array + per-layer FBOs are built and
  completeness-checked (`gpu_deferred.rs:2369-2373`) under a `GlResources`
  guard *before* the swap (`:2382-2384`); failure returns `false`, deletes
  only the new objects, leaves the previous targets untouched, and the
  caller falls back to the single map (`:1784-1791`). No leak or
  half-swapped state found by inspection; the ignored RX 580 test exercises
  2→3→2 recreation successfully. (Allocation is keyed only on layer count;
  `shadow_size` is a constant, so no size-key bug is reachable today.)
- **GPU PCF parity.** The cascade tap line is byte-identical to the single
  path except the array target/layer (`gpu_deferred.rs:527` vs `:366`):
  same 1.5-texel kernel, same bias comparison, same out-of-volume → lit
  early-out. Array texture parameters (NEAREST/CLAMP_TO_EDGE, no compare
  mode) match the single depth texture (`:2337-2344` vs `:4337-4345`).
- **Uniform bounds.** Host and shader agree on `MAX_GPU_CASCADES = 8`:
  upload loops `take(min(len, 8))` into `[UniformLocation; 8]`
  (`gpu_deferred.rs:1116-1117,2020-2024`), shader loops/clamps within 8
  (`:500-511`). (The shader clamp keys off `u_cascade_count`, which the host
  can only set ≤ 8 today — clamp to 7 in GLSL as belt-and-braces if CSM-15
  is addressed.)
- **Software cascade selection** at exact boundaries and per-map sampling
  are covered by passing tests (`deferred.rs:3758-3941`).

## Residual risk / not tested

- Benchmark parity passes for the single-cascade path, but contains no
  cascade scene by inspection (CSM-4) — CPU↔GPU cascade parity (incl.
  CSM-1) remains unmeasured.
- No test renders a large straddling triangle, an off-slice caster, a
  grazing-angle acne scene, an orthographic camera, a 1×1 map, or a >8
  `ShadowPass` count through the GPU path; CSM-1/2/5/8/10/7 repros above
  should become tests.
- Long-session behaviour (repeated count oscillation 2↔8, context loss)
  was inspected, not soaked; the OnceLock latch (CSM-17) is the main
  process-lifetime hazard found.
