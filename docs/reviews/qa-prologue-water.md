# Adversarial QA — Prologue water pass & vehicle visuals

Scope: `2fa496a` (WaterBody-driven water, terrain depth, material-state reset) and the
earlier `fcbbba9` vehicle/water work, as merged at HEAD in
`prologue/src/render.rs`, `prologue/src/vehicles.rs`, `prologue/src/assets.rs`,
`prologue/src/mission.rs` (supporting reads in `crates/world/src/water.rs`,
`crates/render/src/shader.rs`, `crates/render/src/gpu_deferred.rs`, `prologue/src/level.rs`).
No source files were modified. Tests: `cargo test -p ferge-prologue --lib` —
**288 passed, 0 failed** (filtered water/vehicle set: 11 passed). The existing tests
cover monotonic depth/alpha on one transect and brake/headlight geometry; they do not
cover any of the discontinuities below.

## Verdict

Not clean. The pass is structurally sound for the common forward path (depth-mask /
blend / cull are restored), but the merged shading mixes two unrelated models of the
riverbed — a modelled incised channel for colour/alpha/foam and the flat snow mesh for
actual depth — producing moving dry bands through "deep" water, a foam wash ~12 m wide
instead of a 2.2 m band, a hard rectangular water edge, and a colour step exactly at the
waterline. Separately: the resize recreation is unreachable (zero callers), the
"reset" writes the wrong sampler units and omits half the state, the deferred emissive
pass runs on stale/zero uniforms, and the vehicle wheels/path code allocates per frame.

---

## Findings

### F1 — HIGH — Wave troughs drop below the rendered snow: dry stripes move through deep water

- **Where:** `prologue/src/render.rs:49` (`WATER_LEVEL = 0.02`), `:77-82`
  (`wave_amplitude = 0.05`), `:269-276` (shade), `:307` (vertex y = surface);
  `prologue/src/level.rs:1118-1131` (snow quad at y = −0.02, floor collider top y = 0).
- **Evidence:** Surface range is 0.02 ± 0.05 = [−0.03, 0.07]. The terrain mesh under the
  whole river is the flat snow quad at y = −0.02; freeboard from mean level is only
  0.04 m, amplitude is 0.05 m. Wherever sin(phase) < −0.8 (≈20 % of every wave cycle)
  the surface is *below* the snow. Snow is opaque and drawn first, water is
  depth-tested with `DepthMask(0)` (`render.rs:929`), so those fragments fail
  `GL_LEQUAL` and the river vanishes in east–west bands (the wave travels along −Z, so
  height is constant along X). The modelled bed (`render.rs:202`, incised to −2.2 m)
  still shades those vertices "deep, alpha 0.8" — the shading model and the rendered
  mesh disagree by up to 2.18 m. This is not a submerged-bed illusion; 0.04 m of actual
  water over snow is being shaded as 2.2 m.
- **Fix:** Make the two models one model. Either incise the riverbed into the snow
  mesh to match `sample_bed`, or clamp the emitted surface to
  `max(surface, actual_terrain_mesh_y + 0.01)` and drive depth/foam from that same
  height, or reduce `wave_amplitude` below the 0.04 m freeboard (≤0.03). Add a test
  asserting `surface_height >= snow_y` over the bounds for all phases, not only
  `level > bed` (`render.rs:1482-1491` tests the modelled bed, which hides this).

### F2 — HIGH — Foam "band" is vertical-depth based: ~12 m of milky margin, and a hard rectangular edge

- **Where:** `prologue/src/render.rs:66-73` (bounds), `:119-121` (`water_alpha`),
  `:193-202` (bed incision), `:269-283` (shade: `shore_distance` is *vertical* depth,
  `crates/world/src/water.rs:233-235`), `:286-316` (full rectangle emitted).
