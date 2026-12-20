# Adversarial QA — TAA in `crates/render/src/gpu_deferred.rs`

Scope: jittered projection, Halton sequence, RGBA16F history ping-pong,
reprojection through the previous jittered view-projection, 3×3 neighbourhood
clamp, toggle/reset semantics, resolve feeding bloom/tonemapping, FXAA
interaction, resize/recreation, and the parity harness. Review was read-only;
the only file written is this report. Line numbers are current HEAD as read.

## Test evidence (re-run on this machine, Radeon RX 580, GL context OK)

| Command | Result |
| --- | --- |
| `cargo test -p ow-render` | **80 passed, 0 failed, 2 ignored** (the 4 CPU TAA tests pass: jitter bounds/determinism, persp+ortho shift, synthetic reprojection, clamp mirror) |
| `cargo test -p ow-render --lib -- --ignored` | **2 passed** (`taa_resolves_jittered_frames`, `lighting_samples_the_point_shadow_cube`) |
| `cargo test --bin benchmark gpu_deferred_parity -- --ignored --exact` | **1 passed** — GPU 9.77 ms/frame at 640×480, lighting MAE 0.0007, p95 0.0005 (TAA **off**, see TAA-04) |

No source was modified to probe further (per mission constraints), so findings
marked *code-trace* are proven from the shader/CPU logic, not from a repro
harness. That limitation itself is TAA-04.

## Findings

### TAA-01 — HIGH — A single NaN pixel is permanent and spreads through history

- **Where:** `crates/render/src/gpu_deferred.rs:554-578` (resolve shader),
  `:50` (`TAA_HISTORY_WEIGHT = 0.9`), entry points `:268,270,280,441-442`
  (lighting `normalize`/`pow`), `:172,175` (geometry `normalize`).
- **Evidence (code-trace):** If `current.rgb` is NaN at a pixel,
  `resolved = mix(current.rgb, history, 0.9)` (`:574`) is NaN regardless of
  history, and the NaN is written into the ping-pong history target
  (`:1873`). Next frame `clamp(texture(u_history, prev_uv).rgb, lo, hi)`
  (`:573`) is GLSL `clamp(NaN, lo, hi)` — undefined result, NaN on
  `exp2/log2`-style implementations — then `mix(current_good, NaN, 0.9)` is
  NaN again. There is no `isnan`/finite check anywhere in the resolve path
  (also not in the CPU mirror `clamp_history`, `:2181-2187`, whose tests at
  `:2552-2564` cover only finite in/out-of-box values). Recovery happens only
  if the pixel becomes background (`position.a < 0.5`, `:568`), reprojects
  off-screen/behind (`:570-572`), or TAA is toggled. On a static foreground
  surface it is **permanent**, and because the history texture is sampled
  `GL_LINEAR` (`:1272-1283`) at jitter-varying `prev_uv`, one NaN texel
  contaminates up to 4 output pixels per frame — a black blotch that grows
  ~1 px/frame (post then turns it to a black byte via Reinhard/`pow` at
  `:463-464`). The 3×3 min/max at `:560-566` also ingests NaN neighbours with
  undefined `min`/`max` semantics, so one NaN current texel can poison the
  clamp box of its 8 neighbours in the same frame.
  Plausible NaN entry points in the *current* frame, all driver-dependent but
  spec-undefined in GLSL 1.30: `normalize(l+v)` when `l+v == 0` (`:268`);
  `normalize(normal4.xyz)` / `normalize(v_normal)` on a zero interpolated
  normal (`:382`, `:172`; note the CPU `Vec3::normalize` at
  `crates/math/src/vec.rs:96-103` returns self for zero length, the GLSL one
  does not); and `pow(1.0 - v_dot_h, 5.0)` (`:280`) /
  `pow(1.0 - n_dot_v, 5.0)` (`:442`) where the dot products are only
  lower-clamped (`:270`, `:441`) — a dot of 1.0000001 from normalised-vector
  rounding makes the base slightly negative, and `pow(negative, y)` is
  undefined in GLSL (NaN under the usual `exp2(y*log2(x))` lowering). Inf is
  comparatively benign: `clamp(Inf, lo, hi)` with finite `hi` recovers.
