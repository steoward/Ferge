# Adversarial QA #2 — Prologue water-pass fixes (`0ddbd84`) vs. the original 14 findings

Scope: `0ddbd84` (`prologue/src/render.rs` only, +297/−85) against every finding in
`docs/reviews/qa-prologue-water.md` (F1–F14), plus regression hunts in the new
shore-inset/foam/edge-fade machinery. Supporting reads: `crates/world/src/water.rs`,
`crates/render/src/shader.rs`, `crates/render/src/gpu_deferred.rs`,
`prologue/src/{level,vehicles,mission,assets,geom,app}.rs`. No source files were
modified. Tests: `cargo test -p ferge-prologue --lib` — **366 passed, 0 failed**
(run twice during the review).

Basis and line numbers: all `render.rs` citations are HEAD (`601cb72`), whose
`prologue/src/render.rs` is byte-identical to `0ddbd84` (`git diff 0ddbd84 HEAD --
prologue/src/render.rs` is empty). The resize *wiring* landed separately in
`fd064f2` (`app.rs` only) and is judged where noted. During the review the working
copy gained unrelated uncommitted cascade edits to `render.rs` (+25 lines, other
agents' work); they do not touch the water/resize code, but may shift working-tree
line numbers below `render.rs:44` by +19/+21. HEAD numbers are used throughout.

## Verdict

The four headline defects are genuinely fixed on the common path: the surface can
no longer sink under the snow (F1), foam is a true 2.2 m horizontal band with an
edge fade (F2, with one new conflation regression below), the shore-zone colour
step is gone (F3), and the emissive/deferred-uniform holes are closed (F5).
`0ddbd84` only touched `render.rs`, so F7–F12 and F14 are **unchanged and still
open** — they were out of that commit's stated scope, but they are not closed.
Two regressions/incompletions in the fix itself need attention: the single
`shore_inset` field now drives both foam *and* the alpha edge-fade, which makes
foam peak exactly where alpha is forced to zero (R1, MEDIUM), and `resize` is
transactional only for the deferred-pipeline pointer, not for
width/height/viewport (R2, MEDIUM).

| # | Original | Status after `0ddbd84` (+`fd064f2` where noted) |
|---|---|---|
| F1 | Wave troughs under snow | **Closed** (residual LOW z-fight risk, R7) |
| F2 | Vertical-depth foam + hard rectangle | **Mostly closed** — regression R1 (MEDIUM), R3 (LOW) |
| F3 | ShoreZone colour step/flicker | **Closed** |
| F4 | Wrong sampler units, partial reset | **Mostly closed** — residual LOW latent state (R4) |
| F5 | Inherited uniforms; emissive opaque | **Closed** for live paths — latent notes (R5) |
| F6 | Resize unreachable/unsafe | **Partial** — wired by `fd064f2`, but R2 (MEDIUM) |
| F7 | Normal map TBN/mips/leaks | **Open** (assets.rs untouched) |
| F8 | Per-frame allocations | **Open** |
| F9 | Destroyed/wrecked/fail state | **Open** (brake-decay sub-point only) |
| F10 | Dead siren; baked lights | **Open** |
| F11 | One-sided spokes, open tyre | **Open** |
| F12 | Long-time f32 phase | **Open** (+ paced-redraw acceleration) |
| F13 | Stale splat foam | **Closed** — residual LOW sparse-vert splat (R6) |
| F14 | Headlight pool quads; particles after water | **Open** |

---

## New regressions / residuals introduced or exposed by the fix

### R1 — MEDIUM — One `shore_inset` field drives both foam and edge-fade: foam peaks where alpha = 0

- **Where:** `prologue/src/render.rs:143-151` (`water_surface_color`: foam from
  `shade.foam`, alpha multiplied by `smoothstep(0, WATER_EDGE_FADE, shore_inset)`),
  `:245-291` (`sample_shore_inset` merges basin edge, terrain waterline, *and*
  collider footprints into the single `shore_inset` field).
- **Evidence:** The fade was designed for the artificial basin rectangle, but the
  field it consumes also returns 0 at *real* shores: the west kerb slab
  (x ∈ [−16, −12], `level.rs:1159-1166`, a Floor collider whose footprint distance
  is taken at `render.rs:281-289`) and every building standing in the river.
  Replicating the exact formulas on the east transect (grid verts at
  x = −17.37 and −15.41, cell 1.95 m):

  | x | shore_inset | foam | alpha |
  |---|---|---|---|
  | −17.37 (1.37 m west of kerb face) | 1.37 | 0.32 | 0.160 |
  | −16.00 (kerb face, interpolated) | 0 (at face) | ≈0.80 | ≈0.048 |
  | −15.41 (inside kerb footprint) | 0 | 1.00 | 0.000 |

  So at the actual waterline the surface is ~95 % transparent: foam weight is
  highest precisely where the edge fade has already erased the surface. Along the
  west artificial edge the same math caps visible foam strength
  (`foam × alpha`) at ≈0.056 near inset = 1 m and 0 at the edge — on the other
  shores the product is ≤0.01 at inset ≤0.25 m. The visible result on the main
  player-facing east bank is a ~2 m pale "moat" of snow showing between the kerb
  face and the first visibly-water fragments, with the intended shore foam
  largely faded out. The old code had the opposite defect (alpha 0.46 at a hard
  rectangle edge); the fix overshoots by fading at *geometry* shores, where the
  opaque geometry itself already occludes the plane and no fade is needed.
- **Fix:** Split the fields: `basin_inset` (distance to the rectangle bounds)
  drives only the edge fade; `shore_inset` (nearest waterline/collider) drives
  foam. At the kerb, alpha then stays ≈0.46 up to the face (occluded beyond it)
  and foam is visible at the contact line. Add a procedural-level test asserting
  alpha at the kerb-face interpolation is ≳0.3 and foam there is ≳0.5 (the
  existing `foam_band_is_horizontal_and_the_edge_fades`, `render.rs:1671`, uses a
  bare level with colliders cleared, so it cannot see this).

### R2 — MEDIUM — `resize` is transactional for the pipeline pointer only; dimensions/viewport commit first

- **Where:** `prologue/src/render.rs:634-662`; caller `prologue/src/app.rs:506-507`
  (predicate `app.rs:1162-1164`).
- **Evidence:** At `0ddbd84` itself the "keeps the working pipeline" half landed
  (`Err` no longer sets `self.gpu_deferred = None`) but the function still had
  **no caller** — its own doc comment admitted this (`render.rs:631-633` at that
  commit). Reachability was closed later by `fd064f2` wiring `present()`. The
  remaining defect, present in both commits: `self.width/height` and the GL
  viewport are assigned at `render.rs:640-642` *before* `GpuDeferred::new` runs.
  On creation failure the renderer keeps the old pipeline **at the old size while
  the viewport/aspect are already the new size** — the deferred image is
  stretched, which is the exact failure the doc comment (`:625-629`) claims to
  prevent. Worse, the app-side retry predicate compares the *already-updated*
  renderer size with the client size (`app.rs:506`), so after one transient
  failure (e.g. OOM mid-drag) `resize` is never retried until the window changes
  again: the desync is permanent for that window size. The original F6(a) peak
  concern is also retained by design — the new pipeline is fully built before the
  old is dropped (`:654-657`), doubling peak deferred-target memory at 4K — and
  recreation still runs when `use_gpu_deferred` is false whenever a pipeline
  object exists with a mismatched size (or is `None`, forcing a creation attempt
  for an unused path, `:647-661`). A minimised 0×0 client additionally triggers
  a 1×1 pipeline rebuild (`width.max(1)`), then a second rebuild on restore.
- **Fix:** Only assign width/height/viewport after `Ok` (or track
  `gpu.width()/height()` as the source of truth and retry while they differ from
  the client size). Skip recreation entirely when `!use_gpu_deferred` and no
  pipeline exists; treat 0×0 as "skip" instead of clamping to 1×1.

### R3 — LOW — Terrain march in `sample_shore_inset`: 1 m quantisation, axis-only, and dead work on the procedural level

- **Where:** `prologue/src/render.rs:249-292` (march at `:265-277`, step 1.0 m,
  four axis directions).
- **Evidence:** (a) *Quantisation discontinuity:* a terrain waterline between
  march steps d−1 and d is attributed to d, overestimating inset by up to ~1 m;
  adjacent grid vertices (2 m apart) straddling a diagonal terrain shore can
  jump inset by 2 m between neighbours, producing a visible kink/step in the
  foam and fade bands (foam slope is up to ~0.68/m). The axis-only march also
  overestimates diagonal distances (up to √2×), narrowing the foam band at
  corners. (b) *Dead on procedural:* `terrain_height` returns the *lowest* Floor
  top (`level.rs:648-650`), which under the whole river is the snow floor at 0
  — never > `WATER_LEVEL` (0.03) — so the east kerb shore is never found by the
  march at all; only the collider-distance loop (`:281-289`) saves it. Every
  march therefore runs to its full basin-distance limit without breaking:
  ≤5,580 verts × 4 directions × ≤28 steps ≈ 6×10⁵ wasted heightfield queries,
  plus 5,580 × ~10² colliders twice (inset loop and splat loop, `:303-315`) —
  roughly 10⁶ simple ops, but paid at *every* level upload (`apply_level` ←
  `upload_level` ← `LevelDirty`, `app.rs:882`), not just at startup.
- **Fix:** Compute a distance transform (two-pass chamfer/JFA over the grid
  field) or march with field samples instead of per-vertex rays; at minimum skip
  the march when the local terrain field is flat-below-level. Quantise-aware:
  binary-refine the found step once (one extra sample halves the error).

### R4 — LOW (latent) — `reset_material_state` still leaves scene uniforms and texture bindings bound

- **Where:** `prologue/src/render.rs:969-983`; per-pass audit below.
- **Evidence:** Closed parts: samplers now conventional (0/1/2, `:972-974`),
  `u_num_point_lights = 0` restored (`:982`), program bound before writing
  (`:970`), and `draw_particles`/`draw_emissive` now bind `pbr` themselves
  (`:990`, `:1017`). Still left bound after each pass:

  | Pass (HEAD lines) | Left bound afterwards |
  |---|---|
  | `draw_water` (`:1043-1089`) | Scene block `u_proj/u_view/u_model/u_cam_pos/u_sun_*/u_ambient_*/u_fog_*/u_env_mode` from its own `upload_scene_uniforms` (`:1054`); water normal texture still bound on unit 1 (`:1076`, reset only sets the sampler *uniform* to 1); stale unit-2 binding. Active unit restored to 0 (`:1085`); blend/depth-mask/cull restored ✓ |
  | `draw_particles` (`:986-1010`) | Same scene block; active texture unit untouched by the pass or the reset (correct today only because every predecessor — water `:1085`, textured tail `:1369` — sets unit 0) |
  | `draw_emissive` (`:1013-1036`) | Same scene block; blend *function* left at `SRC_ALPHA, GL_ONE` (blend disabled, and every later user sets its own func — benign) |
  | `draw_textured` (`:1324-1377`) | Tail (`:1366-1369`) resets only the three map flags + active unit. Left: `u_base_color` (white, set by the actor block at `:906` — textured ranges rely on it), `u_metallic/u_roughness` = actor constants (`:907-908`), `u_emissive` = 0 from `:873`, sampler uniforms 1/2, `u_albedo_map` never set by this function (stale 0), unit 0/1/2 bindings = last range's textures (`:1353-1355`). Vertex attribs correctly disabled (`:1371-1376`) ✓ |
  | `draw_ground_shadows` (`:1092-1106`) | Shadow program left bound with its proj/view/type/model; PBR uniforms untouched (per-program state) ✓; blend/mask restored ✓; cull state untouched |

  The forward static/actor blocks still never set `u_has_normal_map`/
  `u_has_specular_map`/`u_albedo_map` (`:870-909` sets only `u_has_texture`,
  base colour and metallic/roughness) — they rely inductively on the previous
  frame's tail reset. The invariant holds today (initial GL defaults are 0 and
  every flag-setting pass zeroes its flags), but it is exactly the fragility F4
  flagged, now concentrated in `draw_textured`'s partial tail.