- **Evidence:** `shore_distance` is depth in metres, not horizontal distance to shore.
  Foam = `1 − smoothstep(0, 2.2, |depth|)`. With terrain top 0 and the channel
  incising over `RIVER_CHANNEL_WIDTH = 16` m, depth grows slowly near the banks, so
  (computed from the exact formulas, terrain = 0):

  | inset from edge | bed | depth | shade depth | foam |
  |---|---|---|---|---|
  | 0 m | 0.00 | 0.02 | 0.00 | 1.00 |
  | 4 m | −0.34 | 0.36 | 0.06 | 0.93 |
  | 8 m | −1.10 | 1.12 | 0.45 | 0.49 |
  | 12 m | −1.86 | 1.88 | 0.88 | 0.06 |
  | 16 m | −2.20 | 2.22 | 0.98 | 0.00 |

  Foam > 0.49 extends 8 m from each bank — over a third of the 56.5 m wide river is
  half-white foam. Pre-`2fa496a` foam used horizontal distance to the edge with the
  same 2.2 constant (a true 2.2 m band). Simultaneously there is **no edge fade**:
  alpha at every bounds vertex is `0.28 + 0.18·1.0 ≈ 0.46`, so the rectangle ends
  abruptly mid-snow on the west (x = −70), north (z = −8) and south (z = −378) sides
  (the east edge is partly masked by the kerb slab at x ∈ [−16, −12],
  `level.rs:1159-1166`). `animate` emits land-zone vertices too (bed above surface
  still drawn, alpha ≥ 0.28); only the depth test against the real mesh saves it, and
  per F1 the real mesh is not the modelled bed.
- **Fix:** Drive foam/alpha from horizontal distance to the waterline (or scale the
  foam width by the local bed slope), and fade alpha to 0 across the outer ~3 m of the
  bounds (multiply by `smoothstep(0, 3, inset)`), ideally with the edge vertices'
  bed raised above the surface so the visible shoreline sits inside the fade.

### F3 — MEDIUM — `ShoreZone` colour step lands exactly where foam = 1, and flickers with the waves

- **Where:** `prologue/src/render.rs:292-301` (zone → foam colour),
  `crates/world/src/water.rs:213-228` (classification boundaries at depth = −1, 0, +1).
- **Evidence:** `Beach|Inland` use foam colour `(0.84,0.87,0.92)`,
  `Shoreline|Underwater` use `(0.92,0.95,0.98)`. The Beach/Shoreline boundary is
  depth = 0, where foam = 1.0 — so the full RGB step of ≈(0.08, 0.08, 0.06) appears at
  maximum foam weight, one vertex row wide, exactly at the waterline. The
  Beach/Inland boundary at depth = −1 steps ≈0.57 × that. Worse, any vertex whose bed
  is within ±0.05 m of the surface crosses depth = 0 twice per wave period (≈1.1 s at
  `wave_speed = 0.9`), so the shoreline colour oscillates in time. Alpha/depth are
  continuous; only the colour path is discontinuous. No test checks colour continuity
  across a zone boundary (`shade_is_monotonic_from_shore_to_midstream`,
  `render.rs:1526-1544`, tracks depth/alpha/foam/rank only).
- **Fix:** Blend the foam colour by depth, e.g.
  `beach_mix = smoothstep(-0.5, 0.5, shore_distance)`, or drop zone from colour
  entirely and use one foam colour. Add a continuity test: colour difference between
  adjacent vertices across depth = 0 must be ≤ the foam-weighted interpolation step.

### F4 — MEDIUM (latent) — `reset_material_state` writes wrong sampler units and omits most state

- **Where:** `prologue/src/render.rs:855-869`; contrasts `:968-971` (water sets
  `u_normal_map = 1`), `:1246-1247` (`draw_textured` sets normal = 1, specular = 2).
