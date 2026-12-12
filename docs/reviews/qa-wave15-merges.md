# QA wave-15 merges review — `e2d6e63..f5608c3`

Read-only review of every source commit in `git log --oneline e2d6e63..HEAD`
(HEAD `f5608c3`), using `git show <hash>` per commit. Docs-only `78d3b2a`
and `f8a9a5f` were skipped per tasking. Only this report file was written;
no source, test or config files were modified. (`git status` at review
start showed one pre-existing untracked file, `docs/reviews/qa-wave14-merges.md`,
which is not this review's file and was not touched.)

One tasking discrepancy: two named deep-dives (`9567bf7`, `0a599f6`,
`1500435`, `f5608c3`) are in `e2d6e63..HEAD`, but `686ed19` is **not** — it is
an ancestor of `e2d6e63` (22:27, before the wave-14 base at 00:08) and the
range commits do not touch its two files. It is deep-dived at HEAD code
below as requested, but it is not a wave-15 commit and its verdict does not
add a range commit.

Method: per-commit diff inspection at HEAD line numbers, caller greps for
behavior-change impact, and targeted test filters only (no workspace-wide
build):

| Targeted run | Result (from `test result:` line) |
|---|---|
| `cargo test -p ow-math --lib` | 69 passed |
| `cargo test -p ow-physics --lib -- gjk collider cloth raycast` | 60 passed |
| `cargo test -p ow-asset --lib -- loader:: texture:: vfs:: json:: glb::` | 68 passed |
| `cargo test -p ow-asset --lib -- rage:: gta::` | 112 passed |
| `cargo test -p ow-render --lib -- shadow_map pass:: camera:: shared_edge tiny_edge` | 52 passed |
| `cargo test -p ow-render --lib -- mesh:: particles:: material::` | 48 passed |
| `cargo test -p ow-core --lib` | 52 passed |
| `cargo test -p ow-ecs --lib` | 43 passed |
| `cargo test -p ow-input --lib` | 93 passed |
| `cargo test -p ow-memory --lib` | 34 passed |
| `cargo test -p ow-audio --lib` | 141 passed |
| `cargo test -p ow-platform --lib` | 115 passed (incl. the Windows `sync_directory` test, F-verdict below) |
| `cargo test -p ow-animation --lib -- state_machine` | 34 passed |
| `cargo test -p ow-net --lib` | 177 passed |
| `cargo test -p ferge-prologue --lib -- skinned persisted replay` | 36 passed |

(PowerShell reported exit code 1 on each piped run; every run printed
`test result: ok` with 0 failed, quoted above.)

## Counts by severity

- **High: 0**
- **Medium: 2** (F1, F2)
- **Low: 7** (F3–F9)

Top 3: **F1** (mirrored-UV bitangent handedness discarded in the rewritten
tangent finalizer), **F2** (orthographic shadow fitting fixed on the
`ShadowPass` cache path but not the deferred frame it executes through),
**F4** (buffer-0-with-`uri` documents now fail whole-load instead of
degrading per-accessor).

External / unverifiable here (labeled, not counted as failures of the
commits): impact of the three intentional public-API breaks on out-of-tree
callers — `KeyExchange::forget_secret` becoming required outside
`cfg(test)` (`055b8e3`), the `Transform::compose`/`Mul` order flip
(`9567bf7`, see deep-dive: every in-tree caller already used parent-first
semantics and is green), and the buffer-0 bound change (F4, in-tree
callers are `load_glb`-only and green). No live-GL behaviour is exercised:
every wave-15 render change reviewed here is CPU-side math (camera,
materials, tangents, particles, shadow fitting), and its tests are CPU
tests. The wave-14 F7 residual (generic `Session::client_with_trust`
callable on the `SecureSession` alias with `TrustPolicy::Ephemeral`) is
now explicitly documented as a non-guarantee in `crates/net/src/secure.rs`
by `055b8e3`; it was counted in wave-14 and is not re-counted here.

## Findings

### F1 — Medium — `5628d3b`: tangent finalizer discards the accumulated bitangent, flipping V on mirrored UV charts

- `crates/render/src/mesh.rs:276-296` accumulates a correctly signed
  tangent *and bitangent* per triangle (`det` may be negative);
  `:332-341` then throws the bitangent away and always stores
  `b = n.cross(t)`.
- Concrete failing input: triangle `(0,0,0),(1,0,0),(0,1,0)` (normal `+Z`)
  with mirrored UVs `uv0=(0,0), uv1=(0,1), uv2=(1,0)` (`det = -1`). The
  accumulated directions are `t = +Y` (+U) and `b = +X` (+V), both right.
  The finalizer stores `t = +Y` but `b = Z×Y = -X` — exactly backwards.
  Orthonormal, but wrong-handed: any normal-map/wrinkle sampling through
  the vertex TBN (`v.tangent`/`v.bitangent`) runs V backwards on mirrored
  charts. Mirrored UV islands are the standard way symmetric vehicle/body
  panels share texture space, so this is reachable on real content, not
  only synthetic triangles. The pre-commit code had the same
  `n.cross(t)` line, but this commit rewrote the whole finalizer to
  guarantee a correct basis and still ignores the scratch buffer whose
  only purpose is carrying that sign.
- Minimal fix: orthogonalize the accumulated bitangent like the tangent
  (finite-check, project out `n` and `t`, normalize; fall back to
  `n.cross(t)` signed by `dot(n.cross(t), accumulated_bitangent)` when the
  accumulated one is degenerate). Add the mirrored-UV triangle above as a
  regression test asserting `bitangent ≈ +X`.

### F2 — Medium — `1500435`: orthographic fitting is split-brain — `ShadowPass` cache fits prisms, the deferred frame it executes still fits needles

- `crates/render/src/pass.rs:223-242`: `update_from_camera` now branches
  on `CameraType::Orthographic` and fits with
  `fit_cascades_orthographic` from the camera's `ortho_*` bounds.
- `crates/render/src/deferred.rs:729-751`: `fit_cascades_for` — used by
  `DeferredFrame::update_cascades` (`:987`, documented as "the software
  counterpart of `ShadowPass::update_from_camera`") and by
  `render_shadows` for camera 0 (`:1019-1032`) — always builds
  `CascadeParams::from_camera` and calls the perspective `fit_cascades`.
  `ShadowPass::execute` (`pass.rs:292-301`) renders through exactly that
  frame path.
- Concrete evidence: the commit's own test camera
  (`Camera::new_orthographic(pos, -40, 40, -10, 10, 0.1, 100)`,
  `pass.rs` test `orthographic_camera_uses_its_rectangular_slices`)
  asserts the perspective fit radius is `< 0.5 ×` the ortho radius — i.e.
  an orthographic camera rendered via the pass/software frame gets a
  needle-cone shadow volume (`fov_y = 0` clamped to `0.001` rad in
  `frustum_slice_corners`, `shadow_map.rs:375-379`) while
  `pass.cascades()` reports a correct rectangular fit. Before this commit
  both paths were wrong the same way; now they disagree, so a caller
  trusting either one is misled. Latent for the prologue (perspective
  cameras, manual `update_cascades`), live for any orthographic user of
  the generic pass + software deferred renderer.
- Minimal fix: branch in `fit_cascades_for` on
  `camera.camera_type == CameraType::Orthographic` and call
  `fit_cascades_orthographic` with the camera's bounds, mirroring
  `pass.rs:225-241`; add a parity test (`DeferredFrame::update_cascades`
  vs `ShadowPass::update_from_camera` on an ortho camera).

### F3 — Low — `9567bf7`: convex-form `Vec3::lerp` overflows on extrapolation with equal huge endpoints

- `crates/math/src/vec.rs:137-143`: `*self * (1.0 - t) + *other * t`
  (also used for `Transform` scale/position via `transform.rs:132-138`).
  The in-range fix is correct (opposite huge endpoints at `t ∈ [0,1]`
  stay finite, pinned by the new test), but `lerp` does not clamp `t`.
- Concrete failing input: `a = b = Vec3::new(3e38, 0.0, 0.0)`, `t = 2.0`
  → `a·(-1) + b·2 = -3e38 + inf = inf`. The old form returned `a`
  (`a + (b-a)·2`). `t = -1.0` fails symmetrically (`inf - 3e38`). Only
  `t ∉ [0,1]` with near-max magnitudes is affected; additive/overshoot
  blending is the plausible caller shape.
- Minimal fix: compute per component in `f64`
  (`a·(1-t) + b·t` in f64, clamped to `±f32::MAX` on narrowing), which is
  exact for both the opposite-huge midpoint and the equal-endpoint
  extrapolation, or special-case `t == 0`/`t == 1` and equal components.

### F4 — Low — `0a599f6`: a `uri` buffer 0 now fails the whole load where buffer ≥1 (and the old code) degrade per-accessor

- `crates/asset/src/loader.rs:506-520`: `available` is now `binary_len`
  for `view.buffer == 0` unconditionally. Before this commit it was
  `binary_len` only when `buffer.uri.is_none()`, else the declared
  `byte_length`.
- Concrete evidence: `.gltf` with
  `buffers:[{"byteLength":100,"uri":"data.bin"}]` and any view
  `0..12`, loaded via `load_gltf_from_bytes(json, vec![])`: previously
  `Ok` (declared bound; accessors return `None` because the loader never
  fetched the URI — the documented design at `loader.rs:10-13`), now
  `Err(InvalidValue{member:"bufferViews"})` for the entire document. The
  same document with the external buffer at index 1 still loads fine and
  degrades per-accessor (`accessor_layout` returns `None`,
  `loader.rs:705-707`), so index 0 is now the only buffer that can veto a
  load. Structure-only parsing of external-buffer `.gltf` (no caller in
  tree does this today — all in-tree loads are `load_glb` — but it is the
  API's stated mode) is the regression.
- Minimal fix: when buffer 0 declares a `uri` *and* the supplied payload
  is empty, keep the old declared-length bound (accessors then return
  `None` via the existing `bytes.get` checks); when the caller supplied
  bytes, bound by them as the new test intends. At minimum, document the
  break on `load_gltf_from_bytes` as a load-time rejection, not only as
  "backing store" prose (`loader.rs:99-101`).

### F5 — Low — `f5608c3`: EPA cannot seed a flat Minkowski difference; `collide` returns `None` for overlapping coplanar hulls

- `crates/physics/src/gjk.rs:663-699` (`Polytope::from_vertices` returns
  `None` on zero volume), `:887-918` (rebuild takes the first 4 distinct
  spread supports), `:931` (`epa_penetration` propagates `None`), and
  `:1252-1256` (`collide` maps that to `None`, indistinguishable from
  separated).
- Concrete failing input: two coplanar square `ConvexHull`s in the
  `z = 0` plane overlapping with area. GJK correctly reports
  `Intersecting` (origin inside the 2D Minkowski polygon), but every
  spread support point lies in `z = 0`, the first-four distinct seed is
  coplanar, `volume == 0.0`, seed build fails, and the contact is lost —
  bodies interpenetrate with no solver impulse. The penetration depth
  here is legitimately `0` along the plane normal, so a contact exists
  to report. Latent: no in-tree caller builds flat hulls (only
  `unit_cube`, grep), which is why this is Low.
- Minimal fix: in `build_seed_polytope`, if the sampled supports are
  coplanar (or `< 4` distinct 3D points), synthesize the flat contact
  directly — normal = normalized cross of the two longest sampled edges,
  depth `0`, witnesses from the closest sampled supports — instead of
  returning `None`.

### F6 — Low — `d43bfe8`: `rebind_action` to the already-sole key still manufactures a fresh press edge

- `crates/input/src/action.rs:596-607`: `rebind_action` always
  `clear_action` + `bind(...)`, and `bind` unconditionally sets
  `fresh = true` (`:401-402`). This commit fixed exactly that defect in
  `rebind` (`:551-566`, guarded by `removed`) but not in its sibling: an
  action bound only to `Space`, polled while held (`fresh` consumed),
  then `rebind_action(action, Space)` (e.g. a capture UI confirming the
  same key) reports a brand-new press next poll.
- Minimal fix: early-return `Ok(())` in `rebind_action` when
  `keys_for_action(action) == [new_key]` (preserving the existing binding
  and its consumed `fresh`), mirroring the `rebind` guard; add the
  analog of `unchanged_rebind_does_not_rearm_the_target_binding`.

### F7 — Low — `b625d17`: cloth solver still poisons on a NaN stiffness

- `crates/physics/src/cloth.rs:146-167` bakes `config.stiffness`
  (×0.6/×0.3) into constraints at construction;
  `solve_distance` (`:405`) multiplies by
  `c.stiffness.clamp(0.0, 1.0)`, and `f32::clamp` passes NaN through (the
  commit's own rope test relies on that). `:410-412` then writes NaN
  offsets into both particles — one `ClothConfig { stiffness: f32::NAN }`
  (or a NaN written via the public `config_mut()`) permanently NaNs the
  sheet, despite this commit sanitizing gravity/wind/damping/dt/
  colliders/radius in the same file.
- Minimal fix: sanitize stiffness once in `Cloth::new` (finite →
  clamp `0..1`, else the `0.9` default) and treat non-finite stiffness
  as `0.0` in `solve_distance` (defense for hand-built constraints);
  extend `non_finite_forces_and_damping_do_not_poison` with a NaN
  stiffness case.

### F8 — Low — `f5608c3`: segment closest-point still returns an endpoint for spans ≥ ~1e19 (gjk copy) / ≥ ~3.4e38 endpoint opposition (collider copy)

- `crates/physics/src/gjk.rs:445-453`: `denom = ab.length_squared()` in
  `f32` overflows to `inf` for `|ab| ≳ 1.8e19`, so it returns `a`
  regardless of the true interior closest point. This feeds
  `reduce_simplex`'s segment subsets (`:527`), so GJK distances for
  shapes spanning that range are computed against a wrong-endpoint
  simplex.
- `crates/physics/src/collider.rs:153-172` (rewritten in this commit to
  f64): the parameter math is f64, but `ab = point_b - point_a` and
  `point - point_a` are still subtracted in `f32` first (`:153,:165-167`),
  so endpoints at `±2e38` overflow `ab` to `inf`, `denom` is non-finite,
  and the midpoint's closest point is reported as `point_a`. The new
  test uses `±1e20`, which passes the collider copy (f32 subtraction
  `2e20` is finite, f64 square is fine) but already fails the gjk copy.
- Minimal fix: one shared helper subtracting in f64 from the endpoints
  (`(b as f64) - (a as f64)`) in both places; add the `±1e20` case to
  the gjk segment path. Absurd coordinates only — Low.

### F9 — Low — `a00e631`: `resolve_any` misresolves graphics pointers above a 256 MiB image (new call sites inherit it)

- `crates/asset/src/rage.rs:227-229` tries system first;
  `RAGE_SYSTEM_BASE = 0x5000_0000`, `RAGE_GRAPHICS_BASE = 0x6000_0000`
  (`:59,:62`), and `resolve` only checks `offset < image.len()`
  (`:246-248`). A graphics pointer `0x6000_0200` read as system gives
  offset `0x1000_0200`, which is rejected only because
  `MAX_RESOURCE_IMAGE_SIZE` is exactly 256 MiB (`:78`). With the public
  `decode_with_limit(.., >256MiB)` (`:189-194`) such an image exists and
  the graphics pointer silently resolves 256 MiB too deep.
  `a00e631` extends `resolve_any` to six more pointer fields (shader
  group `1911,1932`, LOD `1980,1990,2007,2017`) that now depend on the
  cap invariant, which `resolve_any` itself does not state.
- Minimal fix: classify by segment before resolving —
  `pointer >= RAGE_GRAPHICS_BASE` → graphics first, else system — and
  note the segment-window assumption in the doc comment.

## Deep-dives (the five named commits)

### `9567bf7` transform compose order — correct

`Quat` multiplication applies the right operand first
(`quat.rs` test `multiplication_composes_in_application_order`), `Mat4`
multiplication is the standard column-major `self * other` (applies
`other` first, `mat.rs:303-318`), and the old `compose` was internally
inconsistent: its translation already ran the child position through the
*parent* (`self`) rotation/scale, while the rotation concatenated
`child * parent`. The fix (`transform.rs:60`, `self * child`) aligns
rotation with position and with `parent.to_mat4() * child.to_mat4()`
for uniform parent scale (the non-uniform shear limitation is now
documented at `:37-45` and was already documented by the GTA caller).
Caller audit: `parent.compose(&local)` in
`crates/asset/src/gta.rs:1478` (bone world chain) and
`out[parent] * *local` in `crates/animation/src/skeleton.rs:239`
(forward kinematics) both already meant parent-first — the fix repairs
their rotations; no caller compensated for the old order. `inverse`'s
representable-reciprocal change and the scale-safe `clamp_length` are
also sound (F3 is the only residual, in `lerp` extrapolation).

### `0a599f6` byteStride decoding — deinterleave math correct, bound contract changed

`AccessorLayout::component_offset` (`loader.rs:680-693`) correctly
composes element stride, padded column stride, and row offset; the
validator's span check (`(count-1)*stride + element_size ≤ view`,
`:546-600`) matches the decoder, truncated interleaves return `None`
rather than partial data, and stride `< element_size` / non-multiple of
component size is rejected consistently in both paths. Matrix columns
pad to 4 bytes (`model.rs` `checked_column_layout`), which is a no-op
for the f32 MAT4 skinning data actually decoded in-tree. Residuals:
F4 (buffer-0 bound), plus one uncounted minor — `accessor_bytes`
returns `None` for a count-1 interleaved accessor whose single element
is in fact contiguous (`loader.rs:738-740`); no in-tree caller uses
`accessor_bytes` outside tests, and the typed readers are unaffected.

### `686ed19` edge-epsilon scaling — holds (pre-range commit, code unchanged at HEAD)

Tolerance `1e-5 + 4·ε·(|term_a|+|term_b|)` (`deferred.rs:2369-2371`,
`rasterizer.rs:1476-1478` at HEAD) bounds the evaluation error: each
product carries ≤ ~1.5 ulp of relative error (two rounded differences
and the multiplication), so the difference is off by ≲ 2 ulp of
`|term_a|+|term_b|` — half the 4-ulp slack. For a shared edge, the
owner's computed `w ∈ [-err, +err] ⊆ [-eps, …]` always passes
`w >= -eps`, and the non-owner's `w ≤ err ≤ eps` always fails
`w > eps`: exactly one owner, which is what the wave-6/wave-10
counterexample tests pin (all passing above). The rasterizer's
interval narrowing stays a superset of the per-pixel test: its `eps`
uses `q_max` over the current (only shrinking) column interval with a
`+1` guard, and the extra `margin` (≥3 ulp of the same magnitudes,
`rasterizer.rs:1148-1164`) covers the f32-vs-f64 evaluation gap between
the solve and the incremental per-pixel computation. No defect found;
the only limit is at absurd coordinates (~1e19 px) where the products
themselves overflow f32 — the same regime as F8, not a realistic
viewport.

### `1500435` shadow split bounds — finite, except F2

The bounded-extent clamps (`shadow_map.rs:471-477` et al.), the
texel-snap overflow guard (both-axes-or-neither — losing one axis of
snapping only loses stabilization, not correctness), the
`far ≤ near` next-representable fallback (`:653-657`, `near` is provably
positive and ≤ ~2e30 here so `to_bits()+1` cannot wrap to a negative),
f64 bounding-sphere accumulation, and the exact-count changes
(`ShadowPass` 0→1 matching the deferred frame's `sanitized_cascade_count`
and the GPU's `>= 2` activation rule) all check out; the extreme-input
tests pass. The one real defect is F2: the orthographic branch was
added only to `ShadowPass::update_from_camera`, not to the deferred
frame's `fit_cascades_for` that `ShadowPass::execute` renders through.

### `f5608c3` GJK/EPA rewrite — core sound, two degenerate residuals

The subset-enumeration `reduce_simplex` (`gjk.rs:507-555`) replaces the
error-prone Voronoi case analysis with exhaustive closest-point checks
over all 15 sub-simplices — the tie-break (prefer strictly closer, then
smaller subset) keeps the minimal simplex, and the termination test
(`p·(-v) ≤ -|v|²·0.999`, `:593`) is the correct supporting-plane
condition with a stated 0.1% slack. EPA's winding fix is verified on a
reference tetrahedron: `from_vertices` reorients by signed volume
(`:673-696`) and the flipped face table is outward-wound; `expand`'s
`(to, new, from)` stitching traverses each boundary edge opposite the
surviving neighbour. `box_box_contact`'s push formula is exact:
`min(max_a-min_b, max_b-min_a)` per axis is the true exit distance even
under containment, its minimizer matches the centre-order sign
(`max_a-min_b < max_b-min_a ⟺ ca < cb`), so the chosen normal is the
achieving direction (F-verdict in deep-dive notes; the containment test
pins 2.5 and 0.914989). Randomized sphere/capsule oracles and the
near-concentric EPA case pass. Residuals are F5 (flat seed) and F8
(segment overflow) — both degenerate-input edges of the rewrite, not
mainline paths.

## Per-commit verdicts

| Commit | Verdict |
|---|---|
| `f5608c3` GJK/EPA | F5, F8. Rewrite verified (above); flat-seed and huge-segment edges remain. |
| `1500435` shadow fitting | F2. Bounded math + exact counts verified; ortho branch missing on deferred path. |
| `f1598d4` math inverse/look-at/quat | **Clean.** `look_at` fallbacks give an orthonormal basis for `eye==target` and parallel `up` (the alternative axis is provably non-parallel given the `0.9` test); cofactor fallback is certification-gated downstream; slerp's f64 dot removes the `inf-inf` NaN and `acos` is only reached with a cast dot ≤ 0.9995 (a `+inf` dot takes the nlerp path, which `normalize` rescales). |
| `49e1e09` render finite projection | **Clean.** Zero-width viewport now also falls back to aspect 1; pose sanitization runs through `direction_or`/`view_basis`; `world_to_screen`/`screen_to_world` reject non-finite results (not just `w == 0`). Interacts soundly with `f1598d4`'s `look_at` at extreme-but-finite eyes. |
| `5b39f22` audio pan/raw fields | **Clean.** `is_audible` now derives from `get_effective_volume` (no `+inf`-audible/silent disagreement), pan gains clamp the `cos(π/2)` negative, `effective_low_pass_hz` sanitizes the public field at the consumer. |
| `234318e` asset texture/VFS | **Clean.** Saturating rect/text ends, i64/i128 circle geometry bounded by the texture, BMP final-row-without-padding (zero-height is rejected at `texture.rs:350` before the `height-1` arithmetic), VFS ADS/trailing-dot/space/DOS-device rejection with ordinary names unaffected. |
| `b625d17` physics ray/cloth inputs | F7. dt clamping (count *and* delta), velocity-into-surface cancellation, NaN-tolerant hit sorting all verified; NaN stiffness still poisons via the solver clamp. |
| `0a599f6` byteStride decoding | F4. Deinterleave/validation math verified (deep-dive); buffer-0 bound contract changed. |
| `5628d3b` particles/tangents | F1. Non-finite dt rejection, spawn-accumulator cap, degenerate-normal orthonormalization and bounds reset all verified; bitangent handedness discarded. |
| `055b8e3` net secret forgetting | **Clean.** `forget_secret` is required in non-test builds (compile_fail doctest), the one production impl (`X25519KeyExchange`, which already overrode it) is unaffected, in-tree test doubles live under `cfg(test)` where the default exists. Contract docs for `derive_key`/`seal`/`shared_secret` match the session's actual failure handling; new pin/TOFU tests pass. Wave-14 F7 alias residual now documented, not re-counted. |
| `07395b1` asset JSON/GLB strictness | **Clean.** `hex4` rejects `+`/`-` signs `from_str_radix` accepted (high-surrogate-invalid-low still errors via the second escape parse); `as_f32` rejects f64→f32 overflow to infinity while keeping underflow-to-zero. Note: the `glb.rs` half of this commit is tests only — it pins pre-existing reader bounds (exact-length chunk, huge chunk length, partial chunk header, forged public chunk fields). |
| `9567bf7` math lerp/transform | F3. Compose order/inverse/clamp-length verified (deep-dive); lerp extrapolation overflow residual. |
| `d5513d3` core roots/events | **Clean.** `root_nodes` now returns canonical map keys, so a mutated public `id` cannot mint unresolvable roots. The event.rs half is tests only (code unchanged) pinning panic isolation under nested dispatch and concurrent subscribe/unsubscribe. |
| `cc4d09a` ecs counts/handles | **Clean.** Nested `run_systems` accounting walked through: inner take adds, restores subtract exactly their own snapshot length, outer restore appends after systems added mid-run — count stays exact before/after nesting and across panics. Generation retirement and forged-handle tests pin the rest. |
| `bede7f7` platform atomic/seek/time | **Clean.** Negative `SeekOrigin::Start` rejected before the wrapping `as u64` cast; Windows directory sync via `FILE_FLAG_BACKUP_SEMANTICS` + write handle is best-effort (`let _ =`) and its test passes on this platform; stopwatch saturating adds are unreachable in practice and panic-free by construction. |
| `fe50e70` audio listener/sound bounds | **Clean.** Axes normalized before the cross (huge-axis case unit-length and perpendicular); `sample_at` rejects the partial trailing frame and the channel offset is checked-add. |
| `d43bfe8` input/memory | F6. `shape_for` lowest-key determinism and mouse origin-priming semantics verified (in-tree feeds go through `set_position`/`move_by`, which prime correctly); `rebind_action` unchanged-edge residual. Memory files: code unchanged, diff is new randomized/pinning tests (free-list alignment model, pool generation retirement, stack marker containment), all passing. |
| `a00e631` rage arena pointers | F9. Graphics-arena shader-group and LOD pointers now resolve (both new tests pass); `resolve_any` system-first aliasing above 256 MiB inherited by the new sites. |
| `f3f1bf2` persistent ped machines | **Clean.** `enter` resets every dynamic field (`current`, `state_time`, `previous_progress`, `fired`, `fade`), so `replay` on a persisted machine is identical to rebuilding — pinned by the 240-frame persisted-vs-rebuilt pose/event equivalence test, passing above. `ClipSource::Shared(Arc)` removes the self-borrow without changing sampling (shared-vs-borrowed equivalence test). |