- **Fix:** Sanitise in the resolve shader before anything else: skip
  non-finite neighbours when building `lo/hi`; treat a non-finite history
  sample as "no history" (`resolved = current.rgb`); treat a non-finite
  current as its clamped/finite fallback before writing history. GLSL 1.30
  safe finite test: `bool finite3(vec3 c){ return all(equal(c,c)) && all(lessThan(abs(c), vec3(1.0e30))); }`.
  Also clamp the `pow` bases at the source:
  `pow(clamp(1.0 - v_dot_h, 0.0, 1.0), 5.0)` (and `:442`).

> **2026-12-18:** closed by `488be06` (2026-12-09) - the resolve sanitises
> non-finite current, history and neighbour values with `finite3`
> (`crates/render/src/gpu_deferred.rs:1371-1430`), pinned by
> `non_finite_colors_never_survive_the_history` (`:6495`).

### TAA-02 — MEDIUM — No motion vectors / depth rejection: moving objects ghost at weight 0.9

- **Where:** `crates/render/src/gpu_deferred.rs:545-580`, `:50`, `:1858-1865`
  (resolve binds only current/history/position — no velocity, no previous
  position).
- **Evidence (code-trace):** Reprojection assumes the world point sampled
  from the *current* position buffer (`:556`, `:569`) was static last frame.
  For skinned peds, vehicles, and any moving geometry that assumption is
  false: the history texel at `prev_uv` holds whatever was there last frame.
  The only mitigation is the 3×3 AABB clamp (`:560-573`), which snaps history
  to the current neighbourhood range — harmless in uniform interiors, but at
  edges/textured/specular pixels the clamped value can be a neighbouring
  surface's colour, mixed in at **90%**. Residual ghost intensity decays as
  `0.9^n`: 0.59 after 5 frames, 0.35 after 10, 0.12 after 20 (≈160 ms at
  60 fps) wherever the neighbourhood box keeps admitting the stale colour
  (moving shadow edges, disocclusion fringes, view-dependent speculars on
  static geometry behave the same way — the *lighting* changed even though
  the point is static). Camera-only motion with static geometry is handled
  correctly; object motion is not tested anywhere (the GPU test at
  `:2677-2730` uses a static camera and an unmoving floor).
- **Fix:** Store a previous-position target (copy of position buffer or a
  second G-buffer colour attachment) and reject/down-weight history when
  `|prev_pos_at_prev_uv − current_pos|` exceeds a depth-relative threshold;
  ideally emit real motion vectors (previous model/bone matrices in the
  geometry shader). Short-term cheap mitigations: lower the fixed weight
  (see TAA-07), or scale the weight by neighbourhood variance / clamp
  distance so edge pixels fall back toward current.

> **2026-12-18 (waves 24/25):** closed - the geometry pass writes a velocity
> attachment validated against the previous position and depth (`04d7c1b`;
> pin `motion_vectors_agree_with_position_reprojection`,
> `crates/render/src/gpu_deferred.rs:6444`), object history follows the object
> id (`090cef4`, `a8afb4e`), bone motion reprojects the previous palette
> (`ebdaf14`; pin `previous_bone_palette_upload_is_padded_and_truncated`,
> `:10343`) and instanced batches carry previous instance transforms
> (`e7e535a`, `287a334`; pins `previous_instance_attribute_layout_stays_within_sixteen`,
> `:10068`, `instanced_geometry_shader_consumes_previous_instance_columns`,
> `:10102`). `object_history_is_additive_and_taa_accepts_tracked_motion`
> (`:10278`) covers the accepting rule; the GPU checks
> `check_object_motion_vectors` / `check_bone_motion_vectors` /
> `check_instanced_motion_vectors` run in the ignored `gpu_deferred_parity`
> (`src/bin/benchmark.rs:1973`, `:2352`, `:2764`).

### TAA-03 — MEDIUM — FXAA runs unconditionally after TAA (double AA)

- **Where:** `crates/render/src/gpu_deferred.rs:1823-1838`; FXAA shader
  `:519-539`.
- **Evidence:** The FXAA quad draw is not gated on `taa_active` (the local
  from `:1413`). With TAA on, the resolved image still goes through bloom →
  tonemap → FXAA. This "FXAA" is a 5-tap average (`:533-534`,
  `(left+right+up+down+center)*0.2` when luma range > 0.12), so every TAA
  edge is re-blurred after temporal accumulation — negating much of TAA's
  sharpness benefit and adding a full-screen pass. (FXAA at least does not
  feed back into history: history is the pre-post HDR lighting/resolve, so
  no accumulation loop.)