- **Evidence:** The "neutral" reset sets `u_albedo_map = u_normal_map =
  u_specular_map = 0`. Sampler 0 is only correct for albedo. It works today only by
  accident of call order: `draw_textured` re-sets units 1/2 per range, and every other
  consumer leaves `u_has_normal_map = 0`. Any path that enables a map flag without
  also setting the sampler unit (exactly what the static/actor opaque passes never do
  — see F5) silently samples the unit-0 snow texture as a normal/specular map. The
  reset also does **not** restore: `u_proj/u_view/u_model/u_cam_pos/u_sun_*/u_fog_*/
  u_env_mode/u_num_point_lights` (the explicit `u_num_point_lights = 0` in
  `draw_water` was *deleted* by `2fa496a`), nor any texture binding (water's normal
  texture stays bound on unit 1; `draw_textured`'s own tail at `:1261-1264` likewise
  leaves samplers 1/2 and the unit-1/2 bindings in place). Finally, `reset` is
  `&self` and assumes `self.pbr` is currently bound, but `draw_particles`
  (`:872-895`) and `draw_emissive` (`:898-915`) never call `pbr.bind()` —
  `GlProgram::set_uniform_*` writes to whatever program is bound
  (`crates/platform/src/window.rs:2721-2759`), so a future caller that invokes them
  after `draw_ground_shadows` (which binds the shadow program) would write uniforms
  into the wrong program (locations −1, silently dropped) and not crash.
- **Fix:** Reset samplers to their conventional units (albedo 0, normal 1, specular
  2), restore `u_num_point_lights = 0`, and make each pass bind the program it sets
  uniforms on. Better: have the opaque passes set `u_has_normal_map/u_has_specular_map`
  explicitly instead of relying on last frame's tail reset (F5).

### F5 — MEDIUM (latent; emissive buffer is currently never populated) — Emissive/particle passes run on inherited uniforms; deferred path never uploads them

- **Where:** `prologue/src/render.rs:748-757` (deferred tail), `:769-792` (forward
  uploads), `:871-915` (particles/emissive), `:922-949` (water uploads);
  `dyn_emissive` is written nowhere outside `render.rs` (grep: only `clear` + draw).
- **Evidence:** In the deferred branch the code binds `pbr` and immediately calls
  `draw_emissive()` → `draw_particles()` is only saved because `draw_water()` between
  them uploads proj/view/model/sun/fog. `draw_emissive` itself never uploads
  proj/view/model/cam — on the first deferred frame those uniforms are the GL default
  (all-zero matrices → degenerate clipping), and on a forward→deferred toggle frame
  they are last frame's camera. In the forward path the same holds if water is empty
  (early return at `:923-925` skips the upload particles depend on). The forward
  opaque block also never sets `u_has_normal_map/u_has_specular_map/u_albedo_map`
  (`:789-796`, `:801-816`, `:822-829`), relying entirely on the previous frame's tail
  reset (F4). `draw_emissive` additionally claims "additive" (`:897`) but enables no
  blending and leaves the depth mask on — populated geometry would be opaque and
  would punch depth holes for the water/particles drawn after it.
- **Fix:** Upload the full scene uniform block once per `render()` (both paths) before
  any overlay pass, or make `draw_emissive`/`draw_particles` take proj/view/env like
  `draw_water` does. Enable `GL_BLEND` with an additive func in `draw_emissive` (and
  `DepthMask(0)`), or fix the comment and treat it as opaque.

### F6 — HIGH — The resize recreation is unreachable, and unsafe if wired as-is

- **Where:** `prologue/src/render.rs:541-567`; callers: none (repo-wide grep for
  `resize` in `prologue/src` and `src/` finds only the definition; `app.rs:505` reads
  `client_size()` for overlays but never compares it to the renderer size).
