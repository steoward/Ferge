# QA — software deferred renderer (`crates/render/src/deferred.rs`)

Adversarial, read-only review of the CPU deferred path against the GPU
reference in `crates/render/src/gpu_deferred.rs`, after the recent merges
(detail/wrinkle maps, inverse-transpose normals, shadow ownership,
GPU-aligned SSAO, particle instancing in `0c29a45`; edge-aware GPU SSAO in
`a400618`) and the uncommitted working-tree changes (fractional directional
PCF, cube direction-space PCF, spot/point edge clamp, fog pass in
`deferred.rs`, cube face-matrix rewrite in `gpu_deferred.rs`).

Method: line-by-line CPU↔GLSL comparison of every formula named in the
mission, read-only `git log`/`git diff` history, and `cargo test -p
ow-render`. No source files were modified.

Test evidence: final `cargo test -p ow-render` — **80 passed, 2 ignored**
(the GPU-context tests), exit 0; `cargo test -p ow-render --lib deferred::`
— 40 passed, 2 ignored. (One intermediate rerun failed to compile
`ow-asset` because another swarm agent was mid-edit on
`crates/asset/src/async_streamer.rs` in the shared working tree; the final
full run above is clean and the failure is unrelated to `deferred.rs`.)

Note on the prior round: `docs/reviews/qa-render-final.md` §"SSAO parity"
claims the formulas "match exactly" — that predates `a400618` and is no
longer true (F1). Its F13 (directional PCF binary vs fractional) **is**
fixed by the uncommitted `directional_factor`. Its F6/F7/F8/F15 items are
still present at new line numbers (F3, F8, F11 below).

Severity scale: **High** = wrong pixels on the headline parity path;
**Medium** = wrong pixels/perf/API behaviour in reachable configurations;
**Low** = edge-case, latent, or documentation drift.

---

## F1 — High: software SSAO is not edge-aware; GPU fix was never ported

- **Where:** `crates/render/src/deferred.rs:2014-2036` (`ssao`), doc comment
  at `:2011-2013` claims it mirrors the GPU. GPU:
  `crates/render/src/gpu_deferred.rs:341-370` (`ambient_occlusion`) and the
  CPU mirror helper `ao_tap_contribution` at `:2205-2232`.
- **Evidence:** the GPU rejects a tap when (a) the sampled texel is
  background (`sampled.a < 0.5`, `:355-357`), or (b) the sample lies on a
  different surface — `abs(sample_depth - centre_depth) >
  max(0.1, centre_depth * 0.05)` along the view ray (`:350`, `:359-362`).
  The software `ssao` takes only `(gbuffer, x, y, normal)` — no eye
  position, no coverage test, no depth tolerance — and counts every tap in
  the `0.001 < d < 0.6` window (`:2031-2032`). Commit `a400618`
  ("edge-aware GPU SSAO taps") touched only `gpu_deferred.rs` (+1 benchmark
  lint line); `deferred.rs` was not updated.
- **Impact:** every silhouette/background-adjacent pixel within 3 px of a
  foreground object (within 0.6 world units) can accumulate up to
  `8 × 0.9 × 0.12` of fake occlusion on the CPU path where the GPU returns
  1.0 — clamped at the 0.4 floor (`:2035`). Worse, CPU uncovered texels
  have position `(0,0,0)` with **alpha 1.0** (`GBuffer::new` `:144`,
  `clear` `:152`), so even the GPU's alpha test cannot be copied verbatim:
  coverage must be derived from `depth < 1.0`. Geometry near the world
  origin can be darkened by taps into empty space. The existing CPU test
  (`ssao_darkens_concave_corners`, `:2515-2537`) only checks a same-surface
  corner darkens, so it cannot catch this; the GPU has the exact missing
  test at `gpu_deferred.rs:2831-2891` (`ao_taps_reject_silhouette_samples`).
- **Fix:** port `ao_tap_contribution` into `deferred.rs`: pass `eye` into
  `ssao`, compute `centre_depth = (eye - origin).length()`, reject taps
  whose texel is uncovered (`gb.depth.depth[idx] >= 1.0`) or whose
  view-ray depth differs by more than `max(0.1, centre_depth * 0.05)`.
  Add a silhouette-rejection test mirroring the GPU one.