- **Fix:** Have `draw_textured`'s tail call the same neutral reset (it takes
  `&GlProgram`, so factor the reset into a free function), and set the three
  sampler flags explicitly in the forward static/actor blocks. Unbinding units
  1/2 in the reset is optional once flags are always explicit.

### R5 — LOW (latent) — Additive emissive is drawn *before* water; the buffer is still never populated

- **Where:** `prologue/src/render.rs:1013-1036` (additive `SRC_ALPHA, GL_ONE`,
  `DepthMask(0)`, restored); order at `:849-851` (deferred) and `:923-929`
  (forward); `dyn_emissive` writers: none (repo grep finds only `clear` at
  `:686` and the draw).
- **Evidence:** The F5 code defect is fixed (blend enabled, additive func,
  depth-mask off, state restored), but because `draw_emissive` now writes no
  depth and runs before `draw_water`, any future emissive quad in front of the
  river will be painted over by water fragments behind it (water depth-tests
  only against opaque depth). Pre-fix opaque emissive incidentally occluded
  that case. Latent only while the buffer stays empty.
- **Fix:** When the buffer is first populated, either draw emissive after water
  or accept and comment the composite order.

### R6 — LOW — Mesh-vertex splat still misses long geometry between sparse vertices

- **Where:** `prologue/src/render.rs:320-355`; radius raised 1.5 → 2.0 m (`:301`).
- **Evidence:** Splat sources are mesh *vertices*, not segments. Long thin boxes
  whose only in-band vertices are their end caps contribute nothing inside the
  river: the rails and ballast are single 440 m boxes (`level.rs:1299-1321`)
  whose verts sit at x = ±220, outside the water bounds check (`:327-333`), so
  crossing foam comes solely from the sleepers (every 0.65 m) and collider
  splats. Along the west snow-bank ridge the crown verts above
  `WATER_LEVEL + 0.6` are filtered out (`:324`; bank height reaches 0.8 m,
  `level.rs:1176`), so splat density varies with the sine-driven bank height —
  a dotted/uneven foam line. The radius-2.0 raise does guarantee ≥1 grid vertex
  (spacing 1.95 × 2.0 m) receives weight from any single in-range vertex, which
  closes the pure F13 "thin obstacle between vertices" case for vertex-dense
  geometry.