- **Fix:** When `taa_active`, replace the FXAA draw with a plain passthrough
  of the LDR target under the same blend state (preserving the
  sky-behind-background compositing at `:1825-1826`), or gate FXAA off
  entirely and blit. Make the two settings mutually exclusive in the UI
  layer if both are kept.

> **2026-12-18:** closed by `488be06` - `use_fxaa` skips FXAA when TAA is
> active (`crates/render/src/gpu_deferred.rs:5873`), pinned by
> `taa_replaces_fxaa` (`:6786`).

### TAA-04 — MEDIUM — Parity harness never enables TAA; the one GPU TAA test cannot fail meaningfully

- **Where:** `src/bin/benchmark.rs:781` (`GpuDeferred::new`, no
  `set_taa_enabled` anywhere in the file — grep: 0 matches),
  `:936/:1718/:1773` (`gpu.read_lighting()`), `gpu_deferred.rs:1888`
  (`read_lighting` binds the *lighting* framebuffer, pre-TAA);
  `gpu_deferred.rs:2674-2730` (ignored GPU test).
- **Evidence:** All parity MAE numbers (including the passing run above,
  MAE 0.0007) compare the **pre-TAA lighting buffer** with TAA off and no
  jitter. They say nothing about the configuration a user gets when they set
  `video.taa=1` (settings default off but menu-exposed:
  `crates/platform/src/settings.rs:42`, `prologue/src/menu.rs:715-719`).
  Even with TAA on, `read_lighting()` would bypass the resolved texture.
  There is **no public readback for the resolved TAA target** (only
  `read_lighting` `:1883` and final-framebuffer `read_pixel` `:1973`).
  The ignored test renders a static 64×64 floor for 6 frames and asserts
  only `pixel.iter().any(|c| *c != 0)` at the centre (`:2716-2720`). A
  resolve that always returned `current`, sampled the wrong history, or
  never jittered would still pass: the floor is uniform, and any wrong
  history is clamped to the same neighbourhood colour. It would not catch
  double-jitter, stale-VP pairing, disocclusion ghosts, or NaN spread.
  **Toggle wiring itself is correct** (see Verified §6) — the gap is purely
  that nothing *asserts* accumulation behaviour.
- **Fix:** Add `read_taa_resolved()` (read `taa_framebuffers[taa_history]`
  like `read_lighting`). Tests worth adding: (a) static camera — resolved
  converges and differs from single-frame lighting at a high-frequency edge;
  (b) moving camera over a checker edge — ghost bounded, no NaN;
  (c) first frame after enable equals unjittered lighting (weight-0 path);
  (d) a benchmark parity variant with TAA on compared against a
  supersampled reference after the accumulation settles, instead of the
  single-frame software buffer.

> **2026-12-18 (waves 24/25):** closed - `check_taa_parity`
> (`src/bin/benchmark.rs:1580`) enables TAA, reads the resolved target
> (`read_taa_resolved`, `crates/render/src/gpu_deferred.rs:4776`) and compares
> it with the exact supersampled reference (`d71cdc8`, `359166e`): TAA MAE
> 0.0050 vs 0.0087 for one jittered frame (1.73x better), pinned at
> `src/bin/benchmark.rs:1864-1876` (0.7x ratio and the 0.014 bound); the
> attribution is `185bf24` (`gpu_deferred.rs:1281-1325`). It runs in the
> ignored GPU test `gpu_deferred_parity` (`benchmark.rs:3963`).

### TAA-05 — MEDIUM — Forward overlays bypass TAA and use the unjittered projection

- **Where:** `prologue/src/render.rs:640-758` (deferred branch: sky `:645`,
  `gpu.render_with_bounds` `:741`, overlays `:750-754`, return `:758`);
  `gpu_deferred.rs:1809-1822` (depth blit from the *jittered* G-buffer).
- **Evidence:** Ground shadows (`:750`, proj set at `:989`), water
  (`:753`, proj at `:933`), emissive (`:752`) and particles (`:754`) are
  drawn **after** the deferred post stack, directly to the default
  framebuffer, with the plain `proj`/`view` from `:630-636` — while the
  deferred image and the blitted depth they depth-test against were rasterised
  with the jittered projection. Result when TAA is on: overlays sit up to
  ±0.5 px off their depth (shoreline/contact-shadow swimming on the Halton
  cycle), and they receive no temporal accumulation at all, so water foam,
  snow, muzzle flashes alias/crawl against a stabilised background — the
  most visible shimmer in the frame. Emissive/particles also never get an
  explicit `u_proj/u_view` set in the deferred branch (only water sets them,
  after emissive has drawn), so they inherit a previous frame's matrices.