- **Evidence:** The app never calls `Renderer::resize`, so a window resize leaves
  `width/height`, the viewport, the aspect (`:581-583`) and all `GpuDeferred` targets
  at startup size — the deferred image is stretched into the new window, the exact
  failure the function's comment (`:548-550`) claims to fix. If it were wired, it
  still (a) builds the new pipeline *before* dropping the old (`:558-561`), doubling
  peak GPU memory (G-buffer + lighting + bloom + 2×TAA at 4K is hundreds of MB) —
  failure then drops the *working* old pipeline (`:562-565`, `self.gpu_deferred =
  None`) instead of keeping it; (b) recreates the pipeline even when
  `use_gpu_deferred` is false. Positives verified: `GpuDeferred::new` rebinds
  framebuffer 0 (`gpu_deferred.rs:1286`), `Drop` deletes textures/FBOs (`:2938-2977`)
  and `GlProgram` deletes programs on drop (`window.rs:2790-2800`), so there is no
  per-resize leak — just the peak/failure behaviour.
- **Fix:** Wire it (`present()` already has `client_size()`; call
  `renderer.resize(w, h)` on change), drop the old pipeline before creating the new
  one (or keep it on error: only assign on `Ok`), and skip recreation when deferred
  is disabled.

### F7 — MEDIUM — Water normal map: non-orthonormal, left-handed TBN; no mipmaps; texture/state leaks on upload

- **Where:** `prologue/src/assets.rs:1027-1071` (generation), `:1228-1253` (upload);
  `prologue/src/render.rs:309-314` (water vertices set normal/uv/colour only —
  tangent/bitangent remain `Vertex::new` defaults RIGHT/FORWARD,
  `crates/render/src/mesh.rs:22-23`); shader at `crates/render/src/shader.rs:371-377`.
- **Evidence:** The shader builds `mat3(T, B, N)` from independently normalised T/B/N
  with no Gram–Schmidt: with the wave normal tilted in Z, `B·N ≈ 0.045 ≠ 0`, and
  `det[T,B,N] = −1` (RIGHT × FORWARD = −UP), so the procedural map is mirrored in V.
  Purely cosmetic for random sines, but it is a real handedness error and would flip
  any directional detail. `upload_texture_gl` sets `GL_LINEAR` minification with **no
  mips and no `glGenerateMipmap`** for every texture including the tiling water normal
  (`assets.rs:1234`) — at grazing angles/distance the 128² map (tiled every ~22 m at
  uv scale 0.045) will shimmer. The same function sets
  `GL_PACK_ALIGNMENT/GL_UNPACK_ALIGNMENT = 1` globally (`:1238-1239`) and never
  restores them, and leaves the new texture bound on the active unit — harmless today
  because every consumer rebinds, but it is exactly the class of leak F4 is about.
  `water_normal_tex` (`render.rs:466-468`) is also never deleted (no `Drop` for
  `Renderer`); each `Renderer::new` leaks one GL texture if one is ever recreated.
- **Fix:** Set bitangent = BACK (−Z) for water vertices (or orthonormalise in the
  shader: `T = normalize(T − N·dot(T,N))`), generate mipmaps for repeat textures (or
  set `GL_LINEAR_MIPMAP_LINEAR` + generate after upload), save/restore pixel-store
  state and the previous unit-0 binding in `upload_texture_gl`, and delete
  `water_normal_tex` in a `Renderer::drop` or an explicit teardown.

### F8 — MEDIUM — Per-frame wheel allocation (fallback path) and per-frame pursuit-path clones

- **Where:** `prologue/src/vehicles.rs:244` (`let mut wheel = MeshBuf::new()` inside
  the 4-wheel loop at `:234`), `:192` (`build_fallback_suv` per call when assets are
  `None`); `prologue/src/geom.rs:18-23` (`MeshBuf::new()` reserves 1024 verts /
  2048 indices); `prologue/src/mission.rs:1197-1199` (`update_pursuits` clones
  `getaway_path` once, then clones it *again per pursuit*, every frame);
  `prologue/src/render.rs:650-651` (deferred `objects: Vec<GpuObject>` allocated per
  frame).