- **Fix:** Splat from triangle edges (or subdivide long boxes), and drop the
  0.6 m upper filter in favour of "crosses the surface" triangle tests.

### R7 — LOW (suspected, unverified) — Grazing-angle z-fighting headroom shrank to 25 mm

- **Where:** `prologue/src/render.rs:49-56`; snow mesh y = −0.02 (`level.rs:1118-1127`).
- **Evidence:** Trough clearance over the snow mesh is now 0.025 m minimum
  (surface 0.005 vs snow −0.02) with no polygon offset, viewed down a 370 m
  river at grazing angles with near = 0.08 / far = 900 (`render.rs:725-730`).
  Depth separation along the view ray compresses with grazing angle and
  distance; shimmer between the water plane and the snow at the far (north) end
  is plausible but was not reproduced — this review was headless/CPU-side only.
  Recommend a visual check from the bank looking north at dawn before treating
  F1 as fully closed in production.

---

## F1 — HIGH → Closed (surface above snow/ground)

- **Where:** `prologue/src/render.rs:47-56` (`WATER_LEVEL = 0.03`,
  `WATER_WAVE_AMPLITUDE = 0.025`, compile-time assert trough ≥ 0), `:94`, tests
  `:1533-1553`.
- **Evidence:** Surface range is now [0.005, 0.055]: above the walkable ground
  top (0, `level.rs:1128-1131`) and 25 mm above the rendered snow quad (−0.02)
  at the deepest trough. The new test asserts every vertex ≥ 0.0 over 32 phases
  of a full period (phase varies with z, so one period covers all phases).
  Amplitude was halved rather than clamping the emitted height — the approach
  the original fix suggested — so no dry bands can form. The modelled incised
  bed still disagrees with the rendered snow by up to 2.18 m for *colour/depth*
  purposes (the water is 5–75 mm over snow shaded as up to 2.23 m deep), but
  that is now purely the absorption illusion, not a visibility hole. Residual:
  R7. Minor: the assert uses `>= 0.0`, so raising amplitude to exactly 0.03
  would pass it while putting troughs coplanar with the ground collider top.