## F2 — Medium (perf): per-fragment HashMap lookups for detail/wrinkle sampling

- **Where:** call site `crates/render/src/deferred.rs:940-952` (inside the
  per-fragment closure); helpers `:1401-1431` (`material_vec4/vec3/vec2/
  float` → `Material::get_property`, `crates/render/src/material.rs:83-85`)
  and `sample_material_detail` `:1456-1485`.
- **Evidence:** every covered fragment that passes the depth test runs
  four `HashMap<String, MaterialProperty>` lookups (detail_scale,
  detail_albedo, wrinkle_normal, wrinkle_strength), each hashing the key
  string. The per-object constants (`base_color`, `roughness`,
  `metallic`) are correctly hoisted next door at `:870-874`; the detail
  sample is not. This is repeated once per pixel per frame (rows are
  band-disjoint, so still once per pixel), plus a pointless 1×1
  `sample_texel_grid(&[texel], 1, 1, uv)` fetch (`:1465`) whose result is
  texel-independent (see F3).
- **Fix:** resolve the `DetailSample` once per object beside
  `base_color` at `:870-874` and capture it in the fragment closure. If a
  real texture grid is implemented (F3), hoist the texel grid reference
  the same way and sample per pixel without hashing.

## F3 — Medium: `detail_scale` is a dead knob; "detail map" is a constant multiplier; no surface map

- **Where:** `crates/render/src/deferred.rs:1367-1378` (property
  constants), `:1460-1474` (scale applied, then 1×1 fetch), `:1475`
  (wrinkle fetched flat, UV never used).
- **Evidence:** `sample_material_detail` scales UV by `detail_scale`
  (`:1461`) and then samples a 1×1 grid (`sample_texel_grid(&[texel], 1,
  1, uv)`, `:1465`), which returns the single texel for every UV — the
  scale has zero observable effect, and per-pixel detail variation is
  impossible because the property holds one `Vec4`. The wrinkle normal is
  also a single flat vector: no UV sampling at all. Additionally,
  `sample_texel_grid` (`:1435-1444`) indexes `texels[y*width+x]` (`:1443`)
  with no `texels.len() >= width*height` guard — safe today only because
  the sole caller passes a matching 1×1 slice. Finally, the GPU geometry
  pass also supports a packed surface map (`surface.r`→roughness,
  `surface.g`→metallic, `gpu_deferred.rs:180-184`); the CPU has no surface
  property at all, so per-pixel roughness/metallic cannot be expressed.
- **Fix:** either wire a real texel grid (resolve
  `MaterialProperty::Texture` through the renderer's texture store,
  sample with repeat wrapping at `uv * detail_scale`, and add a surface
  property feeding roughness/metallic), or delete/`#[deprecated]` the
  scale constant and document loudly that detail/wrinkle are
  single-texel constants. Add the length guard in `sample_texel_grid`.

## F4 — Medium: wrinkle TBN diverges from the GPU; vertex bitangent ignored

- **Where:** `crates/render/src/deferred.rs:1489-1530` (`perturb_normal`);
  GPU: `crates/render/src/gpu_deferred.rs:173-176`, also
  `crates/render/src/shader.rs:372-376`.
- **Evidence:** both GPU shaders build `mat3(normalize(v_tangent),
  normalize(v_bitangent), normal)` from the **vertex bitangent
  attribute** — no Gram–Schmidt. The CPU instead Gram–Schmidts the
  tangent against the normal (`:1504`) and synthesizes
  `bitangent = normal × tangent` (`:1514`), despite the comment at
  `:1503` claiming this matches "the PBR fragment shader". The CPU
  `Projected`/`Fragment` structs carry tangent but no bitangent
  (`:1536-1556`), and `project_vertex` never reads `vertex.bitangent`
  (`mesh.rs:9`). Consequences: (a) mirrored-UV meshes
  (`bitangent = −normal × tangent`) get the wrong perturbation direction;
  (b) skewed authored frames are silently re-orthogonalized; (c) the
  degenerate-tangent fallback inserts raw `RIGHT`/`FORWARD`
  (`:1505-1510`) without orthogonalizing against a normal that is neither
  parallel nor perpendicular to it, so the basis stays skewed exactly in
  the texels that needed the fallback. The strength lerp at `:1524` also
  has no GPU equivalent (GPU fully replaces the normal); it only matches
  at strength 1.0 — which is all the benchmark scene exercises
  (`benchmark.rs:1946-1949`, orthonormal plane, hiding all of the above).