- **Fix:** Expose the frame's jittered view-projection from `GpuDeferred`
  (e.g. store it at `:1420` with a `last_jittered_view_projection()`
  accessor) and pass it to the overlay draws so at least alignment matches;
  set `u_proj/u_view` for emissive/particles explicitly. Properly fixing the
  aliasing requires rendering water/emissive into the HDR chain *before*
  the TAA resolve — a bigger change, but the alignment fix is cheap.

> **2026-12-18:** the unjittered-projection and stale-matrix halves are closed.
> `render_for_overlays` hands back the frame's jittered projection (pin
> `overlay_projection_carries_the_taa_jitter`,
> `crates/render/src/gpu_deferred.rs:6208`, `547f6d4`), and the Prologue uploads
> it to the shared overlay uniforms before any overlay draws
> (`upload_scene_uniforms(&overlay_proj, &view, ...)`,
> `prologue/src/render.rs:3104`, `66bb2da`), so water, emissive and particles
> draw from the PBR program's overlay uniforms and ground shadows upload the
> same projection through their own plan (`ground_shadow_uploads`,
> `prologue/src/render.rs:4997`), instead of inheriting a previous frame's
> matrices. At that date the aliasing half remained: overlays were still drawn
> after the post stack and got no temporal accumulation. The 2026-12-19 note
> below supersedes it.

> **2026-12-19:** the aliasing half is closed on the default path. With TAA
> on, the blended overlays join the HDR image before the resolve
> (`overlays_join_hdr`, `prologue/src/render.rs:2103`, called `:3152`;
> `c7c6739`), accumulate there and then go through the post stack
> (`finish_overlay_frame`, `:3200`; join wiring `09eb228`); `overlay_in_hdr`
> defaults true (`:2423`) and false keeps the legacy post-stack chain. The
> GPU crawl pin `overlays_join_the_taa_history_instead_of_crawling`
> (`crates/render/src/gpu_deferred.rs:9724`, bound `OVERLAY_CRAWL_BOUND = 2.5`
> at `:9701`) recorded post 4.9409 vs HDR 1.2208 mean byte diff/frame
> (`wave-25-gpu-gate.md:584`). What remains is G1
> (`docs/reviews/wave-26-triage.md:78`), not "no accumulation": a moving
> overlay has no motion of its own, so the resolve still accumulates it as
> the surface behind it, and the crawl pin measured a static quad only.

> **2026-12-20:** the moving-overlay policy is named here as a claim, not a
> logged run: the `# Moving-overlay policy (W26-20)` doc comment
> (`crates/render/src/gpu_deferred.rs:10903-10915`) keeps the HDR join because
> a moving overlay's ghost is claimed to clear in one frame, well inside
> `OVERLAY_MOTION_PERSISTENCE_BOUND = 4` frames (`:10871`), under
> `OVERLAY_MOTION_THRESHOLD = 6` bytes (`:10854`) and
> `OVERLAY_MOTION_PEAK_BOUND = 18` bytes (`:10863`). Those bounds - and the
> RX 580 figures recorded in their doc comments (HDR 36 / post 0 bytes peak,
> HDR 1 / post 0 frames linger) - are doc-comment numbers, not a run made
> here: `overlays_join_the_taa_history_instead_of_crawling` (`:10916`) is
> `#[ignore]`d (`:10915`), and W27-18 runs it. At HEAD `41298f9` the
> 2026-12-19 note's `:9724`/`:9701` locators no longer resolve to this probe;
> the live ones are the test at `:10916` and `OVERLAY_CRAWL_BOUND` at
> `:10848`.

### TAA-06 — LOW-MEDIUM — Resize/recreation and camera-cut history invalidation

- **Where:** `crates/render/src/gpu_deferred.rs:1019` (size fixed at
  `new()`), `:1266-1269` (targets sized once), `:1367-1373` (only reset
  path is toggling); `prologue/src/render.rs:541-567` (`Renderer::resize`).