- **Evidence:** Each procedural car allocates 4 × (1024-vert + 2048-index) buffers per
  frame to build ~90 verts of wheel, then copies them out via `append_transformed`.
  With the fallback assets that is up to 7 cars (player + static police + 3 pursuits)
  × 4 = 28 alloc/free pairs per frame at 60 Hz, for geometry that depends only on
  (radius, spin, steer). Skipped entirely when a real model is loaded
  (`vehicles.rs:202-206`), so it hits exactly the CI/no-GTA fallback configuration.
  `update_pursuits` performs 1 + N heap clones of the whole path `Vec` per frame even
  though `spawn_pursuit` already clones it into each car (`mission.rs:1344-1351`) and
  nothing ever mutates `getaway_path` except checkpoint restart, which clears the
  pursuits anyway (`mission.rs:466, 486`).
- **Fix:** Build the two wheel templates (SUV/police radii) once, or reuse a scratch
  `MeshBuf` cleared per wheel; delete the per-frame path clones (refresh only on
  restart/level change). The deferred `objects` vec is one small allocation — hoist
  it to a reused buffer if profiling ever cares.

### F9 — MEDIUM — Vehicle light/wheel state is not reset on destroy/wreck/fail; `wrecked` is never set

- **Where:** `prologue/src/vehicles.rs:102-117` (destroyed early-return),
  `:381-385` + `:419-430` (wrecked), `:412` (siren phase); `prologue/src/mission.rs:545-548`
  (Failed early return) vs `:584-591` (headlight latch), `:933` (train-crash damage).
- **Evidence:** (a) `PursuitCar::wrecked` is **never assigned `true` anywhere** (grep:
  only reads at `vehicles.rs:382, 421`). A pursuit car whose health reaches 0 keeps
  being driven by the pure-pursuit logic (`mission.rs:1198-1200`); only
  `Car::drive`'s destroyed branch ignores its inputs. `siren_color` therefore never
  takes the wrecked branch. (b) The destroyed branch (`vehicles.rs:103-107`) returns
  before updating `self.steer/throttle/odometer`, so a wrecked car's front wheels
  stay steered at the pre-destruction angle and stop rolling even while the physics
  body slides. The train finale hits the same state: `car.damage(max_health)`
  (`mission.rs:933`) sets destroyed, after which `drive_vehicle` is no longer called,
  freezing `brake_light` and `steer` at their crash values. (c) On `Stage::Failed`,
  `Mission::update` returns at `:545-548` *before* the headlight latch at `:584-591`,
  and the app doesn't call `update` at all when failed (`app.rs:461-464`) — so
  headlights/pools freeze in their last state (on, during the night finale) on the
  fail screen. (d) Static `police_cars` are never `drive()`n at all, so their brake
  light is permanently 0 — fine for parked cars, but it means the "brake light state"
  only exists for the player car and pursuits. Per-car fields themselves are properly
  independent (no shared mutable light state); the leaks are lifecycle, not aliasing.
- **Fix:** Sync `wrecked = car.destroyed` after each pursuit drive (or drop the flag
  and test `car.destroyed`); in the destroyed branch zero `steer`, decay brake, and
  advance `odometer` by actual movement; move the headlight latch above the Failed
  early-return (or latch in `present()`).

### F10 — LOW — Siren colour is dead code; baked fallback lights ignore light state

- **Where:** `prologue/src/vehicles.rs:419-430` (`siren_color`, zero callers repo-wide),
  `:354-377` (`siren_phase` advanced at `:412`, initialised to `lane` at `:375`);
  `prologue/src/geom.rs:435-443` (fallback SUV baked headlights always bright);
  `prologue/src/level.rs:1628-1631` (police light bar baked red/blue halves).
- **Evidence:** Pursuit cars never build a siren bar: `PursuitCar::build` just calls
  `car.build` (`vehicles.rs:415-417`), so the advancing `siren_phase`/dead
  `siren_color` have no visual effect, and the procedural police mesh shows static
  red+blue halves on every police car including wrecks (real models presumably bake
  their own). The fallback SUV's baked headlights (`geom.rs:437-442`, colour
  ≈(1, 0.95, 0.78)) are always present even with `headlights_on = false` (BlizzardDay
  street scenes) — the dynamic pool correctly disappears, the lamps don't. The
  dynamic lamps at z = 2.36 also double up 4 cm in front of the baked ones at 2.32.