- **Fix:** carry `bitangent` through `Projected`/`Fragment` (transformed
  by the normal matrix like tangent, perspective-interpolated like
  tangent), and in `perturb_normal` use
  `normalize(tangent)`, `normalize(bitangent)` exactly like the GPU when
  both are usable; keep Gram–Schmidt only as the degenerate fallback, and
  orthogonalize the fallback axis (`axis - normal*dot` then normalize,
  picking `RIGHT`/`FORWARD` by smallest |dot| with the normal).

## F5 — Medium-Low: cube PCF probe-through-projection can force all-lit taps

- **Where:** `crates/render/src/deferred.rs:331-373` (`CubeShadowMap::
  is_lit`), probe at `:358-366`; `ShadowMap::project` `:212-226`. GPU:
  `crates/render/src/gpu_deferred.rs:299-320`.
- **Evidence:** to find the texel for a tap direction, the CPU projects a
  point at `position + sample_dir * far * 0.5` through the face matrix
  and treats `project() == None` as stored depth 1.0 (`:365-366`) — i.e.
  a lit tap. But `project` rejects `clip.w <= 1e-5` and any u/v/depth
  outside `0..=1`. The GPU samples `texture(cube, sample_dir)` directly:
  no probe point, no near plane, no bounds rejection (only `w <= 0`).
  Reachable leaks: (a) small ranges — `far < ~0.35` puts corner-direction
  probes inside the 0.1 near plane (axial distance `0.5·far·cos54.7°`),
  making every tap lit; (b) the fragment depth itself comes from
  `faces[face].project(world)` (`:339-341`), which returns `None`→lit if
  the normal-offset sample point (`world + normal·0.02`, `:1017`) lands
  beyond `far` or a hair outside a face edge at seams — a ~2 cm light-leak
  band at the range edge that the GPU would shade. In the current pipeline
  `far = range.max(1.0)` (`:775`) masks (a), which is why this is not
  rated higher; the seam/far band applies today.
- **Fix:** compute the GL cube `(s, t)` for `sample_direction` directly
  from the direction (the `gl_cube_uv` table already exists as a test
  helper in `gpu_deferred.rs:2315-2335`; map to CPU rows with the existing
  vertical flip), and compute `fragment_depth` from clip space with only
  the `w` guard, mirroring the shader. Delete the `far * 0.5` probe.

## F6 — Medium-Low: light-count contract diverges (CPU unlimited, GPU capped)

- **Where:** `crates/render/src/deferred.rs:1313-1356` (`prepare_lights`
  keeps every enabled non-Area light) and the lighting loop `:1006-1080`;
  GPU: `crates/render/src/gpu_deferred.rs:53-56` (`MAX_POINT_LIGHTS`/
  `MAX_SPOT_LIGHTS = 4`), upload capped at `:1680-1695`, and a single
  directional uniform (`:210-211`, used at `:385-390`).
- **Evidence:** a scene with a second directional light, or a fifth
  point/spot light, shades brighter on the CPU reference than on the GPU.
  Conversely the GPU owner search runs over the full slice
  (`point_shadow_light_index`/`spot_shadow_light_index`,
  `gpu_deferred.rs:2108-2116`): a first casting light at index ≥ 4 still
  triggers the full cube/spot shadow render every frame but is never
  sampled (prior QA F1). The CPU has no equivalent cap or warning.
- **Fix:** pick one contract and enforce it in both places — either cap
  `prepare_lights` to the first 4 point/spot lights and the first
  directional (in enabled order) to match the GPU, or raise the GPU caps.
  At minimum, truncate the GPU owner search to the sampled range
  (`lights.iter().take(MAX_POINT_LIGHTS)`) so the wasted shadow passes
  stop, and document the CPU behaviour.

## F7 — Low-Medium: inverse-transpose is right, but per-vertex normalization drifts from the GPU interpolation