## F2 — HIGH → Mostly closed (see R1, R3)

- **Where:** `prologue/src/render.rs:64-68` (constants), `:249-292`
  (`sample_shore_inset`), `:359-378` (`shade`: foam from `shore_inset`),
  `:143-151` (edge fade), test `:1671-1712`.
- **Evidence:** Foam is now `1 − smoothstep(0, 2.2, shore_inset)` — a true
  horizontal 2.2 m band (at 4 m from the west edge: bed −0.34 m, foam 0.000,
  where the old vertical-depth formula gave 0.92). Alpha fades to 0 at
  inset = 0 via `smoothstep(0, 3, shore_inset)`, removing the hard rectangle on
  the west/north/south artificial edges, and the east edge sits inside the kerb
  slab. Caveats: R1 (the same fade kills foam at real geometry shores), R3
  (march quantisation), and band resolution — at 1.95–2.0 m cell size the 2.2 m
  band contains ~1 interior vertex row, so the west foam gradient is mostly
  barycentric interpolation between the alpha-0 edge vertex and the ~0.2-alpha
  next vertex; acceptable, but the band cannot be narrower/sharper than one
  cell. The regression test uses a bare level (colliders/batches cleared), so
  real-level splat foam past the band (R6) is not asserted.

## F3 — MEDIUM → Closed (continuous shore tint)