- **Evidence:** (a) `GpuDeferred` has no resize or `reset_taa_history()`
  API. `Renderer::resize` recreates the pipeline fresh — history loss is
  *safe* there (new pipeline `taa_enabled=false`, `has_history=false`,
  `:1342-1346`; first frame resolves at weight 0, `:1870-1872`, and
  `render()` re-applies `self.taa` per frame, `prologue/src/render.rs:625-627`),
  but `Renderer::resize` has **zero callers** (repo grep for `.resize(` finds
  only other types; `app.rs:505` reads `client_size()` for overlays only and
  never calls it). On a real window resize the renderer and all targets stay
  at startup size — TAA stays internally coherent (jitter scale, history,
  `inv_resolution` all use the old size) but the image no longer matches the
  window (pre-existing bug, not TAA-caused). (b) Within one live pipeline,
  nothing invalidates history on camera teleport, checkpoint restart
  (`prologue/src/app.rs:440-444`), FOV/aspect jumps, or scene changes: the
  stale previous VP (`:1012-1013`) reprojects through the *old* camera for
  one frame at 90% weight. Damage is bounded by the neighbourhood clamp and
  decays (`0.9^n`), so this is a one-frame pop/ghost, not corruption.
- **Fix:** Add `pub fn reset_taa_history(&self)` (clear `has_history`, frame
  counter; optionally reset prev VP) and call it on teleport/scene/FOV
  changes; wire `Renderer::resize` from the app's `client_size()` watch so
  the recreation path is actually reachable.

> **2026-12-18:** closed - `reset_taa_history`
> (`crates/render/src/gpu_deferred.rs:3349`) is called on camera cuts
> (`camera_cut`, `:5831`; pins `:6729-6790`) and on checkpoint/save restarts
> (`60866c2`; `prologue/src/app.rs:4767`), and `Renderer::resize` is wired from
> the app (`fd064f2`; `prologue/src/app.rs:1766`) and rebuilds the deferred
> targets (pin `resize_commits_the_new_size_only_after_the_deferred_rebuild`,
> `prologue/src/render.rs:6371`; rebuild `605ad3f`).

### TAA-07 — LOW — 8-frame Halton cycle vs 0.9 EMA: biased, non-uniform accumulation

- **Where:** `crates/render/src/gpu_deferred.rs:47` (`TAA_JITTER_FRAMES=8`),
  `:50` (weight 0.9), `:2136-2139` (`taa_jitter`).
- **Evidence (computed):** Samples (frames 0–7) are
  `(0,−.167) (−.25,.167) (.25,−.389) (−.375,−.056) (.125,.278)
  (−.125,−.278) (.375,.056) (−.438,.389)` px. Mean is `(−0.055, 0)` px — a
  small systematic x-bias, never centred. Effective EMA sample count at
  weight 0.9 is `1/(1−0.9) = 10` frames > the 8-frame cycle, so in steady
  state the per-phase weights are non-uniform (0.176 … 0.084 across phases,
  a 2.1× ratio — computed by summing `0.1·0.9^age` over ages by phase). The
  residual error is an 8-frame periodic pattern (≈7.5 Hz at 60 fps) on edges,
  and the fixed weight is frame-rate dependent (ghost time-constant
  ≈160 ms at 60 fps, ≈450 ms at 20 fps).
- **Fix:** Either lengthen the pattern (16 Halton samples) with an explicit
  accumulation-count ramp (weight `n/(n+1)` for the first cycle, capped) so
  the first cycle averages uniformly, or accept and document. Revisit the
  weight if TAA-02's rejection lands, since rejection makes a higher weight
  safer.

> **2026-12-18 (waves 24/25):** resolved for the static camera - the cycle is
> now 16 Halton samples (`TAA_JITTER_FRAMES`, `crates/render/src/gpu_deferred.rs:87`),
> the weight ramps `n/(n+1)` and caps at 0.9 (`:5630-5642`; pins
> `taa_history_weight_ramps_to_the_cap` `:6526`, `taa_cycle_converges_to_the_uniform_phase_mean`
> `:6557`), and `359166e` makes the static accumulation the exact uniform cycle
> mean. `185bf24` (`gpu_deferred.rs:1290-1297`) measured the EMA phase weights
> as NOT the limiter (raising the weight to 0.95/0.98 was worse); the
> moving-camera EMA and its frame-rate-dependent weight remained at that
> date; the 2026-12-19 note below closes the weight half and names what is
> left.