- **Fix:** Either emit a small emissive/dynamic light bar coloured by `siren_color`
  (and suppress it when wrecked/destroyed), or delete the dead phase/colour code. Gate
  the fallback SUV's baked headlights on the same state, or remove them since
  `append_lights` already draws lamps for every car.

### F11 — LOW — Wheel overlays: spokes on one side only, open tyre annulus

- **Where:** `prologue/src/vehicles.rs:234-274`; `prologue/src/geom.rs:173-202`
  (`cylinder` has no caps).
- **Evidence:** Spoke boxes are built only at local +X (`vehicles.rs:256-267`), so
  right-side wheels show spokes on their outer face and left-side wheels show them on
  the hidden inner face — rolling is only visible from one side of the car. The tyre
  is an open cylinder (radius `draw_radius`, x ∈ [−0.12, 0.12]) capped only by hub
  discs of radius `draw_radius·0.5` at ±0.125 (`:245-254`); the annulus between disc
  edge and tread is open, and with backface culling on in the actor pass you can see
  through the wheel sidewall ring to the inside/backface-culled interior. The baked
  fallback wheels underneath have the same open-cylinder construction.
- **Fix:** Emit spokes at both ±0.135 faces (mirrored), and cap the tyre with annulus
  rings (or a full disc of tyre colour at radius `draw_radius` behind the hub disc).

### F12 — LOW — Long-time f32 phase/angle accumulation defeats WaterBody's f64 phase

- **Where:** `prologue/src/render.rs:437, 598-599` (`elapsed: f32`, `+= FIXED_DT` per
  `begin_frame`), `:303-306` (uv = `x·0.045 + flow·time·0.02` in f32);
  `prologue/src/vehicles.rs:227` (`spin = odometer / radius`), `:412`
  (`siren_phase += dt·6`); mitigation at `crates/world/src/water.rs:138-146` (f64
  `fract` phase — good, but only as precise as its f32 input).
- **Evidence:** `elapsed` grows without bound. At 2¹⁸ s (≈3 days) the f32 spacing is
  0.03125 s — already 2× `FIXED_DT`, so waves quantise to double-steps; at 2¹⁹ s
  (≈6 days) spacing is 0.0625 s and `elapsed += 1/60` is a no-op (dt < half-spacing):
  the water freezes permanently, uv scroll included. The same pattern in miniature:
  `odometer` (never wrapped, `vehicles.rs:117`) makes `spin` lose spoke precision
  after ~10⁶ m, and `siren_phase` after ~a day. Also, paced mode calls `present()`
  (hence `begin_frame`) on redraw-only iterations (`app.rs:328-331`), advancing water
  time faster than simulation time on high-refresh displays.
- **Fix:** Keep a wrapped phase: advance `elapsed` in f64 and pass
  `elapsed.rem_euclid(250.0)` (250 s = 225 wave cycles at 0.9 Hz and exactly 3 uv
  tiles of flow scroll — seamless), or take `fract` of the uv term in f64 before
  uploading. Wrap `spin` modulo TAU and `siren_phase` likewise.

### F13 — LOW — Stale splat foam survives level re-uploads

- **Where:** `prologue/src/render.rs:183-187` (`apply_level`), `:193-204`
  (`sample_bed` resets terrain/bed only), `:210-266` (`splat_obstacle_foam` is
  max-only, `:223, :261`), `:518-539` (`upload_level`, called on every `LevelDirty`,
  `app.rs:851`).
- **Evidence:** `splat_foam` is never cleared, so re-uploading a changed level
  (vault blast, checkpoint restart with a different level) keeps foam from obstacles
  that no longer exist; foam can only grow over the renderer's lifetime. Within a
  single upload this is invisible, which is why the tests (fresh `WaterSurface` per
  test) don't catch it. Relatedly, `SPLAT_RADIUS = 1.5` m is smaller than the grid
  cell (≈1.95 × 2.0 m, `:141-142`), so thin obstacles between vertices produce dotted
  foam whose presence depends on vertex luck.