- **Where:** `prologue/src/render.rs:141-151` (`beach_mix =
  1 − smoothstep(−0.6, 0.6, shore_distance)`), `:359-378` (no `ShoreZone` in
  shading anymore), test `:1715-1744`.
- **Evidence:** The zone match is deleted; foam colour blends continuously over
  ±0.6 m of vertical shore distance. Temporally, a bed-at-level vertex now sees
  `shore_distance` oscillate only ±0.025 m (halved amplitude), so `beach_mix`
  moves 0.50 → 0.469/0.531 and foam RGB by ≤0.002 per half-cycle — no step, no
  flicker; alpha at that vertex is constant to three decimals. Spatially the
  old one-vertex-row RGB step at depth = 0 is replaced by a smooth gradient.
  Verified by recomputation and by the new continuity test (max step < 0.02
  over 64 samples/period, with a non-degeneracy spread assertion). Alpha
  popping hunt: `depth` and `beach_mix` are both smooth in time; the only
  temporal alpha variation at a shallow bed is ≤0.016 (0.025 m × max
  smoothstep slope), continuous. The shader discards at alpha ≤ 0.01
  (`crates/render/src/shader.rs:366-368`), which the edge fade crosses at
  inset < ~0.27 m — a ≤1 %-blend cutoff, invisible in practice.

## F4 — MEDIUM (latent) → Mostly closed (see R4)

`reset_material_state` (`render.rs:969-983`) now binds the program, uses
conventional sampler units (albedo 0 / normal 1 / specular 2), restores
`u_num_point_lights = 0`, base colour, alpha, metallic, roughness and emissive.
`draw_particles`/`draw_emissive` bind `pbr` before touching uniforms (`:990`,
`:1017`). Remaining gaps are R4's audit table: scene uniforms
(proj/view/model/cam/sun/ambient/fog/env) are deliberately *not* part of the
reset — they are left at the current frame's `upload_scene_uniforms` values,
which is harmless only because every frame uploads them up front; texture
bindings on units 1/2 are never cleared; and `draw_textured`'s tail is still a
partial reset distinct from `reset_material_state`.

## F5 — MEDIUM (latent) → Closed for live paths (see R5)

- **Where:** `upload_scene_uniforms` extraction `render.rs:941-960`, called at
  forward PBR start (`:869`), deferred overlay start (`:847`) and inside
  `draw_water` (`:1054`); `draw_emissive`/`draw_particles` bind `pbr` (`:1017`,
  `:990`); additive state `:1019-1021`, restored `:1032-1035`.
- **Evidence:** The deferred overlay no longer depends on `draw_water` having
  uploaded the camera block — shadows, emissive, water and particles all see
  this frame's proj/view even if the water is empty, in both paths. Emissive
  enables `GL_BLEND` with `GL_SRC_ALPHA, GL_ONE` and `DepthMask(0)` and
  restores all three. Residuals: R5 (order vs. water; buffer still unpopulated
  repo-wide, so the additive path remains untested by any content) and the
  forward statics/actors' implicit flag inheritance noted in R4.

## F6 — HIGH → Partial (see R2)

Transactional assignment of `gpu_deferred` landed in `0ddbd84` (`Err` keeps the
old pipeline, `render.rs:658-660`); reachability landed in `fd064f2`
(`app.rs:502-507`, plus the predicate test `app.rs:1453-1461`). The
same-size early-out (`render.rs:637-639`) and the size-match early-out
(`:647-653`) are correct and prevent redundant rebuilds on the happy path.
What remains is R2: dimensions/viewport are not transactional, a failed rebuild
is never retried, peak memory still doubles during recreation, and rebuilds run
even when the deferred path is disabled or the window is minimised to 0×0.

## F7 — MEDIUM → Open (unchanged; `0ddbd84` touched only `render.rs`)

- **Where:** `prologue/src/assets.rs:1228-1253` (`upload_texture_gl`: `GL_LINEAR`
  minification, no mipmaps/`glGenerateMipmap` at `:1234`; pixel-store alignment
  set globally at `:1238-1239` and never restored; new texture left bound on the
  caller's active unit); `prologue/src/render.rs:381-399` (water verts set
  position/normal/uv/colour only — tangent/bitangent remain `Vertex::new`
  defaults RIGHT/FORWARD, `crates/render/src/mesh.rs:22-23`); shader builds
  `mat3(T, B, N)` with no orthonormalisation (`crates/render/src/shader.rs:372-376`),
  so `B·N ≈ 0.045` and `det[T,B,N] = −1` persist (mirrored V, cosmetic for
  procedural sines); `water_normal_tex` (`render.rs:519`) is still never deleted
  (no `Drop for Renderer`).