> **2026-12-19:** the frame-rate-dependent half is closed - the settled
> weight is time-aware: `taa_history_weight_at`
> (`crates/render/src/gpu_deferred.rs:6073`) keeps the first cycle's exact
> `n/(n+1)` running mean and rescales the settled cap to
> `0.9^(frame_time * 60)`, used by the resolve at `:5096` with the Prologue's
> simulated frame time (`set_taa_frame_time`, `prologue/src/render.rs:2815`;
> `e41eea9`, `8e48e37`), pinned by
> `taa_history_decay_is_frame_rate_independent` (`:7482`) and
> `taa_decay_follows_simulated_time_not_presentation_rate`
> (`prologue/src/render.rs:8272`). What remains is the EMA's per-phase
> weighting while the camera moves: with the 16-sample cycle
> (`TAA_JITTER_FRAMES`, `:87`) and the 0.9 cap the phase weights span
> `0.9^15` (4.85x), bounded by
> `taa_ema_phase_weights_stay_near_the_uniform_cycle_average` (`:7916`) -
> partition of unity, jitter centring < 0.06 px and step-edge bias < 0.08
> against 0.5625 for one point sample - so the skew is bounded, not
> eliminated, and a moving camera sees it as a cycle-periodic edge residual.

> **2026-12-20:** the moving-camera weighting has been measured (`64ba77a`,
> "render: bound the moving-camera TAA phase skew and pin a moving parity
> scene"): a phase-normalised running mean was implemented and measured
> *worse* than the EMA on the moving parity scene - MAE 0.0199 against 0.0136,
> p95 0.1191 against 0.0861 - as recorded in the `# Moving-camera weighting`
> doc comment (`crates/render/src/gpu_deferred.rs:1417-1432`). The EMA stays
> the moving-camera weighting and the skew remains bounded, not eliminated,
> by `taa_ema_phase_weights_stay_near_the_uniform_cycle_average` (`:9003`;
> the 2026-12-19 note's `:7916` locator no longer resolves to it at HEAD
> `41298f9`).

### TAA-08 — LOW — RGBA16F history: EMA stall and saturation ceiling

- **Where:** `crates/render/src/gpu_deferred.rs:2994` (history targets are
  `GL_RGBA16F` via `create_target(hdr=true)`), `:1121` (lighting too).
- **Evidence:** Half-float ulp is ~9.8e-4 at 1.0 and ~7.8e-3 at 8.0. The EMA
  step is `0.1·(current−history)`; when the remaining difference is below
  ~5 ulp the step rounds back to the same half value and the history
  **stalls** at a slightly wrong colour (≤~0.5% luminance error near 1.0,
  more in bright speculars) — slow lighting changes (sunset, fading lamps)
  can lag indefinitely. Values above 65504 saturate to Inf in the target;
  as noted in TAA-01, Inf in *history* is clamped away next frame, but Inf
  in *current* writes Inf into history via the mix. Current production
  intensities are far below saturation, so this is a robustness/precision
  note, not an observed artefact.
- **Fix:** Clamp/sanitise `current` to a finite range before the resolve
  write (part of TAA-01). If HDR range ever grows, use an RGBA32F history
  with `GL_NEAREST` + manual bilinear (FP32 filtering is not core in
  GL 3.x).

> **2026-12-18 (waves 24/25):** measured, not fixed - the history is still
> RGBA16F (`create_taa_target`, `crates/render/src/gpu_deferred.rs:11049`), but
> the replay attribution (`185bf24`, `gpu_deferred.rs:1290-1292`) measured an
> f32 replay at the same 0.0124 and a per-frame round-trip error of ~1e-5, so
> half-float storage is NOT the limiter (the single-history EMA was). The
> stall/saturation robustness note remained at that date; the 2026-12-19 note
> below records the decision that keeps it.

> **2026-12-19:** by design, not open - half-float history is a recorded
> decision: the `create_taa_target` comment
> (`crates/render/src/gpu_deferred.rs:12905-12921`, `e41eea9`; function
> `:12922`) keeps both history layers RGBA16F because the replay attribution
> measured half storage as not the limiter and the EMA stall is bounded at
> `ulp / (2 * 0.9)` = 5 ulp (at most 0.49 % relative), while a 32F resolved
> layer would need a second texture and sampler in the resolve, manual
> bilinear (FP32 filtering is not core GL 3.x) and 16 more bytes per pixel.
> `taa_half_history_stall_is_bounded` (`:7530`) pins the bound: for two ramp
> slopes the stored half never drifts more than 5 ulp from the f32 history,
> and the slow ramp really stalls (>= 50 frames), so the bound is not
> vacuous. Saturation is sanitised before the write: `sanitize3`
> (`:1452-1456`) rejects non-finite values and clamps finite ones to 60000,
> on current (`:1470`), history (`:1559`) and the resolved output (`:1587`),
> so the RGBA16F target can neither poison nor saturate.

> **2026-12-20:** the decision comment cited above moved: `:12905-12921` is
> dead at HEAD `41298f9` (it now holds an unrelated `GpuMaterial` test). The
> surviving text is the `create_taa_target` doc comment at
> `crates/render/src/gpu_deferred.rs:14532-14548`, specifically `:14544-14546`
> for the second-texture/sampler, manual-bilinear and 16-bytes-per-pixel
> argument; the function itself is at `:14549`. The 2026-12-19 note's other
> `gpu_deferred.rs` locators no longer resolve either: the stall pin
> `taa_half_history_stall_is_bounded` is `:8617`, and `sanitize3` is `:1510`
> with call sites `:1526` (current), `:1533` (neighbours), `:1615` (history)
> and `:1643` (resolved output).

> **2026-12-20 (wave 28, W28-08):** re-anchored by symbol at `7899178`
> (HEAD `314990c`, whose only delta is the wave-28 triage document, so every
> code line below is identical at both). The 2026-12-20 note above was written
> at `41298f9`; its `crates/render/src/gpu_deferred.rs` locators are dead at
> this HEAD: `:12905-12921` no longer holds the decision comment (it is inside
> `instanced_gbuffer_matches_the_per_object_output`, `:12887`), and
> `:14532-14548`, `:14544-14546` and `:14549` are inside
> `supersampled_target_resolves_to_the_output_with_a_box_filter` (`:14404`) -
> `:14544-14546` is the box-filter loop and `:14549` is not
> `create_taa_target`. The decision comment is the `create_taa_target` doc
> comment at `:14805-14821` (function `:14822`); the
> second-texture/sampler, manual-bilinear and 16-bytes-per-pixel argument is at
> `:14817-14819`. `taa_half_history_stall_is_bounded` is at `:8646` (the note's
> `:8617` is dead). `sanitize3` still resolves at `:1510`, and its call sites
> still resolve: `:1526` (current), `:1533` (neighbours), `:1615` (history),
> `:1643` (resolved output).

### TAA-09 — LOW — Two full-resolution history targets allocated even when TAA is off

- **Where:** `crates/render/src/gpu_deferred.rs:1266-1284`; settings default
  off at `crates/platform/src/settings.rs:42`.
- **Evidence:** Both RGBA16F targets are created unconditionally in `new()`:
  ~33 MB at 1080p, ~132 MB at 4K, plus the resolve pass's bandwidth when on.
  TAA defaults off for parity, so the common case pays the memory for nothing.
- **Fix:** Allocate lazily on the first `set_taa_enabled(true)` (fail soft:
  stay disabled on allocation failure), and optionally free on disable.

> **2026-12-18:** closed by `488be06` - the history targets are allocated on
> the first `set_taa_enabled(true)` (`allocate_taa`,
> `crates/render/src/gpu_deferred.rs:3367`; `set_taa_enabled` `:3323`) and
> `read_taa_resolved` returns `None` until then (`:4776`).

### TAA-10 — LOW — Toggle silently does nothing on the forward/fallback path

- **Where:** `prologue/src/render.rs:574-579`, `:640` gate, `:762` forward
  branch; `prologue/src/app.rs:188`; `prologue/src/main.rs:72-73`.
- **Evidence:** `Renderer::set_taa_enabled` stores the flag even when
  `gpu_deferred` is `None`, and the forward path never reads it. If
  `GpuDeferred::new` failed at startup (`prologue/src/render.rs:490-496`) or
  the user passes `--forward`, the menu toggle and persisted `video.taa=1`
  have no visible effect and no log line beyond the original
  "GPU deferred path unavailable". The toggle *does* work end-to-end in the
  default deferred configuration (default `gpu_deferred: true`,
  `prologue/src/app.rs:78`; startup apply `app.rs:225`; menu apply
  `app.rs:420-427`) — this is a feedback/UX gap in the fallback, not a
  wiring bug.
- **Fix:** Log (or surface in the menu) when TAA is enabled without an
  active deferred pipeline; consider disabling the menu item in that state.

> **2026-12-18:** closed by `66bb2da` - `Renderer::set_taa_enabled` returns
> whether it took effect and gates on `taa_available` (deferred pipeline only),
> pinned by `taa_toggle_is_only_available_on_the_deferred_path`
> (`prologue/src/render.rs:7938`).

## Verified clean (hunted, not found)

1. **No framebuffer feedback.** `resolve_taa` writes
   `taa_framebuffers[target]` with `target = 1 − history` (`:1846-1850`)
   while sampling `taa_textures[history]` on unit 1 (`:1859`); the index
   flips only after the draw (`:1875`). On the first enabled frame the
   history texture is uninitialised (`glTexImage2D(..., null)` at creation),
   but the shader's `u_history_weight > 0.0` gate (`:568`, `:1870-1871`)
   prevents sampling it, and the stored prev VP is overwritten before any
   sampled frame.
2. **Previous-VP pairing is correct — jitter applied once, not twice, not
   zero times.** Jitter for frame *n* comes from `taa_frame` at render start
   (`:1413-1419`), is baked into the VP used for the geometry pass
   (`:1420`, `:1571-1572`), and that exact jittered VP is stored as
   `taa_prev_view_projection` at the end of the resolve (`:1877`) for the
   next frame's reprojection (`:1864-1865`). The frame counter increments
   after the draw (`:1878`). Shadow passes correctly stay unjittered
   (world-space light POVs). Toggling resets `has_history` + frame counter
   (`:1370-1371`) but not the prev VP/index — safe, because weight 0 on the
   first frame means the stale VP is never sampled.
3. **Jitter sign/scale correct for perspective and orthographic.**
   `jittered_projection` adds `ndc·w_row` per column (`:2155-2159`), i.e.
   `clip.x += ndc.x·clip.w` — a constant NDC shift at every depth for both
   projections (perspective `w` row `[0,0,−1,0]`, ortho `[0,0,0,1]` in the
   column-major layout of `crates/math/src/mat.rs:54-75`). Y sign is
   consistent between rasterisation and reprojection (both use the same
   stored VP). Unit test `:2496-2519` verifies both kinds at two depths and
   would catch a sign/scale error. (Production only ever passes perspective:
   `prologue/src/render.rs:630-635`.)
4. **Resolve correctly feeds bloom and tonemapping.** `color_source` is the
   resolved texture when TAA is active (`:1763-1769`); the bright pass reads
   it (`:1777`), bloom derives from it (`:1781-1791`), and the post pass
   reads it plus both bloom levels (`:1799-1804`). No feedback from
   bloom/post/FXAA into history (history is pre-bloom HDR). Caveat, not a
   bug: bloom of moving highlights inherits the temporal smoothing, so
   bloom tails can smear with a ghosting highlight even where the main
   image's clamp rejected it.
5. **Background / behind-camera / out-of-frustum fallbacks.** Background
   pixels (`position.a < 0.5`) bypass history entirely (`:568`) — no ghost
   where geometry was removed; `clip.w > 0` (`:570`) and UV bounds (`:572`)
   fall back to current. CPU mirror `reproject_previous` (`:2165-2178`)
   matches; test `:2547-2549` covers behind/outside.
6. **Toggle/reset semantics.** `set_taa_enabled` resets only on change
   (`:1368`), so the per-frame re-apply in `prologue/src/render.rs:625-627`
   does not wipe history every frame — verified by inspection of both
   layers. End-to-end wiring: settings default off
   (`settings.rs:42`) → startup apply (`app.rs:225`) → menu toggle
   (`menu.rs:715-719`) → dirty apply (`app.rs:426-427`) →
   `Renderer::set_taa_enabled` (`render.rs:574-579`) → `GpuDeferred`.
   Parity harness intentionally keeps it off (documented at `:1363-1366`);
   the GPU smoke test confirms the enable path produces non-black frames.
7. **Frame counter wraparound** is seamless: `wrapping_add` (`:1878`) with
   `frame % 8` (`:2137`) — 2³² is divisible by 8.

## Bottom line

The core TAA machinery — ping-pong without feedback, jittered-projection
pairing, perspective/ortho scaling, toggle reset, bloom/tonemap feeding —
is **correct by inspection and smoke-tested on GPU**. The real risks are at
the edges: **TAA-01** (NaN becomes a permanent, spreading black blotch; fix
is a small shader sanitiser), **TAA-02** (no motion/depth rejection at 90%
history weight — moving-object ghosting), **TAA-03** (unconditional FXAA
re-blurs the TAA result), **TAA-05** (forward overlays unjittered and
unaccumulated), and **TAA-04** (the parity harness and the single GPU test
cannot detect any of the above because TAA is off and there is no resolved-
texture readback). Priority order: TAA-01 sanitiser → TAA-03 FXAA gate →
TAA-04 resolved readback + a motion test → TAA-02 depth rejection.
