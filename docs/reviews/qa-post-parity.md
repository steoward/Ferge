# Adversarial QA: software post-stack parity (commit `03aae71`)

Reviewer: Muse Ember subagent (read-only). Scope: `crates/render/src/deferred.rs`
post stack vs the actual GPU shader strings and host code in
`crates/render/src/gpu_deferred.rs`. No source modified.

Evidence: `cargo test -p ow-render` → 171 passed, 0 failed, 4 ignored.
All shipped post tests pass — the findings below are in cases they cannot see
(non-power-of-two sizes, odd sizes, alpha-0 background, non-finite HDR).

**Verdict:** the stack is formula-faithful for finite, non-negative HDR at
power-of-two sizes with alpha = 1 everywhere. It is *not* GPU-equivalent at
common non-power-of-two resolutions (720p/1080p included), at several odd
sizes, on alpha-0 background pixels, or for negative/∞ HDR. The "remaining
known divergences" doc comment (`deferred.rs:1628-1633`) is accurate as far as
it goes but incomplete.

---

## Findings

### F1 — HIGH — Bright pass samples the wrong texel at many even resolutions (float tie-break)

- `crates/render/src/deferred.rs:2485-2488` (`nearest_texel`), `:2516-2520` (bright pass), also `:1672-1678` (composite)
- GPU: `BRIGHT_FRAGMENT` `gpu_deferred.rs:687` samples the `GL_NEAREST` HDR texture
  (`GL_NEAREST`, `:4791-4792`) at the half-res fragment centre. For even W the
  exact sample coordinate is `u*W = 2x+1`, an integer — a texel boundary that
  `floor()` assigns to texel `2x+1` (the odd texel). The software docs/tests rely
  on exactly this (`deferred.rs:2493-2497`, test `:3138-3160` asserts `hdr(2x+1,2y+1)`).