- **Fix:** Zero `splat_foam` in `sample_bed` (or at the top of `splat_obstacle_foam`).
  Consider radius ≥ 1 cell for continuous foam lines.

### F14 — LOW — Headlight pool: opaque, fully-textured, terrain-blind quads (and particles sort after water)

- **Where:** `prologue/src/vehicles.rs:333-346` (bands at y = 0.035, `quad_uv(…, ZERO,
  ONE, colour)`), `:280-282` (comment admits opaque); consumed via `dyn_actors` with
  the snow atlas bound (`render.rs:828`, shader multiplies albedo by texture,
  `crates/render/src/shader.rs:360-364`); order at `render.rs:844-848`.
- **Evidence:** The pool bands stretch the *entire* snow atlas across each trapezoid
  (uv 0→1), so atlas content (building/asphalt texels) streaks across the light pool;
  being opaque, "fading" is only three darker colours with hard edges. The flat
  y = 0.035 sheet ignores terrain height and the water surface: facing the river it
  slices through snowbanks (up to 0.8 m tall at `level.rs:1172-1180`) and through the
  water (crest 0.07 > band 0.035), so wave phase decides which parts of the pool are
  tinted. Separately, snow/particles are drawn *after* water (`render.rs:847-848`)
  with depth test on but water wrote no depth (`:929`): flakes behind the surface
  draw over it at full strength instead of being occluded/tinted — mild, since snow
  is mostly above the surface.
- **Fix:** Give the bands a small inset uv (plain area of the atlas) or route vehicles
  through a no-albedo batch; clamp/project pool vertices onto terrain height; draw
  particles before water or accept as-is with a comment.

---

## Checked and OK (no finding)

- **Water vs train:** train geometry is opaque in `dyn_actors` (`app.rs:688-690`)
  before the water pass in both paths (forward: depth written; deferred: G-buffer
  depth blitted to the default framebuffer, `gpu_deferred.rs:1809-1823`), and water
  is depth-tested with no depth writes — water cannot paint over the train body.
  The ballast top (0.08, `level.rs:1299-1304`) is above the wave crest (0.07), so the
  crossing stays a dry causeway; only submerged wheel bottoms get tinted, which is
  correct-looking.
- **Blend/cull/depth-mask restoration** in `draw_water`, `draw_particles`,
  `draw_ground_shadows`, `draw_sky` is correct when the pass is non-empty
  (`render.rs:980-983, 892-894, 999-1000, 1021-1025`); `draw_mesh`/`draw_textured`
  disable vertex attribs 0–5 and the deferred layout disables 0–8
  (`gpu_deferred.rs:3161-3165`).
- **Water vertex buffer** is capacity-reserved once (`render.rs:178`) and `animate`
  clears rather than reallocates — no per-frame allocation there (the CPU cost is
  ~5.6k vertices × 4 redundant `wave_params`/`wave_phase` evaluations per frame from
  `shade` + `surface_normal`, `render.rs:269-308` — wasteful but trivial).
- **WaterBody itself** (`crates/world/src/water.rs`) sanitises degenerate/non-finite
  wave parameters and computes phase in f64 — the long-time problem (F12) is in the
  prologue caller, not the library.
- **Brake/headlight per-car state** is genuinely per-`Car` (no shared statics); the
  mission latches `headlights_on` to all cars every frame (`mission.rs:584-591`)
  including cars spawned earlier in the same update. Issues are lifecycle-only (F9).
- **`cargo test -p ferge-prologue --lib`: 288 passed.** Recommended regression tests:
  surface ≥ rendered-terrain height for all phases (F1); alpha → 0 at bounds and foam
  width in metres at fixed inset (F2); colour continuity across zone boundaries (F3);
  destroyed-car steer/brake reset (F9); these are all CPU-side and testable without GL.