- **Where:** `crates/render/src/deferred.rs:1602-1603` vs
  `crates/render/src/gpu_deferred.rs:140-142` (varyings) and `:172`/`:175`
  (fragment normalize).
- **Evidence:** the `normal_matrix` functions are byte-identical
  (`deferred.rs:1563-1591` vs `gpu_deferred.rs:1998-2026`) — the matrix
  itself is correct. But the CPU normalizes normal *and tangent per
  vertex* before perspective interpolation (`:1602-1603`); the GPU passes
  the raw inverse-transpose results as varyings and normalizes after
  interpolation. Under non-uniform scale the transformed vertex lengths
  differ, so `normalize(Σ wᵢ·normalize(Nᵢ))` (CPU) ≠
  `normalize(Σ wᵢ·Nᵢ)` (GPU). Invisible under uniform scale/rotation;
  small but systematic under anisotropic scale (the benchmark's
  non-uniform-scale scene is the only coverage and its thresholds absorb
  it).
- **Fix:** drop the `.normalize()` in `project_vertex` for normal and
  tangent (and bitangent, per F4). `perturb_normal` already normalizes
  the base normal (`:1495-1499`) and the tangent after Gram–Schmidt
  (`:1512`), and the lighting pass normalizes the G-buffer normal
  (`:993-997`), so downstream is safe.

## F8 — Low-Medium: non-finite inputs poison pixels instead of degrading to neutral

- **Where:** `crates/render/src/deferred.rs:1447-1449` (`clamp01`),
  `:1466-1471` (detail albedo), `:1500`/`:1520-1529` (wrinkle guards),
  `:990-991` (roughness/metallic clamp in lighting), `:1993`
  (`shade_pbr` half-vector).
- **Evidence:** `f32::clamp(NaN, 0, 1)` returns NaN, and every guard of
  the form `x < eps` / `x <= 0.0` is **false** for NaN, so NaN detail
  texels, wrinkle normals, strengths, roughness, or light radiance sail
  straight through into the G-buffer/lighting buffers. `ow_math`
  `Vec3::normalize` returns the input unchanged for NaN length
  (`crates/math/src/vec.rs:96-103`), so a NaN wrinkle becomes a NaN
  G-buffer normal and NaN lighting. The tone-map LUT rescues the index
  via `max(0.0)` (`:1821-1823`) only when `ToneMapping` is enabled;
  otherwise the presentation copy stores NaN via `clamp(0,1)` (`:1271-1273`).
  Related degenerate case: in `shade_pbr`, `light_dir == −view` (possible
  for back-facing normals, since the CPU rasterizer is double-sided) makes
  `half` the zero vector; ow-math returns zero, giving a finite but
  spurious specular term where the GPU's `normalize(0)` is undefined.
  (Still unfixed from prior QA F6/F8 at current line numbers.)
- **Fix:** sanitize at the boundaries — a `finite_or(v, default)` helper
  in `sample_material_detail`/`perturb_normal` (non-finite detail albedo
  → 1.0, wrinkle/strength → 0.0/neutral), finite-checks on
  roughness/metallic in the geometry pass, and a
  load-bearing-length guard in `shade_pbr`: if `(light_dir + view)`
  is ~zero, return diffuse-only.

## F9 — Low: `FogSettings::amount/apply` disagree with the lighting-pass guard for non-finite density

- **Where:** `crates/render/src/deferred.rs:501-511` vs the call-site guard
  at `:1106-1109`.
- **Evidence:** the formula itself is correct (see Verified), but
  `amount(NaN density)` returns NaN (`clamp` propagates it), so the public
  `apply` poisons colour, while `render_lighting` silently skips fog
  entirely (`density > 0.0` is false for NaN). `density = +inf` with
  `distance = 0` (pixel at the eye) gives `exp(NaN)` → NaN amount →
  NaN pixel. `FogSettings::new`/`set_fog` (`:497-499`, `:563-565`) perform
  no sanitization, and the struct fields are `pub`.
- **Fix:** sanitize in `FogSettings::new`/`set_fog` (non-finite or
  `<= 0` density → `NONE`-equivalent), and make `amount` return 0 for
  non-finite density. Keep the pass-level `> 0.0` guard as a fast path.

## F10 — Low: stale shadow maps retained (and one wasted full render) when no light owns a map

