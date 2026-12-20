> **superseded snapshot - kept for the record.** Snapshot date: 2026-12-09.
> Archived in `12b4583` (parent/base `2027c33`). The findings below describe
> the review-time tree and are **no longer current** at HEAD `f5608c3`
> (mapping verified 2026-12-12 against current code; evidence in
> `docs/reviews/snapshot-banners.md`). Do not act on the line references below
> without checking this table. Original text is unchanged below this banner.
>
> | Finding (original numbering) | Status at `f5608c3` | Fixing commit(s) |
> |---|---|---|
> | 1.1 MAE assert not in `cargo test`, passes by not running | Fixed | `8484f04` (ignored-by-default `#[test]` harness; explicit GPU run panics without a context) |
> | 1.2 Comparison mask excludes divergent pixels | Fixed | `8484f04` (coverage/alpha asserts); `182e6a9` + `c543f6b` (bounded surface exclusions, thresholds unchanged) |
> | 1.3 Diagnostics computed but not asserted | Fixed | `8484f04` (p95, edge/interior MAE, interior max-diff and cube-depth asserts; MAE < 0.02 kept) |
> | 1.4 Parity scene avoids divergent features | Fixed | `508cd69` (focused scenes: textured, non-uniform scale, concave SSAO, second casting light, fog). Skinned scene explicitly skipped/documented (no software skinning path) |
> | 1.5 Positive (formula-identical lighting) | No action — was already true | — |
> | 2.1 Point cubemap bound as `GL_TEXTURE_2D` | Fixed | `7716d20` (`bind_cube_unit` binds `GL_TEXTURE_CUBE_MAP`) |
> | 2.2 `render()` does not restore caller GL state | Fixed (2026-12-18) | `72f1b65`, `dd211c2`, `32ecdb2` (cull face + VAO attribute state); `365bd3c` (`FrameState` + `RestoreGuard` capture and restore draw/read framebuffer, viewport, program, blend/depth enables and functions, clear colour/depth, colour mask, active texture unit and the 2D/2D-array/cube sampler bindings on units 0-8; the VAO and element buffer restore through `VertexArrayState`) |
> | 2.3 Readback helpers mutate `glReadBuffer`/depth attachment | Fixed | `72f1b65` (readback helpers save/restore read FBO + read buffer) |
> | 2.4 No `glGetError`; silent depth-blit failure; no VAO | Partial — still open in part | `72f1b65` (`glGetError` reporting, depth-blit guard); `dd211c2` (dropped incompatible VAO binding). Still no VAO by documented compatibility-profile design — still open in part. **2026-12-19 (W26-02, HEAD `114df66`):** the `glValidateProgram` half landed (`validate_linked_program`, debug builds only, `crates/platform/src/window.rs:3290`, `e8dc454`) and missing `-1` uniform names are audited at test time (`audit_resolved_locations`, `crates/render/src/shader.rs:2006`, `14bef00`; the setters still no-op at runtime, `crates/render/src/gpu_deferred.rs:2276`). The VAO compatibility-profile choice stays documented, not removed (`crates/render/src/gpu_deferred.rs:16-35`), and both `Drop` impls still call GL without a context check (`:12848`, `:6524`). **2026-12-20 (W27-03, HEAD `41298f9`):** re-verified - the two remaining halves are now closed. Unchecked `glGen*`: `GlResources::register/texture/framebuffer/buffer` return `Result<u32, GlNameError>` and never store the zero name (`crates/render/src/gpu_deferred.rs:6992-7017`, `bbe8dca`). Unconditional `Drop`: `GlResources::drop` is context-gated (`:7058-7062`), as are `GpuDeferred` (`:14464-14471`), `GlProgram` (`crates/platform/src/window.rs:3547-3562`) and `GlDisplayList` (`:3758-3764`) (`bbe8dca`, `48d9149`). The one exception is `ListEndGuard::drop`, which still calls `glEndList` without a context check (`crates/platform/src/window.rs:3602-3607`), routed to W27-13. The VAO compatibility-profile choice stays a documented choice, not a defect (`crates/render/src/gpu_deferred.rs:16-35`; owner row decision #20, `docs/reviews/wave-27-triage.md:538`). Current pins for the earlier halves: `validate_linked_program` `crates/platform/src/window.rs:3315`; `audit_resolved_locations` `crates/render/src/shader.rs:2006`; the runtime setters still skip a `-1` location (`crates/render/src/gpu_deferred.rs:2338-2372`). **2026-12-20 (W28-07, HEAD `314990c`):** re-verified - the last Drop exception is closed: `ListEndGuard::drop` checks `gl::context_is_current()` before `glEndList` (`crates/platform/src/window.rs:3634-3642`, `6d41206`), joining the gated `GlResources` (`crates/render/src/gpu_deferred.rs:7087-7091`), `GpuDeferred` (`:14737-14744`), `GlProgram` (`crates/platform/src/window.rs:3547-3563`) and `GlDisplayList` (`:3792-3798`) drops. The remaining halves stay open: the runtime `-1` uniform setter no-op (`crates/render/src/gpu_deferred.rs:2338-2372`; `crates/platform/src/window.rs:3472-3545`) is documented and audited at test time (`audit_resolved_locations`, `crates/render/src/shader.rs:2281`), and the VAO/core-profile choice stays a documented choice, owner decision #20 (`crates/render/src/gpu_deferred.rs:16-35`; `docs/reviews/wave-27-triage.md:538`). |
> | 3.1 Spot shadow applies model matrix twice | Fixed | `7716d20` (shader uses spot VP × world point once) |
> | 3.2 Host/shader shadow-light selection mismatch (`i == 0`, no spot `cast_shadows`) | Fixed | `7716d20` (uploaded shadow-index uniforms gate sampling; point `cast_shadows` field); `0c29a45` (software `shadow_owner` discipline) |
> | 3.3 GPU vs software PCF/bias/normal-offset differ | Fixed | `9213033` (exact cube PCF; both paths 1.5-texel fractional directional PCF and `world + normal * 0.02` offset) |
> | 3.4 Cascades are API-only | Fixed | `585eaae` (software per-cascade maps); `a386bf4` (GPU cascade texture array); `556d0ed` (wired into the Prologue GPU path) |
> | 3.5 Point PCF sub-texel step / rotating kernel / centre-depth compare | Fixed (as a parity item) | `9213033` — the approximation is retained but now mirrored identically in both paths |
> | §4 Positive (shader error handling, `GlResources` Drop) | No action — was already true | — |
> | 4.2 Silent uniform failure, per-frame `format!`, unchecked `glGen*`, no `glValidateProgram`, Drop/context | Partial — still open in part | `7716d20` (locations resolved once, no per-frame `format!`); `a0b501b` + `88d23a7` (uniform audits); `cbae37d` (Prologue drops GL resources while context lives). Silent `-1`, most `glGen*`, `glValidateProgram` absence and unconditional `Drop` GL calls remain — still open. **2026-12-19 (W26-02, HEAD `114df66`):** `glValidateProgram` landed (`crates/platform/src/window.rs:3254`, called from `GlProgram::from_source_with_attribs` at `:3390`, `e8dc454`, debug builds only) and a missing location is audited at test time (`audit_resolved_locations`, `crates/render/src/shader.rs:2006`, `14bef00`; the setters still no-op at runtime, `crates/render/src/gpu_deferred.rs:2276`). Unchecked `glGen*` (e.g. `GlResources::buffer`, `crates/render/src/gpu_deferred.rs:6512`) and the `Drop` context assumption (`:12848`) remain. **2026-12-20 (W27-03, HEAD `41298f9`):** re-verified - unchecked `glGen*` and the `Drop` context assumption are closed: `GlResources::register/texture/framebuffer/buffer` return `Result` and reject the zero name (`crates/render/src/gpu_deferred.rs:6992-7017`), and `GlResources::drop` (`:7058-7062`), `GpuDeferred` (`:14464-14471`), `GlProgram` (`crates/platform/src/window.rs:3547-3562`) and `GlDisplayList` (`:3758-3764`) all check `gl::context_is_current` (`bbe8dca`, `48d9149`); `ListEndGuard` is the one ungated GL `Drop` left (`crates/platform/src/window.rs:3602-3607`, W27-13). The silent `-1` no-op remains: the setters skip a negative location at runtime (`crates/render/src/gpu_deferred.rs:2338-2372`; `crates/platform/src/window.rs:3472-3510`). **2026-12-20 (W28-07, HEAD `314990c`):** re-verified - the Drop/context item has no exception left: `ListEndGuard::drop` is context-gated (`crates/platform/src/window.rs:3634-3642`, `6d41206`) like `GlResources` (`crates/render/src/gpu_deferred.rs:7087-7091`), `GpuDeferred` (`:14737-14744`), `GlProgram` (`crates/platform/src/window.rs:3547-3563`) and `GlDisplayList` (`:3792-3798`). The silent `-1` no-op remains at runtime (`crates/render/src/gpu_deferred.rs:2338-2372`; `crates/platform/src/window.rs:3472-3545`), documented and audited at test time (`audit_resolved_locations`, `crates/render/src/shader.rs:2281`, `14bef00`; `validate_linked_program`, `crates/platform/src/window.rs:3315`, `e8dc454`). |
> | 5.1 Specular texture passed as deferred "surface" map | By design — documented and pinned (2026-12-18) | `bacf659` (deferred ranges now leave the surface slot unset; pinned by test). The forward specular-multiplier and deferred packed roughness/metallic conventions are tabulated on `deferred_material_inputs` (`crates/render/src/deferred.rs`) and printed by `material_contract_reports_both_paths_for_a_greyscale_specular_map` (`crates/render/src/pbr_pipeline.rs`); W25-14. **2026-12-19 (W26-02, HEAD `114df66`):** pin re-verified (`material_contract_reports_both_paths_for_a_greyscale_specular_map`, `crates/render/src/pbr_pipeline.rs:996`; contract table `deferred_material_inputs`, `crates/render/src/deferred.rs:2989`, `cf13259`). The product choice - one rule or two documented paths - is owner decision #11 in `wave-26-triage.md` §4 (`:476`). |
> | 5.2 `resize()` does not recreate `GpuDeferred` | Fixed | `fd064f2` (window resize wired to renderer); `605ad3f` (transactional resize rebuilds `GpuDeferred`, keeps old pipeline on failure) |
> | 5.3 Deferred/forward materials disagree; deferred sun-only; skinned casters bind pose | Partial (2026-12-18) — skinned-caster part fixed; material parameters remain | `bacf659` + `a25cffd` (detail/wrinkle maps in both paths); point/spot lights in both deferred paths. Skinned shadow casters: `145e069` (software shadow paths rasterise the pose), `28505c2` (GPU shadow passes draw the posed vertices; single-map pin `4fcc1d7`, unit pins `shadow_posed_vertices_mirror_the_software_skinning` / `shadow_fit_bounds_follow_the_posed_copy`, posed light-volume fit `c70a330`). **2026-12-19 (W26-02, HEAD `114df66`):** re-verified - the skinned-caster pins still exist (`crates/render/src/deferred.rs:6441`, `crates/render/src/gpu_deferred.rs:10106`); the material-parameter part remains (pin `crates/render/src/pbr_pipeline.rs:996`; see the note under §5.3), owner decision #11. **2026-12-20 (W27-03, HEAD `41298f9`):** skinned-caster pins re-verified at HEAD - `skinned_shadow_casters_rasterise_with_the_pose` (`crates/render/src/deferred.rs:7343`), `gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` (`crates/render/src/gpu_deferred.rs:11494`), unit pins `shadow_posed_vertices_mirror_the_software_skinning` (`:13097`) and `shadow_fit_bounds_follow_the_posed_copy` (`:13178`). The material-parameter half remains: the two conventions stay pinned (`material_contract_reports_both_paths_for_a_greyscale_specular_map`, `crates/render/src/pbr_pipeline.rs:996`; contract table `deferred_material_inputs`, `crates/render/src/deferred.rs:3044`), owner decision #11 (`docs/reviews/wave-27-triage.md:529`). **2026-12-20 (W28-07, HEAD `314990c`):** the material-parameter half re-verified at HEAD and unchanged - the two conventions stay pinned (`material_contract_reports_both_paths_for_a_greyscale_specular_map`, `crates/render/src/pbr_pipeline.rs:996`; contract table `deferred_material_inputs`, `crates/render/src/deferred.rs:3370`), owner decision #11 (`docs/reviews/wave-27-triage.md:529`). |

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
- **2026-12-18 (wave 24):** the skinned-scene limit is gone -
  `parity_scene_skinned` (`src/bin/benchmark.rs:5505`) is one of
  `focused_parity_scenes` (`:5875`) and pairs the skinned GPU path with the
  software skinning reference
  (`software_skinning_matches_the_animation_reference`, `:5582`), committed
  `e275d8a`.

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
  - **2026-12-18:** the leaks named above are closed - `FrameState` captures the
    draw/read framebuffer, viewport, current program, blend/depth state, active
    texture unit and the sampler bindings on units 0-8 before the first
    mutation, and a `RestoreGuard` restores them on every exit (`365bd3c`,
    `crates/render/src/gpu_deferred.rs`); the bound VAO and element buffer are
    restored the same way.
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
  - **2026-12-18 (wave 25, W25-14):** kept apart on purpose and pinned - one
    greyscale texel `s` is gloss forward (`roughness = 1 - s`) and metallic
    deferred (`metallic = s`). `gpu_material_for_textured_range`
    (`prologue/src/render.rs:4112-4133`) never feeds a specular map into the
    deferred surface slot, so the conventions do not meet on one asset. The
    contract table is on `deferred_material_inputs`
    (`crates/render/src/deferred.rs`); the two-path print is
    `material_contract_reports_both_paths_for_a_greyscale_specular_map`
    (`crates/render/src/pbr_pipeline.rs`).
- 5.2 MEDIUM: `resize()` does not recreate `GpuDeferred`; it keeps the old target
  size (latent, no caller today).
  - **2026-12-18:** pin in the tree -
    `resize_commits_the_new_size_only_after_the_deferred_rebuild`
    (`prologue/src/render.rs`); `Renderer::resize` is wired from the app
    (`prologue/src/app.rs`, `fd064f2`) and the rebuild is transactional
    (`605ad3f`).
- 5.3 MEDIUM: deferred vs forward material parameters disagree; deferred lighting
  is sun-only; skinned shadow casters use the bind pose.
  - **2026-12-18 (waves 24/25):** the skinned-caster part is closed - software
    shadow paths rasterise the pose
    (`skinned_shadow_casters_rasterise_with_the_pose`,
    `crates/render/src/deferred.rs`, `145e069`) and the GPU shadow passes
    draw the CPU-posed vertices
    (`gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser`,
    `crates/render/src/gpu_deferred.rs`, `28505c2`; single-map pin
    `4fcc1d7`, unit pins `shadow_posed_vertices_mirror_the_software_skinning`
    / `shadow_fit_bounds_follow_the_posed_copy`; posed
    light-volume fit `c70a330`). The ignored GPU pin prints the gpu/software
    and bind-pose IoUs (recorded package run: IoU 1.0000 vs bind-pose 0.8594).
    The material-parameter part above is unchanged.
    **2026-12-19 (W26-02, HEAD `114df66`):** skinned-caster pins re-verified
    (`skinned_shadow_casters_rasterise_with_the_pose`,
    `crates/render/src/deferred.rs:6441`;
    `gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser`,
    `crates/render/src/gpu_deferred.rs:10106`). The material-parameter part
    remains: forward and deferred still read the specular/surface bytes by
    different conventions (`crates/render/src/deferred.rs:2972`; pin
    `crates/render/src/pbr_pipeline.rs:996`), owner decision #11.

## 6. Suggested fix order
1. Cube binding (2.1) + lighting readback assert.
2. Spot double-model (3.1).
3. Shadow-index uniforms + `GpuSpotLight::cast_shadows` (3.2).
4. Parity harness coverage/max/p95/cube asserts; keep MAE < 0.02 (1.1-1.4).
5. GL state contract (2.2).
6. Prologue specular/surface mapping and resize (5.1-5.2).
7. Unify PCF/bias/normal offset; resolve the cascade API (3.3-3.4).