- **Fix:** As originally suggested: bitangent = BACK for water verts or
  Gram–Schmidt in the shader; mipmaps for repeat textures; save/restore
  pixel-store state and unit-0 binding; delete the texture in teardown.

## F8 — MEDIUM → Open (per-frame allocation)

- **Where:** `prologue/src/vehicles.rs:816` (`MeshBuf::new()` inside the
  4-wheel loop; reserves 1024 verts/2048 indices, `geom.rs:18-23`, per wheel to
  build ~90 verts), `:599` (`build_fallback_suv` rebuilt on every `Car::build`
  when assets are absent), `prologue/src/mission.rs:1197-1199` (path cloned once
  plus once per pursuit, every frame), `prologue/src/render.rs:745-746`
  (deferred `objects: Vec<GpuObject>` allocated per frame).
- **Evidence:** All four sites are byte-for-byte the original findings; `0ddbd84`
  did not touch them. The water pass itself is allocation-clean: `animate`
  clears into reserved capacity (`render.rs:209`, `:382-399`) and
  `sample_shore_inset`/`splat_obstacle_foam` run only at upload (cost in R3).
  With fallback assets the wheel+SUV path is up to ~28 alloc/free pairs per
  frame at 60 Hz for geometry that depends only on (radius, spin, steer).
- **Fix:** Cache the two wheel templates / one scratch `MeshBuf`; build the
  fallback SUV once; delete the per-frame path clones (refresh on restart);
  hoist the deferred `objects` vec if profiling ever cares.

## F9 — MEDIUM → Open (one sub-point improved)

- **Where:** destroyed branch `vehicles.rs:431-437`; `PursuitCar::wrecked`
  `vehicles.rs:934,949,955,994`; train crash `mission.rs:920-938,933`; Failed
  latch `mission.rs:545-548` vs `:584-591`.
- **Evidence:** Partial: the destroyed branch now decays the brake light
  (`update_brake_light(dt, false)`, `:432`) — but it still returns before
  zeroing `steer`/`throttle` or advancing `odometer` by actual movement
  (`vehicle.update` runs, so a sliding wreck keeps frozen front-wheel steer at
  `:785` and frozen spin at `:784`). `wrecked` is still assigned `true`
  nowhere (init `false` at `:949`; reads at `:955`, `:994`), so destroyed
  pursuits keep pure-pursuit steering/throttle computation (`mission.rs` calls
  `update_pursuits` → `vehicles.rs:960-985`, including `siren_phase += dt*6`) and
  only `Car::drive`'s destroyed branch ignores the inputs. The train finale
  still stops calling `drive_vehicle` after `t ≥ 3.4` (`mission.rs:920-938`), so
  crash-frozen brake/steer persist there regardless of the `drive()` decay. On
  `Stage::Failed`, `update` returns at `:545-548` before the headlight latch at
  `:584-591`, so lights freeze on the fail screen. Static `police_cars` are
  still never `drive()`n (only latched/secondarily built), brake light ≡ 0.
- **Fix:** Sync `wrecked = car.destroyed` (or test `destroyed` directly); in the
  destroyed branch zero steer/throttle and advance odometer by movement; move
  the headlight latch above the Failed early-return.

## F10 — LOW → Open

`siren_color()` (`vehicles.rs:993-1003`) still has zero callers (grep: no
matches), `siren_phase` still advances at `:985` with no visual consumer
(`PursuitCar::build` at `:988-990` just forwards to `Car::build`), the fallback
police mesh still bakes static red/blue light-bar halves (`level.rs:1628-1631`),
and the fallback SUV's baked headlights (`geom.rs:435-443`, z = 2.32) still
render regardless of `headlights_on`, doubling the dynamic lamps at z = 2.36
(`vehicles.rs:898-904`). Either emit the bar from `siren_color` or delete the
dead phase/colour code; gate or remove the baked lamps.

## F11 — LOW → Open

Wheel overlays (`vehicles.rs:777-848`) still place spokes only at local
x = +0.135 (`:828-839`); hub discs exist on both faces (`:825-826`) but the tyre
is still the open, capless cylinder (`geom.rs:172-202`) with an open annulus
between disc edge (0.5·radius) and tread. Emit mirrored spokes at ±0.135 and an
annulus/full tyre disc behind the hub.