- **Where:** `crates/render/src/deferred.rs:580-602` (light search),
  `:603-699` (directional render), `:702-769` (spot), `:772-779` (point).
- **Evidence:** the directional search falls back to the first *enabled*
  directional even when `cast_shadows == false` (`:587-591`), so a full
  shadow-map rasterization runs for a map no light may sample. Conversely,
  when there is no directional/spot/point light at all, the corresponding
  map is never cleared (`ensure_size` only runs inside the `Some`
  branches at `:605`, `:704`, `:774`), so stale depths from a previous
  frame persist. Lighting is protected by the `cast_shadows &&
  shadow_owner` gates (`:1016`, `:1042`, `:1060-1064`), so this is not
  (today) a wrong-pixel bug — but direct `is_lit`/`CubeShadowMap::is_lit`
  callers and tests read stale state.
- **Fix:** drop the non-casting fallback (or keep the matrix update but
  skip rasterization), and `ensure_size`-clear each map in the `None`
  branch.

## F11 — Low (particles, secondary scope): instancing is unwired in the deferred path; `expand` is not a billboard; legacy builder includes expired particles

- **Where:** `crates/render/src/particles.rs:156-167` (`expand`),
  `:341-350` (`build_vertices`), `:237-239` (`alive_count`);
  `crates/render/src/deferred.rs:842-964` (`render_geometry` consumes only
  renderer objects — there are no particle references in `deferred.rs`).
- **Evidence:** `ParticleInstance::expand` emits quads in the world XY
  plane (`position + (offset.x·size, offset.y·size, 0)`, `:161`), not
  camera-facing billboards — `prologue/src/fx.rs:468-470` documents
  working around exactly this. `build_vertices` iterates
  `self.particles` directly (`:342-349`) despite its "one vertex per live
  particle" doc, while the newer builders go through `live_particles()`
  (`:353-355`); `alive_count()` likewise returns pool length including
  expired entries (masked today because `advance()` retains only live
  particles at `:337`). `build_instances`/`batch_instances` have zero
  production callers (tests only; re-exported at
  `crates/render/src/lib.rs:38-39`), and nothing feeds instances into the
  software deferred passes, so the instancing path never reaches the
  reference renderer.
- **Fix:** give `expand` a camera basis (`expand(right, up)`) or rename
  it to make the XY-plane behaviour explicit; make `build_vertices` use
  `live_particles()`; either wire instances into a deferred particle pass
  or document the API as data-only.

## F12 — Low: skinned vertices silently render in bind pose on the CPU path

- **Where:** `crates/render/src/deferred.rs:1593-1626` (`project_vertex`
  ignores `bone_weights`/`bone_indices`, `crates/render/src/mesh.rs:13-14`);
  GPU skins at `crates/render/src/gpu_deferred.rs:115-136`.
- **Evidence:** `RenderObject` carries no bone palette, so the software
  geometry pass cannot skin — the benchmark documents this only as a
  skipped scene (`src/bin/benchmark.rs:2443-2454`). The deferred module
  docs (`deferred.rs:1-9`) do not mention it, so a user feeding skinned
  meshes to the software path gets a silent bind-pose reference while the
  GPU path animates. (Shadow passes are bind-pose on both paths by
  design.)
- **Fix:** document the limitation in the `deferred.rs` module docs and
  on `project_vertex`; longer term, add an optional palette to
  `RenderObject` and skin in `project_vertex` with the same clamp/fallback
  rules as the vertex shader.

---

## Verified correct (no action)

- **Fog formula and order.** `amount` (`deferred.rs:503-505`) is exactly
  the GPU `1 − exp(−density·length(world − eye))` mix
  (`gpu_deferred.rs:446-447`), applied in HDR before tone mapping, *after*
  SSAO/environment/ambient on both paths (CPU `:1103-1109`; GPU per-term
  AO at `:390`/`:408`/`:432`/`:443`/`:445`, fog last at `:446-447` —
  algebraically identical since AO is a scalar multiply). Uncovered
  pixels are **not** fogged: the CPU shades only `depth < 1.0` pixels
  (`:1122-1126`, output pre-cleared to alpha 0 at `:976`; asserted at
  `:2585-2586`), mirroring the GPU's `position.a < 0.5` early-out
  (`gpu_deferred.rs:374-377`). (Coverage channel differs — depth vs
  alpha — but is equivalent for rasterized geometry.) Caveat: F9.
