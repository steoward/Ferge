# Render parity review: `gpu_deferred.rs` vs `deferred.rs`

Reviewer: Muse Ember subagent (read-only), 2026-12-09.
Evidence: `cargo test -p ow-render` -> 37 passed (the MAE parity check is not among them; see 1.1).

## 1. GPU/software lighting parity

### 1.1 HIGH - the asserted MAE test is not in `cargo test` and can pass by not running
- The MAE assert lives in `src/bin/benchmark.rs:1082-1085`, only reached when the
  benchmark binary runs the `gpu`/`deferred` bench.
- If the GL context fails to create, the function prints "GPU context unavailable"
  and returns before any assert (`benchmark.rs:750-765`): the parity claim is
  silently unverified on headless CI.
- Fix: keep MAE < 0.02; fail loudly when an explicitly requested GPU run has no
  context, and/or add an ignored-by-default `#[test]` harness so it is discoverable.

### 1.2 HIGH - comparison mask excludes the divergent pixels
- Only pixels where `software_depth < 1.0 && gpu_pixel.w >= 0.5` are compared
  (`benchmark.rs:928`); one-sided coverage costs nothing, alpha is never compared,
  and the only guard is `compared > 10_000` (~10% of 104,402).
- Fix: add coverage asserts (symmetric-difference of occupied pixels, compared ~=
  software occupied). Keep the MAE threshold.

### 1.3 MEDIUM - diagnostics computed but not asserted
- Max diff, interior/edge split, histogram and the cube-depth probe are print-only
  (`benchmark.rs:941-1133`); a shadow bug on 3% of pixels at 0.5 error adds 0.015
  MAE and still passes.
- Fix: assert max-diff/p95, edge MAE and cube-depth tolerance. Keep 0.02.

### 1.4 MEDIUM - the parity scene avoids every divergent feature
- No texture/normal/surface maps (GPU applies sRGB->linear, TBN, surface overrides;
  software has no texture path at all), no skinning in software, point lights do
  not cast, uniform scale only (software normal transform is wrong for non-uniform
  scale), no near-plane clipping, fog 0, SSAO algorithms differ but trivially
  agree on flat cubes, post stack differs materially (bloom/tonemap/FXAA).
- Fix: add focused scenes (textured, non-uniform scale, concave SSAO corner, second
  casting light, fog>0) and scope claims to what is asserted.

### 1.5 Positive
- GGX `shade`/`shade_pbr`, environment and ambient constants, and directional
  light-volume fitting are formula-identical in both paths; cube face selection
  matches and is tested against the GL convention.

## 2. GL state hygiene

- 2.1 HIGH: the point-shadow cubemap is bound with `GL_TEXTURE_2D` on unit 5
  (`gpu_deferred.rs:1284`, `bind_unit` at 2000), so `samplerCube` likely never sees
  it (incomplete cube -> every tap shadows). Fix: `bind_cube_unit` + lighting
  readback assert.
- 2.2 MEDIUM: `render()` does not restore caller GL state (cull disabled, depth
  func LEQUAL, FXAA program bound, viewport forced, units 0-6 left bound). Either
  save/restore or document the contract and restore in the Prologue.
- 2.3 LOW: readback helpers mutate `glReadBuffer`/depth attachment without restore.
- 2.4 LOW: no `glGetError`; silent blit failure if the default FB has no depth;
  no VAO (compatibility profile assumed).

## 3. Shadow sampling

- 3.1 HIGH: spot shadow pass applies the model matrix twice
  (`gpu_deferred.rs:1018-1020` sets `u_light_mvp = spot_vp * model` and
  `u_model = model`; shader does `u_light_mvp * u_model * pos`). One-line fix.
- 3.2 HIGH: host renders the first casting light's map but the shader samples only
  `i == 0` (spot has no `cast_shadows` field at all). Add the field, upload the
  selected index, gate on it; apply the same discipline in `deferred.rs`.
- 3.3 MEDIUM: GPU vs software PCF/bias/normal-offset differ (fractional vs binary,
  1.5 vs 1 texel, normal offset missing on GPU point/directional); unify.
- 3.4 MEDIUM: cascades are API-only - `ShadowPass` stores cascade fields but the
  renderer never reads them. Implement CSM in both paths or remove the fields.
- 3.5 LOW: point PCF step is sub-texel and the helper-axis switch rotates the
  kernel; depth compare reuses the centre depth (standard approximation).

## 4. Resource lifetime

- Positive: shader compile/link error handling deletes objects on every failure
  path; `GpuDeferred` owns textures/FBOs through `GlResources` with a correct Drop.
- 4.2 MEDIUM: silent uniform-location failure (`-1` no-op) with `format!` names
  per frame; unchecked `glGen*` returning 0; no `glValidateProgram`; Drop assumes
  a current context on the dropping thread.

## 5. Prologue render path

- 5.1 HIGH: the specular texture is passed as the deferred "surface" map, but the
  deferred shader reads `.r` as roughness and `.g` as metallic while the forward
  path treats it as a specular multiplier - greyscale maps flip gloss into metal.
- 5.2 MEDIUM: `resize()` does not recreate `GpuDeferred`; it keeps the old target
  size (latent, no caller today).
- 5.3 MEDIUM: deferred vs forward material parameters disagree; deferred lighting
  is sun-only; skinned shadow casters use the bind pose.

## 6. Suggested fix order
1. Cube binding (2.1) + lighting readback assert.
2. Spot double-model (3.1).
3. Shadow-index uniforms + `GpuSpotLight::cast_shadows` (3.2).
4. Parity harness coverage/max/p95/cube asserts; keep MAE < 0.02 (1.1-1.4).
5. GL state contract (2.2).
6. Prologue specular/surface mapping and resize (5.1-5.2).
7. Unify PCF/bias/normal offset; resolve the cascade API (3.3-3.4).