> **Closure note (2026-12-20, verified at HEAD `314990c`).** Closed as already
> fixed by `85babc07` (2026-12-10, "fix(prologue-vehicles): wreck state, siren
> colour, closed wheel mesh and bounded handling reads"); `git blame` attributes
> every line of the wheel builder to it. `Car::wheel_mesh`
> (`prologue/src/vehicles.rs:1254`) now emits "a treaded cylinder closed on both
> sidewalls, hub caps and crossed spokes on each face" (`:1252-1253`): the
> treaded cylinder at `:1259-1266`, full-radius tyre discs capping both sidewalls
> at `:1269-1270`, hub caps on each face at `:1271-1272`, and two crossed spokes
> per face (`for face in [0.135f32, -0.135]`) at `:1275-1288`. The
> `wheel_mesh_has_spokes_on_both_faces_and_a_closed_tread` pin
> (`vehicles.rs:3061-3086`) passes at HEAD (1 passed, 0 failed). The original
> locators are dead: `vehicles.rs:777-848` now holds the road kerb clamp and
> damage code, `:825-826` a doc comment and `:828-839`
> `damage_wheel`/`wheel_visual`; `geom.rs:172-202` is still the generic uncapped
> `MeshBuf::cylinder` primitive, which the wheel call site now caps with
> `disc`. No other verdict is affected.

## F12 — LOW → Open (long-time wave phase; paced redraw accelerates it)

- **Where:** `render.rs:521` (`elapsed: f32`), `:693-694` (`+= FIXED_DT` per
  `begin_frame`, then `animate(elapsed)`), `:387-390` (f32 uv flow term);
  paced redraw `app.rs:342-346`; `vehicles.rs:784` (spin), `:985` (siren phase).
- **Evidence:** Unchanged by `0ddbd84`. Replicating f32 addition: at
  elapsed = 2¹⁸ s (3.0 days) the spacing is 0.03125 s — adding 1/60 quantises
  to double-steps (wave time runs ~1.9× fast); by ~2²⁰ s spacing is 0.125 s and
  additions round to no-ops for stretches; at 30 days the replicate shows
  `elapsed + FIXED_DT == elapsed` exactly (frozen water, uv scroll included).
  `WaterBody`'s f64 `fract` phase (`crates/world/src/water.rs:140-146`) cannot
  rescue precision already lost in the f32 `time` argument, and the uv term
  (`flow·time·0.02`, reaching −31,104 tiles at 30 days) degrades in the vertex
  interpolation well before that. The paced loop compounds it: on redraw-only
  iterations (`steps == 0`) `present()` still calls `begin_frame()`
  (`app.rs:346` → `render.rs:693`), so at a 144 Hz presentation rate water time
  advances up to 2.4× simulation time and reaches the quantisation cliff
  proportionally sooner in wall-clock.
- **Fix:** Keep `elapsed` in f64 and pass a wrapped phase (e.g.
  `rem_euclid(250.0)`, seamless for both the 0.9 Hz wave and the uv scroll), or
  `fract` the uv `time` term in f64 before upload; only advance water time on
  simulated steps (move the increment out of `present` or gate on `steps > 0`);
  wrap `spin`/`siren_phase` modulo TAU.

## F13 — LOW → Closed (residual R6)

- **Where:** `prologue/src/render.rs:228-241` (`sample_bed` now zeroes
  `shore_inset` and `splat_foam` at `:238-239`, called first in `apply_level`
  at `:214-219`), radius 2.0 m at `:301`, test `:1747-1763`.
- **Evidence:** Stale foam can no longer survive a re-upload: every
  `apply_level` (hence every `upload_level`/`LevelDirty`) clears the field
  before re-splatting, and the new test proves removed-collider foam disappears.
  The radius raise to one full cell closes the vertex-luck dotted case for
  vertex-dense geometry; R6 covers the remaining sparse-vertex/long-box gap.

## F14 — LOW → Open

Headlight pool bands are unchanged: flat y = 0.035 sheet (`vehicles.rs:913`),
full-atlas uv 0→1 (`:918`), opaque via `dyn_actors` with the snow atlas bound
(`render.rs:909` forward; deferred albedo `snow_tex` at `:785`). The sheet
still slices snowbanks (≤0.8 m, `level.rs:1172-1180`) and now the water crest
(0.055 > 0.035), so wave phase still decides which pool fragments are tinted.
Particles/snow still draw after water in both paths (`render.rs:926-929`,
`:850-851`) — unchanged and, as before, mild. Fix as originally suggested:
inset uv or a no-albedo batch, terrain-projected pool verts.

---

## Regression hunts (mission checklist)

- **Foam discontinuities:** Temporal — closed (static inset field; continuous
  `beach_mix`; F3 section). Spatial — R1 (foam/alpha conflation at real
  shores), R3 (1 m march quantisation, axis-only diagonal error), R6 (sparse
  splat verts), plus the inherent one-cell band resolution (F2). Splat kinks
  (`max` of linear falloffs) are C⁰ — derivative breaks only, no visible steps.
- **Alpha popping:** None temporal. Depth-driven alpha is a smooth sine with
  ≤0.016 shallow-water amplitude; foam/fade fields are time-invariant. The
  shader's `alpha ≤ 0.01` discard crosses at inset < ~0.27 m where the blend
  weight is ≤1 % — not a visible pop.
- **`shore_inset` cost per vertex:** Upload-time only. ~5,580 verts ×
  (≤112 terrain queries + ~10² collider distance tests ×2 loops) ≈ 10⁶ ops per
  level upload, with the terrain march provably wasted on the procedural level
  (R3). Not per-frame; acceptable but easy to cut with a distance transform.
- **Wave phase at long times:** Still broken — F12 (f32 `elapsed` quantises
  from ~3 days of sim-time, freezes by ~weeks; paced redraws accelerate the
  clock up to refresh-rate×). The halved amplitude does not change any of this.
- **Water over train/bank:** Checked OK, no regression. Opaque train
  (`app.rs:720`, wheels bottom at y = 0, `level.rs:1576-1584`) and bank statics
  draw before water in both paths (forward `render.rs:879-920` before `:926`;
  deferred G-buffer `:836` with depth blitted to the default framebuffer,
  `crates/render/src/gpu_deferred.rs:2252-2263`), water is depth-tested with no
  writes, so it cannot paint over above-water geometry; only submerged wheel
  bottoms (≤5.5 cm) are tinted, which is correct. Ballast top 0.08
  (`level.rs:1299-1304`) still clears the crest (now 0.055, margin improved
  from 0.01 m). Caveat R5 for future emissive content.
- **Uniform left bound after each pass:** Full table in R4. Headline: material
  flags/samplers/point-light count are now consistently neutralised; scene
  uniforms and unit-1/2 texture bindings remain bound (harmless under current
  call order, fragile by construction); `draw_textured`'s partial tail is the
  weakest link.
- **Per-frame allocation:** Water path clean (`animate` reuses reserved
  capacity; no new allocs in `0ddbd84`). Pre-existing F8 sites unchanged:
  per-wheel `MeshBuf::new()`, per-build fallback SUV, per-frame pursuit path
  clones, per-frame deferred `objects` vec.

## Checked and OK (no finding)

- **Blend/cull/depth-mask restoration** in `draw_water`, `draw_particles`,
  `draw_emissive` (newly correct), `draw_ground_shadows`, `draw_sky` —
  verified line by line; `draw_mesh`/`draw_textured` disable attribs 0–5.
- **Deferred overlay uniforms** (F5): `upload_scene_uniforms` before
  ground-shadows/emissive/water/particles makes the empty-water and
  first-frame cases correct in both paths.
- **Water vs. ballast/train/bank occlusion** — see hunts above.
- **`WaterBody` library** (`crates/world/src/water.rs`) unchanged and sound;
  long-time failure is in the prologue caller (F12), as before.
- **Grid/index integrity:** 5,580 verts / 10,730 tris for the river bounds
  (29 × 185 cells at 1.95 × 2.0 m); splat index ranges clamp correctly
  (`render.rs:337-353`).

## Recommended regression tests (all CPU-side, headless)

1. Alpha at the interpolated kerb face ≥ 0.3 with foam ≥ 0.5 on the procedural
   level (catches R1).
2. `resize` failure keeps width/height/viewport at the old values *and* retries
   on the next `present` (catches R2).
3. Inset field continuity: max |Δinset| between neighbouring verts on a
   diagonal terrain shore ≤ cell diagonal (catches R3 steps).
4. `animate` at elapsed = 2²⁰ s still changes surface height between frames
   (catches F12).
5. Destroyed-car steer/odometer/throttle reset (F9); `splat` from a long thin
   box across the river (R6).