- **Fractional directional PCF.** `directional_factor` (`:268-290`) is
  the GPU `lit/9` with 1.5-texel spacing (`gpu_deferred.rs:334-338`):
  taps at `floor(u·size + dx·1.5)` clamped to the edge match NEAREST +
  `CLAMP_TO_EDGE` sampling of the depth texture (`:3043-3046`,
  inv-size `:1660-1663`), and the CPU rasterizer's flipped-V convention
  cancels between write (`:680`) and read (`project`, `:220`). The
  stricter CPU depth-range rejection in `project` (`:222`, includes
  `proj.z < 0` where the GPU only rejects `> 1`) still returns lit=1.0
  in those cases, matching the GPU outcome for sane biases.
- **Spot/point majority + edge clamp.** `is_lit` returns
  `lit·2 >= 9` ≡ `>= 5/9` (`:259`), matching the GPU spot return
  (`gpu_deferred.rs:259`); taps clamp to the border texel (`:251-252`)
  instead of the old count-as-lit behaviour, matching `CLAMP_TO_EDGE`.
  Cube: `lit >= 5` (`:372`) matches `gpu_deferred.rs:319`; face
  selection ties (`cube_face_for_direction`, `gpu_deferred.rs:2039-2054`)
  match GLSL `cube_face_index` (`:286-295`); tangent/bitangent
  construction, cross order, the `0.99` helper threshold and the `0.004`
  offset are identical on both sides (`deferred.rs:342-353` vs
  `gpu_deferred.rs:307-314`). Residual cube issues are F5 only.
- **Shadow ownership (core).** First enabled+casting light per type owns
  the map, consistently in the shadow search (`:583-601`), the lighting
  preparation (`:1314-1341`), and the sample gates (`:1016`, `:1042`,
  `:1060-1064`); non-owners shade unshadowed with their own attenuation,
  matching the GPU owner-index uniforms. Covered by the second-casting-
  light benchmark scene (`benchmark.rs:2147-2305`). Residuals: F6, F10.
- **Inverse-transpose matrix.** Identical code and determinant guard on
  both sides (`deferred.rs:1563-1591`, `gpu_deferred.rs:1998-2026`);
  degenerate-determinant fallback to identity is shared behaviour.
  Residual interpolation drift is F7.
- **SSAO constants.** 8 taps, 3-px ring, `0.001 < d < 0.6` window,
  `max(0, dot − 0.1)`, `clamp(1 − 0.12·occ, 0.4, 1)` all match the GPU
  (`deferred.rs:2019-2035` vs `gpu_deferred.rs:351-369`); only the
  edge-aware rejection is missing (F1). `round()` vs GPU NEAREST tap
  selection differs only at exact half-texel ties.
- **No out-of-bounds shadow taps found.** Binary PCF clamps indices and
  `ShadowMap::get` bounds-guards to 1.0 (`:189-195`); directional PCF
  clamps after `floor` (`:278-283`); cube texel fetch uses
  `min(size − 1)` plus the guarded `get` (`:361-363`); SSAO clamps tap
  coordinates (`:2024-2027`). This assumes the `size >= 1` invariant
  enforced by `ShadowMap::new`/`ensure_size` (`:170-186`); the public
  fields would allow a hand-built `size == 0` map whose `size − 1` at
  `:361-362` underflows in debug builds — worth a `debug_assert` if the
  fields stay public.
- **Core shading.** `shade_pbr` matches its in-test reference to 1e-5
  over the swept grid (`:2683-2718`, passing); denominators are safe for
  the clamped roughness range (`:990`) — division hazards are confined
  to non-finite inputs (F8). Spot cone denominator is guarded
  (`:1039`), point/spot range divides are guarded by the
  `distance < range` early-outs (`:1012`, `:1030`).
- **`cargo test -p ow-render`: 80 passed, 0 failed, 2 ignored** (GPU
  tests), including the new fog, fractional-PCF, 5-of-9, edge-clamp and
  bias tests (`:2541-2639`).