- Evidence: `nearest_texel` computes `((x+0.5)/dst)` in f32, then multiplies by
  the source size and truncates. The division+multiplication round-trip lands
  *below* the integer for many sizes, flipping the sample to the even texel.
  Verified with IEEE-754 f32 arithmetic (same ops as the Rust code):
  - W=82, x=0: `(0.5/41)*82 = 0.99999994` → texel **0**, intended **1**.
  - H=720, y=56: `(56.5/360)*720 = 112.99999` → **112**, intended **113**.
  - Counts of wrong columns/rows: 720p → 20, 1080p → 10, 1920 → 13, 1366 → 42.
  - Power-of-two sizes (1280, 2560, and the tests' 8/64) are exact in binary
    floating point, so every shipped test passes while real resolutions break.
  Effect: for those columns/rows the bright pass reads the neighbour texel, so
  a bright spot on the intended odd texel vanishes from bloom, or the wrong
  pixel's energy blooms. Bloom-only impact (base image untouched).
- Fix: compute texel indices in integer arithmetic from the destination index,
  e.g. `sx = ((2*x+1) as u64 * width as u64) / (2*dst_width as u64)` (floor of
  the exact rational), for both bright pass and composite. Add a ramp test at
  82×720 asserting the odd-texel mapping the current tests assert only at 8×8.

### F2 — MEDIUM — Quarter downsample diverges from the GPU at odd sizes (and <4 px)

- `crates/render/src/deferred.rs:2547-2562` vs `gpu_deferred.rs:2331-2334` (uniform) and `:700-704` (shader)
- Evidence: the GPU sets `u_texel = (2.0/width, 2.0/height)` — derived from the
  *full* resolution, not the truncated half texture (`width/2`, `:1762-1763`).
  The software instead centres taps in source-texel units via
  `(y+0.5)/dst_h * src_h ± 0.5` (`:2547-2554`), i.e. an offset of `0.5/src_h`.
  These coincide only when `src_h = height/2` exactly. Concrete mismatches
  (NEAREST `floor(uv*src)`):
  - W=7 (half=3, quarter=1): GPU taps both land in texel 1 (uv 0.357/0.643 ×3 →
    1, 1) so the quarter pixel averages texel 1 four times; software taps
    texels 1 and 2 (`centre 1.5 ± 0.5`). Different quarter values.
  - W=15 (half=7, quarter=3), x=1: GPU taps → texels 3,3; software → 3,4.
  Odd widths like 7×7 or 15×15 are plausible render-target sizes; even-but-not-
  divisible-by-4 sizes (6, 10) happen to agree.
  Related tiny-size case: for width or height < 4 the GPU quarter viewport is
  `width/4 = 0` (`:2325-2326`), so the quarter texture is never drawn; the
  software always computes its 1×1 mip. For < 2 the half viewport is 0 too
  (`:2316-2317`). Software behaviour is saner, but it is not parity.
- Fix: either align the software to the GPU's actual tap positions
  (`uv ± 0.5*u_texel` with `u_texel = 2/full_size`, then NEAREST floor), or
  preferably fix the GPU uniform to `1.0/bloom_half_size` and clamp viewports
  to ≥1, then add odd-size (7, 15) downsample tests. Pick one definition of
  parity and test it; today the test oracle (`:3035-3045`) transcribes the
  *software* centre formula, so it cannot catch this.

### F3 — MEDIUM — Alpha is destroyed at tone mapping; bloom/FXAA then bleed onto background

- `crates/render/src/deferred.rs:1724` (`pixel.w = 1.0` in tone mapping), `:2617` (`to_ldr` forces alpha 1), also `:1708` (CA)
- GPU: lighting alpha is 0 on background, 1 on geometry (`gpu_deferred.rs:464`,
  `:537`) — the software lighting pass matches this (`deferred.rs:1459` clear to
  `Vec4::ZERO`, skip at `:1610-1613`, alpha 1 at `:1597`). `POST_FRAGMENT`
  preserves it: `float alpha = texture(u_hdr, v_uv).a; … vec4(color, alpha)`
  (`gpu_deferred.rs:652-655`), and FXAA preserves centre alpha (`:724`).
  The final GPU draw enables `SRC_ALPHA` blending (`:2369-2370`), so alpha-0
  background pixels — including any bloom/FXAA colour composited into them —
  are discarded over the cleared default framebuffer.
- Evidence: the software tone-map stage overwrites alpha with 1.0 *before*
  FXAA, and `to_ldr` forces 1.0 again. RGB consequence, not just `w`:
  a background pixel next to a bright object gets bloom rgb added
  (`:1683-1688`; the composite test itself asserts bleed into the neighbour at
  `:3231-3233`) and now *displays* a halo over the background, whereas the GPU
  display clips the halo at the silhouette. The doc comment (`:1631-1633`)
  calls this only "software presentation is opaque", understating the visible
  effect. No shipped test uses alpha-0 input (fixtures are alpha=1:
  `:3201`, `:3323`), and the benchmark parity mask excludes `depth >= 1.0`
  pixels, so this is invisible to current checks.
- Fix: preserve alpha through tone mapping (delete `:1724`), and make the
  presentation step explicit — either keep alpha in `final_target`, or blend
  `rgb * alpha` over black to mirror the GPU's `SRC_ALPHA` draw — and document
  the choice. Add a test: alpha-0 pixel beside a bright HDR texel through
  Bloom+ToneMapping+FXAA.

### F4 — LOW — Non-finite/negative HDR handling is internally inconsistent and undocumented at the top level

- `crates/render/src/deferred.rs:2472-2480` (`tonemap_gpu`), `:2521-2527` (bright), `:2588-2600` (FXAA), `:2616` (`to_ldr`)
- Evidence:
  - `+∞` **without** bloom: `tonemap_gpu` returns 1.0 (`:2476`) → white.
    `+∞` **with** bloom (the default): luma = ∞ > 1, factor `(∞-1)/∞` = NaN,
    bright pixel becomes all-NaN (`:2522-2523`), composite poisons the 4×4
    block, tone map maps NaN → 0 (`:2473-2476`) → black. Same input pixel,
    white or black depending on an unrelated toggle. (On the GPU, ∞/∞ = NaN
    in `POST_FRAGMENT` (`gpu_deferred.rs:653`) → NaN → RGBA8 conversion is
    undefined, so neither outcome is "the GPU result"; the inconsistency is
    the software's own.)
  - Negative HDR below −1: software clamps to 0 first (`:2478`). GPU computes
    `color/(color+1)` first (`gpu_deferred.rs:653`): for x=−2 the ratio is
    2.0, `pow` is defined, and the RGBA8 store clamps to white. For
    −1 < x < 0 the GPU `pow(negative)` is undefined. Software behaviour is a
    defensible sanitisation, but it is not in the remaining-divergences list.
  - FXAA with a NaN neighbour: Rust `f32::min/max` ignore NaN (`:2588-2589`),
    so the NaN is dropped for the trigger test but present in the average
    (`:2593-2598`), yielding NaN → black via `to_ldr`. GLSL `min/max` with NaN
    is undefined. Deterministic, but accidental.
  - The test oracle disagrees with the code it oracles: `gpu_post_reference`
    tone-maps with `x.max(0.0)` then `powf` (`:3068-3069`), which maps +∞ to
    NaN→0, while `tonemap_gpu(+∞) = 1` is asserted at `:3246`. No full-chain
    non-finite test exists to surface this.
- Fix: pick one policy (e.g. sanitise HDR once at post entry: NaN→0,
  ±∞→clamp to a large finite value, negative→0) and apply it before bloom so
  every stage sees the same values; document it in the `render_post` divergence
  list; align the oracle and add full-chain ∞/NaN/negative tests.

### F5 — LOW — Documented divergences are incomplete: RGBA16F stage, effect gating, TAA

- `crates/render/src/deferred.rs:1628-1633` (doc), `:1656/:1715/:1730` (gating)
- Evidence:
  - The doc lists only RGBA8-before-FXAA. The GPU also stores lighting and
    both bloom mips in RGBA16F (`gpu_deferred.rs:1623`, `:1762-1765` via
    `create_target` `:4766`); the software keeps f32 throughout. Half
    quantization can flip the bright threshold near luma = 1, and HDR values
    above 65504 become ∞ in the GPU texture but stay finite (→ ~white) in the
    software.
  - The GPU always runs bloom + tone map, and FXAA unless TAA replaces it
    (`gpu_deferred.rs:2315-2391`, `:2371`). The software gates each stage on
    the effects list (`:1656`, `:1715`, `:1730`); defaults match
    (`pass.rs:442-446`), but with ToneMapping removed the software FXAA
    threshold runs on unbounded HDR (e.g. neighbours 10 vs 11: range 1 > 0.12
    → blur; GPU tone-mapped range ≈ 0.004 → no blur). With TAA on, the GPU
    bloom/post sample a *linear*-filtered resolved texture and FXAA becomes a
    copy (`:2307-2313`, `:2379-2385`, `:4743-4744`); the software has no TAA
    path. `build_bloom`'s doc (`:2495-2496`) scopes the NEAREST claim to
    "TAA off", but the `render_post` divergence list does not.
  - Minor accuracy point: `to_ldr`'s doc claims ≤ ½-step deviation from the
    GPU (`:2611-2613`). With FXAA on, the GPU quantizes twice (RGBA8 LDR,
    then the default framebuffer), so the bound vs the final GPU byte is a
    full step, not half.
- Fix: extend the `render_post` doc to list RGBA16F storage, effect-gating/
  TAA-off scope, and the non-finite policy (F4); correct the half-step claim.

### F6 — MEDIUM (test quality) — The parity oracle is a transcription of the implementation, at power-of-two sizes only

- `crates/render/src/deferred.rs:2994-3106` (`gpu_post_reference`), tests at `:3109-3352`
- Evidence: the oracle reuses the implementation's float `nearest` (`:3006-3008`,
  same as `nearest_texel`), its centre-based downsample (`:3035-3045`, see F2),
  and its FXAA indexing. Every fixture is 8×8 or 64×64 (exact binary ratios —
  F1/F2 invisible), finite, non-negative, alpha=1 (F3/F4 invisible), and the
  composite/quarter tests assert rgb only (`:3187-3189`, `:3224-3226`).
  `cargo test -p ow-render` passes (171/171 non-ignored) precisely because
  these cases are absent.
- Fix: derive the oracle from the *shader text* (exact rational texel mapping,
  GPU `u_texel` uniform, alpha propagation, `tonemap_gpu` non-finite policy),
  and add the sizes/inputs in F1–F4 as regression tests.

---

## Verified correct (stage-by-stage vs GPU shaders)

- **Bright pass** (`deferred.rs:2521-2527` vs `gpu_deferred.rs:688-690`):
  luma coefficients 0.2126/0.7152/0.0722, strict `luma > 1.0`, factor
  `(luma-1)/luma`, alpha 1. NaN luma → black in both (comparison false).
- **Downsample** (`:2550-2562` vs `:700-705`): four taps at ±0.5 texel,
  ×0.25, same summation order; alpha averages four 1.0s → 1.0, matching
  `vec4(color, 1.0)`. Exact 2×2 box for even sizes (F2 covers odd).
- **Composite** (`:1683-1688` vs `:649-651`): `hdr + 0.6*half + 0.6*quarter`,
  rgb only (alpha untouched at this stage), NEAREST block replication — not
  bilinear — matching the NEAREST textures (`gpu_deferred.rs:4791-4792`).
  Bloom *energy* is deliberately not conserved (point-sampled bright pass
  discards ¾ of texels; DC gain 1.2× bright colour) — in both implementations.
- **Tone map** (`:2479` vs `:653-654`): `x/(1+x)` then `pow(…, 1/2.2)` per
  channel, exact for finite x ≥ 0 up to libm-vs-GPU `pow` ulps (absorbed by
  RGBA8 in practice).
- **FXAA** (`:2570-2605` vs `:716-727`): the GPU kernel has **no direction
  estimation** — it is a symmetric 5-tap cross average gated by the
  *neighbours-only* luma range (`:721-722` ↔ `:2588-2589`, centre excluded,
  strict `> 0.12` at `:723` ↔ `:2590`), outputting average rgb with centre
  alpha (`:724` ↔ `:2600`). Up/down naming cannot diverge because the kernel
  is symmetric in y. Border replication matches: index clamping
  (`:2582-2585`) ≡ `GL_CLAMP_TO_EDGE` (`gpu_deferred.rs:4793-4794`) with
  one-texel offsets (`:2375-2378`), including corner duplication and the
  1-pixel-wide no-blur case.
- **Mip sizes** (`:451-456` vs `gpu_deferred.rs:1762-1765`): truncating
  halving `width/2`, `width/4` (with ≥1 clamp; GPU <4 viewport caveat is F2).
- **Final clamp** (`:2615-2618`): finite values clamp to [0,1] as RGBA8
  storage does; non-finite → 0 is documented locally (`:2607-2613`).

## Suggested regression tests

1. Bright-pass ramp at 82×720 (and 720×1080): assert odd-texel sampling everywhere.
2. Downsample at 7×7 and 15×15 against the GPU-uniform tap formula (or the
   fixed GPU formula, once F2's direction is chosen).
3. Alpha-0 background pixel adjacent to a bright texel through the full
   default chain: assert final rgb/alpha per the F3 decision.
4. Full-chain +∞ / NaN / −2 HDR pixels with Bloom on and off: assert the F4 policy.
